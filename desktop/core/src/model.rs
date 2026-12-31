//! Vision model access: local loading through Ollama, or hosted chat calls through OpenRouter.

use crate::config::Config;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// Which service answers the screen-agent and "describe screen" calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Ollama,
    OpenRouter,
}

impl Provider {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "ollama" => Some(Provider::Ollama),
            "openrouter" => Some(Provider::OpenRouter),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelSettings {
    pub provider: Provider,
    pub name: String,
    pub url: String,
    /// OpenRouter API key. Unused for Ollama.
    pub api_key: String,
    pub sound: PathBuf,
    /// Context size. Used by both "load model" and the agent so Ollama never reloads the model.
    pub num_ctx: u32,
}

impl ModelSettings {
    pub fn from_config(cfg: &Config) -> Self {
        let provider = Provider::parse(&cfg.ai_provider).unwrap_or(Provider::Ollama);
        let (name, url) = match provider {
            Provider::Ollama => (cfg.model.clone(), cfg.ollama_url.clone()),
            Provider::OpenRouter => (cfg.openrouter_model.clone(), cfg.openrouter_url.clone()),
        };
        ModelSettings {
            provider,
            name,
            url,
            api_key: cfg.openrouter_api_key.clone(),
            sound: PathBuf::from(&cfg.ready_sound),
            num_ctx: cfg.num_ctx,
        }
    }
}

fn bearer_key(s: &ModelSettings) -> Result<&str, String> {
    let key = s.api_key.trim();
    if key.is_empty() {
        Err("Add your OpenRouter API key in Settings, AI model, then restart VoiceDeck.".into())
    } else {
        Ok(key)
    }
}

/// Does the configured model have everything it needs? For Ollama, it must be loaded first.
pub fn check_ready(s: &ModelSettings) -> Result<(), String> {
    match s.provider {
        Provider::OpenRouter => {
            bearer_key(s)?;
            if s.name.trim().is_empty() {
                return Err("Add an OpenRouter model name in Settings, AI model.".into());
            }
            Ok(())
        }
        Provider::Ollama => {
            if is_loaded(s)? {
                Ok(())
            } else {
                Err("The model isn't loaded. Say \"load model\" first.".into())
            }
        }
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn map_err(s: &ModelSettings, e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(404) => {
            format!(
                "Model '{0}' is not downloaded. Run: ollama pull {0}",
                s.name
            )
        }
        ureq::Error::StatusCode(code) => format!("Ollama answered with HTTP {code}"),
        e => format!("Could not reach Ollama at {}: {e}. Is it running?", s.url),
    }
}

fn endpoint(s: &ModelSettings, path: &str) -> String {
    format!("{}{path}", s.url.trim_end_matches('/'))
}

/// POSTs JSON to Ollama and returns its JSON answer.
pub(crate) fn post_json(
    s: &ModelSettings,
    path: &str,
    body: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let mut resp = agent(timeout)
        .post(&endpoint(s, path))
        .send_json(body)
        .map_err(|e| map_err(s, e))?;
    resp.body_mut()
        .read_json()
        .map_err(|e| format!("Unreadable answer from Ollama: {e}"))
}

fn openrouter_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

fn short(text: &str, max: usize) -> String {
    let t: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        format!("{t}...")
    } else {
        t
    }
}

fn openrouter_error(status: u16, v: Option<&Value>) -> String {
    let base = match status {
        401 | 403 => "OpenRouter rejected the API key. Check it in Settings, AI model.".to_string(),
        402 => "OpenRouter says the account has no credits for that model. Use a free model that ends in :free, or add credits.".to_string(),
        404 => "OpenRouter could not find that model. Check the OpenRouter model name in Settings.".to_string(),
        408 => "OpenRouter timed out the request. Try again.".to_string(),
        429 => "OpenRouter rate limit reached. Wait a moment and try again, or pick another free model.".to_string(),
        s if s >= 500 => format!("OpenRouter had a server error (HTTP {s}). Try again shortly."),
        s => format!("OpenRouter answered with HTTP {s}."),
    };
    let detail = v.and_then(|v| {
        v["error"]["message"]
            .as_str()
            .or_else(|| v["error"].as_str())
            .or_else(|| v["message"].as_str())
    });
    match detail {
        Some(d) if !d.trim().is_empty() => format!("{base} ({})", short(d.trim(), 200)),
        _ => base,
    }
}

/// POSTs an OpenAI-style chat body to OpenRouter and returns the reply text.
pub(crate) fn openrouter_chat(
    s: &ModelSettings,
    body: Value,
    timeout: Duration,
) -> Result<String, String> {
    let key = bearer_key(s)?;
    let mut resp = openrouter_agent(timeout)
        .post(&endpoint(s, "/chat/completions"))
        .header("Authorization", &format!("Bearer {key}"))
        .header("X-Title", "VoiceDeck")
        .send_json(body)
        .map_err(|e| {
            format!(
                "Could not reach OpenRouter at {}: {e}. Check the internet connection.",
                s.url
            )
        })?;
    let status = resp.status().as_u16();
    let v: Value = match resp.body_mut().read_json() {
        Ok(v) => v,
        Err(e) => {
            return if status == 200 {
                Err(format!("Unreadable answer from OpenRouter: {e}"))
            } else {
                Err(openrouter_error(status, None))
            };
        }
    };
    if !(200..300).contains(&status) {
        return Err(openrouter_error(status, Some(&v)));
    }
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let msg = err["message"]
            .as_str()
            .or_else(|| err.as_str())
            .unwrap_or("unknown error");
        return Err(format!("OpenRouter error: {}", short(msg.trim(), 200)));
    }
    let content = &v["choices"][0]["message"]["content"];
    if let Some(text) = content.as_str() {
        if !text.trim().is_empty() {
            return Ok(text.to_string());
        }
    }
    if let Some(parts) = content.as_array() {
        let text = parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("");
        if !text.trim().is_empty() {
            return Ok(text);
        }
    }
    Err("OpenRouter's reply had no text.".into())
}

