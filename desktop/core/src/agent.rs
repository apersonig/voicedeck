//! Screen agent: look at the screen, ask the model for ONE action, do it, repeat.
//!
//! Everything that touches the real world (screen, mouse/keyboard, the model) sits behind a
//! trait so the loop and its safety rules can be tested with fakes. Safety rules:
//!  * a step limit,
//!  * actions the model marks risky, and a few dangerous key combos, need your approval,
//!  * optionally the whole task needs approval before it starts (speech can be misheard),
//!  * "stop agent", the tray item, or simply moving the mouse yourself stops it.

use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

/// A screenshot already shrunk for the model, plus what is needed to map its answers back.
#[derive(Clone)]
pub struct Frame {
    /// PNG of what the model sees (`img_w` x `img_h`).
    pub png: Vec<u8>,
    pub img_w: u32,
    pub img_h: u32,
    /// Size of the real screen in the mouse's coordinate system.
    pub screen_w: i32,
    pub screen_h: i32,
}

impl Frame {
    /// Model pixel -> real screen pixel, clamped to the screen.
    pub fn to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        let map = |v: i32, from: u32, to: i32| -> i32 {
            if from == 0 || to <= 0 {
                return 0;
            }
            (((v as f64) * (to as f64) / (from as f64)).round() as i32).clamp(0, to - 1)
        };
        (map(x, self.img_w, self.screen_w), map(y, self.img_h, self.screen_h))
    }
}

pub trait Screen: Send + Sync {
    fn capture(&self) -> Result<Frame, String>;
}

pub trait Hands: Send + Sync {
    fn click(&self, x: i32, y: i32, button: MouseButton, count: u8) -> Result<(), String>;
    fn type_text(&self, text: &str) -> Result<(), String>;
    fn key(&self, combo: &str) -> Result<(), String>;
    /// Positive scrolls down, negative up.
    fn scroll(&self, amount: i32) -> Result<(), String>;
    fn cursor(&self) -> Result<(i32, i32), String>;
}

