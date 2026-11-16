//! Client for the Vioros upload gateway (the Cloudflare Worker in ../worker).
//!
//! The app holds only a personal token, kept in the system credential store. Every read and
//! write goes through the gateway, which checks the token and stamps the uploader name itself.

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

const KEYRING_SERVICE: &str = "com.zhongpingxue.vioros.gateway";
const KEYRING_ACCOUNT: &str = "personal-token";

// ---------- settings ----------

/// Non-secret settings, stored in gateway.json under the app config directory.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct GatewayConfig {
    /// Worker address, e.g. https://videos-upload-gateway.<subdomain>.workers.dev
    #[serde(default)]
    pub gateway_url: String,
    /// Public address for playback (R2 public access or a custom domain). Empty disables playback.
    #[serde(default)]
    pub public_base_url: String,
    /// Name the saved token belongs to, as reported by the gateway.
    #[serde(default)]
    pub name: String,
}

fn config_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("gateway.json"))
}

pub fn load_config(app: &AppHandle) -> GatewayConfig {
    config_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_config(app: &AppHandle, config: &GatewayConfig) -> Result<(), String> {
    let json = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    std::fs::write(config_path(app)?, json).map_err(|e| e.to_string())
}

/// The gateway address without a trailing slash, checked to be an http(s) URL.
pub fn base_url(config: &GatewayConfig) -> Result<String, String> {
    let url = config.gateway_url.trim().trim_end_matches('/');
    if url.is_empty() {
        return Err("Enter the gateway address in Settings first".into());
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("The gateway address must start with https://".into());
    }
    Ok(url.to_string())
}

// ---------- personal token ----------

pub fn save_token(token: &str) -> Result<(), String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
        .and_then(|e| e.set_password(token))
        .map_err(|e| e.to_string())
}

pub fn load_token() -> Result<String, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
        .and_then(|e| e.get_password())
        .map_err(|_| "No personal token saved. Add it in Settings first".to_string())
}

pub fn has_token() -> bool {
    load_token().is_ok()
}

// ---------- HTTP helpers ----------

fn http() -> reqwest::Client {
    reqwest::Client::new()
}

fn net_err(e: reqwest::Error) -> String {
    // Include the underlying cause (DNS, TLS, proxy, timeout) so the problem can be located.
    let mut msg = format!("Could not reach the gateway: {e}");
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        msg.push_str(&format!(" ({cause})"));
        source = cause.source();
    }
    msg
}

/// Sends a request built by `make`, retrying transient connection failures (for example a reset
/// by a network middlebox). Only for requests without a streamed body, which can be rebuilt.
/// Every attempt is written to the diagnostic log.
async fn send_retry(make: impl Fn() -> reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    let mut last = None;
    for attempt in 0..3u64 {
        let (client, req) = make().build_split();
        let req = req.map_err(net_err)?;
        let what = format!("{} {}", req.method(), req.url().path());
        let started = std::time::Instant::now();
        match client.execute(req).await {
            Ok(resp) => {
                crate::diag::log(&format!(
                    "{what} attempt={} -> {} {:?} in {}ms",
                    attempt + 1,
                    resp.status().as_u16(),
                    resp.version(),
                    started.elapsed().as_millis()
                ));
                return Ok(resp);
            }
            Err(e) => {
                crate::diag::log(&format!(
                    "{what} attempt={} FAILED after {}ms: {}",
                    attempt + 1,
                    started.elapsed().as_millis(),
                    crate::diag::describe(&e)
                ));
                last = Some(e);
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(700 * (attempt + 1))).await;
                }
            }
        }
    }
    Err(net_err(last.expect("at least one attempt was made")))
}

/// Turns non-success responses into readable messages.
async fn check(resp: reqwest::Response) -> Result<reqwest::Response, String> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or(text);
    crate::diag::log(&format!(
        "gateway replied {status}: {}",
        detail.chars().take(300).collect::<String>()
    ));
    Err(match status {
        401 => "The personal token was rejected. Check it in Settings.".to_string(),
        403 => detail,
        404 => "Not found on the gateway".to_string(),
        _ => format!("Gateway error {status}: {detail}"),
    })
}

