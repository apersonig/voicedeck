#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use deck_core::{pairing, server, Config, PairState, SystemExecutor};
use serde::Serialize;
use std::sync::Arc;
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Manager, WindowEvent,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

#[derive(Serialize)]
struct Info {
    os: &'static str,
    port: u16,
    token: String,
    config_path: String,
}

#[tauri::command]
fn info(cfg: tauri::State<'_, Arc<Config>>) -> Info {
    Info {
        os: server::os_name(),
        port: cfg.port,
        token: cfg.token.clone(),
        config_path: Config::path().display().to_string(),
    }
}

#[tauri::command]
fn pair_phone(
    cfg: tauri::State<'_, Arc<Config>>,
    pair: tauri::State<'_, Arc<PairState>>,
) -> Result<String, String> {
    let host = pairing::detect_host()
        .ok_or("Could not work out this PC's address. Is Tailscale running?")?;
    let wav = pairing::pairing_wav(&cfg, &pair, &host, 3);
    std::thread::spawn(move || {
        let _ = pairing::play_wav(&wav);
    });
    Ok(format!(
        "Playing the pairing sound for {host}. Hold the phone near the speakers. The code works once, for 2 minutes."
    ))
}

fn main() {
    let cfg = Arc::new(Config::load_or_create().expect("could not load or create config"));
    let pair = Arc::new(PairState::new());

    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .manage(cfg.clone())
        .manage(pair.clone())
        .invoke_handler(tauri::generate_handler![info, pair_phone])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let _ = app.autolaunch().enable();

            let hub = Arc::new(deck_core::hub::Hub::new());
            let exec = Arc::new(SystemExecutor::from_config(&cfg, hub.clone()));
            let agent = exec.agent.clone();
            let c = cfg.clone();
            let p = pair.clone();
            tauri::async_runtime::spawn(async move {
                match tokio::net::TcpListener::bind((c.bind.as_str(), c.port)).await {
                    Ok(listener) => {
                        let _ = server::serve(listener, c, exec, p, hub).await;
                    }
                    Err(e) => eprintln!("cannot listen on port {}: {e}", c.port),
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