fn openrouter_get(
    s: &ModelSettings,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Value), String> {
    let key = bearer_key(s)?;
    let mut resp = openrouter_agent(timeout)
        .get(&endpoint(s, path))
        .header("Authorization", &format!("Bearer {key}"))
        .header("X-Title", "VoiceDeck")
        .call()
        .map_err(|e| {
            format!(
                "Could not reach OpenRouter at {}: {e}. Check the internet connection.",
                s.url
            )
        })?;
    let status = resp.status().as_u16();
    let v = resp.body_mut().read_json().unwrap_or(Value::Null);
    Ok((status, v))
}

/// Checks the OpenRouter key and that the model exists and accepts images.
pub fn verify_openrouter(s: &ModelSettings) -> Result<String, String> {
    check_ready(s)?;
    let (status, v) = openrouter_get(s, "/key", Duration::from_secs(20))?;
    if !(200..300).contains(&status) {
        return Err(openrouter_error(status, Some(&v)));
    }
    let (status, v) = openrouter_get(s, "/models", Duration::from_secs(20))?;
    if !(200..300).contains(&status) {
        return Err(openrouter_error(status, Some(&v)));
    }
    let models = v["data"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let Some(model) = models
        .iter()
        .find(|m| m["id"].as_str() == Some(s.name.as_str()))
    else {
        return Err(format!(
            "OpenRouter does not list the model '{}'. Check the OpenRouter model name in Settings.",
            s.name
        ));
    };
    if let Some(inputs) = model["architecture"]["input_modalities"].as_array() {
        if !inputs.iter().any(|m| m.as_str() == Some("image")) {
            return Err(format!(
                "OpenRouter model '{}' does not accept images. Pick a vision model.",
                s.name
            ));
        }
    }
    Ok(format!(
        "OpenRouter key and model {} are ready. No local model to load.",
        s.name
    ))
}

/// Ollama loads a model when asked to generate with no prompt, and keeps it for `keep_alive`
/// seconds (-1 = until told otherwise, 0 = unload now).
fn call(s: &ModelSettings, keep_alive: i64, timeout: Duration) -> Result<(), String> {
    post_json(
        s,
        "/api/generate",
        json!({"model": s.name, "keep_alive": keep_alive, "stream": false, "options": {"num_ctx": s.num_ctx}}),
        timeout,
    )
    .map(|_| ())
}

/// Is the configured model ready to answer?
pub fn is_loaded(s: &ModelSettings) -> Result<bool, String> {
    match s.provider {
        Provider::OpenRouter => Ok(!s.api_key.trim().is_empty() && !s.name.trim().is_empty()),
        Provider::Ollama => {
            let mut resp = agent(Duration::from_secs(10))
                .get(&endpoint(s, "/api/ps"))
                .call()
                .map_err(|e| map_err(s, e))?;
            let v: serde_json::Value = resp.body_mut().read_json().map_err(|e| e.to_string())?;
            Ok(v["models"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .any(|m| m["name"] == s.name.as_str() || m["model"] == s.name.as_str())
                })
                .unwrap_or(false))
        }
    }
}

