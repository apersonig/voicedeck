//! Update checks against GitHub Releases. The repo is private, so every request carries a
//! read-only token the user pastes into settings.

use serde_json::Value;
use std::{fs, io, path::PathBuf, time::Duration};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// API address of the file; downloading it needs the token and an octet-stream Accept header.
    pub api_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub notes: String,
    pub page: String,
    /// Windows installer.
    pub exe: Option<Asset>,
    /// Android app.
    pub apk: Option<Asset>,
}

impl Release {
    pub fn version(&self) -> &str {
        self.tag.trim_start_matches(['v', 'V'])
    }
}

pub fn parse_release(v: &Value) -> Result<Release, String> {
    let tag = v["tag_name"].as_str().ok_or("the release has no tag")?.to_string();
    let assets: Vec<Asset> = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        name: x["name"].as_str()?.to_string(),
                        api_url: x["url"].as_str()?.to_string(),
                        size: x["size"].as_u64().unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let pick = |ext: &str| assets.iter().find(|a| a.name.to_lowercase().ends_with(ext)).cloned();
    Ok(Release {
        tag,
        notes: v["body"].as_str().unwrap_or("").trim().to_string(),
        page: v["html_url"].as_str().unwrap_or("").to_string(),
        exe: pick(".exe"),
        apk: pick(".apk"),
    })
}

fn numbers(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// Is `latest` a higher version than `current`? Pre-release suffixes are ignored.
pub fn newer(latest: &str, current: &str) -> bool {
    let (a, b) = (numbers(latest), numbers(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

fn explain(status: u16) -> String {
    match status {
        401 => "GitHub rejected the token. Check it in Settings.".into(),
        403 => "GitHub refused the request (token lacks access, or rate limit).".into(),
        404 => "No release found, or the token can't see the repo. It needs read access to Contents.".into(),
        s => format!("GitHub answered with HTTP {s}"),
    }
}

fn base(url: &str, token: &str, accept: &str, timeout: Duration) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut req = agent(timeout)
        .get(url)
        .header("Accept", accept)
        .header("User-Agent", "voicedeck-updater")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if !token.trim().is_empty() {
        req = req.header("Authorization", &format!("Bearer {}", token.trim()));
    }
    let resp = req.call().map_err(|e| format!("Could not reach GitHub: {e}"))?;
    if resp.status().is_success() {
        Ok(resp)
    } else {
        Err(explain(resp.status().as_u16()))
    }
}

/// The newest published release of `repo` ("owner/name").
pub fn latest(repo: &str, token: &str) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", repo.trim());
    let mut resp = base(&url, token, "application/vnd.github+json", Duration::from_secs(20))?;
    let v: Value = resp.body_mut().read_json().map_err(|e| format!("Unreadable answer from GitHub: {e}"))?;
    parse_release(&v)
}

/// The plain file name of a release asset, or None if it is empty or not a real name.
/// Release asset names come from the network, so callers must never join the raw name to a path:
/// a name such as `..\\..\\evil.exe` would otherwise write outside the chosen folder.
pub fn safe_name(name: &str) -> Option<String> {
    // Both separators count on every OS, so a Windows-style path is safe on macOS and Linux too.
    let n = name.rsplit(['/', '\\']).next()?.trim();
    (!n.is_empty() && n != "." && n != "..").then(|| n.to_string())
}

/// Downloads a release file into the temp folder and returns where it went.
pub fn download(asset: &Asset, token: &str) -> Result<PathBuf, String> {
    let name = safe_name(&asset.name).ok_or("the release file has no usable name")?;
    let dir = std::env::temp_dir().join("voicedeck-update");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&name);
    let mut resp = base(&asset.api_url, token, "application/octet-stream", Duration::from_secs(600))?;
    let mut reader = resp.body_mut().with_config().limit(400_000_000).reader();
    let mut file = fs::File::create(&dest).map_err(|e| e.to_string())?;
    let copied = io::copy(&mut reader, &mut file).map_err(|e| format!("Download failed: {e}"))?;
    if asset.size > 0 && copied != asset.size {
        let _ = fs::remove_file(&dest);
        return Err(format!(
            "The download stopped early ({copied} of {} bytes). Try again.",
            asset.size
        ));
    }
    let want = if asset.name.to_lowercase().ends_with(".exe") { b"MZ".as_slice() } else { b"PK".as_slice() };
    let mut head = [0u8; 2];
    io::Read::read_exact(&mut fs::File::open(&dest).map_err(|e| e.to_string())?, &mut head)
        .map_err(|e| e.to_string())?;
    if head != want {
        let _ = fs::remove_file(&dest);
        return Err("The downloaded file is not what was expected".into());
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("0.10.0", "0.9.0"));
        assert!(newer("1.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("v0.1.0", "0.1.1"));
        assert!(!newer("0.2.0-beta", "0.2.0"));
    }

    #[test]
    fn release_json_is_understood() {
        let v = json!({
            "tag_name": "v0.2.0",
            "body": "Fixes things\n",
            "html_url": "https://github.com/o/r/releases/tag/v0.2.0",
            "assets": [
                {"name": "VoiceDeck_0.2.0_x64-setup.exe", "url": "https://api.github.com/a/1", "size": 5},
                {"name": "voicedeck.apk", "url": "https://api.github.com/a/2", "size": 7},
                {"name": "notes.txt", "url": "https://api.github.com/a/3"}
            ]
        });
        let r = parse_release(&v).unwrap();
        assert_eq!(r.version(), "0.2.0");
        assert_eq!(r.notes, "Fixes things");
        assert_eq!(r.exe.unwrap().api_url, "https://api.github.com/a/1");
        assert_eq!(r.apk.unwrap().size, 7);
        assert!(parse_release(&json!({})).is_err());
    }

    #[test]
    fn missing_assets_are_fine() {
        let r = parse_release(&json!({"tag_name": "v1.0.0"})).unwrap();
        assert!(r.exe.is_none() && r.apk.is_none());
    }

    #[test]
    fn release_names_cannot_escape_the_download_folder() {
        assert_eq!(safe_name("VoiceDeck_0.2.0_x64-setup.exe").as_deref(), Some("VoiceDeck_0.2.0_x64-setup.exe"));
        assert_eq!(safe_name("..\\..\\evil.exe").as_deref(), Some("evil.exe"));
        assert_eq!(safe_name("/tmp/voicedeck.apk").as_deref(), Some("voicedeck.apk"));
        assert_eq!(safe_name(".."), None);
        assert_eq!(safe_name(""), None);
    }
}
