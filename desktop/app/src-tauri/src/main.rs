#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use deck_core::{
    commands, pairing, routines, server, update, Action, Config, Executor, PairState, PhoneInfo,
    Phones, SystemExecutor,
};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Emitter, Manager, WindowEvent,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

/// Live state of the phone server, shown in the window so a bind failure is not silent.
#[derive(Default)]
struct ServerState {
    listening: AtomicBool,
    error: Mutex<String>,
}

/// Allows one pairing sound at a time. The `Drop` guard releases the slot even if the player fails.
#[derive(Clone, Default)]
struct Pairing(Arc<AtomicBool>);

struct PairingDone(Arc<AtomicBool>);

impl Pairing {
    fn begin(&self) -> Option<PairingDone> {
        (!self.0.swap(true, Ordering::SeqCst)).then(|| PairingDone(self.0.clone()))
    }
}

impl Drop for PairingDone {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Serialize)]
struct Info {
    os: &'static str,
    port: u16,
    bind: String,
    token: String,
    config_path: String,
    macs: Vec<String>,
    listening: bool,
    server_error: String,
    address: String,
    lights_ready: bool,
    phones: Vec<PhoneInfo>,
}

#[tauri::command]
fn info(
    cfg: tauri::State<'_, Arc<Config>>,
    status: tauri::State<'_, Arc<ServerState>>,
    phones: tauri::State<'_, Arc<Phones>>,
) -> Info {
    Info {
        os: server::os_name(),
        port: cfg.port,
        bind: cfg.bind.clone(),
        token: cfg.token.clone(),
        config_path: Config::path().display().to_string(),
        macs: deck_core::net::mac_addresses(),
        listening: status.listening.load(Ordering::SeqCst),
        server_error: status.error.lock().unwrap().clone(),
        // 0.0.0.0 is not an address a phone can open. Show the one pairing would use.
        address: deck_core::net::reachable_address(
            &cfg.bind,
            cfg.port,
            deck_core::net::host_for_bind(&cfg.bind).as_deref(),
        ),
        lights_ready: cfg.lights.configured(),
        phones: phones.list(),
    }
}

#[tauri::command]
fn forget_phone(id: String, phones: tauri::State<'_, Arc<Phones>>) -> Result<String, String> {
    if phones.remove(&id) {
        Ok("Phone removed. It must pair again to connect.".into())
    } else {
        Err("That phone is no longer in the list.".into())
    }
}

