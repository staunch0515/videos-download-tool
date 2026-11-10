use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use tauri::{AppHandle, Emitter, Manager};

mod r2;

/// macOS GUI apps don't inherit the shell PATH, so look in the usual Homebrew dirs too.
#[cfg(target_os = "macos")]
const EXTRA_TOOL_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];
#[cfg(not(target_os = "macos"))]
const EXTRA_TOOL_DIRS: &[&str] = &[];

// ---------- tool discovery ----------

/// Directory of the running executable. Release builds place bundled yt-dlp and ffmpeg here.
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|p| p.to_path_buf())
}

/// Finds a tool: bundled next to the app first, then common install dirs, then PATH.
fn find_tool(name: &str) -> Option<String> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);

    if let Some(dir) = exe_dir() {
        let bundled = dir.join(&file);
        if bundled.is_file() {
            return Some(bundled.to_string_lossy().into_owned());
        }
    }

    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    EXTRA_TOOL_DIRS
        .iter()
        .map(PathBuf::from)
        .chain(path_dirs)
        .map(|d| d.join(&file))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Bundled Deno lets yt-dlp run YouTube's JavaScript challenges; without it some formats are
/// missing or throttled. Returns no arguments if Deno is not installed.
fn js_runtime_args() -> Vec<String> {
    match find_tool("deno") {
        Some(deno) => vec!["--js-runtimes".to_string(), format!("deno:{deno}")],
        None => Vec::new(),
    }
}

fn ytdlp_bin() -> Result<String, String> {
    // Bundled onedir build: starts in ~0.5 s. A onefile build re-extracts itself on every run
    // (~30 s on macOS). On macOS the resources live in Contents/Resources/yt-dlp/.
    // macOS: Contents/Resources/yt-dlp/yt-dlp. Windows: <app dir>\yt-dlp\yt-dlp.exe.
    let bundled_candidates = [
        exe_dir().and_then(|d| d.parent().map(|p| p.join("Resources").join("yt-dlp").join("yt-dlp"))),
        exe_dir().map(|d| d.join("yt-dlp").join(format!("yt-dlp{}", std::env::consts::EXE_SUFFIX))),
    ];
    for bundled in bundled_candidates.into_iter().flatten() {
        if bundled.is_file() {
            return Ok(bundled.to_string_lossy().into_owned());
        }
    }
    find_tool("yt-dlp").ok_or_else(|| {
        "未找到 yt-dlp。macOS 请运行 brew install yt-dlp；Windows 请使用完整安装包，或把 yt-dlp.exe 放到 PATH 中".to_string()
    })
}

/// certifi CA bundles to try, in order. Only used on macOS dev machines where yt-dlp's
/// Python lacks certificates; the Windows yt-dlp build ships its own. Override with SSL_CERT_FILE.
#[cfg(target_os = "macos")]
const CERTIFI_CANDIDATES: &[&str] = &["/opt/anaconda3/lib/python3.11/site-packages/certifi/cacert.pem"];
#[cfg(not(target_os = "macos"))]
const CERTIFI_CANDIDATES: &[&str] = &[];

/// CA bundle for yt-dlp's Python. An existing SSL_CERT_FILE wins; otherwise the first
/// candidate that exists is used. Returns None if neither is available.
fn ssl_cert_file() -> Option<String> {
    if let Ok(v) = std::env::var("SSL_CERT_FILE") {
        if !v.is_empty() {
            return Some(v);
        }
    }
    CERTIFI_CANDIDATES
        .iter()
        .find(|p| Path::new(p).is_file())
        .map(|p| p.to_string())
}

/// Environment for yt-dlp child processes: PATH so it can find ffmpeg for merging,
/// and SSL_CERT_FILE so its Python can verify HTTPS certificates.
fn child_env() -> Vec<(&'static str, String)> {
    let mut dirs: Vec<PathBuf> = exe_dir().into_iter().collect();
    dirs.extend(EXTRA_TOOL_DIRS.iter().map(PathBuf::from));
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }

    let mut env = Vec::new();
    if let Ok(joined) = std::env::join_paths(dirs) {
        env.push(("PATH", joined.to_string_lossy().into_owned()));
    }
    if let Some(cert) = ssl_cert_file() {
        env.push(("SSL_CERT_FILE", cert));
    }
    env
}