#[derive(Deserialize)]
pub struct Identity {
    pub name: String,
}

/// Checks a gateway address and token, returning the name the token belongs to.
pub async fn whoami(url: &str, token: &str) -> Result<Identity, String> {
    let resp = send_retry(|| http()
        .get(format!("{url}/whoami"))
        .bearer_auth(token)
        )
        .await?;
    check(resp)
        .await?
        .json::<Identity>()
        .await
        .map_err(|e| format!("Unexpected reply from the gateway: {e}"))
}

// ---------- listing ----------

#[derive(Deserialize)]
struct RawVideo {
    key: String,
    size: u64,
    uploaded_at: Option<String>,
    original_title: Option<String>,
    uploaded_by: Option<String>,
    language: Option<String>,
    orientation: Option<String>,
    description: Option<String>,
    duration: Option<f64>,
}

#[derive(Deserialize)]
struct RawList {
    folders: Vec<String>,
    videos: Vec<RawVideo>,
    cursor: Option<String>,
}

#[derive(Serialize)]
pub struct VideoEntry {
    pub key: String,
    pub name: String,
    pub size: u64,
    pub uploaded_at: Option<String>,
    pub original_title: Option<String>,
    pub uploaded_by: Option<String>,
    pub language: Option<String>,
    pub orientation: Option<String>,
    pub description: Option<String>,
    pub duration: Option<f64>,
    pub public_url: Option<String>,
}

#[derive(Serialize)]
pub struct Listing {
    pub folders: Vec<String>,
    pub videos: Vec<VideoEntry>,
}

async fn list_page(
    url: &str,
    token: &str,
    prefix: &str,
    cursor: Option<&str>,
) -> Result<RawList, String> {
    let mut query = vec![("prefix", prefix.to_string())];
    if let Some(c) = cursor {
        query.push(("cursor", c.to_string()));
    }
    let resp = send_retry(|| http()
        .get(format!("{url}/list"))
        .bearer_auth(token)
        .query(&query)
        )
        .await?;
    check(resp)
        .await?
        .json::<RawList>()
        .await
        .map_err(|e| format!("Unexpected reply from the gateway: {e}"))
}

/// Folders and videos directly under `prefix`, following the gateway's pages.
pub async fn list_folder(config: &GatewayConfig, token: &str, prefix: &str) -> Result<Listing, String> {
    let url = base_url(config)?;
    let mut folders = Vec::new();
    let mut videos = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = list_page(&url, token, prefix, cursor.as_deref()).await?;
        folders.extend(page.folders);
        for v in page.videos {
            let name = v.key.rsplit('/').next().unwrap_or(&v.key).to_string();
            videos.push(VideoEntry {
                public_url: public_url(config, &v.key),
                name,
                size: v.size,
                uploaded_at: v.uploaded_at,
                original_title: v.original_title.map(|s| pct_decode(&s)),
                uploaded_by: v.uploaded_by.map(|s| pct_decode(&s)),
                language: v.language.map(|s| pct_decode(&s)),
                orientation: v.orientation.map(|s| pct_decode(&s)),
                description: v.description.map(|s| pct_decode(&s)),
                duration: v.duration,
                key: v.key,
            });
        }
        match page.cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    Ok(Listing { folders, videos })
}

/// Only the sub-folders under `prefix` (used by the folder tree).
pub async fn list_folders(config: &GatewayConfig, token: &str, prefix: &str) -> Result<Vec<String>, String> {
    Ok(list_folder(config, token, prefix).await?.folders)
}

pub fn public_url(config: &GatewayConfig, key: &str) -> Option<String> {
    let base = config.public_base_url.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}/{}", pct_encode(key)))
}

// ---------- upload ----------

pub struct UploadMeta {
    pub original_title: String,
    pub language: String,
    pub orientation: Option<String>,
    pub description: String,
    pub duration: Option<f64>,
    pub source_url: String,
}