#[tauri::command]
fn pair_phone(
    app: tauri::AppHandle,
    cfg: tauri::State<'_, Arc<Config>>,
    pair: tauri::State<'_, Arc<PairState>>,
    pairing_slot: tauri::State<'_, Pairing>,
) -> Result<String, String> {
    let done = pairing_slot
        .begin()
        .ok_or("The pairing sound is already playing. Wait for it to finish, then try again.")?;
    let host = deck_core::net::host_for_bind(&cfg.bind)
        .ok_or("Could not work out this PC's address. Is Tailscale running?")?;
    let wav = pairing::pairing_wav(&cfg, &pair, &host);
    let state = pair.inner().clone();
    std::thread::spawn(move || {
        // Hold the slot until the sound (and the confirmation) has finished.
        let _done = done;
        // The phone redeems its one-time code over the network as soon as it has decoded the sound.
        // That is the signal to stop playing and confirm.
        let played = pairing::play_wav_until(&wav, &|| state.is_paired());
        // The phone can finish decoding just after the last tone. Keep the slot and wait
        // up to 10 seconds for its code, so the window and the chime still confirm.
        if !state.is_paired() && played.is_ok() {
            for _ in 0..100 {
                if state.is_paired() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        if state.is_paired() {
            let _ = app.emit("paired", ());
            let _ = pairing::play_wav(&pairing::confirmation_wav());
        } else if let Err(e) = played {
            // Without this the window would say "playing" while nothing comes out.
            let _ = app.emit("pair-error", e);
        }
    });
    Ok(format!(
        "Playing the 56k pairing call for {host}. Hold the phone near the speakers. The phone gets its own token over the network after it hears the call. The phone app must be the same version."
    ))
}

#[derive(Serialize, Clone)]
struct UpdateInfo {
    current: String,
    latest: String,
    newer: bool,
    notes: String,
    page: String,
    has_installer: bool,
    has_apk: bool,
}

type Latest = Mutex<Option<update::Release>>;

fn lookup(cfg: &Config, current: &str) -> Result<(UpdateInfo, update::Release), String> {
    if cfg.update_token.trim().is_empty() {
        return Err("Add a GitHub token in Settings first. The repo is private, so updates can't be read without one.".into());
    }
    let r = update::latest(&cfg.update_repo, &cfg.update_token)?;
    let info = UpdateInfo {
        current: current.to_string(),
        latest: r.version().to_string(),
        newer: update::newer(r.version(), current),
        notes: r.notes.clone(),
        page: r.page.clone(),
        has_installer: r.exe.is_some(),
        has_apk: r.apk.is_some(),
    };
    Ok((info, r))
}

#[tauri::command]
fn app_version(app: tauri::AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
fn get_settings(cfg: tauri::State<'_, Arc<Config>>) -> Result<serde_json::Value, String> {
    serde_json::to_value(&**cfg).map_err(|e| e.to_string())
}

#[tauri::command]
fn save_settings(
    settings: serde_json::Value,
    cfg: tauri::State<'_, Arc<Config>>,
) -> Result<String, String> {
    let new = Config::from_settings(settings, &cfg)?;
    new.save()
        .map_err(|e| format!("Could not write the config file: {e}"))?;
    Ok("Saved. Restart VoiceDeck to apply the changes.".into())
}

#[tauri::command]
fn restart_app(app: tauri::AppHandle) {
    app.restart();
}

#[tauri::command]
fn list_commands(cfg: tauri::State<'_, Arc<Config>>) -> Vec<String> {
    let mut v = commands::phrases(&cfg);
    v.extend(commands::PHONE_LOCAL.map(String::from));
    v
}

#[tauri::command]
async fn speak_test(exec: tauri::State<'_, Arc<SystemExecutor>>) -> Result<String, String> {
    let exec = exec.inner().clone();
    tauri::async_runtime::spawn_blocking(move || exec.run(&Action::WhatTime))
        .await
        .map_err(|e| e.to_string())?
}

/// Runs one phrase from the Lights card, e.g. "lights blue". Other actions are refused.
#[tauri::command]
async fn light(
    phrase: String,
    cfg: tauri::State<'_, Arc<Config>>,
    exec: tauri::State<'_, Arc<SystemExecutor>>,
) -> Result<String, String> {
    let action =
        commands::parse(&phrase, &cfg).ok_or_else(|| format!("Unknown light command: {phrase}"))?;
    let is_light = matches!(
        action,
        Action::LightsOn
            | Action::LightsOff
            | Action::LightsBrighter
            | Action::LightsDimmer
            | Action::LightsColour(_)
            | Action::LightsWhite(_)
    );
    if !is_light {
        return Err(format!("Not a light command: {phrase}"));
    }
    let exec = exec.inner().clone();
    tauri::async_runtime::spawn_blocking(move || exec.run(&action))
        .await
        .map_err(|e| e.to_string())?
}

/// Names and online state of the configured lights, so a wrong device ID is easy to spot.
#[tauri::command]
async fn light_devices(
    exec: tauri::State<'_, Arc<SystemExecutor>>,
) -> Result<Vec<deck_core::lights::DeviceInfo>, String> {
    let exec = exec.inner().clone();
    tauri::async_runtime::spawn_blocking(move || exec.lights_devices())
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn check_update(
    app: tauri::AppHandle,
    cfg: tauri::State<'_, Arc<Config>>,
    latest: tauri::State<'_, Latest>,
) -> Result<UpdateInfo, String> {
    let (cfg, current) = (cfg.inner().clone(), app.package_info().version.to_string());
    let (info, release) = tauri::async_runtime::spawn_blocking(move || lookup(&cfg, &current))
        .await
        .map_err(|e| e.to_string())??;
    *latest.lock().unwrap() = Some(release);
    Ok(info)
}

/// Downloads the new Windows installer, starts it, and closes this app so it can be replaced.
#[tauri::command]
async fn install_update(
    app: tauri::AppHandle,
    cfg: tauri::State<'_, Arc<Config>>,
    latest: tauri::State<'_, Latest>,
) -> Result<(), String> {
    if !cfg!(target_os = "windows") {
        return Err("Automatic install is only available on Windows.".into());
    }
    let asset = latest
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|r| r.exe.clone())
        .ok_or("No installer in the latest release. Check for updates first.")?;
    let token = cfg.update_token.clone();
    let path = tauri::async_runtime::spawn_blocking(move || update::download(&asset, &token))
        .await
        .map_err(|e| e.to_string())??;
    std::process::Command::new(&path)
        .spawn()
        .map_err(|e| format!("Could not start the installer: {e}"))?;
    app.exit(0);
    Ok(())
}

/// Saves the phone app (.apk) from the latest release into Downloads, to copy to the phone.
#[tauri::command]
async fn download_apk(
    app: tauri::AppHandle,
    cfg: tauri::State<'_, Arc<Config>>,
    latest: tauri::State<'_, Latest>,
) -> Result<String, String> {
    let asset = latest
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|r| r.apk.clone())
        .ok_or("No phone app in the latest release.")?;
    let name = update::safe_name(&asset.name).ok_or("The release file has no usable name.")?;
    let token = cfg.update_token.clone();
    let downloads = app.path().download_dir().map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        let tmp = update::download(&asset, &token)?;
        let dest = downloads.join(&name);
        std::fs::copy(&tmp, &dest).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&tmp);
        Ok(format!("Saved to {}", dest.display()))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn main() {
    let cfg = Arc::new(Config::load_or_create().expect("could not load or create config"));
    let pair = Arc::new(PairState::new());
    let phones = Arc::new(Phones::load_or_create());

    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .manage(cfg.clone())
        .manage(pair.clone())
        .manage(phones.clone())
        .manage(Pairing::default())
        .manage(Latest::new(None))
        .invoke_handler(tauri::generate_handler![
            info,
            pair_phone,
            forget_phone,
            app_version,
            get_settings,
            save_settings,
            restart_app,
            list_commands,
            speak_test,
            light,
            light_devices,
            check_update,
            install_update,
            download_apk
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let _ = app.autolaunch().enable();

            let hub = Arc::new(deck_core::hub::Hub::new());
            let exec = Arc::new(SystemExecutor::from_config(&cfg, hub.clone()));
            let agent = exec.agent.clone();
            app.manage(exec.clone());
            let status = Arc::new(ServerState::default());
            app.manage(status.clone());

            // Look for updates shortly after start and then every six hours; tell the window and the phone once per version.
            if cfg.check_updates && !cfg.update_token.trim().is_empty() {
                let (handle, cfg2, hub2) = (app.handle().clone(), cfg.clone(), hub.clone());
                tauri::async_runtime::spawn(async move {
                    let mut told = String::new();
                    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                    loop {
                        let (c, current) = (cfg2.clone(), handle.package_info().version.to_string());
                        if let Ok(Ok((info, release))) = tauri::async_runtime::spawn_blocking(move || lookup(&c, &current)).await {
                            if info.newer && told != info.latest {
                                told = info.latest.clone();
                                *handle.state::<Latest>().lock().unwrap() = Some(release);
                                let _ = handle.emit("update-available", info.clone());
                                hub2.send(serde_json::json!({"type":"update","version":info.latest,"message":format!("VoiceDeck {} is available", info.latest)}).to_string());
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
                    }
                });
            }
            // Time routines. A minute is handled once; a slow routine can delay the next check.
            {
                let (exec, cfg) = (exec.clone(), cfg.clone());
                std::thread::spawn(move || {
                    let mut last = String::new();
                    loop {
                        let now = chrono::Local::now();
                        let stamp = now.format("%Y-%m-%d %H:%M").to_string();
                        if stamp != last {
                            last = stamp;
                            for (key, text) in &cfg.routines {
                                if key.trim().eq_ignore_ascii_case("connect")
                                    || key.trim().eq_ignore_ascii_case("unlock")
                                {
                                    continue;
                                }
                                let Ok(Some(schedule)) = routines::Schedule::parse(key) else {
                                    continue;
                                };
                                if schedule.matches(&now) {
                                    let action = commands::parse(text, &cfg)
                                        .unwrap_or_else(|| Action::Custom(text.clone()));
                                    let _ = exec.run(&action);
                                }
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_secs(20));
                    }
                });
            }
            // Windows unlock routine. PowerShell watches the input desktop and prints one line
            // when the lock screen goes away. It is restarted if it exits.
            #[cfg(target_os = "windows")]
            {
                use std::io::{BufRead, BufReader};
                use std::os::windows::process::CommandExt;
                use std::process::{Command, Stdio};
                let (exec, cfg) = (exec.clone(), cfg.clone());
                std::thread::spawn(move || {
                    let script = r#"Add-Type @'
using System;
using System.Runtime.InteropServices;
public class VoiceDeckDesk {
  [DllImport("user32.dll", SetLastError=true)] public static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
  [DllImport("user32.dll")] public static extern bool CloseDesktop(IntPtr h);
}
'@
$locked = $false
while ($true) {
  $h = [VoiceDeckDesk]::OpenInputDesktop(0, $false, 0x0001)
  $now = ($h -eq [IntPtr]::Zero)
  if ($h -ne [IntPtr]::Zero) { [void][VoiceDeckDesk]::CloseDesktop($h) }
  if ($locked -and -not $now) { [Console]::Out.WriteLine('unlock'); [Console]::Out.Flush() }
  $locked = $now
  Start-Sleep -Seconds 2
}"#;
                    loop {
                        let Ok(mut child) = Command::new("powershell")
                            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
                            .stdout(Stdio::piped())
                            .creation_flags(0x0800_0000)
                            .spawn()
                        else {
                            std::thread::sleep(std::time::Duration::from_secs(30));
                            continue;
                        };
                        if let Some(out) = child.stdout.take() {
                            for line in BufReader::new(out).lines().map_while(Result::ok) {
                                if line.trim() != "unlock" {
                                    continue;
                                }
                                if let Some(text) = cfg.routines.get("unlock") {
                                    let action = commands::parse(text, &cfg)
                                        .unwrap_or_else(|| Action::Custom(text.clone()));
                                    let _ = exec.run(&action);
                                }
                            }
                        }
                        let _ = child.wait();
                        std::thread::sleep(std::time::Duration::from_secs(30));
                    }
                });
            }
            let c = cfg.clone();
            let p = pair.clone();
            let st = status.clone();
            let ph = phones.clone();
            tauri::async_runtime::spawn(async move {
                match tokio::net::TcpListener::bind((c.bind.as_str(), c.port)).await {
                    Ok(listener) => {
                        st.listening.store(true, Ordering::SeqCst);
                        if let Err(e) = server::serve(listener, c, exec, p, hub, ph).await {
                            *st.error.lock().unwrap() = e.to_string();
                            st.listening.store(false, Ordering::SeqCst);
                        }
                    }
                    Err(e) => {
                        *st.error.lock().unwrap() = e.to_string();
                        eprintln!("cannot listen on port {}: {e}", c.port);
                    }
                }
            });

            let show = MenuItem::with_id(app, "show", "Pair a phone / info", true, None::<&str>)?;
            let stop = MenuItem::with_id(app, "stop_agent", "Stop agent", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit VoiceDeck", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &stop, &quit])?;
            TrayIconBuilder::new()
                .icon(app.default_window_icon().expect("missing icon").clone())
                .tooltip("VoiceDeck")
                .menu(&menu)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "stop_agent" => agent.request_stop(),
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps the server running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running VoiceDeck");
}
