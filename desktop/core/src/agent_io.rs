//! The real-world parts of the screen agent: screenshots, mouse/keyboard and the AI model.

use crate::agent::{AgentDeps, AgentSettings, Brain, Frame, Hands, MouseButton, Screen};
use crate::model::{self, ModelSettings, Provider};
use base64::Engine as _;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use serde_json::{json, Value};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::process::Command;
use std::{thread, time::Duration};

impl AgentDeps {
    pub fn real(model: &ModelSettings, settings: AgentSettings) -> Self {
        AgentDeps {
            screen: Box::new(ScreenGrabber),
            hands: Box::new(EnigoHands),
            brain: Box::new(ModelBrain {
                settings: model.clone(),
            }),
            settings,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Screen
// ---------------------------------------------------------------------------------------------

/// Largest picture sent to the model. Small enough to be fast on an 8 GB card.
const MAX_W: u32 = 1280;
const MAX_H: u32 = 720;
/// Qwen2.5-VL reads images in 28-pixel blocks; sending exact multiples keeps its
/// coordinates identical to our pixels.
const BLOCK: u32 = 28;

pub fn target_size(w: u32, h: u32) -> (u32, u32) {
    let scale = (MAX_W as f64 / w as f64)
        .min(MAX_H as f64 / h as f64)
        .min(1.0);
    let snap = |v: u32| (((v as f64 * scale) as u32) / BLOCK).max(1) * BLOCK;
    (snap(w), snap(h))
}

/// Shrinks a full-resolution PNG screenshot for the model.
pub fn prepare_frame(png: &[u8], screen_w: i32, screen_h: i32) -> Result<Frame, String> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let (tw, th) = target_size(img.width(), img.height());
    let small = image::imageops::resize(
        &img.to_rgba8(),
        tw,
        th,
        image::imageops::FilterType::Triangle,
    );
    let mut out = std::io::Cursor::new(Vec::new());
    small
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(Frame {
        png: out.into_inner(),
        img_w: tw,
        img_h: th,
        screen_w,
        screen_h,
    })
}

pub struct ScreenGrabber;

impl Screen for ScreenGrabber {
    fn capture(&self) -> Result<Frame, String> {
        let (sw, sh) = Enigo::new(&Settings::default())
            .map_err(|e| format!("input unavailable: {e}"))?
            .main_display()
            .map_err(|e| e.to_string())?;
        let path = std::env::temp_dir().join(format!("voicedeck-shot-{}.png", std::process::id()));
        let grabbed = grab_to(&path);
        let bytes = grabbed.and_then(|_| std::fs::read(&path).map_err(|e| e.to_string()));
        let _ = std::fs::remove_file(&path);
        prepare_frame(&bytes?, sw, sh)
    }
}

#[cfg(target_os = "windows")]
fn grab_to(path: &std::path::Path) -> Result<(), String> {
    // DPI awareness first, so the capture is in real pixels like the mouse coordinates.
    let script = format!(
        r#"$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public class Dpi {{ [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }}'
[void][Dpi]::SetProcessDPIAware()
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$bmp.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()"#,
        path.display().to_string().replace('\'', "''")
    );
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-Command", &script]);
    crate::actions::quiet(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(target_os = "macos")]
fn grab_to(path: &std::path::Path) -> Result<(), String> {
    // Needs Screen Recording permission for VoiceDeck in System Settings.
    let status = Command::new("screencapture")
        .args(["-x", "-m", "-t", "png"])
        .arg(path)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("screencapture failed (is Screen Recording allowed?)".into())
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn grab_to(_path: &std::path::Path) -> Result<(), String> {
    Err("screen capture is only supported on Windows and macOS".into())
}

// ---------------------------------------------------------------------------------------------
// Mouse and keyboard
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Ctrl,
    Alt,
    Shift,
    Meta,
    Enter,
    Tab,
    Esc,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    Char(char),
}

fn named(token: &str) -> Result<Named, String> {
    let t = token.trim().to_lowercase();
    Ok(match t.as_str() {
        "ctrl" | "control" => Named::Ctrl,
        "alt" | "option" => Named::Alt,
        "shift" => Named::Shift,
        "win" | "windows" | "cmd" | "command" | "super" | "meta" => Named::Meta,
        "enter" | "return" => Named::Enter,
        "tab" => Named::Tab,
        "esc" | "escape" => Named::Esc,
        "backspace" => Named::Backspace,
        "delete" | "del" => Named::Delete,
        "space" => Named::Space,
        "up" => Named::Up,
        "down" => Named::Down,
        "left" => Named::Left,
        "right" => Named::Right,
        "home" => Named::Home,
        "end" => Named::End,
        "pageup" => Named::PageUp,
        "pagedown" => Named::PageDown,
        f if f.starts_with('f')
            && f[1..]
                .parse::<u8>()
                .map(|n| (1..=12).contains(&n))
                .unwrap_or(false) =>
        {
            Named::F(f[1..].parse().unwrap())
        }
        c if c.chars().count() == 1 => Named::Char(c.chars().next().unwrap()),
        _ => return Err(format!("unknown key \"{token}\"")),
    })
}

fn is_modifier(n: Named) -> bool {
    matches!(n, Named::Ctrl | Named::Alt | Named::Shift | Named::Meta)
}

/// "ctrl+shift+t" -> (modifiers, final key). Everything before the last token must be a modifier.
/// A lone Windows/Command key is allowed: the agent presses it to open the Start menu. The other
/// modifiers on their own do nothing, so they are rejected instead of wasting a step.
pub fn parse_combo(combo: &str) -> Result<(Vec<Named>, Named), String> {
    let tokens: Vec<&str> = combo
        .split('+')
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    let (last, mods) = tokens.split_last().ok_or("empty key combo")?;
    let mods = mods
        .iter()
        .map(|t| named(t))
        .collect::<Result<Vec<_>, _>>()?;
    if mods.iter().any(|m| !is_modifier(*m)) {
        return Err(format!(
            "\"{combo}\": only the last key may be a non-modifier"
        ));
    }
    let last = named(last)?;
    if is_modifier(last) && last != Named::Meta {
        return Err(format!("\"{combo}\": a modifier on its own does nothing"));
    }
    Ok((mods, last))
}

fn to_enigo(n: Named) -> Key {
    match n {
        Named::Ctrl => Key::Control,
        Named::Alt => Key::Alt,
        Named::Shift => Key::Shift,
        Named::Meta => Key::Meta,
        Named::Enter => Key::Return,
        Named::Tab => Key::Tab,
        Named::Esc => Key::Escape,
        Named::Backspace => Key::Backspace,
        Named::Delete => Key::Delete,
        Named::Space => Key::Space,
        Named::Up => Key::UpArrow,
        Named::Down => Key::DownArrow,
        Named::Left => Key::LeftArrow,
        Named::Right => Key::RightArrow,
        Named::Home => Key::Home,
        Named::End => Key::End,
        Named::PageUp => Key::PageUp,
        Named::PageDown => Key::PageDown,
        Named::F(1) => Key::F1,
        Named::F(2) => Key::F2,
        Named::F(3) => Key::F3,
        Named::F(4) => Key::F4,
        Named::F(5) => Key::F5,
        Named::F(6) => Key::F6,
        Named::F(7) => Key::F7,
        Named::F(8) => Key::F8,
        Named::F(9) => Key::F9,
        Named::F(10) => Key::F10,
        Named::F(11) => Key::F11,
        Named::F(_) => Key::F12,
        Named::Char(c) => Key::Unicode(c),
    }
}

pub struct EnigoHands;

fn enigo() -> Result<Enigo, String> {
    Enigo::new(&Settings::default()).map_err(|e| format!("input unavailable: {e}"))
}

impl Hands for EnigoHands {
    fn click(&self, x: i32, y: i32, button: MouseButton, count: u8) -> Result<(), String> {
        let mut e = enigo()?;
        e.move_mouse(x, y, Coordinate::Abs)
            .map_err(|e| e.to_string())?;
        thread::sleep(Duration::from_millis(80));
        let b = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
        };
        for i in 0..count {
            if i > 0 {
                thread::sleep(Duration::from_millis(70));
            }
            e.button(b, Direction::Click).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<(), String> {
        enigo()?.text(text).map_err(|e| e.to_string())
    }

    fn key(&self, combo: &str) -> Result<(), String> {
        let (mods, key) = parse_combo(combo)?;
        let mut e = enigo()?;
        for m in &mods {
            e.key(to_enigo(*m), Direction::Press)
                .map_err(|e| e.to_string())?;
        }
        let result = e
            .key(to_enigo(key), Direction::Click)
            .map_err(|e| e.to_string());
        for m in mods.iter().rev() {
            let _ = e.key(to_enigo(*m), Direction::Release); // always let go of modifiers
        }
        result
    }

    fn scroll(&self, amount: i32) -> Result<(), String> {
        enigo()?
            .scroll(amount, Axis::Vertical)
            .map_err(|e| e.to_string())
    }

    fn cursor(&self) -> Result<(i32, i32), String> {
        enigo()?.location().map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------------------------

const SYSTEM_PROMPT: &str = r#"You operate a computer by looking at a screenshot and replying with exactly ONE JSON action. Coordinates are pixels in the screenshot, origin at the top-left corner.

Actions:
{"action":"click","x":0,"y":0}
{"action":"double_click","x":0,"y":0}
{"action":"right_click","x":0,"y":0}
{"action":"type","text":"text to type"}
{"action":"key","keys":"ctrl+l"}
{"action":"scroll","direction":"down","amount":3}
{"action":"wait"}
{"action":"done","summary":"what was accomplished"}
{"action":"fail","reason":"why it cannot be done"}

Rules:
- Reply with only the JSON object. No explanations.
- Do one small step at a time, then look at the next screenshot.
- To open an app: press the Windows key (keys "win"), type the app's name, then press Enter (keys "enter"). Do not click a taskbar icon to open an app, because clicking an open app's icon minimises it.
- If the app you need is already open and in front, the task about opening it is finished: reply done.
- Never repeat an action that did not change the screen. Try something different.
- Click on the visible target itself. Click a text box before typing into it.
- Add "risky":true to any action that sends, deletes, buys, closes unsaved work, or cannot be undone.
- Reply with done only when the screenshot shows the task is complete. Reply with fail if you are stuck."#;

/// JSON schema for one action, used by Ollama and OpenRouter structured output.
fn action_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": ["click", "double_click", "right_click", "type", "key", "scroll", "wait", "done", "fail"]},
            "x": {"type": "integer"},
            "y": {"type": "integer"},
            "text": {"type": "string"},
            "keys": {"type": "string"},
            "direction": {"type": "string", "enum": ["up", "down"]},
            "amount": {"type": "integer"},
            "summary": {"type": "string"},
            "reason": {"type": "string"},
            "risky": {"type": "boolean"}
        },
        "required": ["action"]
    })
}

fn png_data_url(png: &[u8]) -> String {
    let image = base64::engine::general_purpose::STANDARD.encode(png);
    format!("data:image/png;base64,{image}")
}

/// OpenAI-style chat body for one screen-agent action (OpenRouter).
fn openrouter_action_body(s: &ModelSettings, user: &str, image_url: &str) -> Value {
    json!({
        "model": s.name,
        "temperature": 0,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "screen_action",
                "schema": action_schema()
            }
        },
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": [
                {"type": "text", "text": user},
                {"type": "image_url", "image_url": {"url": image_url}}
            ]}
        ]
    })
}