/// Platform setup for child processes.
/// Unix: own process group, so cancelling also stops the ffmpeg merge subprocess.
/// Windows: no console window popping up for each yt-dlp call.
fn configure_process(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = cmd;
    }
}

/// Stops a task's process tree: the process group on Unix, the whole tree on Windows.
fn stop_process_tree(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    let status = {
        let group = format!("-{pid}");
        Command::new("/bin/kill")
            .args(["-TERM", "--", group.as_str()])
            .status()
    };
    #[cfg(windows)]
    let status = {
        let pid_arg = pid.to_string();
        Command::new("taskkill")
            .args(["/PID", pid_arg.as_str(), "/T", "/F"])
            .status()
    };
    #[cfg(not(any(unix, windows)))]
    let status: std::io::Result<std::process::ExitStatus> = Err(std::io::Error::other("unsupported platform"));

    status.map(|_| ()).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct ToolStatus {
    ytdlp: Option<String>,
    ffmpeg: Option<String>,
}

#[tauri::command]
fn check_tools() -> ToolStatus {
    ToolStatus {
        ytdlp: find_tool("yt-dlp"),
        ffmpeg: find_tool("ffmpeg"),
    }
}

#[tauri::command]
fn default_download_dir(app: AppHandle) -> Result<String, String> {
    app.path()
        .download_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| e.to_string())
}

// ---------- video info ----------

#[derive(Deserialize)]
struct RawFormat {
    height: Option<u32>,
    vcodec: Option<String>,
}

#[derive(Deserialize)]
struct RawInfo {
    id: String,
    title: Option<String>,
    uploader: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    formats: Option<Vec<RawFormat>>,
}

#[derive(Serialize)]
struct QualityOption {
    /// yt-dlp format selector passed to `-f`
    selector: String,
    label: String,
}

#[derive(Serialize)]
struct VideoInfo {
    id: String,
    title: String,
    uploader: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    qualities: Vec<QualityOption>,
}

fn last_error_line(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("未知错误")
        .trim()
        .to_string()
}

fn fetch_info_blocking(url: &str) -> Result<VideoInfo, String> {
    let mut cmd = Command::new(ytdlp_bin()?);
    cmd.envs(child_env())
        .args(js_runtime_args())
        .args(["--dump-single-json", "--no-playlist", "--no-warnings", "--", url]);
    configure_process(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("无法启动 yt-dlp: {e}"))?;

    if !out.status.success() {
        return Err(last_error_line(&String::from_utf8_lossy(&out.stderr)));
    }

    let raw: RawInfo =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("解析视频信息失败: {e}"))?;

    let formats = raw.formats.unwrap_or_default();
    let heights: BTreeSet<u32> = formats
        .iter()
        .filter(|f| f.vcodec.as_deref() != Some("none"))
        .filter_map(|f| f.height)
        .collect();

    // Prefer H.264 video + AAC audio: QuickTime can't decode VP9/Opus in MP4 (it shows audio only).
    // Later alternatives are fallbacks for videos that have no H.264/AAC stream.
    let mut qualities = vec![QualityOption {
        selector: "bv*[vcodec^=avc1]+ba[acodec^=mp4a]/bv*+ba/b".into(),
        label: "最佳画质".into(),
    }];
    for h in heights.iter().rev() {
        qualities.push(QualityOption {
            selector: format!(
                "bv*[vcodec^=avc1][height<={h}]+ba[acodec^=mp4a]/bv*[height<={h}]+ba/b[height<={h}]"
            ),
            label: format!("{h}p"),
        });
    }

    Ok(VideoInfo {
        id: raw.id,
        title: raw.title.unwrap_or_else(|| "未知标题".into()),
        uploader: raw.uploader,
        duration: raw.duration,
        thumbnail: raw.thumbnail,
        qualities,
    })
}