pub enum UploadOutcome {
    Stored,
    /// A video with this key already exists; the caller picks another key.
    Conflict,
}

/// Streams a local file to the gateway. The gateway records the uploader from the token.
pub async fn upload(
    config: &GatewayConfig,
    token: &str,
    local: &Path,
    key: &str,
    meta: &UploadMeta,
) -> Result<UploadOutcome, String> {
    let url = base_url(config)?;
    let len = tokio::fs::metadata(local).await.map_err(|e| e.to_string())?.len();
    let file = tokio::fs::File::open(local).await.map_err(|e| e.to_string())?;
    // Count the bytes handed to the connection, so the log shows how far an upload got.
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counter = sent.clone();
    let body = reqwest::Body::wrap_stream(ReaderStream::new(file).inspect(move |chunk| {
        if let Ok(bytes) = chunk {
            counter.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
    }));

    let mut req = http()
        .put(format!("{url}/upload/{}", pct_encode(key)))
        .bearer_auth(token)
        .header("content-length", len)
        .header("x-original-title", pct_encode(&meta.original_title))
        .header("x-source-url", pct_encode(&meta.source_url))
        .header("x-language", pct_encode(&meta.language))
        .header("x-description", pct_encode(&meta.description))
        .body(body);
    if let Some(o) = &meta.orientation {
        req = req.header("x-orientation", o.as_str());
    }
    if let Some(d) = meta.duration {
        req = req.header("x-duration", format!("{d:.3}"));
    }

    let host = crate::diag::host_of(&url);
    let resolved = {
        let host = host.clone();
        tokio::task::spawn_blocking(move || crate::diag::resolve(&host)).await.unwrap_or_default()
    };
    crate::diag::log(&format!(
        "PUT /upload/{} start: host={host} ips=[{resolved}] size={len}",
        pct_encode(key)
    ));
    let started = std::time::Instant::now();
    let result = req.send().await;
    let sent = sent.load(std::sync::atomic::Ordering::Relaxed);
    let elapsed = started.elapsed();
    let rate = sent as f64 / 1024.0 / 1024.0 / elapsed.as_secs_f64().max(0.001);
    let resp = match result {
        Ok(resp) => {
            crate::diag::log(&format!(
                "PUT /upload/{} -> {} {:?} sent={sent}/{len} in {}ms ({rate:.2} MB/s)",
                pct_encode(key),
                resp.status().as_u16(),
                resp.version(),
                elapsed.as_millis()
            ));
            resp
        }
        Err(e) => {
            crate::diag::log(&format!(
                "PUT /upload/{} FAILED sent={sent}/{len} after {}ms ({rate:.2} MB/s): {}",
                pct_encode(key),
                elapsed.as_millis(),
                crate::diag::describe(&e)
            ));
            return Err(net_err(e));
        }
    };
    if resp.status().as_u16() == 409 {
        return Ok(UploadOutcome::Conflict);
    }
    check(resp).await?;
    Ok(UploadOutcome::Stored)
}

// ---------- object operations ----------

/// Size in bytes of a stored video (HEAD request).
pub async fn object_size(config: &GatewayConfig, token: &str, key: &str) -> Result<u64, String> {
    let url = base_url(config)?;
    let resp = send_retry(|| http()
        .head(format!("{url}/object/{}", pct_encode(key)))
        .bearer_auth(token)
        )
        .await?;
    let resp = check(resp).await?;
    Ok(resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0))
}

/// Streams a stored video to `dest` (written to a .part file first, then renamed).
pub async fn download(config: &GatewayConfig, token: &str, key: &str, dest: &Path) -> Result<(), String> {
    let url = base_url(config)?;
    let resp = send_retry(|| http()
        .get(format!("{url}/object/{}", pct_encode(key)))
        .bearer_auth(token)
        )
        .await?;
    let resp = check(resp).await?;

    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    let mut file = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(net_err)?;
        file.write_all(&bytes).await.map_err(|e| e.to_string())?;
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    tokio::fs::rename(&part, dest).await.map_err(|e| e.to_string())
}

