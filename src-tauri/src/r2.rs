//! Cloudflare R2 access over the S3-compatible API.
//!
//! Credentials live in the macOS Keychain (never in files or the frontend).
//! Non-secret settings live in `r2.json` under the app config directory.

use aws_sdk_s3::{
    config::{BehaviorVersion, Credentials, Region},
    error::DisplayErrorContext,
    primitives::{ByteStream, DateTimeFormat},
    Client,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use futures::StreamExt;
use tauri::{AppHandle, Manager};

const KEYCHAIN_SERVICE: &str = "com.zhongpingxue.videos-download-tool.r2";
const KEYCHAIN_KEY_ID: &str = "access-key-id";
const KEYCHAIN_SECRET: &str = "secret-access-key";

const VIDEO_EXTENSIONS: &[&str] = &["mp4", "webm", "mkv", "mov", "m4v"];

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct R2Config {
    /// The dashboard URL the user pasted; kept so the settings form can show it.
    pub dashboard_url: String,
    pub account_id: String,
    pub bucket: String,
    /// Public base URL for playback, e.g. https://pub-xxxx.r2.dev or a custom domain.
    /// Empty if public access is not enabled.
    pub public_base_url: String,
    /// Name of the person uploading from this machine; stored on every upload.
    #[serde(default)]
    pub uploader_name: String,
}

// ---------- config ----------

fn config_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir.join("r2.json"))
}

pub fn load_config(app: &AppHandle) -> R2Config {
    config_path(app)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_config(app: &AppHandle, config: &R2Config) -> Result<(), String> {
    let json = serde_json::to_string_pretty(config).map_err(err)?;
    std::fs::write(config_path(app)?, json).map_err(err)
}

/// Extracts (account id, bucket) from a dashboard URL like
/// `https://dash.cloudflare.com/<account>/r2/default/buckets/<bucket>`.
/// Accepts either the Cloudflare dashboard URL or the S3 API endpoint shown on the bucket page:
/// `https://<account>.r2.cloudflarestorage.com/<bucket>`.
pub fn parse_dashboard_url(input: &str) -> Result<(String, String), String> {
    let trimmed = input.trim().split(['?', '#']).next().unwrap_or_default();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let (host, rest) = without_scheme.split_once('/').unwrap_or((without_scheme, ""));

    if let Some(account) = host.strip_suffix(".r2.cloudflarestorage.com") {
        let bucket = rest.split('/').find(|s| !s.is_empty()).ok_or("链接中缺少存储桶名称")?;
        return Ok((account.to_string(), bucket.to_string()));
    }

    let path = trimmed;
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    let r2_idx = segments
        .iter()
        .position(|s| *s == "r2")
        .filter(|i| *i > 0)
        .ok_or("链接中找不到 r2 路径段，请粘贴 R2 存储桶的链接")?;
    let account = segments[r2_idx - 1].to_string();

    let bucket_idx = segments
        .iter()
        .position(|s| *s == "buckets")
        .ok_or("链接中找不到 buckets 路径段")?;
    let bucket = segments
        .get(bucket_idx + 1)
        .ok_or("链接中缺少存储桶名称")?
        .to_string();

    Ok((account, bucket))
}

// ---------- keychain ----------

pub fn save_credentials(key_id: &str, secret: &str) -> Result<(), String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_KEY_ID)
        .and_then(|e| e.set_password(key_id))
        .map_err(err)?;
    keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_SECRET)
        .and_then(|e| e.set_password(secret))
        .map_err(err)
}

pub fn has_credentials() -> bool {
    get_secret(KEYCHAIN_KEY_ID).is_ok() && get_secret(KEYCHAIN_SECRET).is_ok()
}

fn get_secret(account: &str) -> Result<String, String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, account)
        .and_then(|e| e.get_password())
        .map_err(|_| "未找到 R2 凭证，请先在连接设置中保存 Access Key".to_string())
}

// ---------- client ----------