#[tauri::command]
async fn fetch_info(url: String) -> Result<VideoInfo, String> {
    validate_url(&url)?;
    tauri::async_runtime::spawn_blocking(move || fetch_info_blocking(&url))
        .await
        .map_err(|e| e.to_string())?
}

fn validate_url(url: &str) -> Result<(), String> {
    if url.starts_with("http://") || url.starts_with("https://") {
        Ok(())
    } else {
        Err("请输入以 http:// 或 https:// 开头的链接".into())
    }
}

// ---------- downloads ----------

#[derive(Serialize, Clone)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum DownloadEvent {
    Progress {
        id: String,
        percent: Option<f64>,
        speed: Option<String>,
        eta: Option<String>,
    },
    Done {
        id: String,
        path: Option<String>,
    },
    Failed {
        id: String,
        message: String,
    },
    Uploading {
        id: String,
    },
    Cancelled {
        id: String,
    },
}

/// Where a finished download goes: the R2 folder plus the metadata to store.
struct UploadJob {
    config: r2::R2Config,
    uploader: String,
    folder: String,
    title: String,
    video_id: String,
    source_url: String,
    duration: Option<f64>,
}

/// Remuxes an MP4/MOV so its index (moov atom) is at the front of the file, copying the streams
/// without re-encoding. WebKit players refuse files with the index at the end ("source not
/// supported"). Returns a temp file path to upload instead, or None if no remux was needed or possible.
fn faststart_copy(local: &str) -> Option<String> {
    let p = Path::new(local);
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "mp4" | "m4v" | "mov") {
        return None;
    }
    let ffmpeg = find_tool("ffmpeg")?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let out = std::env::temp_dir().join(format!("faststart-{nanos}.{ext}"));
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i", local, "-c", "copy", "-movflags", "+faststart"])
        .arg(&out);
    configure_process(&mut cmd);
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    if ok {
        Some(out.to_string_lossy().into_owned())
    } else {
        let _ = std::fs::remove_file(&out);
        None
    }
}

/// Uploads a downloaded file and returns its public URL (or object key if no public URL is set).
async fn upload_job(local: &str, job: &UploadJob) -> Result<String, String> {
    let local_path = Path::new(local);
    let ext = local_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase();
    let stem = r2::english_slug(&job.title, &job.video_id);

    let mut key = format!("{}{}.{}", job.folder, stem, ext);
    if r2::object_exists(&job.config, &key).await? {
        key = format!("{}{}-{}.{}", job.folder, stem, job.video_id, ext);
    }

    let meta = r2::UploadMeta {
        original_title: job.title.clone(),
        uploaded_by: job.uploader.clone(),
        duration: job.duration,
        source_url: job.source_url.clone(),
    };
    let remuxed = faststart_copy(local);
    let source = remuxed.as_deref().map(Path::new).unwrap_or(local_path);
    let result = r2::upload_video(&job.config, source, &key, &meta).await;
    if let Some(tmp) = &remuxed {
        let _ = std::fs::remove_file(tmp);
    }
    result?;
    Ok(r2::public_url(&job.config, &key).unwrap_or(key))
}

#[derive(Default)]
struct Downloads {
    /// task id -> pid (also the process-group id, see `process_group(0)`)
    active: Mutex<HashMap<String, u32>>,
    cancelled: Mutex<HashSet<String>>,
}

#[derive(Default)]
struct Shared {
    dest: Mutex<Option<String>>,
    errors: Mutex<Vec<String>>,
}

fn pump<R: Read + Send + 'static>(
    reader: R,
    app: AppHandle,
    id: String,
    shared: Arc<Shared>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            let line = line.trim().to_string();
            if let Some(rest) = line.strip_prefix("PROGRESS|") {
                let parts: Vec<&str> = rest.split('|').collect();
                let percent = parts
                    .first()
                    .and_then(|p| p.trim().trim_end_matches('%').parse::<f64>().ok());
                let _ = app.emit(
                    "download-event",
                    DownloadEvent::Progress {
                        id: id.clone(),
                        percent,
                        speed: parts.get(1).map(|s| s.trim().to_string()),
                        eta: parts.get(2).map(|s| s.trim().to_string()),
                    },
                );
            } else if let Some(path) = line.strip_prefix("[download] Destination: ") {
                *shared.dest.lock().unwrap() = Some(path.to_string());
            } else if let Some(path) = line.strip_prefix("[Merger] Merging formats into ") {
                // Final output path wins over the per-stream "Destination" lines.
                *shared.dest.lock().unwrap() = Some(path.trim_matches('"').to_string());
            } else if line.starts_with("ERROR:") {
                shared.errors.lock().unwrap().push(line);
            }
        }
    })
}

