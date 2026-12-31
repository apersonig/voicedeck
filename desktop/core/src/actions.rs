use crate::{
    agent::{AgentDeps, AgentHandle, AgentSettings, Control},
    commands::Action,
    config::Config,
    hub::Hub,
    lights::LightCmd,
    model,
};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::{
    collections::BTreeMap,
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

/// Anything that can carry out an action. The server only talks to this trait,
/// which keeps it testable without touching the real keyboard.
pub trait Executor: Send + Sync {
    fn run(&self, action: &Action) -> Result<String, String>;
}

pub struct SystemExecutor {
    pub apps: BTreeMap<String, String>,
    pub model: model::ModelSettings,
    pub agent: Arc<AgentHandle>,
    pub hub: Arc<Hub>,
    jarvis_sound: std::path::PathBuf,
    lights: crate::lights::Lights,
    tts_command: String,
    piper: Option<(String, String)>,
    speak_replies: bool,
    agent_sass: bool,
    agent_settings: AgentSettings,
    /// One cancel flag per running timer. "stop" flips them all.
    timers: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
    /// For "do:" responses: the same config without custom prompts, so a prompt can't trigger itself.
    plain: Config,
}

impl SystemExecutor {
    pub fn from_config(cfg: &Config, hub: Arc<Hub>) -> Self {
        let defaults = AgentSettings::default();
        SystemExecutor {
            apps: cfg.apps.clone(),
            model: model::ModelSettings::from_config(cfg),
            agent: Arc::new(AgentHandle::new()),
            hub,
            lights: crate::lights::Lights::new(cfg.lights.clone()),
            tts_command: cfg.tts_command.trim().to_string(),
            plain: Config {
                custom: vec![],
                ..cfg.clone()
            },
            speak_replies: cfg.speak_replies,
            agent_sass: cfg.agent_sass,
            timers: Arc::new(Mutex::new(Vec::new())),
            // piper_exe may be left empty when `pip install piper-tts` put "piper" on the PATH.
            piper: (!cfg.piper_model.trim().is_empty()).then(|| {
                let exe = cfg.piper_exe.trim();
                (
                    if exe.is_empty() { "piper" } else { exe }.to_string(),
                    cfg.piper_model.trim().to_string(),
                )
            }),
            jarvis_sound: std::path::Path::new(&cfg.ready_sound).with_file_name("jarvis.mp3"),
            agent_settings: AgentSettings {
                max_steps: cfg.agent_max_steps,
                confirm_start: cfg.agent_confirm_start,
                debug_dir: cfg
                    .agent_debug
                    .then(|| std::env::temp_dir().join("voicedeck-agent")),
                ..defaults
            },
        }
    }

    /// Names and online state of the configured lights, for the PC window.
    pub fn lights_devices(&self) -> Result<Vec<crate::lights::DeviceInfo>, String> {
        self.lights.devices()
    }

    /// Runs a user-defined response.
    fn custom(&self, response: &str) -> Result<String, String> {
        let r = response.trim();
        let lower = r.to_lowercase();
        if let Some(task) = lower.strip_prefix("agent:").map(|_| r[6..].trim()) {
            if task.is_empty() {
                return Err("The screen-agent task is empty. Add it after \"agent:\".".into());
            }
            return self.start_agent(task);
        }
        if lower.starts_with("do:") {
            let mut done = Vec::new();
            for part in split_chain(&r[3..]) {
                done.push(self.chain_step(&part)?);
            }
            return Ok(done.join("; "));
        }
        if audio_path(r).is_some() {
            return self.play_file(r);
        }
        speak(r, &self.tts_command, self.piper.as_ref()).map(|_| r.to_string())
    }

    fn play_file(&self, path: &str) -> Result<String, String> {
        let p = std::path::Path::new(path.trim().trim_matches('"'));
        model::play_sound(p).map(|_| "Played the sound".into())
    }

    /// One step of a "do:" chain: say:, play:, wait: or any ordinary command.
    fn chain_step(&self, part: &str) -> Result<String, String> {
        let lower = part.to_lowercase();
        if lower.starts_with("say:") {
            let text = part[4..].trim();
            return speak(text, &self.tts_command, self.piper.as_ref())
                .map(|_| format!("Said: {text}"));
        }
        if lower.starts_with("play:") {
            return self.play_file(&part[5..]);
        }
        if lower.starts_with("wait:") {
            let secs: f32 = part[5..]
                .trim()
                .trim_end_matches('s')
                .trim()
                .parse()
                .map_err(|_| format!("\"{part}\": wait needs a number of seconds"))?;
            std::thread::sleep(std::time::Duration::from_secs_f32(secs.clamp(0.0, 60.0)));
            return Ok(format!("Waited {secs} s"));
        }
        let action = crate::commands::parse(part, &self.plain)
            .ok_or(format!("\"{part}\" is not a command"))?;
        self.run(&action)
    }

    /// Waits on a background thread, rings the PC and pushes a notification to every phone.
    fn start_timer(&self, seconds: u64, label: &str) -> Result<String, String> {
        if seconds == 0 || seconds > 24 * 3600 {
            return Err("A timer must be between 1 second and 24 hours.".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.timers.lock().unwrap().push(cancel.clone());
        let (hub, message) = (self.hub.clone(), label.to_string());
        std::thread::spawn(move || {
            // 250 ms steps keep the wakeups low and make "stop" quick.
            for _ in 0..seconds * 4 {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            let _ = ring();
            hub.send(
                serde_json::json!({"type":"notify","title":"Timer","message":message}).to_string(),
            );
        });
        Ok(format!("{label} set"))
    }

    fn stop(&self) -> Result<String, String> {
        for cancel in self.timers.lock().unwrap().drain(..) {
            cancel.store(true, Ordering::SeqCst);
        }
        // An idle agent returns an error; stopping timers alone is still a success.
        let _ = self.agent.control(Control::Stop);
        Ok("Stopped".into())
    }

    /// Returns the sentence as the result, and speaks it when spoken replies are on.
    fn say_now(&self, text: String) -> Result<String, String> {
        if self.speak_replies {
            if let Err(e) = speak(&text, &self.tts_command, self.piper.as_ref()) {
                return Ok(format!("{text} (no voice: {e})"));
            }
        }
        Ok(text)
    }

    fn start_agent(&self, task: &str) -> Result<String, String> {
        model::check_ready(&self.model)?;
        let deps = Arc::new(AgentDeps::real(&self.model, self.agent_settings.clone()));
        let hub = self.hub.clone();
        let (sass, custom, piper) = (
            self.agent_sass,
            self.tts_command.clone(),
            self.piper.clone(),
        );
        self.agent.start(
            task.to_string(),
            deps,
            Arc::new(move |e| {
                // Moving the mouse mid-task stops the agent, and it lets you know it noticed.
                if sass && e.status == "stopped" && e.message.contains("moved the mouse") {
                    let line = SASS[rand::random::<usize>() % SASS.len()];
                    let (custom, piper) = (custom.clone(), piper.clone());
                    std::thread::spawn(move || {
                        let _ = speak(line, &custom, piper.as_ref());
                    });
                }
                hub.send(e.to_json())
            }),
        )
    }
}

impl Executor for SystemExecutor {
    fn run(&self, action: &Action) -> Result<String, String> {
        use Action::*;
        match action {
            PlayPause => key(Key::MediaPlayPause).map(|_| "Play/pause".into()),
            Next => key(Key::MediaNextTrack).map(|_| "Next track".into()),
            Previous => key(Key::MediaPrevTrack).map(|_| "Previous track".into()),
            VolumeUp => keys(Key::VolumeUp, 5).map(|_| "Volume up".into()),
            VolumeDown => keys(Key::VolumeDown, 5).map(|_| "Volume down".into()),
            Mute => key(Key::VolumeMute).map(|_| "Mute toggled".into()),
            Lock => lock().map(|_| "Locked".into()),
            DisplayOff => display_off().map(|_| "Screen off".into()),
            Sleep => sleep().map(|_| "Sleeping".into()),
            ShowDesktop => show_desktop().map(|_| "Desktop shown".into()),
            Screenshot => screenshot().map(|_| "Screenshot taken".into()),
            CloseAll => close_all().map(|_| "Asked all windows to close".into()),
            LoadModel => model::load(&self.model),
            UnloadModel => model::unload(&self.model),
            Agent(task) => self.start_agent(task),
            Describe => {
                model::check_ready(&self.model)?;
                let text = crate::agent_io::describe_screen(&self.model)?;
                if self.speak_replies {
                    // Read it out in the background so the answer reaches the phone straight away.
                    let (words, custom, piper) =
                        (text.clone(), self.tts_command.clone(), self.piper.clone());
                    std::thread::spawn(move || {
                        let _ = speak(&words, &custom, piper.as_ref());
                    });
                }
                Ok(text)
            }
            WhatTime => self.say_now(chrono::Local::now().format("It is %-I:%M %p").to_string()),
            WhatDate => self.say_now(chrono::Local::now().format("It is %A, %B %-d").to_string()),
            VolumeUpBit => nudge_volume(true).map(|_| "Volume up a bit".into()),
            VolumeDownBit => nudge_volume(false).map(|_| "Volume down a bit".into()),
            SetVolume(n) => set_volume(*n).map(|_| format!("Volume {n}")),
            LightsOn => self.lights.run(LightCmd::On),
            LightsOff => self.lights.run(LightCmd::Off),
            LightsBrighter => self.lights.run(LightCmd::Brighter),
            LightsDimmer => self.lights.run(LightCmd::Dimmer),
            LightsColour(name) => {
                let hue = crate::lights::colour_hue(name).ok_or("unknown colour")?;
                self.lights.run(LightCmd::Colour(hue))
            }
            LightsWhite(n) => self.lights.run(LightCmd::White(*n)),
            LightsNamed(name, cmd) => self.lights.run_named(name, *cmd),
            LightsPercent(n) => self.lights.run(LightCmd::Brightness(*n)),
            Timer { seconds, label } => self.start_timer(*seconds, label),
            Stop => self.stop(),
            Type(text) => type_text(text),
            Kill(target) => {
                speak(
                    &format!("killing {target}"),
                    &self.tts_command,
                    self.piper.as_ref(),
                )?;
                model::play_sound(&self.jarvis_sound).map(|_| format!("Killed {target}"))
            }
            Custom(response) => self.custom(response),
            Jarvis => model::play_sound(&self.jarvis_sound).map(|_| "Played jarvis.mp3".into()),
            AgentStop => self.agent.control(Control::Stop),
            Approve => self.agent.control(Control::Approve),
            Reject => self.agent.control(Control::Reject),
            OpenApp(name) => {
                let target = self.apps.get(name).ok_or("unknown app")?;
                open_app(target).map(|_| format!("Opened {name}"))
            }
        }
    }
}

fn enigo() -> Result<Enigo, String> {
    Enigo::new(&Settings::default()).map_err(|e| format!("input unavailable: {e}"))
}

/// Types shared text into the window that has focus.
fn type_text(text: &str) -> Result<String, String> {
    let text = text.trim_end_matches('\0');
    if text.trim().is_empty() {
        return Err("There is no text to type.".into());
    }
    let count = text.chars().count();
    if count > 8000 {
        return Err("That text is too long. Share 8000 characters or fewer.".into());
    }
    let mut e = enigo()?;
    e.text(text)
        .map_err(|e| format!("could not type the text: {e}"))?;
    Ok(format!("Typed {count} characters"))
}

/// A short ring for a finished timer. Windows uses a system WAV when it exists; the console
/// beep is the fallback, because many laptops have no PC speaker.
fn ring() -> Result<(), String> {
    if cfg!(target_os = "windows") {
        let wav = std::path::Path::new(r"C:\Windows\Media\Alarm01.wav");
        if wav.exists() {
            return crate::model::play_sound(wav);
        }
        let script = "1..3 | ForEach-Object { [console]::beep(880,250); Start-Sleep -Milliseconds 120; [console]::beep(1320,350); Start-Sleep -Milliseconds 180 }";
        run(Command::new("powershell").args(["-NoProfile", "-Command", script]))
    } else if cfg!(target_os = "macos") {
        run(Command::new("afplay").arg("/System/Library/Sounds/Glass.aiff"))
    } else {
        run(Command::new("sh").args(["-c", "printf '\\a'; sleep 1"]))
    }
}

fn key(k: Key) -> Result<(), String> {
    keys(k, 1)
}

fn keys(k: Key, times: usize) -> Result<(), String> {
    let mut e = enigo()?;
    for _ in 0..times {
        e.key(k, Direction::Click).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Speaks text through the PC speakers and waits until it has finished.
/// The text is passed in an environment variable so it can never be read as a command.
fn speak(text: &str, custom: &str, piper: Option<&(String, String)>) -> Result<(), String> {
    let clean: String = text
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || "'-.,".contains(*c))
        .take(80)
        .collect();
    let mut cmd;
    if let Some((exe, model)) = piper {
        return speak_piper(exe, model, &clean);
    }
    if !custom.is_empty() {
        return speak_with(custom, &clean);
    }
    if cfg!(target_os = "windows") {
        cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-Command",
            "Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak($env:VOICEDECK_TTS)",
        ]);
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("say");
        cmd.arg(&clean);
    } else {
        return Err("speech is only supported on Windows and macOS".into());
    }
    cmd.env("VOICEDECK_TTS", &clean);
    run(&mut cmd)
}

/// Piper: turns the text into a wav file, then plays it and waits.
fn speak_piper(exe: &str, model: &str, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    // Two answers can be spoken at once (a screen description and a reply), so every call needs
    // its own file or one overwrites the other while it is playing.
    static SAY_FILES: AtomicUsize = AtomicUsize::new(0);
    let out = std::env::temp_dir().join(format!(
        "voicedeck-say-{}-{}.wav",
        std::process::id(),
        SAY_FILES.fetch_add(1, Ordering::Relaxed)
    ));
    let mut cmd = Command::new(exe);
    cmd.args(["--model", model, "-f"]).arg(&out);
    // Piper looks for its espeak data next to itself.
    if let Some(dir) = std::path::Path::new(exe)
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
    {
        cmd.current_dir(dir);
    }
    quiet(&mut cmd);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start piper ({exe}): {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(format!("{text}\n").as_bytes());
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&out);
        let msg = String::from_utf8_lossy(&output.stderr);
        let last = msg
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no details");
        return Err(format!("piper failed: {last}"));
    }
    let wav = std::fs::read(&out).map_err(|e| format!("piper made no audio: {e}"));
    let _ = std::fs::remove_file(&out);
    crate::pairing::play_wav(&wav?)
}

/// Runs the user's own speech program. The text never becomes part of the command line.
fn speak_with(command: &str, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut cmd;
    if cfg!(target_os = "windows") {
        cmd = Command::new("cmd");
        cmd.args(["/C", command]);
    } else {
        cmd = Command::new("sh");
        cmd.args(["-c", command]);
    }
    quiet(&mut cmd);
    cmd.env("VOICEDECK_TTS", text).stdin(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start tts_command: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes()); // closing stdin lets the program see the end
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("tts_command exited with {status}"))
    }
}