fn openrouter_describe_body(s: &ModelSettings, image_url: &str) -> Value {
    json!({
        "model": s.name,
        "temperature": 0.2,
        "messages": [{
            "role": "user",
            "content": [
                {
                    "type": "text",
                    "text": "Describe what is on this computer screen in two or three short sentences: which app or page is open and what it shows."
                },
                {"type": "image_url", "image_url": {"url": image_url}}
            ]
        }]
    })
}

fn openrouter_decide(s: &ModelSettings, user: &str, image_url: &str) -> Result<String, String> {
    let body = openrouter_action_body(s, user, image_url);
    match model::openrouter_chat(s, body.clone(), Duration::from_secs(180)) {
        Ok(text) => Ok(text),
        Err(e) if needs_format_fallback(&e) => {
            let mut plain = body;
            if let Some(obj) = plain.as_object_mut() {
                obj.remove("response_format");
            }
            model::openrouter_chat(s, plain, Duration::from_secs(180))
        }
        Err(e) => Err(e),
    }
}

fn needs_format_fallback(error: &str) -> bool {
    let err = error.to_lowercase();
    [
        "response_format",
        "json_schema",
        "structured output",
        "structured_output",
    ]
    .iter()
    .any(|needle| err.contains(needle))
}

pub struct ModelBrain {
    pub settings: ModelSettings,
}