pub trait Brain: Send + Sync {
    /// Returns the model's raw reply for the current screen.
    fn decide(&self, task: &str, history: &[String], frame: &Frame) -> Result<String, String>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Click { x: i32, y: i32, button: MouseButton, count: u8 },
    Type(String),
    Key(String),
    Scroll(i32),
    Wait,
    Done(String),
    Fail(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub act: Act,
    pub risky: bool,
}

fn point(v: &Value) -> Option<(i32, i32)> {
    if let (Some(x), Some(y)) = (v["x"].as_f64(), v["y"].as_f64()) {
        return Some((x.round() as i32, y.round() as i32));
    }
    for key in ["coordinate", "coordinates", "point", "position"] {
        if let Some(a) = v[key].as_array() {
            if a.len() >= 2 {
                if let (Some(x), Some(y)) = (a[0].as_f64(), a[1].as_f64()) {
                    return Some((x.round() as i32, y.round() as i32));
                }
            }
        }
    }
    None
}

/// Pulls one action out of the model's reply, tolerating code fences and extra prose.
pub fn parse_step(raw: &str) -> Result<Step, String> {
    let start = raw.find('{').ok_or("no JSON object in the reply")?;
    let end = raw.rfind('}').ok_or("no JSON object in the reply")?;
    if end < start {
        return Err("no JSON object in the reply".into());
    }
    let mut v: Value = serde_json::from_str(&raw[start..=end]).map_err(|e| format!("bad JSON: {e}"))?;
    // Some models wrap the action as {"name":"computer_use","arguments":{...}}.
    for wrapper in ["arguments", "parameters", "input"] {
        if v["action"].is_null() && v[wrapper].is_object() {
            v = v[wrapper].clone();
        }
    }
    let name = v["action"].as_str().ok_or("missing \"action\"")?.to_lowercase();
    let risky = v["risky"].as_bool().unwrap_or(false);
    let click = |button, count| -> Result<Act, String> {
        let (x, y) = point(&v).ok_or("click needs x and y")?;
        Ok(Act::Click { x, y, button, count })
    };
    let act = match name.as_str() {
        "click" | "left_click" => click(MouseButton::Left, 1)?,
        "double_click" => click(MouseButton::Left, 2)?,
        "right_click" => click(MouseButton::Right, 1)?,
        "type" | "text" => Act::Type(v["text"].as_str().ok_or("type needs \"text\"")?.to_string()),
        "key" | "press" | "hotkey" => {
            let keys = match (&v["keys"], &v["key"]) {
                (Value::String(s), _) | (_, Value::String(s)) => s.clone(),
                (Value::Array(a), _) | (_, Value::Array(a)) => a
                    .iter()
                    .filter_map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join("+"),
                _ => return Err("key needs \"keys\"".into()),
            };
            Act::Key(keys)
        }
        "scroll" => {
            let amount = v["amount"].as_i64().unwrap_or(3).clamp(1, 20) as i32;
            match v["direction"].as_str().unwrap_or("down") {
                "up" => Act::Scroll(-amount),
                _ => Act::Scroll(amount),
            }
        }
        "wait" => Act::Wait,
        "done" | "finish" | "complete" => {
            Act::Done(v["summary"].as_str().unwrap_or("Task complete").to_string())
        }
        "terminate" => match v["status"].as_str() {
            Some("failure") | Some("fail") => Act::Fail(v["reason"].as_str().unwrap_or("The model gave up").to_string()),
            _ => Act::Done(v["summary"].as_str().unwrap_or("Task complete").to_string()),
        },
        "fail" | "give_up" => Act::Fail(v["reason"].as_str().unwrap_or("The model gave up").to_string()),
        other => return Err(format!("unknown action \"{other}\"")),
    };
    Ok(Step { act, risky })
}

pub fn describe(act: &Act) -> String {
    fn short(s: &str) -> String {
        let t: String = s.chars().take(40).collect();
        if s.chars().count() > 40 { format!("{t}...") } else { t }
    }
    match act {
        Act::Click { x, y, button, count } => {
            let kind = match (button, count) {
                (MouseButton::Right, _) => "right-click",
                (_, 2) => "double-click",
                _ => "click",
            };
            format!("{kind} at ({x}, {y})")
        }
        Act::Type(t) => format!("type \"{}\"", short(t)),
        Act::Key(k) => format!("press {k}"),
        Act::Scroll(a) if *a < 0 => format!("scroll up {}", -a),
        Act::Scroll(a) => format!("scroll down {a}"),
        Act::Wait => "wait".into(),
        Act::Done(s) => format!("done: {s}"),
        Act::Fail(s) => format!("fail: {s}"),
    }
}

/// Key combos that can lose work or leave the app, so they always need approval.
fn risky_key(act: &Act) -> bool {
    if let Act::Key(k) = act {
        let k: String = k.to_lowercase().split_whitespace().collect();
        return [
            "alt+f4",
            "ctrl+w",
            "control+w",
            "ctrl+shift+w",
            "control+shift+w",
            "ctrl+q",
            "control+q",
            "meta+q",
            "super+q",
            "super+w",
            "delete",
            "alt+delete",
            "shift+delete",
            "ctrl+delete",
            "ctrl+shift+delete",
            "ctrl+alt+delete",
            "cmd+q",
            "cmd+w",
        ]
        .contains(&k.as_str());
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Approve,
    Reject,
    Stop,
}

/// Progress report sent to the phone. status: running | paused | done | failed | stopped.
#[derive(Clone, Debug)]
pub struct Event {
    pub status: &'static str,
    pub message: String,
}

impl Event {
    pub fn to_json(&self) -> String {
        serde_json::json!({"type":"agent","status":self.status,"message":self.message}).to_string()
    }
}

fn ev(status: &'static str, message: impl Into<String>) -> Event {
    Event { status, message: message.into() }
}

#[derive(Clone, Debug)]
pub struct AgentSettings {
    pub max_steps: usize,
    pub confirm_start: bool,
    /// Pause after each action so the screen can update before the next screenshot.
    pub settle: Duration,
    pub approval_timeout: Duration,
    /// Stop if the mouse is this many pixels away from where the agent left it.
    pub move_tolerance: i32,
    /// When set, each step's screenshot (with a cross where it clicked) and the model reply are saved here.
    pub debug_dir: Option<PathBuf>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        AgentSettings {
            max_steps: 15,
            confirm_start: true,
            settle: Duration::from_millis(800),
            approval_timeout: Duration::from_secs(120),
            move_tolerance: 40,
            debug_dir: None,
        }
    }
}

pub struct AgentDeps {
    pub screen: Box<dyn Screen>,
    pub hands: Box<dyn Hands>,
    pub brain: Box<dyn Brain>,
    pub settings: AgentSettings,
}

fn wait_approval(rx: &Receiver<Control>, stop: &AtomicBool, timeout: Duration) -> bool {
    let started = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Control::Approve) => return true,
            Ok(_) => return false,
            Err(RecvTimeoutError::Timeout) => {
                if started.elapsed() > timeout {
                    return false;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// Asks for approval. `pending` is true only while waiting, so a stray "approve" said earlier
/// can never approve something later.
fn ask(
    message: String,
    rx: &Receiver<Control>,
    stop: &AtomicBool,
    pending: &AtomicBool,
    timeout: Duration,
    emit: &dyn Fn(Event),
) -> bool {
    while rx.try_recv().is_ok() {}
    pending.store(true, Ordering::SeqCst);
    emit(ev("paused", message));
    let ok = wait_approval(rx, stop, timeout);
    pending.store(false, Ordering::SeqCst);
    ok
}

fn perform(hands: &dyn Hands, act: &Act, frame: &Frame) -> Result<(), String> {
    match act {
        Act::Click { x, y, button, count } => {
            let (sx, sy) = frame.to_screen(*x, *y);
            hands.click(sx, sy, *button, *count)
        }
        Act::Type(t) => hands.type_text(t),
        Act::Key(k) => hands.key(k),
        Act::Scroll(a) => hands.scroll(*a),
        Act::Wait | Act::Done(_) | Act::Fail(_) => Ok(()),
    }
}

pub fn run_agent(
    task: &str,
    deps: &AgentDeps,
    rx: &Receiver<Control>,
    stop: &AtomicBool,
    pending: &AtomicBool,
    emit: &dyn Fn(Event),
) {
    let s = &deps.settings;
    if let Some(dir) = &s.debug_dir {
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::create_dir_all(dir);
    }
    if s.confirm_start
        && !ask(
            format!("Run this task? \"{task}\" Say approve or reject."),
            rx,
            stop,
            pending,
            s.approval_timeout,
            emit,
        )
    {
        emit(ev("stopped", "Cancelled. Nothing was done."));
        return;
    }
    emit(ev("running", format!("Started: {task}")));

    let mut history: Vec<String> = Vec::new();
    let mut bad_replies = 0;
    let mut last_problem;
    let mut repeat_warnings = 0;
    let mut expected_cursor: Option<(i32, i32)> = None;

    for n in 1..=s.max_steps {
        if stop.load(Ordering::SeqCst) {
            emit(ev("stopped", "Stopped."));
            return;
        }
        if let Some((ex, ey)) = expected_cursor {
            if let Ok((cx, cy)) = deps.hands.cursor() {
                if (cx - ex).abs() > s.move_tolerance || (cy - ey).abs() > s.move_tolerance {
                    emit(ev("stopped", "Stopped because you moved the mouse."));
                    return;
                }
            }
        }
        let frame = match deps.screen.capture() {
            Ok(f) => f,
            Err(e) => {
                emit(ev("failed", format!("Could not capture the screen: {e}")));
                return;
            }
        };
        let raw = match deps.brain.decide(task, &history, &frame) {
            Ok(r) => r,
            Err(e) => {
                emit(ev("failed", format!("Model error: {e}")));
                return;
            }
        };
        let step = match parse_step(&raw) {
            Ok(step) => {
                bad_replies = 0;
                step
            }
            Err(e) => {
                bad_replies += 1;
                let snippet: String = raw.trim().chars().take(100).collect();
                last_problem = format!("{e}. It said: {snippet}");
                if let Some(dir) = &s.debug_dir {
                    let _ = std::fs::create_dir_all(dir);
                    let mut text = std::fs::read_to_string(dir.join("steps.log")).unwrap_or_default();
                    text.push_str(&format!("step {n}: UNUSABLE ({e})\n  model said: {}\n", raw.trim()));
                    let _ = std::fs::write(dir.join("steps.log"), text);
                }
                history.push(format!("(your last reply was unusable: {e}; reply with one JSON action)"));
                if bad_replies >= 3 {
                    emit(ev("failed", format!("The model kept giving unusable answers. Last problem: {last_problem}")));
                    return;
                }
                continue;
            }
        };
        if let Some(dir) = &s.debug_dir {
            save_debug(dir, n, &frame, &raw, &step.act);
        }
        match &step.act {
            Act::Done(msg) => {
                emit(ev("done", msg.clone()));
                return;
            }
            Act::Fail(why) => {
                emit(ev("failed", why.clone()));
                return;
            }
            _ => {}
        }
        if step.risky || risky_key(&step.act) {
            let msg = format!("Allow this? {}. Say approve or reject.", describe(&step.act));
            if !ask(msg, rx, stop, pending, s.approval_timeout, emit) {
                emit(ev("stopped", "Stopped. That action was not approved."));
                return;
            }
        }
        // Stop the model going round in circles (e.g. clicking a taskbar icon that opens, then
        // minimises, the same app). Two identical actions in the last four are allowed; a third is not.
        let desc = describe(&step.act);
        let repeats = history.iter().rev().take(4).filter(|h| **h == desc).count();
        if repeats >= 2 && !matches!(step.act, Act::Wait) {
            repeat_warnings += 1;
            if repeat_warnings >= 2 {
                emit(ev("failed", format!("It got stuck repeating: {desc}")));
                return;
            }
            history.push(format!(
                "(you already did \"{desc}\" twice and it did not finish the task. Do something different. If the task is already complete, reply done)"
            ));
            continue;
        }
        emit(ev("running", format!("Step {n}: {desc}")));
        if let Err(e) = perform(deps.hands.as_ref(), &step.act, &frame) {
            emit(ev("failed", format!("Action failed: {e}")));
            return;
        }
        history.push(describe(&step.act));
        expected_cursor = deps.hands.cursor().ok();
        thread::sleep(s.settle);
    }
    emit(ev("failed", "Step limit reached before the task was finished."));
}

/// Draws a red cross at (x, y) on a PNG and returns the new PNG. Used for calibration.
pub fn annotate_png(png: &[u8], x: i32, y: i32) -> Result<Vec<u8>, String> {
    let mut img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (w, h) = (img.width() as i32, img.height() as i32);
    for d in -14i32..=14 {
        for (px, py) in [(x + d, y), (x, y + d), (x + d, y + 1), (x + 1, y + d)] {
            if px >= 0 && py >= 0 && px < w && py < h {
                img.put_pixel(px as u32, py as u32, image::Rgba([255, 0, 0, 255]));
            }
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn save_debug(dir: &std::path::Path, n: usize, frame: &Frame, raw: &str, act: &Act) {
    let png = match act {
        Act::Click { x, y, .. } => annotate_png(&frame.png, *x, *y).unwrap_or_else(|_| frame.png.clone()),
        _ => frame.png.clone(),
    };
    let _ = std::fs::write(dir.join(format!("step-{n:02}.png")), png);
    let log = dir.join("steps.log");
    let mut text = std::fs::read_to_string(&log).unwrap_or_default();
    text.push_str(&format!("step {n}: {}\n  model said: {}\n", describe(act), raw.trim()));
    let _ = std::fs::write(log, text);
}

struct RunGuard(Arc<AtomicBool>);
impl Drop for RunGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Starts, controls and stops one agent run at a time.
pub struct AgentHandle {
    running: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    tx: Mutex<Option<Sender<Control>>>,
}

impl Default for AgentHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentHandle {
    pub fn new() -> Self {
        AgentHandle {
            running: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(AtomicBool::new(false)),
            tx: Mutex::new(None),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Used by the tray menu.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn start(
        &self,
        task: String,
        deps: Arc<AgentDeps>,
        emit: Arc<dyn Fn(Event) + Send + Sync>,
    ) -> Result<String, String> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Err("An agent is already running. Say \"stop agent\" first.".into());
        }
        self.stop.store(false, Ordering::SeqCst);
        self.pending.store(false, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        *self.tx.lock().unwrap() = Some(tx);
        let guard = RunGuard(self.running.clone());
        let (stop, pending) = (self.stop.clone(), self.pending.clone());
        thread::spawn(move || {
            let _guard = guard;
            run_agent(&task, &deps, &rx, &stop, &pending, &*emit);
        });
        Ok("Agent starting".into())
    }

    pub fn control(&self, c: Control) -> Result<String, String> {
        if !self.is_running() {
            return Err("No agent is running.".into());
        }
        match c {
            Control::Stop => {
                self.stop.store(true, Ordering::SeqCst);
                Ok("Stopping the agent".into())
            }
            Control::Approve | Control::Reject => {
                if !self.pending.load(Ordering::SeqCst) {
                    return Err("Nothing is waiting for approval.".into());
                }
                if let Some(tx) = self.tx.lock().unwrap().as_ref() {
                    let _ = tx.send(c);
                }
                Ok(if c == Control::Approve { "Approved" } else { "Rejected" }.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeScreen;
    impl Screen for FakeScreen {
        fn capture(&self) -> Result<Frame, String> {
            Ok(Frame { png: vec![], img_w: 1260, img_h: 700, screen_w: 2520, screen_h: 1400 })
        }
    }

    #[derive(Default)]
    struct FakeHands {
        log: Mutex<Vec<String>>,
        /// When set, every cursor reading after the first one reports this spot
        /// (the user grabbed the mouse after the agent's last action).
        drift_to: Mutex<Option<(i32, i32)>>,
        reads: Mutex<u32>,
        last: Mutex<(i32, i32)>,
    }
    impl Hands for Arc<FakeHands> {
        fn click(&self, x: i32, y: i32, b: MouseButton, c: u8) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("click {x},{y} {b:?} x{c}"));
            *self.last.lock().unwrap() = (x, y);
            Ok(())
        }
        fn type_text(&self, t: &str) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("type {t}"));
            Ok(())
        }
        fn key(&self, k: &str) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("key {k}"));
            Ok(())
        }
        fn scroll(&self, a: i32) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("scroll {a}"));
            Ok(())
        }
        fn cursor(&self) -> Result<(i32, i32), String> {
            let mut reads = self.reads.lock().unwrap();
            *reads += 1;
            match (*self.drift_to.lock().unwrap(), *reads >= 2) {
                (Some(p), true) => Ok(p),
                _ => Ok(*self.last.lock().unwrap()),
            }
        }
    }

    struct Script(Mutex<Vec<String>>);
    impl Brain for Script {
        fn decide(&self, _t: &str, _h: &[String], _f: &Frame) -> Result<String, String> {
            let mut v = self.0.lock().unwrap();
            if v.is_empty() { Ok(r#"{"action":"wait"}"#.into()) } else { Ok(v.remove(0)) }
        }
    }

    fn deps(hands: &Arc<FakeHands>, script: &[&str], confirm_start: bool, max_steps: usize) -> AgentDeps {
        AgentDeps {
            screen: Box::new(FakeScreen),
            hands: Box::new(hands.clone()),
            brain: Box::new(Script(Mutex::new(script.iter().map(|s| s.to_string()).collect()))),
            settings: AgentSettings {
                max_steps,
                confirm_start,
                settle: Duration::from_millis(1),
                approval_timeout: Duration::from_secs(5),
                move_tolerance: 40,
                debug_dir: None,
            },
        }
    }

    /// Runs the agent, answering approval requests with `answers` in order.
    fn run(d: &AgentDeps, answers: Vec<Control>, stop: Arc<AtomicBool>) -> Vec<Event> {
        let (tx, rx) = mpsc::channel();
        let events = Mutex::new(Vec::new());
        let answers = Mutex::new(answers.into_iter());
        let pending = AtomicBool::new(false);
        let emit = |e: Event| {
            if e.status == "paused" {
                if let Some(a) = answers.lock().unwrap().next() {
                    tx.send(a).unwrap();
                }
            }
            events.lock().unwrap().push(e);
        };
        run_agent("test task", d, &rx, &stop, &pending, &emit);
        events.into_inner().unwrap()
    }

    fn last(ev: &[Event]) -> &str {
        ev.last().unwrap().status
    }

    #[test]
    fn happy_path_scales_clicks_to_the_real_screen() {
        let h = Arc::new(FakeHands::default());
        let d = deps(
            &h,
            &[
                r#"{"action":"click","x":630,"y":350}"#,
                r#"{"action":"type","text":"hello"}"#,
                r#"{"action":"key","keys":"enter"}"#,
                r#"{"action":"done","summary":"all good"}"#,
            ],
            false,
            10,
        );
        let ev = run(&d, vec![], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "done");
        assert_eq!(
            *h.log.lock().unwrap(),
            vec!["click 1260,700 Left x1", "type hello", "key enter"]
        );
    }

    #[test]
    fn start_confirmation_can_be_rejected_and_nothing_happens() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &[r#"{"action":"click","x":1,"y":1}"#], true, 10);
        let ev = run(&d, vec![Control::Reject], Arc::new(AtomicBool::new(false)));
        assert_eq!(ev[0].status, "paused");
        assert_eq!(last(&ev), "stopped");
        assert!(h.log.lock().unwrap().is_empty());
    }

    #[test]
    fn start_confirmation_approved_runs_the_task() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &[r#"{"action":"key","keys":"win"}"#, r#"{"action":"done"}"#], true, 10);
        let ev = run(&d, vec![Control::Approve], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "done");
        assert_eq!(h.log.lock().unwrap().len(), 1);
    }

    #[test]
    fn risky_actions_wait_for_approval() {
        let script = [r#"{"action":"click","x":10,"y":10,"risky":true}"#, r#"{"action":"done"}"#];
        let h = Arc::new(FakeHands::default());
        let ev = run(&deps(&h, &script, false, 10), vec![Control::Approve], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "done");
        assert_eq!(h.log.lock().unwrap().len(), 1);

        let h2 = Arc::new(FakeHands::default());
        let ev2 = run(&deps(&h2, &script, false, 10), vec![Control::Reject], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev2), "stopped");
        assert!(h2.log.lock().unwrap().is_empty(), "rejected action must not run");
    }

    #[test]
    fn dangerous_key_combos_always_need_approval() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &[r#"{"action":"key","keys":"Alt+F4"}"#], false, 10);
        let ev = run(&d, vec![Control::Reject], Arc::new(AtomicBool::new(false)));
        assert!(ev.iter().any(|e| e.status == "paused"));
        assert!(h.log.lock().unwrap().is_empty());
    }

    #[test]
    fn stop_flag_ends_the_run() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &[], false, 10);
        let ev = run(&d, vec![], Arc::new(AtomicBool::new(true)));
        assert_eq!(last(&ev), "stopped");
        assert!(h.log.lock().unwrap().is_empty());
    }

    #[test]
    fn step_limit_fails_cleanly() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &[], false, 3); // the fake model just says "wait" forever
        let ev = run(&d, vec![], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "failed");
        assert!(ev.last().unwrap().message.contains("Step limit"));
    }

    #[test]
    fn three_unusable_replies_fail() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &["blah", "still blah", "{nope"], false, 10);
        let ev = run(&d, vec![], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "failed");
        let msg = &ev.last().unwrap().message;
        assert!(msg.contains("Last problem") && msg.contains("{nope"), "the phone should see what the model said: {msg}");
    }

    #[test]
    fn going_in_circles_is_stopped_before_it_wastes_all_the_steps() {
        let h = Arc::new(FakeHands::default());
        let click = r#"{"action":"click","x":100,"y":100}"#;
        let d = deps(&h, &[click; 12], false, 12);
        let ev = run(&d, vec![], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "failed");
        assert!(ev.last().unwrap().message.contains("stuck repeating"));
        let clicks = h.log.lock().unwrap().iter().filter(|l| l.starts_with("click")).count();
        assert_eq!(clicks, 2, "only two identical clicks are ever performed");
    }

    #[test]
    fn wrapped_and_alternative_replies_are_understood() {
        let wrapped = r#"<tool_call>{"name":"computer_use","arguments":{"action":"left_click","coordinate":[10,20]}}</tool_call>"#;
        assert_eq!(parse_step(wrapped).unwrap().act, Act::Click { x: 10, y: 20, button: MouseButton::Left, count: 1 });
        assert_eq!(parse_step(r#"{"action":"terminate","status":"success"}"#).unwrap().act, Act::Done("Task complete".into()));
        assert!(matches!(parse_step(r#"{"action":"terminate","status":"failure"}"#).unwrap().act, Act::Fail(_)));
    }

    #[test]
    fn moving_the_mouse_yourself_stops_it() {
        let h = Arc::new(FakeHands::default());
        let d = deps(&h, &[r#"{"action":"click","x":630,"y":350}"#, r#"{"action":"click","x":10,"y":10}"#], false, 10);
        *h.drift_to.lock().unwrap() = Some((5, 5)); // user yanks the mouse away after the first action
        let ev = run(&d, vec![], Arc::new(AtomicBool::new(false)));
        assert_eq!(last(&ev), "stopped");
        assert!(ev.last().unwrap().message.contains("moved the mouse"));
        assert_eq!(h.log.lock().unwrap().len(), 1, "second click must not happen");
    }

    #[test]
    fn parser_is_tolerant() {
        let fenced = "Sure!\n```json\n{\"action\": \"click\", \"coordinate\": [100.4, 200.6]}\n```";
        assert_eq!(
            parse_step(fenced).unwrap().act,
            Act::Click { x: 100, y: 201, button: MouseButton::Left, count: 1 }
        );
        assert_eq!(parse_step(r#"{"action":"scroll","direction":"up","amount":2}"#).unwrap().act, Act::Scroll(-2));
        assert_eq!(parse_step(r#"{"action":"key","keys":["ctrl","l"]}"#).unwrap().act, Act::Key("ctrl+l".into()));
        assert!(parse_step(r#"{"action":"type","text":"x","risky":true}"#).unwrap().risky);
        assert_eq!(
            parse_step(r#"{"action":"double_click","x":1,"y":2}"#).unwrap().act,
            Act::Click { x: 1, y: 2, button: MouseButton::Left, count: 2 }
        );
        assert!(parse_step("no json here").is_err());
        assert!(parse_step(r#"{"action":"click"}"#).is_err());
        assert!(parse_step(r#"{"action":"format_disk"}"#).is_err());
    }

    #[test]
    fn handle_only_forwards_approval_while_something_is_pending() {
        let a = AgentHandle::new();
        assert!(a.control(Control::Stop).is_err(), "no agent running");

        let h = Arc::new(FakeHands::default());
        // a model that waits forever, with confirmation on, so it pauses at the start
        let d = Arc::new(deps(&h, &[], true, 100));
        let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        a.start("t".into(), d.clone(), Arc::new(move |e| sink.lock().unwrap().push(e))).unwrap();
        assert!(a.start("again".into(), d, Arc::new(|_| {})).is_err(), "only one at a time");

        let t = Instant::now();
        while !events.lock().unwrap().iter().any(|e| e.status == "paused") {
            assert!(t.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(a.control(Control::Approve).unwrap(), "Approved");
        a.control(Control::Stop).unwrap();
        let t = Instant::now();
        while a.is_running() {
            assert!(t.elapsed() < Duration::from_secs(3), "agent did not stop");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(a.control(Control::Approve).is_err());
    }

    #[test]
    fn risky_key_names_are_caught_in_several_spellings() {
        assert!(risky_key(&Act::Key("ALT + F4".into())));
        assert!(risky_key(&Act::Key("control+w".into())));
        assert!(risky_key(&Act::Key("ctrl+alt+delete".into())));
        assert!(!risky_key(&Act::Key("ctrl+l".into())));
        assert!(!risky_key(&Act::Type("delete".into())));
    }

    #[test]
    fn annotate_marks_the_click_point() {
        let mut img = image::RgbaImage::new(50, 40);
        for p in img.pixels_mut() {
            *p = image::Rgba([0, 0, 255, 255]);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let out = annotate_png(&png.into_inner(), 20, 20).unwrap();
        let back = image::load_from_memory(&out).unwrap().to_rgba8();
        assert_eq!(*back.get_pixel(20, 20), image::Rgba([255, 0, 0, 255]));
        assert_eq!(*back.get_pixel(0, 39), image::Rgba([0, 0, 255, 255]));
    }
}
