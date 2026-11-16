//! Diagnostic log for gateway traffic, written to the app log directory
//! (macOS: ~/Library/Logs/com.zhongpingxue.vioros/vioros.log).
//!
//! Records what is needed to tell network problems apart: app version and architecture, the
//! gateway host and its resolved addresses, proxy variables, and for every request the status or
//! the full error chain, the bytes sent before a failure and the elapsed time.
//! Never writes the token or file contents.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static WRITE: Mutex<()> = Mutex::new(());

/// Rotate once the log passes this size; one old file (vioros.log.1) is kept.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Sets the log file location and writes the startup line. Called once from setup.
pub fn init(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = LOG_PATH.set(dir.join("vioros.log"));
    log(&format!(
        "start: vioros {} arch={} os={} {} proxy_env=[{}]",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS,
        os_version(),
        proxy_env(),
    ));
}

/// Full path of the log file, for error messages.
pub fn path() -> Option<String> {
    LOG_PATH.get().map(|p| p.to_string_lossy().into_owned())
}

/// Appends one timestamped line. Failures to write are ignored: logging must never break uploads.
pub fn log(line: &str) {
    let Some(path) = LOG_PATH.get() else { return };
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    if std::fs::metadata(path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {}", timestamp(), line);
    }
}

/// The whole error chain of a reqwest error plus its kind flags, e.g.
/// "kind=[request,body] error sending request ... (connection reset by peer (os error 54))".
pub fn describe(e: &reqwest::Error) -> String {
    let mut kinds = Vec::new();
    if e.is_connect() {
        kinds.push("connect");
    }
    if e.is_timeout() {
        kinds.push("timeout");
    }
    if e.is_request() {
        kinds.push("request");
    }
    if e.is_body() {
        kinds.push("body");
    }
    if e.is_status() {
        kinds.push("status");
    }
    let mut msg = format!("kind=[{}] {e}", kinds.join(","));
    let mut source = std::error::Error::source(e);
    while let Some(cause) = source {
        msg.push_str(&format!(" ({cause})"));
        source = cause.source();
    }
    msg
}

/// Addresses the gateway host resolves to (a blocked or hijacked name shows up here).
pub fn resolve(host: &str) -> String {
    use std::net::ToSocketAddrs;
    match (host, 443).to_socket_addrs() {
        Ok(addrs) => addrs.map(|a| a.ip().to_string()).collect::<Vec<_>>().join(","),
        Err(e) => format!("resolve failed: {e}"),
    }
}

/// Host part of a URL, without credentials, path or query.
pub fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    host.split(':').next().unwrap_or(host).to_string()
}

fn proxy_env() -> String {
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| format!("{k}={}", host_of(&v))))
        .collect::<Vec<_>>()
        .join(" ")
}

fn os_version() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("sw_vers").arg("-productVersion").output() {
            return String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
    }
    String::new()
}

/// UTC time as "YYYY-MM-DD HH:MM:SS.mmmZ".
fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::host_of;

    #[test]
    fn host_of_strips_scheme_credentials_port_and_path() {
        assert_eq!(host_of("https://vioros.example.com/upload/a.mp4?x=1"), "vioros.example.com");
        assert_eq!(host_of("http://user:pw@proxy.local:7890"), "proxy.local");
        assert_eq!(host_of("socks5://127.0.0.1:7891"), "127.0.0.1");
    }
}