impl Brain for ModelBrain {
    fn decide(&self, task: &str, history: &[String], frame: &Frame) -> Result<String, String> {
        let s = &self.settings;
        let steps = if history.is_empty() {
            "none yet".to_string()
        } else {
            history
                .iter()
                .enumerate()
                .map(|(i, h)| format!("{}. {h}", i + 1))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let user = format!(
            "Task: {task}\nScreenshot size: {}x{} pixels\nSteps already taken:\n{steps}\n\nWhat is the next action?",
            frame.img_w, frame.img_h
        );
        match s.provider {
            Provider::Ollama => {
                let image = base64::engine::general_purpose::STANDARD.encode(&frame.png);
                let body = json!({
                    "model": s.name,
                    "stream": false,
                    "keep_alive": -1,
                    // Must match the value used by "load model", or Ollama reloads the model.
                    "options": {"temperature": 0, "num_ctx": s.num_ctx},
                    // Forces the reply to be exactly one action in this shape, so it can't ramble or use another format.
                    "format": action_schema(),
                    "messages": [
                        {"role": "system", "content": SYSTEM_PROMPT},
                        {"role": "user", "content": user, "images": [image]}
                    ]
                });
                let v: Value = model::post_json(s, "/api/chat", body, Duration::from_secs(180))?;
                v["message"]["content"]
                    .as_str()
                    .map(|t| t.to_string())
                    .ok_or_else(|| "Ollama's reply had no message".to_string())
            }
            Provider::OpenRouter => openrouter_decide(s, &user, &png_data_url(&frame.png)),
        }
    }
}

fn describe_frame(s: &ModelSettings, frame: &Frame) -> Result<String, String> {
    match s.provider {
        Provider::Ollama => {
            let image = base64::engine::general_purpose::STANDARD.encode(&frame.png);
            let body = json!({
                "model": s.name,
                "stream": false,
                "keep_alive": -1,
                "options": {"temperature": 0.2, "num_ctx": s.num_ctx},
                "messages": [{
                    "role": "user",
                    "content": "Describe what is on this computer screen in two or three short sentences: which app or page is open and what it shows.",
                    "images": [image]
                }]
            });
            let v: Value = model::post_json(s, "/api/chat", body, Duration::from_secs(180))?;
            v["message"]["content"]
                .as_str()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .ok_or_else(|| "The model gave no description".to_string())
        }
        Provider::OpenRouter => {
            let body = openrouter_describe_body(s, &png_data_url(&frame.png));
            let text = model::openrouter_chat(s, body, Duration::from_secs(180))?;
            let text = text.trim();
            if text.is_empty() {
                Err("The model gave no description".into())
            } else {
                Ok(text.to_string())
            }
        }
    }
}

/// Takes a screenshot and asks the model to describe it in plain words.
pub fn describe_screen(s: &ModelSettings) -> Result<String, String> {
    let frame = ScreenGrabber.capture()?;
    describe_frame(s, &frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_size_snaps_to_blocks_and_keeps_aspect() {
        assert_eq!(target_size(1920, 1080), (1260, 700));
        assert_eq!(target_size(2560, 1440), (1260, 700));
        assert_eq!(target_size(3840, 2160), (1260, 700));
        let (w, h) = target_size(800, 600); // already small: never upscaled
        assert!(w <= 800 && h <= 600 && w % 28 == 0 && h % 28 == 0);
        let (w, h) = target_size(1080, 1920); // portrait
        assert!(h <= 720 && w % 28 == 0 && h % 28 == 0);
    }

    #[test]
    fn prepare_frame_shrinks_and_records_both_sizes() {
        let mut img = image::RgbaImage::new(1920, 1080);
        for p in img.pixels_mut() {
            *p = image::Rgba([10, 20, 30, 255]);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let f = prepare_frame(&png.into_inner(), 1920, 1080).unwrap();
        assert_eq!((f.img_w, f.img_h), (1260, 700));
        assert_eq!((f.screen_w, f.screen_h), (1920, 1080));
        let back = image::load_from_memory(&f.png).unwrap();
        assert_eq!((back.width(), back.height()), (1260, 700));
        // the centre of the model's picture is the centre of the screen
        assert_eq!(f.to_screen(630, 350), (960, 540));
    }

    #[test]
    fn the_schema_only_allows_actions_the_parser_knows() {
        let schema = action_schema();
        for name in schema["properties"]["action"]["enum"].as_array().unwrap() {
            let sample =
                json!({"action": name, "x": 1, "y": 2, "text": "t", "keys": "ctrl+l"}).to_string();
            assert!(
                crate::agent::parse_step(&sample).is_ok(),
                "{name} should parse"
            );
        }
    }

    #[test]
    fn combos_parse() {
        assert_eq!(
            parse_combo("ctrl+shift+T").unwrap(),
            (vec![Named::Ctrl, Named::Shift], Named::Char('t'))
        );
        assert_eq!(parse_combo("Enter").unwrap(), (vec![], Named::Enter));
        assert_eq!(
            parse_combo("win+d").unwrap(),
            (vec![Named::Meta], Named::Char('d'))
        );
        assert_eq!(
            parse_combo("win").unwrap(),
            (vec![], Named::Meta),
            "the Start key is a real key"
        );
        assert_eq!(parse_combo("super").unwrap(), (vec![], Named::Meta));
        assert_eq!(
            parse_combo("alt + F4").unwrap(),
            (vec![Named::Alt], Named::F(4))
        );
        assert!(parse_combo("a+b").is_err(), "a is not a modifier");
        assert!(parse_combo("").is_err());
        assert!(
            parse_combo("ctrl").is_err(),
            "a lone control key does nothing"
        );
        assert!(
            parse_combo("ctrl+shift").is_err(),
            "a modifier alone does nothing"
        );
        assert!(parse_combo("ctrl+banana").is_err());
        assert!(parse_combo("f13").is_err());
    }

    use std::path::PathBuf;

    /// One-shot fake OpenRouter: answers a single request and hands back what it received.
    fn fake_server(status: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
        crate::test_http::serve_one(status, body)
    }

    fn openrouter_settings(url: String) -> ModelSettings {
        ModelSettings {
            provider: Provider::OpenRouter,
            name: "nvidia/nemotron-3.5-super-vl:free".into(),
            url,
            api_key: "test-key".into(),
            sound: PathBuf::from("x"),
            num_ctx: 8192,
        }
    }

    #[test]
    fn openrouter_bodies_send_image_and_action_schema() {
        let s = openrouter_settings("https://openrouter.ai/api/v1".into());
        let action = openrouter_action_body(&s, "Task: open notepad", "data:image/png;base64,AAAA");
        assert_eq!(action["model"], "nvidia/nemotron-3.5-super-vl:free");
        assert_eq!(action["response_format"]["type"], "json_schema");
        assert_eq!(
            action["response_format"]["json_schema"]["schema"]["properties"]["action"]["enum"][0],
            "click"
        );
        let parts = action["messages"][1]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AAAA");

        let describe = openrouter_describe_body(&s, "data:image/png;base64,BBBB");
        assert_eq!(describe["model"], "nvidia/nemotron-3.5-super-vl:free");
        assert_eq!(
            describe["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,BBBB"
        );
        assert!(describe.get("response_format").is_none());
    }

    #[test]
    fn openrouter_brain_decides_through_chat_completions() {
        let (url, h) = fake_server(
            "200 OK",
            r#"{"choices":[{"message":{"content":"{\"action\":\"wait\"}"}}]}"#,
        );
        let brain = ModelBrain {
            settings: openrouter_settings(format!("{url}/api/v1")),
        };
        let frame = Frame {
            png: vec![1, 2, 3],
            img_w: 100,
            img_h: 50,
            screen_w: 200,
            screen_h: 100,
        };
        let reply = brain.decide("open notepad", &[], &frame).unwrap();
        assert_eq!(reply, r#"{"action":"wait"}"#);
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/v1/chat/completions"), "{req}");
        assert!(
            req.to_lowercase()
                .contains("authorization: bearer test-key"),
            "{req}"
        );
        assert!(req.contains("data:image/png;base64,"), "{req}");
        let body = req.split("\r\n\r\n").nth(1).unwrap();
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["model"], "nvidia/nemotron-3.5-super-vl:free");
        assert_eq!(v["messages"][1]["content"][1]["type"], "image_url");
        assert_eq!(v["response_format"]["type"], "json_schema");
    }

    #[test]
    fn openrouter_retries_without_response_format_when_unsupported() {
        let (url, h) = crate::test_http::serve(vec![
            (
                "400 Bad Request",
                r#"{"error":{"message":"Provider does not support response_format"}}"#,
            ),
            (
                "200 OK",
                r#"{"choices":[{"message":{"content":"{\"action\":\"wait\"}"}}]}"#,
            ),
        ]);
        let brain = ModelBrain {
            settings: openrouter_settings(format!("{url}/api/v1")),
        };
        let frame = Frame {
            png: vec![1, 2, 3],
            img_w: 100,
            img_h: 50,
            screen_w: 200,
            screen_h: 100,
        };
        let reply = brain.decide("open notepad", &[], &frame).unwrap();
        assert_eq!(reply, r#"{"action":"wait"}"#);
        let reqs = h.join().unwrap();
        assert_eq!(reqs.len(), 2);
        let first: Value = serde_json::from_str(reqs[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let second: Value =
            serde_json::from_str(reqs[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(first.get("response_format").is_some());
        assert!(second.get("response_format").is_none());
    }

    #[test]
    fn openrouter_describe_frame_reads_text() {
        let (url, h) = fake_server(
            "200 OK",
            r#"{"choices":[{"message":{"content":"  A browser with a cat photo.  "}}]}"#,
        );
        let s = openrouter_settings(format!("{url}/api/v1"));
        let frame = Frame {
            png: vec![4, 5, 6],
            img_w: 100,
            img_h: 50,
            screen_w: 200,
            screen_h: 100,
        };
        assert_eq!(
            describe_frame(&s, &frame).unwrap(),
            "A browser with a cat photo."
        );
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/v1/chat/completions"), "{req}");
        let body = req.split("\r\n\r\n").nth(1).unwrap();
        let v: Value = serde_json::from_str(body).unwrap();
        assert!(v.get("response_format").is_none());
        assert_eq!(v["messages"][0]["content"][1]["type"], "image_url");
    }
}