fn client(config: &R2Config) -> Result<Client, String> {
    if config.account_id.is_empty() || config.bucket.is_empty() {
        return Err("请先在连接设置中填写 R2 存储桶链接".into());
    }
    let creds = Credentials::new(
        get_secret(KEYCHAIN_KEY_ID)?,
        get_secret(KEYCHAIN_SECRET)?,
        None,
        None,
        "keychain",
    );
    let conf = aws_sdk_s3::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("auto"))
        .endpoint_url(format!("https://{}.r2.cloudflarestorage.com", config.account_id))
        .credentials_provider(creds)
        .build();
    Ok(Client::from_conf(conf))
}

// ---------- listing ----------

#[derive(Serialize)]
pub struct VideoEntry {
    pub key: String,
    pub name: String,
    pub size: u64,
    /// RFC 3339 timestamp of the last upload.
    pub uploaded_at: Option<String>,
    pub original_title: Option<String>,
    pub uploaded_by: Option<String>,
    pub duration: Option<f64>,
    pub public_url: Option<String>,
}

#[derive(Serialize)]
pub struct Listing {
    /// Immediate sub-folder prefixes, e.g. "courses/", "courses/unit1/".
    pub folders: Vec<String>,
    pub videos: Vec<VideoEntry>,
}

fn is_video_key(key: &str) -> bool {
    key.rsplit('.')
        .next()
        .map(|ext| VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn public_url(config: &R2Config, key: &str) -> Option<String> {
    let base = config.public_base_url.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}/{}", pct_encode(key)))
}

/// Sub-folder prefixes only (no per-object lookups), used by the folder tree.
pub async fn list_folders(config: &R2Config, prefix: &str) -> Result<Vec<String>, String> {
    let client = client(config)?;
    let mut folders = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let mut req = client
            .list_objects_v2()
            .bucket(&config.bucket)
            .prefix(prefix)
            .delimiter("/");
        if let Some(t) = &token {
            req = req.continuation_token(t);
        }
        let resp = req.send().await.map_err(err)?;
        folders.extend(
            resp.common_prefixes()
                .iter()
                .filter_map(|cp| cp.prefix().map(|s| s.to_string())),
        );
        match (resp.is_truncated(), resp.next_continuation_token()) {
            (Some(true), Some(t)) => token = Some(t.to_string()),
            _ => break,
        }
    }
    Ok(folders)
}

pub async fn list_folder(config: &R2Config, prefix: &str) -> Result<Listing, String> {
    let client = client(config)?;
    let mut folders = Vec::new();
    let mut keys: Vec<(String, u64, Option<String>)> = Vec::new();
    let mut token: Option<String> = None;

    loop {
        let mut req = client
            .list_objects_v2()
            .bucket(&config.bucket)
            .prefix(prefix)
            .delimiter("/");
        if let Some(t) = &token {
            req = req.continuation_token(t);
        }
        let resp = req.send().await.map_err(err)?;

        for cp in resp.common_prefixes() {
            if let Some(p) = cp.prefix() {
                folders.push(p.to_string());
            }
        }
        for obj in resp.contents() {
            let Some(key) = obj.key() else { continue };
            if !is_video_key(key) {
                continue;
            }
            let size = obj.size().unwrap_or(0).max(0) as u64;
            let uploaded = obj.last_modified().and_then(|d| d.fmt(DateTimeFormat::DateTime).ok());
            keys.push((key.to_string(), size, uploaded));
        }

        if resp.is_truncated() == Some(true) {
            token = resp.next_continuation_token().map(|s| s.to_string());
            if token.is_none() {
                break;
            }
        } else {
            break;
        }
    }

    // Metadata (original title, uploader, duration) is stored on each object at upload time
    // and needs one HEAD request per object. Run them concurrently to keep folders fast.
    let videos: Vec<VideoEntry> = futures::stream::iter(keys.into_iter().map(|(key, size, uploaded_at)| {
        let client = client.clone();
        let bucket = config.bucket.clone();
        let config = config.clone();
        async move {
            let meta = client
                .head_object()
                .bucket(&bucket)
                .key(&key)
                .send()
                .await
                .ok()
                .and_then(|h| h.metadata().cloned())
                .unwrap_or_default();

            let original_title = meta.get("original-title").map(|v| pct_decode(v));
            let uploaded_by = meta.get("uploaded-by").map(|v| pct_decode(v));
            let duration = meta.get("duration").and_then(|v| v.parse::<f64>().ok());
            let name = key.rsplit('/').next().unwrap_or(&key).to_string();
            VideoEntry {
                public_url: public_url(&config, &key),
                key,
                name,
                size,
                uploaded_at,
                original_title,
                uploaded_by,
                duration,
            }
        }
    }))
    .buffered(16)
    .collect()
    .await;

    Ok(Listing { folders, videos })
}