const SASS: [&str; 5] = [
    "Hey! I was using that.",
    "Do you mind? I'm working here.",
    "Rude. Fine, I'll stop.",
    "Seriously? Hands off the mouse.",
    "Wow. You could have just said stop.",
];

/// The path if the text names an audio file.
fn audio_path(text: &str) -> Option<&std::path::Path> {
    let path = std::path::Path::new(text.trim().trim_matches('"'));
    let ext = path.extension()?.to_str()?.to_lowercase();
    matches!(ext.as_str(), "mp3" | "wav" | "m4a" | "wma").then_some(path)
}

/// Steps of a "do:" response. Separated by semicolons if there are any (so spoken text may contain
/// commas), otherwise by commas: "lights off, volume thirty".
fn split_chain(text: &str) -> Vec<String> {
    let sep: &[char] = if text.contains(';') { &[';'] } else { &[','] };
    text.split(sep)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// One small step: a single volume key press on Windows (2 %), 2 points on macOS.
fn nudge_volume(up: bool) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        let sign = if up { "+" } else { "-" };
        let script =
            format!("set volume output volume ((output volume of (get volume settings)) {sign} 2)");
        run(Command::new("osascript").args(["-e", &script]))
    } else {
        key(if up { Key::VolumeUp } else { Key::VolumeDown })
    }
}

