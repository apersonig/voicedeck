use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// TCP port the phone connects to.
    pub port: u16,
    /// Address to listen on. "0.0.0.0" is fine behind Tailscale; use your
    /// Tailscale IP to refuse anything that is not on the tailnet.
    pub bind: String,
    /// Shared secret the phone must send in its first message.
    pub token: String,
    /// Spoken name -> thing to launch. Only entries listed here can ever be
    /// launched by voice. Windows: executable/URL. macOS: application name.
    #[serde(default)]
    pub apps: BTreeMap<String, String>,
}

impl Config {
    pub fn generate() -> Self {
        let token: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(32)
            .map(char::from)
            .collect();
        Config {
            port: 8765,
            bind: "0.0.0.0".into(),
            token,
            apps: default_apps(),
        }
    }

    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("voicedeck")
            .join("config.json")
    }

    pub fn load_or_create() -> io::Result<Self> {
        Self::load_or_create_at(&Self::path())
    }

    pub fn load_or_create_at(path: &PathBuf) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let cfg = Self::generate();
                cfg.save_to(path)?;
                Ok(cfg)
            }
            Err(e) => Err(e),
        }
    }

    pub fn save_to(&self, path: &PathBuf) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(path, json)
    }
}

fn default_apps() -> BTreeMap<String, String> {
    let pairs: &[(&str, &str)] = if cfg!(target_os = "windows") {
        &[
            ("notepad", "notepad"),
            ("calculator", "calc"),
            ("browser", "msedge"),
            ("explorer", "explorer"),
        ]
    } else if cfg!(target_os = "macos") {
        &[
            ("safari", "Safari"),
            ("notes", "Notes"),
            ("calculator", "Calculator"),
            ("terminal", "Terminal"),
        ]
    } else {
        &[("terminal", "x-terminal-emulator")]
    };
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_then_reloads_same_token() {
        let dir = std::env::temp_dir().join(format!("voicedeck-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let a = Config::load_or_create_at(&path).unwrap();
        let b = Config::load_or_create_at(&path).unwrap();
        assert_eq!(a.token, b.token);
        assert_eq!(a.token.len(), 32);
        let _ = fs::remove_dir_all(dir);
    }
}
