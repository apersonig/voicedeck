//! On-demand loading of the local vision model through Ollama, so the GPU memory is only
//! used when you ask for it. "load model" loads it and plays a sound when it is ready.

use crate::config::Config;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct ModelSettings {
    pub name: String,
    pub url: String,
    pub sound: PathBuf,
}

impl ModelSettings {
    pub fn from_config(cfg: &Config) -> Self {
        ModelSettings {
            name: cfg.model.clone(),
            url: cfg.ollama_url.clone(),
            sound: PathBuf::from(&cfg.ready_sound),
        }
    }
}

/// Ollama loads a model when asked to generate with no prompt, and keeps it for `keep_alive`
/// seconds (-1 = until told otherwise, 0 = unload now).
fn call(s: &ModelSettings, keep_alive: i64, timeout: Duration) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into();
    let url = format!("{}/api/generate", s.url.trim_end_matches('/'));
    match agent
        .post(&url)
        .send_json(json!({"model": s.name, "keep_alive": keep_alive, "stream": false}))
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::StatusCode(404)) => Err(format!(
            "Model '{0}' is not downloaded. Run: ollama pull {0}",
            s.name
        )),
        Err(ureq::Error::StatusCode(code)) => Err(format!("Ollama answered with HTTP {code}")),
        Err(e) => Err(format!("Could not reach Ollama at {}: {e}. Is it running?", s.url)),
    }
}

/// Loads the model, then plays the ready sound. A missing sound file never makes loading fail.
pub fn load(s: &ModelSettings) -> Result<String, String> {
    call(s, -1, Duration::from_secs(600))?;
    match play_sound(&s.sound) {
        Ok(()) => Ok(format!("Model {} loaded", s.name)),
        Err(e) => Ok(format!("Model {} loaded (no sound: {e})", s.name)),
    }
}

pub fn unload(s: &ModelSettings) -> Result<String, String> {
    call(s, 0, Duration::from_secs(30))?;
    Ok(format!("Model {} unloaded", s.name))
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
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    /// One-shot fake Ollama: answers a single request and hands back what it received.
    fn fake_ollama(status: &str, body: &str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (status, body) = (status.to_string(), body.to_string());
        let h = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(idx) = text.find("\r\n\r\n") {
                    let len = text[..idx]
                        .to_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if got.len() >= idx + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            String::from_utf8_lossy(&got).to_string()
        });
        (url, h)
    }

    fn body_of(request: &str) -> serde_json::Value {
        let body = request.split("\r\n\r\n").nth(1).expect("request has a body");
        serde_json::from_str(body).expect("body is JSON")
    }

    fn settings(url: String) -> ModelSettings {
        ModelSettings {
            name: "qwen2.5vl:7b".into(),
            url,
            sound: PathBuf::from("/definitely/not/here/model.mp3"),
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
    fn ollama_not_running_is_explained() {
        let err = load(&settings("http://127.0.0.1:1".into())).unwrap_err();
        assert!(err.contains("Is it running"), "{err}");
    }
}