/// Downloads one video to the app cache, then uploads it to the R2 folder `folder`.
#[tauri::command]
fn start_download(
    app: AppHandle,
    id: String,
    url: String,
    format_selector: String,
    folder: String,
    title: String,
    video_id: String,
    duration: Option<f64>,
) -> Result<(), String> {
    validate_url(&url)?;

    let config = r2::load_config(&app);
    if config.bucket.is_empty() {
        return Err("请先在连接设置中填写 R2 存储桶链接".into());
    }
    if !r2::has_credentials() {
        return Err("请先在连接设置中保存 R2 Access Key".into());
    }
    let uploader = config.uploader_name.trim().to_string();
    if uploader.is_empty() {
        return Err("请先在连接设置中填写上传者名称".into());
    }

    // One directory per task: yt-dlp reuses existing fragment files, so a leftover
    // corrupt file from an earlier failed run would otherwise break every retry.
    let task_dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("downloads")
        .join(&id);
    std::fs::create_dir_all(&task_dir).map_err(|e| e.to_string())?;
    let out_dir = task_dir.to_string_lossy().into_owned();

    let job = UploadJob {
        config,
        uploader,
        folder: r2::normalize_folder(&folder),
        title,
        video_id,
        source_url: url.clone(),
        duration,
    };

    let mut cmd = Command::new(ytdlp_bin()?);
    cmd.envs(child_env())
        .args(js_runtime_args())
        .args([
            "--no-playlist",
            "--newline",
            "--no-colors",
            "-f",
            format_selector.as_str(),
            "--merge-output-format",
            "mp4",
            "-P",
            out_dir.as_str(),
            "-o",
            "%(title).150B [%(id)s].%(ext)s",
            "--progress-template",
            "download:PROGRESS|%(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s",
            "--",
            url.as_str(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_process(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 yt-dlp: {e}"))?;

    let pid = child.id();
    let downloads = app.state::<Downloads>();
    downloads.active.lock().unwrap().insert(id.clone(), pid);

    let shared = Arc::new(Shared::default());
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let out_thread = pump(stdout, app.clone(), id.clone(), shared.clone());
    let err_thread = pump(stderr, app.clone(), id.clone(), shared.clone());

    thread::spawn(move || {
        let _ = out_thread.join();
        let _ = err_thread.join();
        let status = child.wait();

        let downloads = app.state::<Downloads>();
        downloads.active.lock().unwrap().remove(&id);
        let was_cancelled = downloads.cancelled.lock().unwrap().remove(&id);

        if was_cancelled {
            let _ = std::fs::remove_dir_all(&task_dir);
            let _ = app.emit("download-event", DownloadEvent::Cancelled { id: id.clone() });
            return;
        }

        let event = if matches!(status, Ok(s) if s.success()) {
            match shared.dest.lock().unwrap().clone() {
                None => DownloadEvent::Failed {
                    id: id.clone(),
                    message: "下载完成但找不到输出文件".into(),
                },
                Some(local) => {
                    let _ = app.emit("download-event", DownloadEvent::Uploading { id: id.clone() });
                    match tauri::async_runtime::block_on(upload_job(&local, &job)) {
                        Ok(public) => {
                            let _ = std::fs::remove_dir_all(&task_dir);
                            DownloadEvent::Done {
                                id: id.clone(),
                                path: Some(public),
                            }
                        }
                        Err(message) => DownloadEvent::Failed {
                            id: id.clone(),
                            message: format!("上传失败：{message}（本地文件保留在 {local}）"),
                        },
                    }
                }
            }
        } else {
            let _ = std::fs::remove_dir_all(&task_dir);
            let message = shared
                .errors
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap_or_else(|| "下载失败".into());
            DownloadEvent::Failed {
                id: id.clone(),
                message,
            }
        };
        let _ = app.emit("download-event", event);
    });

    Ok(())
}

#[tauri::command]
fn cancel_download(app: AppHandle, id: String) -> Result<(), String> {
    let downloads = app.state::<Downloads>();
    let pid = downloads
        .active
        .lock()
        .unwrap()
        .get(&id)
        .copied()
        .ok_or_else(|| "任务不存在或已结束".to_string())?;

    downloads.cancelled.lock().unwrap().insert(id);

    stop_process_tree(pid)
}

// ---------- R2 storage ----------

#[derive(Serialize)]
struct R2Connection {
    config: r2::R2Config,
    has_credentials: bool,
}

#[tauri::command]
fn r2_get_config(app: AppHandle) -> R2Connection {
    R2Connection {
        config: r2::load_config(&app),
        has_credentials: r2::has_credentials(),
    }
}

#[tauri::command]
fn r2_save_config(
    app: AppHandle,
    dashboard_url: String,
    public_base_url: String,
    access_key_id: String,
    secret_access_key: String,
    uploader_name: String,
) -> Result<R2Connection, String> {
    let (account_id, bucket) = r2::parse_dashboard_url(&dashboard_url)?;

    let key_id = access_key_id.trim();
    let secret = secret_access_key.trim();
    if !key_id.is_empty() && !secret.is_empty() {
        r2::save_credentials(key_id, secret)?;
    }

    let config = r2::R2Config {
        dashboard_url: dashboard_url.trim().to_string(),
        account_id,
        bucket,
        public_base_url: public_base_url.trim().to_string(),
        uploader_name: uploader_name.trim().to_string(),
    };
    r2::save_config(&app, &config)?;
    Ok(R2Connection {
        config,
        has_credentials: r2::has_credentials(),
    })
}

#[tauri::command]
async fn r2_list(app: AppHandle, prefix: String) -> Result<r2::Listing, String> {
    let config = r2::load_config(&app);
    r2::list_folder(&config, &r2::normalize_folder(&prefix)).await
}

const LOCAL_VIDEO_EXTS: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi"];

/// Reads the duration from ffmpeg's banner output ("Duration: 00:00:31.00, ...").
fn probe_duration(path: &str) -> Option<f64> {
    let ffmpeg = find_tool("ffmpeg")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-i", path]);
    configure_process(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.trim_start().starts_with("Duration:"))?;
    let value = line
        .trim_start()
        .trim_start_matches("Duration:")
        .trim()
        .split(',')
        .next()?
        .trim();
    let mut parts = value.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

/// Uploads a video file chosen locally (file picker or drag-and-drop) to R2.
/// Returns the public URL, or the object key if no public URL is configured.
#[tauri::command]
async fn upload_local(
    app: AppHandle,
    id: String,
    path: String,
    folder: String,
    title: String,
) -> Result<String, String> {
    let config = r2::load_config(&app);
    if config.bucket.is_empty() {
        return Err("请先在连接设置中填写 R2 存储桶链接".into());
    }
    if !r2::has_credentials() {
        return Err("请先在连接设置中保存 R2 Access Key".into());
    }
    let uploader = config.uploader_name.trim().to_string();
    if uploader.is_empty() {
        return Err("请先在连接设置中填写上传者名称".into());
    }

    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("请输入视频标题".into());
    }

    let local = Path::new(&path);
    if !local.is_file() {
        return Err("找不到所选文件".into());
    }
    let ext_ok = local
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| LOCAL_VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false);
    if !ext_ok {
        return Err("不支持的文件类型，请选择 mp4、mov、m4v、mkv、webm 或 avi".into());
    }

    let file_name = local
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Fallback name when the title has no English letters: file name plus a short id.
    let stem = local
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let fallback = format!(
        "{}-{}",
        r2::english_slug(&stem, "video"),
        id.chars().take(8).collect::<String>()
    );

    let probe_path = path.clone();
    let duration = tauri::async_runtime::spawn_blocking(move || probe_duration(&probe_path))
        .await
        .map_err(|e| e.to_string())?;

    let job = UploadJob {
        config,
        uploader,
        folder: r2::normalize_folder(&folder),
        title,
        video_id: fallback,
        source_url: format!("local:{file_name}"),
        duration,
    };
    upload_job(&path, &job).await
}

/// Makes a video playable locally: downloads it into the app cache if missing or out of date,
/// and returns the local file path. Local files play reliably in the webview, unlike remote URLs.
#[tauri::command]
async fn prepare_playback(app: AppHandle, key: String) -> Result<String, String> {
    let config = r2::load_config(&app);
    let dir = playback_dir(&app)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let base = playback_base(&key);
    let ext = key.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let native = matches!(ext.as_str(), "mp4" | "m4v" | "mov");
    let remote_len = r2::object_size(&config, &key).await?;

    // Final file name includes the remote size, so a re-upload under the same key gets a fresh cache.
    let final_ext = if native { ext.clone() } else { "mp4".to_string() };
    let final_path = dir.join(format!("{base}.{remote_len}.{final_ext}"));
    let cached_ok = std::fs::metadata(&final_path).map(|m| m.len() > 0).unwrap_or(false);
    if cached_ok {
        return Ok(final_path.to_string_lossy().into_owned());
    }

    // Drop older cache files for this key.
    let prefix = format!("{base}.");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && entry.path() != final_path {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    let source = dir.join(format!("{base}.{remote_len}.src.{ext}"));
    r2::download_object(&config, &key, &source).await?;
    if native {
        std::fs::rename(&source, &final_path).map_err(|e| e.to_string())?;
    } else {
        let src = source.clone();
        let dest = final_path.clone();
        let result = tauri::async_runtime::spawn_blocking(move || transcode_to_mp4(&src, &dest))
            .await
            .map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&source);
        if let Err(e) = result {
            let _ = std::fs::remove_file(&final_path);
            return Err(e);
        }
    }
    Ok(final_path.to_string_lossy().into_owned())
}

/// Sanitized base name for an object's cache files, e.g. "ads__clip.webm".
fn playback_base(key: &str) -> String {
    key.replace('/', "__")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect()
}

fn playback_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_cache_dir().map_err(|e| e.to_string())?.join("playback"))
}

/// Transcodes any video to H.264/AAC MP4 so the webview can play it (WebM/VP9 and MKV do not play).
fn transcode_to_mp4(src: &Path, dest: &Path) -> Result<(), String> {
    let ffmpeg = find_tool("ffmpeg").ok_or("未找到 ffmpeg，无法转换这个视频格式")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(src)
        .args([
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p",
            "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart",
        ])
        .arg(dest);
    configure_process(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let last = String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("").to_string();
        Err(format!("视频转换失败：{last}"))
    }
}

/// Deletes a video from the bucket and its local playback cache.
#[tauri::command]
async fn r2_delete(app: AppHandle, key: String) -> Result<(), String> {
    let config = r2::load_config(&app);
    r2::delete_object(&config, &key).await?;
    if let Ok(dir) = playback_dir(&app) {
        let base = playback_base(&key);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(&format!("{base}.")) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
    Ok(())
}

/// Saves a video from the bucket to a path chosen by the user.
#[tauri::command]
async fn r2_download(app: AppHandle, key: String, dest: String) -> Result<(), String> {
    let config = r2::load_config(&app);
    r2::download_object(&config, &key, Path::new(&dest)).await
}

#[tauri::command]
async fn r2_list_folders(app: AppHandle, prefix: String) -> Result<Vec<String>, String> {
    let config = r2::load_config(&app);
    r2::list_folders(&config, &r2::normalize_folder(&prefix)).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(Downloads::default())
        .invoke_handler(tauri::generate_handler![
            check_tools,
            default_download_dir,
            fetch_info,
            start_download,
            cancel_download,
            r2_get_config,
            r2_save_config,
            r2_list,
            r2_list_folders,
            prepare_playback,
            r2_delete,
            r2_download,
            upload_local
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
