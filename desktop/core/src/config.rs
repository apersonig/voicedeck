use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

/// A phrase you define: say the prompt, get the response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CustomCommand {
    /// What you say after the wake phrase.
    pub prompt: String,
    /// What happens. Plain text is spoken. A path to an audio file plays it.
    /// "do: lights off, volume thirty" runs those commands. "agent: open spotify" runs a screen-agent task.
    pub response: String,
}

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
    /// Ollama model tag to load on "load model" (run `ollama pull <tag>` once first).
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_ollama_url")]
    pub ollama_url: String,
    /// Played through the PC speakers when the model has finished loading.
    #[serde(default = "default_ready_sound")]
    pub ready_sound: String,
    /// Context size for the model. Keep it the same for loading and for the agent.
    /// Smart Life / Tuya lights. Fill in after creating a Tuya cloud project (see README).
    #[serde(default)]
    pub lights: crate::lights::LightsConfig,
    /// Optional program that speaks for "kill <name>". It receives the text in the VOICEDECK_TTS
    /// environment variable and on standard input, and must finish when the speech has played.
    /// Empty = the built-in system voice.
    #[serde(default)]
    pub tts_command: String,
    /// Piper text-to-speech for "kill <name>" (used before tts_command and the system voice).
    /// piper_model is the voice's .onnx file; piper_exe is only needed if `piper` isn't on the PATH.
    #[serde(default)]
    pub piper_exe: String,
    #[serde(default)]
    pub piper_model: String,
    /// Your own prompt and response pairs.
    #[serde(default)]
    pub custom: Vec<CustomCommand>,
    /// Speak answers aloud on the PC (time, date, screen descriptions) with the Piper or system voice.
    #[serde(default = "default_true")]
    pub speak_replies: bool,
    /// Look for new versions on GitHub at startup and every few hours.
    #[serde(default = "default_true")]
    pub check_updates: bool,
    /// GitHub repo that publishes releases, "owner/name".
    #[serde(default = "default_repo")]
    pub update_repo: String,
    /// Read-only GitHub token (fine-grained, Contents: read on that repo). The repo is private.
    #[serde(default)]
    pub update_token: String,
    #[serde(default = "default_num_ctx")]
    pub num_ctx: u32,
    #[serde(default = "default_agent_max_steps")]
    pub agent_max_steps: usize,
    /// Ask for approval before an agent task starts (speech can be misheard).
    #[serde(default = "default_true")]
    pub agent_confirm_start: bool,
    /// The agent says something snippy out loud when you grab the mouse and stop it.
    #[serde(default = "default_true")]
    pub agent_sass: bool,
    /// Save each step's screenshot (with a red cross where it clicked) so you can check its aim.
    #[serde(default = "default_true")]
    pub agent_debug: bool,
}

fn default_num_ctx() -> u32 {
    8192
}

fn default_agent_max_steps() -> usize {
    15
}

fn default_repo() -> String {
    "apersonig/voicedeck".into()
}

fn default_true() -> bool {
    true
}

fn default_model() -> String {
    "qwen2.5vl:7b".into()
}

fn default_ollama_url() -> String {
    "http://127.0.0.1:11434".into()
}

fn default_ready_sound() -> String {
    dirs::document_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("model.mp3")
        .display()
        .to_string()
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
            model: default_model(),
            ollama_url: default_ollama_url(),
            ready_sound: default_ready_sound(),
            lights: Default::default(),
            custom: vec![],
            speak_replies: true,
            check_updates: true,
            update_repo: default_repo(),
            update_token: String::new(),
            tts_command: String::new(),
            piper_exe: String::new(),
            piper_model: String::new(),
            num_ctx: default_num_ctx(),
            agent_max_steps: default_agent_max_steps(),
            agent_confirm_start: true,
            agent_debug: true,
            agent_sass: true,
        }
    }

    /// Builds a new config from what the settings screen sent, keeping the secret token if the
    /// screen did not send one, and refusing values that would break the app.
    pub fn from_settings(json: serde_json::Value, old: &Config) -> Result<Config, String> {
        let mut new: Config = serde_json::from_value(json).map_err(|e| format!("Invalid settings: {e}"))?;
        if new.token.trim().is_empty() {
            new.token = old.token.clone();
        }
        if new.port < 1024 {
            return Err("Port must be 1024 or higher.".into());
        }
        if new.agent_max_steps == 0 || new.agent_max_steps > 100 {
            return Err("Agent step limit must be between 1 and 100.".into());
        }
        if new.num_ctx < 2048 {
            return Err("Context size must be at least 2048.".into());
        }
        new.custom.retain(|c| !c.prompt.trim().is_empty() && !c.response.trim().is_empty());
        let mut seen = Vec::new();
        for c in &new.custom {
            let p = crate::commands::normalize(&c.prompt);
            if p.is_empty() {
                return Err(format!("\"{}\" has no words in it.", c.prompt));
            }
            if crate::commands::is_builtin(&p) || p == "agent" || p == "kill" {
                return Err(format!("\"{}\" is already a built-in command. Pick another phrase.", c.prompt));
            }
            if p.starts_with("kill ") || p.starts_with("agent ") || p.starts_with("open ") {
                return Err(format!("\"{}\" starts with a word that is reserved (kill, agent, open).", c.prompt));
            }
            if seen.contains(&p) {
                return Err(format!("\"{}\" is listed twice.", c.prompt));
            }
            seen.push(p);
        }
        new.apps.retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
        Ok(new)
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::path())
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
    fn old_config_without_model_fields_still_loads() {
        let old = r#"{"port":8765,"bind":"0.0.0.0","token":"abc","apps":{}}"#;
        let cfg: Config = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.model, "qwen2.5vl:7b");
        assert!(cfg.ready_sound.ends_with("model.mp3"));
        assert_eq!((cfg.num_ctx, cfg.agent_max_steps, cfg.agent_confirm_start), (8192, 15, true));
    }

    #[test]
    fn settings_round_trip_keeps_the_token_and_rejects_bad_values() {
        let old = Config::generate();
        let mut json = serde_json::to_value(&old).unwrap();
        json["token"] = "".into();
        json["agent_max_steps"] = 20.into();
        let new = Config::from_settings(json.clone(), &old).unwrap();
        assert_eq!((new.token.as_str(), new.agent_max_steps), (old.token.as_str(), 20));

        json["port"] = 80.into();
        assert!(Config::from_settings(json, &old).is_err());
        assert!(Config::from_settings(serde_json::json!({"port": "x"}), &old).is_err());
    }

    #[test]
    fn custom_prompts_are_validated() {
        let old = Config::generate();
        let with = |p: &str, r: &str| {
            let mut json = serde_json::to_value(&old).unwrap();
            json["custom"] = serde_json::json!([{"prompt": p, "response": r}]);
            Config::from_settings(json, &old)
        };
        assert_eq!(with("good morning", "Good morning").unwrap().custom.len(), 1);
        assert!(with("pause", "x").is_err(), "built-in");
        assert!(with("Kill Bob", "x").is_err(), "reserved start");
        assert_eq!(with("  ", "x").unwrap().custom.len(), 0, "blank rows are dropped");
        assert_eq!(with("hello", "").unwrap().custom.len(), 0);
    }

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