/// Exact volume. Windows has no key for it, so drop to zero (50 steps of 2 %) and climb back up.
fn set_volume(level: u8) -> Result<(), String> {
    let level = level.min(100);
    if cfg!(target_os = "macos") {
        run(Command::new("osascript").args(["-e", &format!("set volume output volume {level}")]))
    } else {
        keys(Key::VolumeDown, 50)?;
        keys(Key::VolumeUp, (level / 2) as usize)
    }
}

/// Keeps helper processes from flashing a console window on Windows.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn run(cmd: &mut Command) -> Result<(), String> {
    quiet(cmd);
    let status = cmd.status().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("command exited with {status}"))
    }
}

#[cfg(target_os = "windows")]
fn lock() -> Result<(), String> {
    run(Command::new("rundll32.exe").args(["user32.dll,LockWorkStation"]))
}
#[cfg(target_os = "macos")]
fn lock() -> Result<(), String> {
    // Locks immediately when "require password after sleep" is set to immediately.
    run(Command::new("pmset").arg("displaysleepnow"))
}
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn lock() -> Result<(), String> {
    run(Command::new("loginctl").arg("lock-session"))
}

#[cfg(target_os = "windows")]
fn display_off() -> Result<(), String> {
    let script = r#"Add-Type -Name W -Namespace N -MemberDefinition '[DllImport("user32.dll")] public static extern int SendMessage(int h,int m,int w,int l);'; [N.W]::SendMessage(-1,0x0112,0xF170,2) | Out-Null"#;
    run(Command::new("powershell").args(["-NoProfile", "-Command", script]))
}
#[cfg(target_os = "macos")]
fn display_off() -> Result<(), String> {
    run(Command::new("pmset").arg("displaysleepnow"))
}
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn display_off() -> Result<(), String> {
    run(Command::new("xset").args(["dpms", "force", "off"]))
}