pub async fn delete(config: &GatewayConfig, token: &str, key: &str) -> Result<(), String> {
    let url = base_url(config)?;
    let resp = send_retry(|| http()
        .delete(format!("{url}/object/{}", pct_encode(key)))
        .bearer_auth(token)
        )
        .await?;
    check(resp).await.map(|_| ())
}

/// Updates the editable fields (original-title, language, description) of a video.
pub async fn update(
    config: &GatewayConfig,
    token: &str,
    key: &str,
    fields: &[(&str, String)],
) -> Result<(), String> {
    let url = base_url(config)?;
    let mut body = serde_json::Map::new();
    for (name, value) in fields {
        body.insert((*name).to_string(), serde_json::Value::String(pct_encode(value)));
    }
    let resp = send_retry(|| http()
        .patch(format!("{url}/object/{}", pct_encode(key)))
        .bearer_auth(token)
        .json(&body)
        )
        .await?;
    check(resp).await.map(|_| ())
}

// ---------- helpers ----------

/// Folder prefix normalized to "" (root) or "a/b/".
pub fn normalize_folder(folder: &str) -> String {
    let trimmed = folder.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// Percent-encodes everything except unreserved characters and '/'.
pub fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Reverses `pct_encode`. Works on bytes, so odd input never panics.
pub fn pct_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{pct_decode, pct_encode};

    #[test]
    fn decodes_percent_encoded_chinese() {
        assert_eq!(pct_decode("%E5%B0%8F%E7%B1%B3"), "小米");
    }

    #[test]
    fn decodes_percent_encoded_ascii() {
        assert_eq!(pct_decode("hello%20world%2F%41"), "hello world/A");
        assert_eq!(pct_decode("%2b%2B"), "++");
    }

    #[test]
    fn keeps_literal_percent_before_multibyte_chars() {
        // Regression for 0.2.0: slicing inside a multi-byte character panicked here.
        assert_eq!(pct_decode("50%舒淇"), "50%舒淇");
    }

    #[test]
    fn keeps_percent_at_end_of_input() {
        assert_eq!(pct_decode("abc%"), "abc%");
    }

    #[test]
    fn keeps_percent_with_one_hex_digit() {
        assert_eq!(pct_decode("abc%4"), "abc%4");
    }

    #[test]
    fn keeps_percent_with_invalid_hex() {
        assert_eq!(pct_decode("%zz"), "%zz");
        assert_eq!(pct_decode("100%G0"), "100%G0");
    }

    #[test]
    fn decodes_mixed_valid_and_invalid_sequences() {
        assert_eq!(pct_decode("%zz%41"), "%zzA");
    }

    #[test]
    fn encode_leaves_unreserved_and_slash_alone() {
        assert_eq!(pct_encode("abc-XYZ_0.9~/"), "abc-XYZ_0.9~/");
    }

    #[test]
    fn encode_escapes_space_and_percent() {
        assert_eq!(pct_encode("a b%"), "a%20b%25");
    }

    #[test]
    fn round_trip_chinese() {
        let s = "中文 视频/第1集";
        assert_eq!(pct_decode(&pct_encode(s)), s);
    }

    #[test]
    fn round_trip_emoji() {
        let s = "🎬 video 🚀";
        assert_eq!(pct_decode(&pct_encode(s)), s);
    }

    #[test]
    fn round_trip_spaces_percent_slash_hash() {
        let s = "50% off # 1/2 and a b";
        assert_eq!(pct_decode(&pct_encode(s)), s);
    }

    #[test]
    fn round_trip_mixed_special_characters() {
        let s = "舒淇 50%#? 🎞 a+b=c&d";
        assert_eq!(pct_decode(&pct_encode(s)), s);
    }

    #[test]
    fn round_trip_literal_percent_hex_lookalike() {
        // Text that looks like an escape must survive encode -> decode unchanged.
        let s = "%41%zz%";
        assert_eq!(pct_decode(&pct_encode(s)), s);
    }
}

