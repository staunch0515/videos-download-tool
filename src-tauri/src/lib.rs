use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use tauri::image::Image;
use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

mod diag;
mod gateway;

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
        "yt-dlp not found. On macOS run: brew install yt-dlp. On Windows use the full installer, or put yt-dlp.exe on PATH".to_string()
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
        // Same lookup as the downloader, so the bundled onedir build is found too.
        ytdlp: ytdlp_bin().ok(),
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
        .unwrap_or("unknown error")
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
        .map_err(|e| format!("Could not start yt-dlp: {e}"))?;

    if !out.status.success() {
        return Err(last_error_line(&String::from_utf8_lossy(&out.stderr)));
    }

    let raw: RawInfo =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Could not parse video info: {e}"))?;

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
        label: "Best quality".into(),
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
        title: raw.title.unwrap_or_else(|| "Unknown title".into()),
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
        Err("Enter a link that starts with http:// or https://".into())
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

/// Fully decodes a video with ffmpeg before upload. Any decode error means the file is damaged,
/// so it is rejected instead of being stored in R2.
fn verify_decodable(path: &str) -> Result<(), String> {
    let ffmpeg = find_tool("ffmpeg").ok_or("ffmpeg not found, so the file cannot be verified")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-i", path, "-map", "0", "-f", "null", "-"]);
    configure_process(&mut cmd);
    let out = cmd.output().map_err(|e| format!("Could not run ffmpeg: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let errors: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    if out.status.success() && errors.is_empty() {
        return Ok(());
    }
    let count = errors.len();
    let first = errors.first().copied().unwrap_or("unknown decoding error");
    Err(format!(
        "The video file appears damaged ({count} decoding error(s), first: {first}). Re-export or re-download it and try again."
    ))
}

/// Reads the frame size from ffmpeg's stream line and returns "landscape" or "portrait".
fn probe_orientation(path: &str) -> Option<String> {
    let ffmpeg = find_tool("ffmpeg")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-i", path]);
    configure_process(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|l| l.contains("Video:"))?;
    let (w, h) = line.split(", ").find_map(|part| {
        let token = part.split_whitespace().next()?;
        let (w, h) = token.split_once('x')?;
        Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
    })?;
    Some(if w >= h { "landscape".to_string() } else { "portrait".to_string() })
}

/// Uploads a downloaded file and returns its public URL (or object key if no public URL is set).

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

/// Downloads one video to the app cache, then uploads it through the gateway to `folder`.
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
    language: String,
) -> Result<(), String> {
    validate_url(&url)?;

    let config = gateway::load_config(&app);
    gateway::base_url(&config)?;
    let token = gateway::load_token()?;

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
        token,
        language,
        folder: gateway::normalize_folder(&folder),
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
            "--restrict-filenames", // ASCII-only temp file names; the upload key is random anyway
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
        .map_err(|e| format!("Could not start yt-dlp: {e}"))?;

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
                    message: "Download finished but the output file was not found".into(),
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
                            message: format!("Upload failed: {message} (local file kept at {local})"),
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
                .unwrap_or_else(|| "Download failed".into());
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
        .ok_or_else(|| "Task not found or already finished".to_string())?;

    downloads.cancelled.lock().unwrap().insert(id);

    stop_process_tree(pid)
}

// ---------- gateway commands ----------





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

/// Makes a video playable locally: downloads it into the app cache if missing or out of date,
/// and returns the local file path. Local files play reliably in the webview, unlike remote URLs.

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
    let ffmpeg = find_tool("ffmpeg").ok_or("ffmpeg not found, so this video format cannot be converted")?;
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
        Err(format!("Video conversion failed: {last}"))
    }
}

/// Deletes a video from the bucket and its local playback cache.

/// Saves a video from the bucket to a path chosen by the user.

/// Updates the original title and language of a video (stored as object metadata).


/// Native menu bar: an app menu with About and Settings, plus a standard Edit menu so
/// copy, paste and undo keep working in text fields.
fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let about = PredefinedMenuItem::about(
        app,
        Some("About Vioros"),
        Some(AboutMetadata {
            name: Some("Vioros".into()),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            ..Default::default()
        }),
    )?;
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, Some("CmdOrCtrl+,"))?;
    let app_menu = Submenu::with_items(
        app,
        "Vioros",
        true,
        &[
            &about,
            &PredefinedMenuItem::separator(app)?,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, None)?,
        ],
    )?;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&app_menu, &edit_menu])
}