/// Loads a local Ollama model, then plays the ready sound. OpenRouter needs no loading.
pub fn load(s: &ModelSettings) -> Result<String, String> {
    match s.provider {
        Provider::OpenRouter => verify_openrouter(s),
        Provider::Ollama => {
            call(s, -1, Duration::from_secs(600))?;
            match play_sound(&s.sound) {
                Ok(()) => Ok(format!("Model {} loaded", s.name)),
                Err(e) => Ok(format!("Model {} loaded (no sound: {e})", s.name)),
            }
        }
    }
}

pub fn unload(s: &ModelSettings) -> Result<String, String> {
    match s.provider {
        Provider::OpenRouter => Ok("OpenRouter needs no unload.".into()),
        Provider::Ollama => {
            call(s, 0, Duration::from_secs(30))?;
            Ok(format!("Model {} unloaded", s.name))
        }
    }
}

/// Plays an audio file (mp3 etc.) through the PC's speakers and waits for it to finish.
pub fn play_sound(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} not found", path.display()));
    }
    let p = path.display().to_string();
    let mut cmd;
    if cfg!(target_os = "windows") {
        cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-Command",
            &format!(
                "Add-Type -AssemblyName presentationCore; \
                 $p = New-Object System.Windows.Media.MediaPlayer; \
                 $p.Open([uri]'{}'); $p.Play(); $n = 0; \
                 while (-not $p.NaturalDuration.HasTimeSpan -and $n -lt 50) {{ Start-Sleep -Milliseconds 100; $n++ }}; \
                 if ($p.NaturalDuration.HasTimeSpan) {{ Start-Sleep -Milliseconds ([int]$p.NaturalDuration.TimeSpan.TotalMilliseconds + 300) }}",
                p.replace('\'', "''")
            ),
        ]);
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("afplay");
        cmd.arg(&p);
    } else {
        cmd = Command::new("ffplay");
        cmd.args(["-nodisp", "-autoexit", "-loglevel", "quiet", &p]);
    }
    crate::actions::quiet(&mut cmd);
    match cmd.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("player exited with {s}")),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One-shot fake server: answers a single request and hands back what it received.
    fn fake_ollama(status: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
        crate::test_http::serve_one(status, body)
    }

    fn body_of(request: &str) -> serde_json::Value {
        let body = request
            .split("\r\n\r\n")
            .nth(1)
            .expect("request has a body");
        serde_json::from_str(body).expect("body is JSON")
    }

    fn settings(url: String) -> ModelSettings {
        ModelSettings {
            provider: Provider::Ollama,
            name: "qwen2.5vl:7b".into(),
            url,
            api_key: String::new(),
            sound: PathBuf::from("/definitely/not/here/model.mp3"),
            num_ctx: 8192,
        }
    }

    fn openrouter(url: String) -> ModelSettings {
        ModelSettings {
            provider: Provider::OpenRouter,
            name: "nvidia/nemotron-3.5-super-vl:free".into(),
            url,
            api_key: "test-key".into(),
            sound: PathBuf::from("/definitely/not/here/model.mp3"),
            num_ctx: 8192,
        }
    }

    #[test]
    fn load_keeps_model_in_memory_and_survives_missing_sound() {
        let (url, h) = fake_ollama("200 OK", r#"{"done":true}"#);
        let msg = load(&settings(url)).unwrap();
        let request = h.join().unwrap();
        assert!(request.starts_with("POST /api/generate"));
        let body = body_of(&request);
        assert_eq!(body["keep_alive"], -1);
        assert_eq!(body["model"], "qwen2.5vl:7b");
        assert_eq!(body["options"]["num_ctx"], 8192);
        assert!(msg.contains("loaded") && msg.contains("no sound"), "{msg}");
    }

    #[test]
    fn unload_sends_keep_alive_zero() {
        let (url, h) = fake_ollama("200 OK", r#"{"done":true}"#);
        assert!(unload(&settings(url)).unwrap().contains("unloaded"));
        assert_eq!(body_of(&h.join().unwrap())["keep_alive"], 0);
    }

    #[test]
    fn missing_model_gives_a_pull_hint() {
        let (url, _h) = fake_ollama("404 Not Found", r#"{"error":"model not found"}"#);
        let err = load(&settings(url)).unwrap_err();
        assert!(err.contains("ollama pull qwen2.5vl:7b"), "{err}");
    }

    #[test]
    fn is_loaded_reads_the_running_models_list() {
        let (url, h) = fake_ollama(
            "200 OK",
            r#"{"models":[{"name":"qwen2.5vl:7b","model":"qwen2.5vl:7b"}]}"#,
        );
        assert_eq!(is_loaded(&settings(url)), Ok(true));
        assert!(h.join().unwrap().starts_with("GET /api/ps"));

        let (url, _h) = fake_ollama("200 OK", r#"{"models":[]}"#);
        assert_eq!(is_loaded(&settings(url)), Ok(false));
    }

    #[test]
    fn ollama_not_running_is_explained() {
        let err = load(&settings("http://127.0.0.1:1".into())).unwrap_err();
        assert!(err.contains("Is it running"), "{err}");
    }

    #[test]
    fn config_picks_provider_fields() {
        let mut cfg = Config::generate();
        let local = ModelSettings::from_config(&cfg);
        assert_eq!(local.provider, Provider::Ollama);
        assert_eq!(local.name, "qwen2.5vl:7b");
        assert_eq!(local.url, "http://127.0.0.1:11434");

        cfg.ai_provider = "openrouter".into();
        cfg.openrouter_model = "nvidia/nemotron-3.5-super-vl:free".into();
        cfg.openrouter_api_key = "sk-or-test".into();
        cfg.openrouter_url = "https://openrouter.ai/api/v1".into();
        let cloud = ModelSettings::from_config(&cfg);
        assert_eq!(cloud.provider, Provider::OpenRouter);
        assert_eq!(cloud.name, "nvidia/nemotron-3.5-super-vl:free");
        assert_eq!(cloud.url, "https://openrouter.ai/api/v1");
        assert_eq!(cloud.api_key, "sk-or-test");
    }

    #[test]
    fn openrouter_needs_no_unload_but_needs_a_key() {
        let s = openrouter("http://127.0.0.1:1".into());
        assert!(unload(&s).unwrap().contains("no unload"));
        assert_eq!(is_loaded(&s), Ok(true));
        assert!(check_ready(&s).is_ok());

        let mut missing = s.clone();
        missing.api_key.clear();
        assert_eq!(is_loaded(&missing), Ok(false));
        assert!(check_ready(&missing).unwrap_err().contains("API key"));
        assert!(load(&missing).unwrap_err().contains("API key"));
    }

    #[test]
    fn openrouter_load_checks_key_and_model() {
        let (url, h) = crate::test_http::serve(vec![
            ("200 OK", r#"{"data":{"label":"test"}}"#),
            (
                "200 OK",
                r#"{"data":[{"id":"nvidia/nemotron-3.5-super-vl:free","architecture":{"input_modalities":["text","image"]}}]}"#,
            ),
        ]);
        let msg = load(&openrouter(format!("{url}/api/v1"))).unwrap();
        assert!(msg.contains("ready"), "{msg}");
        let reqs = h.join().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].starts_with("GET /api/v1/key"), "{}", reqs[0]);
        assert!(
            reqs[0]
                .to_lowercase()
                .contains("authorization: bearer test-key"),
            "{}",
            reqs[0]
        );
        assert!(reqs[1].starts_with("GET /api/v1/models"), "{}", reqs[1]);
    }

    #[test]
    fn openrouter_load_reports_bad_key_and_model_problems() {
        let (url, _h) = fake_ollama(
            "401 Unauthorized",
            r#"{"error":{"message":"No auth credentials found"}}"#,
        );
        let err = load(&openrouter(format!("{url}/api/v1"))).unwrap_err();
        assert!(err.contains("rejected the API key"), "{err}");

        let (url, _h) = crate::test_http::serve(vec![
            ("200 OK", r#"{"data":{}}"#),
            ("200 OK", r#"{"data":[]}"#),
        ]);
        let err = load(&openrouter(format!("{url}/api/v1"))).unwrap_err();
        assert!(err.contains("does not list the model"), "{err}");

        let (url, _h) = crate::test_http::serve(vec![
            ("200 OK", r#"{"data":{}}"#),
            (
                "200 OK",
                r#"{"data":[{"id":"nvidia/nemotron-3.5-super-vl:free","architecture":{"input_modalities":["text"]}}]}"#,
            ),
        ]);
        let err = load(&openrouter(format!("{url}/api/v1"))).unwrap_err();
        assert!(err.contains("does not accept images"), "{err}");
    }

    #[test]
    fn openrouter_chat_sends_key_and_reads_text() {
        let (url, h) = fake_ollama(
            "200 OK",
            r#"{"choices":[{"message":{"content":"{\"action\":\"done\",\"summary\":\"ok\"}"}}]}"#,
        );
        let s = openrouter(format!("{url}/api/v1"));
        let out = openrouter_chat(
            &s,
            json!({"model": s.name, "messages": []}),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(out, r#"{"action":"done","summary":"ok"}"#);
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/v1/chat/completions"), "{req}");
        assert!(
            req.to_lowercase()
                .contains("authorization: bearer test-key"),
            "{req}"
        );
        assert!(req.to_lowercase().contains("x-title: voicedeck"), "{req}");
    }

    #[test]
    fn openrouter_errors_are_explained() {
        let no_key = ModelSettings {
            api_key: String::new(),
            ..openrouter("http://127.0.0.1:1".into())
        };
        assert!(openrouter_chat(&no_key, json!({}), Duration::from_secs(5))
            .unwrap_err()
            .contains("API key"));

        let (url, _h) = fake_ollama(
            "401 Unauthorized",
            r#"{"error":{"message":"No auth credentials found"}}"#,
        );
        let err = openrouter_chat(&openrouter(url), json!({}), Duration::from_secs(5)).unwrap_err();
        assert!(err.contains("rejected the API key"), "{err}");

        let (url, _h) = fake_ollama(
            "429 Too Many Requests",
            r#"{"error":{"message":"Rate limit exceeded"}}"#,
        );
        let err = openrouter_chat(&openrouter(url), json!({}), Duration::from_secs(5)).unwrap_err();
        assert!(err.contains("rate limit"), "{err}");

        let (url, _h) = fake_ollama(
            "404 Not Found",
            r#"{"error":{"message":"That model does not exist"}}"#,
        );
        let err = openrouter_chat(&openrouter(url), json!({}), Duration::from_secs(5)).unwrap_err();
        assert!(err.contains("could not find that model"), "{err}");

        let (url, _h) = fake_ollama("200 OK", r#"{"error":{"message":"upstream is down"}}"#);
        let err = openrouter_chat(&openrouter(url), json!({}), Duration::from_secs(5)).unwrap_err();
        assert!(err.contains("upstream is down"), "{err}");

        let err = openrouter_chat(
            &openrouter("http://127.0.0.1:1".into()),
            json!({}),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(err.contains("Could not reach OpenRouter"), "{err}");
    }
}
