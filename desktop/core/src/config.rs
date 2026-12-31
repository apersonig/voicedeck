use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::PathBuf};

/// A phrase you define: say the prompt, get the response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CustomCommand {
    /// What you say after the wake word.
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
    /// AI provider for the screen agent and "describe screen": "ollama" or "openrouter".
    #[serde(default = "default_ai_provider")]
    pub ai_provider: String,
    /// OpenRouter model ID. It must accept images. The default is a free vision model.
    #[serde(default = "default_openrouter_model")]
    pub openrouter_model: String,
    /// OpenRouter API key. Stored in config.json on this PC only.
    #[serde(default)]
    pub openrouter_api_key: String,
    /// OpenRouter API base address.
    #[serde(default = "default_openrouter_url")]
    pub openrouter_url: String,
    /// Played through the PC speakers when the model has finished loading.
    #[serde(default = "default_ready_sound")]
    pub ready_sound: String,
    /// Smart Life / Tuya lights. A local key needs no cloud project; the cloud keys are optional.
    #[serde(default)]
    pub lights: crate::lights::LightsConfig,
    /// Time routines: `"08:00 mon-fri"` -> a command or a `do:` chain. The key `connect` runs
    /// when a phone connects.
    #[serde(default)]
    pub routines: BTreeMap<String, String>,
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
    /// Context size for the model. Keep it the same for loading and for the agent.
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

fn default_ai_provider() -> String {
    "ollama".into()
}

fn default_openrouter_model() -> String {
    "nvidia/nemotron-3.5-super-vl:free".into()
}

fn default_openrouter_url() -> String {
    "https://openrouter.ai/api/v1".into()
}

fn default_ready_sound() -> String {
    dirs::document_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("model.mp3")
        .display()
        .to_string()
}

fn new_token() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(32)
        .map(char::from)
        .collect()
}