#[cfg(target_os = "windows")]
fn sleep() -> Result<(), String> {
    // Note: sleeps, but hibernates instead if hibernation is enabled and
    // "powercfg /hibernate off" has not been run.
    run(Command::new("rundll32.exe").args(["powrprof.dll,SetSuspendState", "0,1,0"]))
}
#[cfg(target_os = "macos")]
fn sleep() -> Result<(), String> {
    run(Command::new("pmset").arg("sleepnow"))
}
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn sleep() -> Result<(), String> {
    run(Command::new("systemctl").arg("suspend"))
}

fn show_desktop() -> Result<(), String> {
    if cfg!(target_os = "windows") {
        let mut e = enigo()?;
        e.key(Key::Meta, Direction::Press)
            .map_err(|e| e.to_string())?;
        e.key(Key::Unicode('d'), Direction::Click)
            .map_err(|e| e.to_string())?;
        e.key(Key::Meta, Direction::Release)
            .map_err(|e| e.to_string())
    } else {
        Err("show desktop is only supported on Windows".into())
    }
}

/// Politely asks every app window to close, so apps with unsaved work still prompt you.
/// Leaves the desktop shell and VoiceDeck itself alone.
#[cfg(target_os = "windows")]
fn close_all() -> Result<(), String> {
    let script = "Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and @('explorer','voicedeck','ApplicationFrameHost','TextInputHost','SystemSettings','ShellExperienceHost','SearchHost','StartMenuExperienceHost') -notcontains $_.ProcessName } | ForEach-Object { [void]$_.CloseMainWindow() }";
    run(Command::new("powershell").args(["-NoProfile", "-Command", script]))
}
#[cfg(not(target_os = "windows"))]
fn close_all() -> Result<(), String> {
    Err("close all windows is only supported on Windows".into())
}