// ---------- playback cache ----------

/// Size of an object in bytes, from a HEAD request.
pub async fn object_size(config: &R2Config, key: &str) -> Result<u64, String> {
    let client = client(config)?;
    let head = client
        .head_object()
        .bucket(&config.bucket)
        .key(key)
        .send()
        .await
        .map_err(|e| DisplayErrorContext(&e).to_string())?;
    Ok(head.content_length().unwrap_or(0).max(0) as u64)
}

/// Downloads a whole object to `dest` (written to a .part file first, then renamed).
pub async fn download_object(config: &R2Config, key: &str, dest: &Path) -> Result<(), String> {
    let client = client(config)?;
    let resp = client
        .get_object()
        .bucket(&config.bucket)
        .key(key)
        .send()
        .await
        .map_err(|e| DisplayErrorContext(&e).to_string())?;
    let bytes = resp.body.collect().await.map_err(err)?.into_bytes();
    let part = dest.with_extension("part");
    std::fs::write(&part, &bytes).map_err(err)?;
    std::fs::rename(&part, dest).map_err(err)
}

/// Deletes one object from the bucket. Needs a token with object write permission.
pub async fn delete_object(config: &R2Config, key: &str) -> Result<(), String> {
    let client = client(config)?;
    client
        .delete_object()
        .bucket(&config.bucket)
        .key(key)
        .send()
        .await
        .map(|_| ())
        .map_err(|e| {
            let msg = DisplayErrorContext(&e).to_string();
            if msg.contains("AccessDenied") || msg.contains("403") {
                "没有删除权限。请检查 R2 API Token 是否包含对象读写（Object Read & Write）权限。".to_string()
            } else {
                msg
            }
        })
}

// ---------- upload ----------

pub struct UploadMeta {
    pub original_title: String,
    pub uploaded_by: String,
    pub duration: Option<f64>,
    pub source_url: String,
}

pub async fn object_exists(config: &R2Config, key: &str) -> Result<bool, String> {
    let client = client(config)?;
    match client.head_object().bucket(&config.bucket).key(key).send().await {
        Ok(_) => Ok(true),
        Err(e) => {
            let msg = DisplayErrorContext(&e).to_string();
            if msg.contains("NotFound") || msg.contains("404") {
                Ok(false)
            } else {
                Err(msg)
            }
        }
    }
}

pub async fn upload_video(config: &R2Config, local: &Path, key: &str, meta: &UploadMeta) -> Result<(), String> {
    let client = client(config)?;
    let body = ByteStream::from_path(local).await.map_err(err)?;
    let mut req = client
        .put_object()
        .bucket(&config.bucket)
        .key(key)
        .body(body)
        .content_type(content_type_for(local))
        .metadata("original-title", pct_encode(&meta.original_title))
        .metadata("uploaded-by", pct_encode(&meta.uploaded_by))
        .metadata("source-url", pct_encode(&meta.source_url));
    if let Some(d) = meta.duration {
        req = req.metadata("duration", format!("{d:.3}"));
    }
    req.send().await.map_err(err)?;
    Ok(())
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

/// Folder prefix normalized to "" (root) or "a/b/".
pub fn normalize_folder(folder: &str) -> String {
    let trimmed = folder.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// Builds an English file-name stem from a title. Non-ASCII letters are dropped,
/// so titles in other languages fall back to `fallback` (the video id).
pub fn english_slug(title: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    let out: String = out.chars().take(80).collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

// ---------- helpers ----------

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Percent-encodes everything except unreserved characters and '/'.
pub fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn pct_decode(s: &str) -> String {
    // Works on bytes, never on str slices: slicing inside a multi-byte character panics.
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
