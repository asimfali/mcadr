//! Whether a newer release is out (D96): the latest release of the repository the program is
//! built from, asked of GitHub once, in the background, through `curl` (in Windows since 10, in
//! nearly every Linux): no HTTP client of our own. No network, no `curl`, or turned off
//! (`MCADR_NO_UPDATE_CHECK`, legacy `DATUM_NO_UPDATE_CHECK`, or a file `no-update-check` beside
//! the program): nothing is said.

use std::process::Command;

/// The latest release, if newer than this program: its version and its page.
pub fn newer() -> Option<(String, String)> {
    let off_file = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("no-update-check")));
    if std::env::var_os("MCADR_NO_UPDATE_CHECK").is_some()
        || std::env::var_os("DATUM_NO_UPDATE_CHECK").is_some()
        || off_file.is_some_and(|f| f.exists())
    {
        return None;
    }
    let api = env!("CARGO_PKG_REPOSITORY").replacen("https://github.com/", "https://api.github.com/repos/", 1) + "/releases/latest";
    let mut curl = Command::new("curl");
    curl.args(["-sSfL", "--max-time", "8", "-H", "Accept: application/vnd.github+json", "-H", "User-Agent: mcadr", &api]);
    #[cfg(windows)]
    {
        // No console window flashing up from the window's own process.
        use std::os::windows::process::CommandExt;
        curl.creation_flags(0x0800_0000);
    }
    let out = curl.output().ok().filter(|o| o.status.success())?;
    let release: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let tag = release["tag_name"].as_str()?;
    let url = release["html_url"].as_str()?;
    is_newer(tag, env!("CARGO_PKG_VERSION")).then(|| (tag.trim_start_matches('v').to_string(), url.to_string()))
}

/// Whether version `tag` (`v1.2.3` or `1.2.3`) is later than `current`, part by part.
fn is_newer(tag: &str, current: &str) -> bool {
    let parts = |v: &str| -> Option<Vec<u64>> { v.trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect() };
    match (parts(tag), parts(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Opens an `http://` or `https://` URL in the user's default browser without extra crates.
pub fn open_url(url: &str) {
    if !is_http_url(url) {
        return;
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("rundll32.exe");
        c.args(["url.dll,FileProtocolHandler", url]);
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let _ = cmd.spawn();
}

fn is_http_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_part_by_part() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("v0.10.0", "0.9.3"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0", "0.2.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn open_url_allows_only_http_and_https() {
        assert!(is_http_url("https://github.com/asimfali/mcadr/releases/tag/v0.6.4"));
        assert!(is_http_url("http://example.com"));
        assert!(!is_http_url("file:///etc/passwd"));
        assert!(!is_http_url("javascript:alert(1)"));
        assert!(!is_http_url("https://example.com\nfoo"));
        assert!(!is_http_url(""));
    }
}