/// Brings the main window to the front.
fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// System tray icon with Show, Settings and Quit. Left-click shows the window.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "tray-show", "Show Vioros", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "tray-settings", "Settings…", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray-quit", "Quit Vioros", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &settings, &PredefinedMenuItem::separator(app)?, &quit])?;

    // macOS uses a monochrome template image (adapts to light and dark menu bars).
    #[cfg(target_os = "macos")]
    let icon = Image::from_bytes(include_bytes!("../icons/source/tray-template@2x.png"))?;
    #[cfg(not(target_os = "macos"))]
    let icon = Image::from_bytes(include_bytes!("../icons/source/tray-color@2x.png"))?;

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip("Vioros")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-show" => show_main(app),
            "tray-settings" => {
                show_main(app);
                let _ = app.emit("open-settings", ());
            }
            "tray-quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// Describes one upload: where the file goes and what metadata it carries.
struct UploadJob {
    config: gateway::GatewayConfig,
    token: String,
    language: String,
    folder: String,
    title: String,
    video_id: String,
    source_url: String,
    duration: Option<f64>,
}

/// Uploads a file through the gateway and returns its playable URL (or key if no public URL is set).
async fn upload_job(local: &str, job: &UploadJob) -> Result<String, String> {
    let result = upload_job_inner(local, job).await;
    match &result {
        Ok(where_) => diag::log(&format!("upload done: {where_}")),
        Err(e) => diag::log(&format!("upload failed: {e}")),
    }
    result.map_err(|e| match diag::path() {
        Some(log) => format!("{e} [details: {log}]"),
        None => e,
    })
}

async fn upload_job_inner(local: &str, job: &UploadJob) -> Result<String, String> {
    let size = std::fs::metadata(local).map(|m| m.len()).unwrap_or(0);
    diag::log(&format!(
        "upload begin: file={} size={size} folder={}",
        Path::new(local).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        job.folder
    ));

    // Reject damaged files before anything is sent.
    let check_path = local.to_string();
    let started = std::time::Instant::now();
    let verified = tauri::async_runtime::spawn_blocking(move || verify_decodable(&check_path))
        .await
        .map_err(|e| e.to_string())?;
    diag::log(&format!(
        "verify (ffmpeg {}) in {}ms: {}",
        find_tool("ffmpeg").unwrap_or_else(|| "missing".into()),
        started.elapsed().as_millis(),
        verified.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.clone())
    ));
    verified?;

    let local_path = Path::new(local);
    let ext = local_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase();

    // Server name: a fixed-length random id (16 chars); the title lives in metadata.
    let mut base_id: String = job
        .video_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(16)
        .collect();
    if base_id.is_empty() {
        base_id = "video".to_string();
    }

    let probe_path = local.to_string();
    let orientation = tauri::async_runtime::spawn_blocking(move || probe_orientation(&probe_path))
        .await
        .ok()
        .flatten();

    let started = std::time::Instant::now();
    let remuxed = faststart_copy(local);
    diag::log(&format!(
        "faststart in {}ms: {}",
        started.elapsed().as_millis(),
        match &remuxed {
            Some(p) => format!("remuxed size={}", std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)),
            None => "not remuxed, sending the original".to_string(),
        }
    ));
    let source = remuxed.as_deref().map(Path::new).unwrap_or(local_path);
    let meta = gateway::UploadMeta {
        original_title: job.title.clone(),
        language: job.language.clone(),
        orientation,
        description: String::new(),
        duration: job.duration,
        source_url: job.source_url.clone(),
    };

    // If the gateway reports a name clash, retry with another id.
    let mut outcome: Result<gateway::UploadOutcome, String> = Err("upload did not start".to_string());
    let mut key = String::new();
    for attempt in 0..3 {
        let id = if attempt == 0 {
            base_id.clone()
        } else {
            format!("{}{}", base_id.chars().take(12).collect::<String>(), attempt)
        };
        key = format!("{}{}.{}", job.folder, id, ext);
        outcome = gateway::upload(&job.config, &job.token, source, &key, &meta).await;
        if matches!(outcome, Ok(gateway::UploadOutcome::Conflict)) {
            continue;
        }
        break;
    }
    if let Some(tmp) = &remuxed {
        let _ = std::fs::remove_file(tmp);
    }
    match outcome? {
        gateway::UploadOutcome::Stored => Ok(gateway::public_url(&job.config, &key).unwrap_or(key)),
        gateway::UploadOutcome::Conflict => Err("Could not find a free file name on the gateway. Try again.".into()),
    }
}


/// Uploads a video file chosen locally (file picker or drag-and-drop) through the gateway.
#[tauri::command]
async fn upload_local(
    app: AppHandle,
    id: String,
    path: String,
    folder: String,
    title: String,
    language: String,
) -> Result<String, String> {
    let config = gateway::load_config(&app);
    gateway::base_url(&config)?;
    let token = gateway::load_token()?;

    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("Enter a video title".into());
    }
    let local = Path::new(&path);
    if !local.is_file() {
        return Err("The selected file was not found".into());
    }
    let ext_ok = local
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| LOCAL_VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false);
    if !ext_ok {
        return Err("Unsupported file type. Choose mp4, mov, m4v, mkv, webm or avi".into());
    }
    let file_name = local
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let probe_path = path.clone();
    let duration = tauri::async_runtime::spawn_blocking(move || probe_duration(&probe_path))
        .await
        .map_err(|e| e.to_string())?;

    let job = UploadJob {
        config,
        token,
        language,
        folder: gateway::normalize_folder(&folder),
        title,
        video_id: id,
        source_url: format!("local:{file_name}"),
        duration,
    };
    upload_job(&path, &job).await
}