impl Config {
    pub fn generate() -> Self {
        Config {
            port: 8765,
            bind: "0.0.0.0".into(),
            token: new_token(),
            apps: default_apps(),
            model: default_model(),
            ollama_url: default_ollama_url(),
            ai_provider: default_ai_provider(),
            openrouter_model: default_openrouter_model(),
            openrouter_api_key: String::new(),
            openrouter_url: default_openrouter_url(),
            ready_sound: default_ready_sound(),
            lights: Default::default(),
            routines: BTreeMap::new(),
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
        let mut new: Config =
            serde_json::from_value(json).map_err(|e| format!("Invalid settings: {e}"))?;
        if new.token.trim().is_empty() {
            new.token = if old.token.trim().is_empty() {
                new_token()
            } else {
                old.token.clone()
            };
        }
        if new.token.len() > crate::pairing::MAX_TOKEN {
            return Err(format!(
                "Token must be {} characters or fewer.",
                crate::pairing::MAX_TOKEN
            ));
        }
        if new.port < 1024 {
            return Err("Port must be 1024 or higher.".into());
        }
        if new.bind.trim().is_empty() {
            return Err(
                "Listen address must not be empty. Use 0.0.0.0 to accept any network.".into(),
            );
        }
        if new.agent_max_steps == 0 || new.agent_max_steps > 100 {
            return Err("Agent step limit must be between 1 and 100.".into());
        }
        if new.num_ctx < 2048 {
            return Err("Context size must be at least 2048.".into());
        }
        new.ai_provider = new.ai_provider.trim().to_lowercase();
        if !matches!(new.ai_provider.as_str(), "ollama" | "openrouter") {
            return Err("AI provider must be ollama or openrouter.".into());
        }
        new.openrouter_api_key = new.openrouter_api_key.trim().to_string();
        new.openrouter_model = new.openrouter_model.trim().to_string();
        if new.openrouter_model.is_empty() {
            return Err(
                "Add an OpenRouter model name, for example nvidia/nemotron-3.5-super-vl:free."
                    .into(),
            );
        }
        new.openrouter_url = new.openrouter_url.trim().trim_end_matches('/').to_string();
        if new.openrouter_url.is_empty() {
            return Err("OpenRouter address must not be empty.".into());
        }
        if !new.openrouter_url.starts_with("http://") && !new.openrouter_url.starts_with("https://")
        {
            return Err("OpenRouter address must start with http:// or https://.".into());
        }
        new.custom
            .retain(|c| !c.prompt.trim().is_empty() && !c.response.trim().is_empty());
        new.routines
            .retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
        for (key, action) in &new.routines {
            let schedule = crate::routines::Schedule::parse(key)
                .map_err(|e| format!("Routine \"{key}\": {e}"))?;
            if schedule.is_none()
                && !key.trim().eq_ignore_ascii_case("connect")
                && !key.trim().eq_ignore_ascii_case("unlock")
            {
                return Err(format!(
                    "Routine \"{key}\" is not a time, connect or unlock."
                ));
            }
            if action.trim().is_empty() {
                return Err(format!("Routine \"{key}\" has no command."));
            }
        }
        let mut seen = Vec::new();
        for c in &new.custom {
            let p = crate::commands::normalize(&c.prompt);
            if p.is_empty() {
                return Err(format!("\"{}\" has no words in it.", c.prompt));
            }
            if crate::commands::is_builtin(&p)
                || crate::commands::is_generated(&p, &new)
                || p == "agent"
                || p == "kill"
            {
                return Err(format!(
                    "\"{}\" is already a built-in command. Pick another phrase.",
                    c.prompt
                ));
            }
            if crate::commands::is_phone_local(&p) {
                return Err(format!(
                    "\"{}\" is handled by the phone, so the PC would never hear it. Pick another phrase.",
                    c.prompt
                ));
            }
            if p.starts_with("kill ") || p.starts_with("agent ") || p.starts_with("open ") {
                return Err(format!(
                    "\"{}\" starts with a word that is reserved (kill, agent, open).",
                    c.prompt
                ));
            }
            if seen.contains(&p) {
                return Err(format!("\"{}\" is listed twice.", c.prompt));
            }
            seen.push(p);
        }
        new.apps
            .retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
        new.lights
            .names
            .retain(|k, v| !crate::commands::normalize(k).is_empty() && !v.trim().is_empty());
        new.lights
            .local_keys
            .retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
        new.lights
            .local_ips
            .retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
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
            Ok(s) => match serde_json::from_str::<Config>(&s) {
                Ok(mut cfg) => {
                    // A hand-edited config may have no token. Without one the server would accept
                    // an empty token from any client, so make a new one and save it.
                    if cfg.token.trim().is_empty() {
                        cfg.token = new_token();
                        cfg.save_to(path)?;
                    }
                    Ok(cfg)
                }
                Err(e) => {
                    // Keep a copy for the user, then start with fresh settings. The tray app has no
                    // console to show a parse error in, and refusing to start helps nobody.
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let backup = path.with_extension(format!("json.bad-{stamp}"));
                    let _ = fs::copy(path, &backup);
                    eprintln!(
                        "config file is invalid ({e}); copied it to {} and created a new one",
                        backup.display()
                    );
                    let cfg = Self::generate();
                    cfg.save_to(path)?;
                    Ok(cfg)
                }
            },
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
        // Write a complete temporary file first, so a crash cannot leave a half-written config
        // that the app would refuse to load. Windows cannot rename over an existing file.
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        if let Err(e) = fs::rename(&tmp, path) {
            if path.exists() {
                fs::remove_file(path)?;
                fs::rename(&tmp, path)?;
            } else {
                return Err(e);
            }
        }
        Ok(())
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
        assert_eq!(
            (cfg.num_ctx, cfg.agent_max_steps, cfg.agent_confirm_start),
            (8192, 15, true)
        );
        assert_eq!(cfg.ai_provider, "ollama");
        assert_eq!(cfg.openrouter_model, "nvidia/nemotron-3.5-super-vl:free");
        assert_eq!(cfg.openrouter_url, "https://openrouter.ai/api/v1");
        assert!(cfg.openrouter_api_key.is_empty());
    }

    #[test]
    fn provider_settings_are_trimmed_and_checked() {
        let old = Config::generate();
        let mut json = serde_json::to_value(&old).unwrap();
        json["ai_provider"] = " OpenRouter ".into();
        json["openrouter_api_key"] = "  sk-or-test  \n".into();
        json["openrouter_model"] = "  nvidia/nemotron-3.5-super-vl:free ".into();
        json["openrouter_url"] = " https://openrouter.ai/api/v1/ ".into();
        let new = Config::from_settings(json, &old).unwrap();
        assert_eq!(new.ai_provider, "openrouter");
        assert_eq!(new.openrouter_api_key, "sk-or-test");
        assert_eq!(new.openrouter_model, "nvidia/nemotron-3.5-super-vl:free");
        assert_eq!(new.openrouter_url, "https://openrouter.ai/api/v1");

        // The key can be added later; saving the provider choice first is allowed.
        let mut no_key = serde_json::to_value(&old).unwrap();
        no_key["ai_provider"] = "openrouter".into();
        no_key["openrouter_api_key"] = "".into();
        assert!(Config::from_settings(no_key, &old).is_ok());

        let mut bad_provider = serde_json::to_value(&old).unwrap();
        bad_provider["ai_provider"] = "cloud".into();
        assert!(Config::from_settings(bad_provider, &old).is_err());

        let mut blank_model = serde_json::to_value(&old).unwrap();
        blank_model["openrouter_model"] = "  ".into();
        assert!(Config::from_settings(blank_model, &old).is_err());

        let mut bad_url = serde_json::to_value(&old).unwrap();
        bad_url["openrouter_url"] = "ftp://example.com".into();
        assert!(Config::from_settings(bad_url, &old).is_err());
    }

    #[test]
    fn settings_round_trip_keeps_the_token_and_rejects_bad_values() {
        let old = Config::generate();
        let mut json = serde_json::to_value(&old).unwrap();
        json["token"] = "".into();
        json["agent_max_steps"] = 20.into();
        let new = Config::from_settings(json.clone(), &old).unwrap();
        assert_eq!(
            (new.token.as_str(), new.agent_max_steps),
            (old.token.as_str(), 20)
        );

        let mut long_token = serde_json::to_value(&old).unwrap();
        long_token["token"] = "x".repeat(crate::pairing::MAX_TOKEN + 1).into();
        assert!(
            Config::from_settings(long_token, &old).is_err(),
            "a token that cannot fit the sound is refused"
        );

        json["port"] = 80.into();
        assert!(Config::from_settings(json, &old).is_err());
        assert!(Config::from_settings(serde_json::json!({"port": "x"}), &old).is_err());
        let mut blank = serde_json::to_value(&old).unwrap();
        blank["bind"] = "  ".into();
        assert!(
            Config::from_settings(blank, &old).is_err(),
            "blank listen address"
        );

        // Saving settings for a file that somehow has no token must create one.
        let mut tokenless = Config::generate();
        tokenless.token.clear();
        let mut empty = serde_json::to_value(&tokenless).unwrap();
        empty["token"] = "".into();
        assert_eq!(
            Config::from_settings(empty, &tokenless)
                .unwrap()
                .token
                .len(),
            32
        );
    }

    #[test]
    fn routines_are_validated() {
        let old = Config::generate();
        let with = |key: &str, action: &str| {
            let mut json = serde_json::to_value(&old).unwrap();
            json["routines"] = serde_json::json!({ key: action });
            Config::from_settings(json, &old)
        };
        assert!(with("08:00 weekdays", "do: lights warm").is_ok());
        assert!(with("connect", "say: Phone connected").is_ok());
        assert!(with("unlock", "do: say: Welcome back").is_ok());
        assert!(with("25:00", "pause").is_err());
        assert!(with("08:00 someday", "pause").is_err());
        assert_eq!(
            with("08:00", "").unwrap().routines.len(),
            0,
            "blank rows are dropped"
        );
        assert!(with("sometime", "pause").is_err());
    }

    #[test]
    fn custom_prompts_are_validated() {
        let old = Config::generate();
        let with = |p: &str, r: &str| {
            let mut json = serde_json::to_value(&old).unwrap();
            json["custom"] = serde_json::json!([{"prompt": p, "response": r}]);
            Config::from_settings(json, &old)
        };
        assert_eq!(
            with("good morning", "Good morning").unwrap().custom.len(),
            1
        );
        assert!(with("pause", "x").is_err(), "built-in");
        assert!(with("Kill Bob", "x").is_err(), "reserved start");
        assert!(with("wake computer", "x").is_err(), "handled by the phone");
        assert!(with("ai mode on", "x").is_err(), "handled by the phone");
        assert_eq!(
            with("  ", "x").unwrap().custom.len(),
            0,
            "blank rows are dropped"
        );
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

    #[test]
    fn an_empty_token_is_replaced_on_load() {
        let dir = std::env::temp_dir().join(format!("voicedeck-blank-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = Config::generate();
        cfg.token.clear();
        cfg.save_to(&path).unwrap();
        let loaded = Config::load_or_create_at(&path).unwrap();
        assert_eq!(loaded.token.len(), 32);
        assert_eq!(
            Config::load_or_create_at(&path).unwrap().token,
            loaded.token
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_config_is_backed_up_and_replaced() {
        let dir = std::env::temp_dir().join(format!("voicedeck-broken-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, "{ not json").unwrap();
        let cfg = Config::load_or_create_at(&path).unwrap();
        assert_eq!(cfg.token.len(), 32);
        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("config.json.bad-")
            })
            .collect();
        assert_eq!(backups.len(), 1, "the broken file is kept for the user");
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), "{ not json");
        assert_eq!(Config::load_or_create_at(&path).unwrap().token, cfg.token);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_twice_replaces_the_file_cleanly() {
        let dir = std::env::temp_dir().join(format!("voicedeck-save-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut a = Config::generate();
        a.save_to(&path).unwrap();
        a.port = 9000;
        a.save_to(&path).unwrap();
        let b = Config::load_or_create_at(&path).unwrap();
        assert_eq!((b.port, b.token), (9000, a.token.clone()));
        assert!(
            !path.with_extension("json.tmp").exists(),
            "temporary file is cleaned up"
        );
        let _ = fs::remove_dir_all(dir);
    }
}
