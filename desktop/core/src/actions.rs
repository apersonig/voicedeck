use crate::{commands::Action, config::Config, model};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::{collections::BTreeMap, process::Command};

/// Anything that can carry out an action. The server only talks to this trait,
/// which keeps it testable without touching the real keyboard.
pub trait Executor: Send + Sync {
    fn run(&self, action: &Action) -> Result<String, String>;
}

pub struct SystemExecutor {
    pub apps: BTreeMap<String, String>,
    pub model: model::ModelSettings,
}

impl SystemExecutor {
    pub fn from_config(cfg: &Config) -> Self {
        SystemExecutor {
            apps: cfg.apps.clone(),
            model: model::ModelSettings::from_config(cfg),
        }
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
        e.key(Key::Meta, Direction::Press).map_err(|e| e.to_string())?;
        e.key(Key::Unicode('d'), Direction::Click).map_err(|e| e.to_string())?;
        e.key(Key::Meta, Direction::Release).map_err(|e| e.to_string())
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
        e.key(Key::Meta, Direction::Press).map_err(|e| e.to_string())?;
        e.key(Key::PrintScr, Direction::Click).map_err(|e| e.to_string())?;
        e.key(Key::Meta, Direction::Release).map_err(|e| e.to_string())
    } else if cfg!(target_os = "macos") {
        let home = dirs::home_dir().ok_or("no home directory")?;
        let file = home
            .join("Desktop")
            .join(format!("voicedeck-{}.png", std::process::id()));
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
        Command::new(target).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}