/// Makes a video playable locally: downloads it through the gateway into the app cache if the
/// cached copy is missing or out of date, converts non-MP4 formats, and returns the local path.
#[tauri::command]
async fn prepare_playback(app: AppHandle, key: String) -> Result<String, String> {
    let config = gateway::load_config(&app);
    let token = gateway::load_token()?;
    let dir = playback_dir(&app)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let base = playback_base(&key);
    let ext = key.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let native = matches!(ext.as_str(), "mp4" | "m4v" | "mov");
    let remote_len = gateway::object_size(&config, &token, &key).await?;

    // The final name includes the remote size, so a re-upload under the same key gets a fresh cache.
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
    gateway::download(&config, &token, &key, &source).await?;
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

/// Settings state shown in the Settings page.
#[derive(Serialize)]
struct GatewayState {
    config: gateway::GatewayConfig,
    has_token: bool,
}

#[tauri::command]
fn r2_get_config(app: AppHandle) -> GatewayState {
    GatewayState {
        config: gateway::load_config(&app),
        has_token: gateway::has_token(),
    }
}

/// Saves the gateway address and public URL. A new token is checked with the gateway first; an
/// empty token keeps the saved one.
#[tauri::command]
async fn r2_save_config(
    app: AppHandle,
    gateway_url: String,
    public_base_url: String,
    token: String,
) -> Result<GatewayState, String> {
    let mut config = gateway::GatewayConfig {
        gateway_url: gateway_url.trim().trim_end_matches('/').to_string(),
        public_base_url: public_base_url.trim().to_string(),
        name: String::new(),
    };
    let url = gateway::base_url(&config)?;
    let new_token = token.trim().to_string();
    let effective = if new_token.is_empty() {
        gateway::load_token()?
    } else {
        new_token.clone()
    };
    let who = gateway::whoami(&url, &effective).await?;
    if !new_token.is_empty() {
        gateway::save_token(&new_token)?;
    }
    config.name = who.name;
    gateway::save_config(&app, &config)?;
    Ok(GatewayState {
        config,
        has_token: gateway::has_token(),
    })
}

#[tauri::command]
async fn r2_list(app: AppHandle, prefix: String) -> Result<gateway::Listing, String> {
    let config = gateway::load_config(&app);
    let token = gateway::load_token()?;
    gateway::list_folder(&config, &token, &gateway::normalize_folder(&prefix)).await
}

#[tauri::command]
async fn r2_list_folders(app: AppHandle, prefix: String) -> Result<Vec<String>, String> {
    let config = gateway::load_config(&app);
    let token = gateway::load_token()?;
    gateway::list_folders(&config, &token, &gateway::normalize_folder(&prefix)).await
}

/// Deletes a video through the gateway (only its uploader or an admin may) and its local cache.
#[tauri::command]
async fn r2_delete(app: AppHandle, key: String) -> Result<(), String> {
    let config = gateway::load_config(&app);
    let token = gateway::load_token()?;
    gateway::delete(&config, &token, &key).await?;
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

/// Saves a copy of a video to a location the user picked.
#[tauri::command]
async fn r2_download(app: AppHandle, key: String, dest: String) -> Result<(), String> {
    let config = gateway::load_config(&app);
    let token = gateway::load_token()?;
    gateway::download(&config, &token, &key, Path::new(&dest)).await
}

/// Updates the title, language and description of a video through the gateway.
#[tauri::command]
async fn r2_update_video(
    app: AppHandle,
    key: String,
    original_title: String,
    language: String,
    description: String,
) -> Result<(), String> {
    let title = original_title.trim().to_string();
    if title.is_empty() {
        return Err("The title cannot be empty".into());
    }
    let config = gateway::load_config(&app);
    let token = gateway::load_token()?;
    gateway::update(
        &config,
        &token,
        &key,
        &[
            ("original-title", title),
            ("language", language.trim().to_string()),
            ("description", description.trim().to_string()),
        ],
    )
    .await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(Downloads::default())
        .setup(|app| {
            let handle = app.handle();
            if let Ok(dir) = handle.path().app_log_dir() {
                diag::init(dir);
            }
            handle.set_menu(build_menu(handle)?)?;
            build_tray(handle)?;
            handle.on_menu_event(|app, event| {
                if event.id().as_ref() == "settings" {
                    let _ = app.emit("open-settings", ());
                }
            });
            Ok(())
        })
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
            r2_update_video,
            upload_local
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
