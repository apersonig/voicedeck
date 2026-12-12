# VoiceDeck

Hands-free control of your PC from a GrapheneOS phone.

- `android/`: Kotlin app. Runs as a foreground service, listens offline for a wake phrase and then a command (Vosk, no Google services), forwards the recognised text to the PC, and buzzes plus notifies you when the microphone is off.
- `desktop/`: Rust core plus a Tauri tray app for Windows and macOS. Receives commands over a WebSocket and runs media keys and system actions.

Audio never leaves the phone. Only the recognised command text is sent, and only to hosts you configure.

## Status of this code

| Part | Verified |
| --- | --- |
| `desktop/core` (parser, config, WebSocket server, auth) | Unit and integration tests pass (`cargo test`) on Linux |
| Windows and macOS action code in `desktop/core/src/actions.rs` | Written, **not compiled or run** on those systems |
| `desktop/app` (Tauri tray shell) | Written, **not compiled** |
| `android/` mic-off decision logic (`MicLogic.kt`) | Compiled and checked with kotlinc |
| Rest of the Android app | Written, **not compiled or run** |

Expect a few small build errors on the first compile. Paste them back and they are quick to fix.

## 1. Desktop app (Windows, and macOS in the same repo)

Install Rust and the Tauri prerequisites for your OS (https://tauri.app/start/prerequisites/), then:

```
cd desktop/core && cargo test          # sanity check
cargo install tauri-cli --version "^2"
cd ../app && cargo tauri build
```

On first launch it creates a config file and generates a token, then sits in the tray. Open the tray menu, choose "Pairing info", and copy the token. It also registers itself to start at login.

Config location: `%APPDATA%\voicedeck\config.json` on Windows, `~/Library/Application Support/voicedeck/config.json` on macOS. Edit `apps` to choose what "open <name>" can launch. Only entries in that list can ever be launched.

Built-in voice commands: play, pause, resume, next, previous, skip, volume up/down, louder, quieter, mute, unmute, lock, screen off, sleep computer, show desktop (Windows only), screenshot, and "open <app>".

macOS: the first time a key press is sent, grant the app Accessibility access in System Settings > Privacy & Security. Lock uses `pmset displaysleepnow`, which locks immediately only if "Require password after screen saver begins" is set to immediately.

Windows: "sleep computer" will hibernate instead if hibernation is enabled. Run `powercfg /hibernate off` if you want true sleep.

## 2. Reaching the PC from the phone (dual boot)

Install Tailscale on the phone and on both the Windows and macOS installs. Each OS shows up as its own machine, for example `desk-win` and `desk-mac`. In the phone app, enter both names in "PC hosts". The phone tries them in turn and connects to whichever OS is booted. The token is the same file-based secret on each OS, so copy the token from each (they are generated separately).

Traffic travels inside the Tailscale tunnel, which is encrypted. The WebSocket itself is plain `ws://`, so do not use this over untrusted Wi-Fi without Tailscale. To refuse non-tailnet connections entirely, set `bind` in the config to the machine's Tailscale IP.

## 3. Android app

Requirements: Android Studio (current stable), JDK 17.

```
cd android
python scripts/fetch_model.py      # downloads the offline speech model into app/src/main/assets/model
```

Open `android/` in Android Studio, let it sync, and run on the phone (enable USB debugging) or build with `./gradlew assembleDebug` and install the APK.

In the app:
1. Tap "Grant permissions" (microphone, notifications).
2. Tap "Battery: unrestricted" and allow it, so the system does not kill the service.
3. Enter the PC hosts, port and token, then "Start listening".
4. Say "hey computer", wait for the short tick, then say a command. You can also say it in one go: "hey computer pause".

### Mic-off reminders

There is no single Android call that says "the microphone toggle is off" on every build, so the watchdog checks four signals every 2 seconds and acts when any of them holds for two checks in a row:

1. The microphone permission was revoked for the app.
2. `AudioManager.isMicrophoneMute` is true.
3. Android reports the app's own recording session as silenced.
4. Every captured sample has been exactly zero for 6 seconds (what you get with the privacy toggle off).

When it triggers you get a vibration pattern (works in silent mode) and a high-priority notification, repeated every N minutes (default 2) until the mic is back. Both clear on their own when the mic is on again. Numbers 3 and 4 are the ones expected to catch the GrapheneOS and Android quick-settings toggle; I could not test them on a real device, so please try them first.

### Things Android does not allow

- After a reboot, Android 14 and later refuse to start a microphone service on their own. VoiceDeck posts a "tap to start listening" notification instead.
- If the microphone permission is revoked, the service keeps running in a reduced mode so it can still remind you. After you grant the permission again, open the app (or tap the notification) once to restore listening.
- Always-on listening costs battery. Expect noticeable drain; the wake phrase stage runs a small offline recogniser continuously.

### Wake phrase and commands

Recognition is restricted to your wake phrase and the command list the PC sends on connect, which keeps false triggers low and means the list stays in sync with the desktop. Words missing from the small speech model's vocabulary (unusual app names) cannot be recognised; stick to common words for app names.

## Protocol

JSON text frames over WebSocket, port 8765 by default.

```
phone -> pc   {"type":"hello","token":"...","device":"Pixel 8"}      first frame, within 5 s
pc -> phone   {"type":"welcome","os":"windows","phrases":["pause", ...]}
              {"type":"error","message":"unauthorized"}               then the connection closes
phone -> pc   {"type":"command","id":7,"text":"pause"}
pc -> phone   {"type":"result","id":7,"ok":true,"message":"Play/pause"}
```