fn screenshot() -> Result<(), String> {
    if cfg!(target_os = "windows") {
        // Win+PrintScreen saves a PNG to Pictures\Screenshots.
        let mut e = enigo()?;
        e.key(Key::Meta, Direction::Press)
            .map_err(|e| e.to_string())?;
        e.key(Key::PrintScr, Direction::Click)
            .map_err(|e| e.to_string())?;
        e.key(Key::Meta, Direction::Release)
            .map_err(|e| e.to_string())
    } else if cfg!(target_os = "macos") {
        let home = dirs::home_dir().ok_or("no home directory")?;
        // A counter keeps two screenshots taken in the same second from overwriting each other.
        static SHOTS: AtomicUsize = AtomicUsize::new(0);
        let file = home.join("Desktop").join(format!(
            "voicedeck-{}-{}.png",
            chrono::Local::now().format("%Y%m%d-%H%M%S"),
            SHOTS.fetch_add(1, Ordering::Relaxed)
        ));
        run(Command::new("screencapture").arg("-x").arg(file))
    } else {
        Err("screenshot is not supported on this OS".into())
    }
}

fn open_app(target: &str) -> Result<(), String> {
    // `target` always comes from the local config file, never from speech.
    #[cfg(target_os = "windows")]
    {
        run(Command::new("cmd").args(["/C", "start", "", target]))
    }
    #[cfg(target_os = "macos")]
    {
        run(Command::new("open").args(["-a", target]))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Command::new(target)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod chain_tests {
    use super::split_chain;

    #[test]
    fn chains_split_on_commas_and_semicolons() {
        assert_eq!(
            split_chain(" lights off, volume thirty,, show desktop "),
            vec!["lights off", "volume thirty", "show desktop"]
        );
        assert_eq!(
            split_chain("open spotify; say: Opening spotify, and playing your playlist.; play: C:\\a\\vinyl.mp3; play pause"),
            vec!["open spotify", "say: Opening spotify, and playing your playlist.", "play: C:\\a\\vinyl.mp3", "play pause"]
        );
        assert!(super::audio_path("\"C:\\x\\vinyl.MP3\"").is_some());
        assert!(super::audio_path("hello there").is_none());
        assert!(split_chain("  ").is_empty());
    }
}
