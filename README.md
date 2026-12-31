# VoiceDeck

Hands-free control of your PC from a GrapheneOS phone.

- `android/`: Kotlin app. Runs as a foreground service, listens offline for a wake word and then a command (Vosk, no Google services), forwards the recognised text to the PC, and buzzes plus notifies you when the microphone is off.
- `desktop/`: Rust core plus a Tauri tray app for Windows and macOS. Receives commands over a WebSocket and runs media keys and system actions.

Audio never leaves the phone. Only the recognised command text is sent, and only to hosts you configure.

## Status of this code

| Part | Verified |
| --- | --- |
| `desktop/core` (parser, config, WebSocket server, auth) | Unit and integration tests pass (`cargo test`) on Linux |
| Windows and macOS action code in `desktop/core/src/actions.rs` | Written, **not compiled or run** on those systems |
| `desktop/app` (Tauri tray shell) | Type-checked with `cargo check` on Linux; **not built or run** on Windows or macOS |
| `android/` mic-off logic (`MicLogic.kt`) and sound decoder (`Modem.kt`) | JVM test (`ModemTest.kt`) decodes a golden WAV made by the Rust encoder; not run on a real phone |
| Pairing server side and sound encoder | Unit and integration tests pass; playing the sound through real speakers is untested |
| Rest of the Android app | Debug and release APKs build with Gradle; **not run on a phone** |

The Windows and macOS desktop builds have not been run here. If the first build on your machine shows errors, paste them back.

## 1. Desktop app (Windows, and macOS in the same repo)

Install Rust and the Tauri prerequisites for your OS (https://tauri.app/start/prerequisites/), then:

```
cd desktop/core && cargo test          # sanity check
cargo install tauri-cli --version "^2"
cd ../app && cargo tauri build
```

On first launch it creates a config file and generates a token, then sits in the tray. Open the tray menu, choose "Pair a phone / info", and copy the token. It also registers itself to start at login.

Config location: `%APPDATA%\voicedeck\config.json` on Windows, `~/Library/Application Support/voicedeck/config.json` on macOS. Edit `apps` to choose what "open <name>" can launch. Only entries in that list can ever be launched. If the file is damaged, VoiceDeck keeps a copy as `config.json.bad-<time>` and starts with fresh settings, so pair the phone again. A config with an empty token gets a new token on load.

Built-in voice commands: play, pause, resume, next, previous, skip, next song, previous song, volume up/down, louder, quieter, sound up/down, turn it up/down, mute, unmute, lock, screen off, sleep computer, show desktop (Windows only), screenshot, close all windows (Windows only; apps with unsaved work still ask), load model, unload model (or model off), stop, "open <app>", timers and reminders ("timer ten minutes", "set a timer for ten minutes", "remind me in ten minutes"), and lights. "what time is it" / "tell me the time" and "what is the date" / "what day is it" are answered out loud.

macOS: the first time a key press is sent, grant the app Accessibility access in System Settings > Privacy & Security. Lock uses `pmset displaysleepnow`, which locks immediately only if "Require password after screen saver begins" is set to immediately.

Windows: "sleep computer" will hibernate instead if hibernation is enabled. Run `powercfg /hibernate off` if you want true sleep.

## 2. Reaching the PC from the phone (dual boot)

Install Tailscale on the phone and on both the Windows and macOS installs. Each OS shows up as its own machine with its own address.

### Pairing by sound (easiest)

1. On the phone, open VoiceDeck and tap **Pair by sound**.
2. On the PC, open the VoiceDeck window (tray icon, "Pair a phone / info") and press **Pair a phone by sound**. Keep the PC volume up and the phone near the speakers.
3. The PC plays one 56k-style modem call of about 11 seconds: dial tone, a dialled number, answer tone, training tones, then the data. It plays once. The phone decodes it and saves the PC's address, port and token.

Do this once on Windows and once on macOS. The phone keeps a separate token and port per PC, and the hosts list fills itself in. That matters if one system uses a port other than 8765.

The sound carries the PC's address, port and a **one-time code**. It does not carry a long-lived token. The phone redeems the code over the network; the PC then sends that phone its own token and shows "Phone paired." The code works once, expires after 2 minutes, and is cancelled after 3 wrong guesses. A recording of the call is only useful for those 2 minutes. Still pair only where you trust the people and devices that can hear it. The PC deletes its temporary WAV when the sound ends.

Each phone that pairs gets its own token. The Status tab lists **Paired phones** with the last connection time and a **Forget** button. Forget blocks that phone at once; the other phones keep working. The **Manual token** stays for hand setup. The window shows it, and one phone can use it instead of pairing by sound.

The phone and the PC must run the same version for sound pairing, because the tones changed. An older sound will not decode.

If it does not work: raise the PC volume, move the phone closer, and check that Tailscale is on for both. You can listen to the sound with `cargo run --example pair_wav -- out.wav` in `desktop/core`. That WAV contains a one-time pairing code: delete it after use.

### Manual setup

Enter the machine names (for example `desk-win, desk-mac`) in "PC hosts" and the manual token from the PC window. The single token field is used for any host that has not been paired by sound.

Traffic travels inside the Tailscale tunnel, which is encrypted. The WebSocket itself is plain `ws://`, so do not use this over untrusted Wi-Fi without Tailscale. To refuse non-tailnet connections entirely, set `bind` in the config to the machine's Tailscale IP.

## Local AI model (on demand)

The vision model stays out of GPU memory until you ask for it. It runs through [Ollama](https://ollama.com), which VoiceDeck talks to on this PC only.

1. Install Ollama on the PC and run `ollama pull qwen2.5vl:7b` once (about 6 GB; fits an 8 GB graphics card such as an RTX 2070).
2. Put your sound at `Documents\model.mp3`, or change `ready_sound` in the config file.
3. Say **"jarvis, load model"**. VoiceDeck loads the model into the GPU and keeps it there. When loading finishes, `model.mp3` plays through the PC speakers. If the sound file is missing, loading still works and the phone shows a note.
4. Say **"jarvis, unload model"** (or "model off") to free the GPU memory.

Loading takes from a few seconds to about a minute. While it loads, other commands from the phone wait, and the phone shows the result when it is done. The config fields are `model`, `ollama_url` and `ready_sound`. Without these commands Ollama's own default would unload the model after 5 idle minutes; "load model" keeps it loaded until you unload it.

Local Ollama is also used by the screen agent and "describe screen". To use a hosted model instead, see the next section.

### Cloud AI with OpenRouter (free option)

The screen agent and "describe screen" can use a hosted vision model through [OpenRouter](https://openrouter.ai) instead of a local model. No GPU is needed.

1. Make a free API key at https://openrouter.ai/keys.
2. In the PC app, open Settings, **AI model**. Set **AI provider** to **OpenRouter (cloud)**, paste the key into **OpenRouter API key**, and keep or change **OpenRouter model**.
3. Save and restart VoiceDeck.
4. Say "load model" to check the key and model with OpenRouter. A wrong key, a wrong model name or a model that does not accept images gives a clear error. Then say "jarvis, agent" or "jarvis, describe screen". "unload model" does nothing for OpenRouter.

The default OpenRouter model is `nvidia/nemotron-3.5-super-vl:free`, a free vision model that accepts desktop screenshots. In December 2026, OpenRouter free models were limited to 20 requests per minute and 50 requests per day (1,000 per day after buying 10 credits once). Each screen-agent step is one request. Check the current model list and limits at openrouter.ai.

Screenshots leave your PC when you use OpenRouter. Free models may log or train on your data; do not use a free model for screens with passwords, banking details or private messages. Check OpenRouter's privacy settings, or change **AI provider** back to Ollama at any time.

Config fields: `ai_provider` (`ollama` or `openrouter`), `openrouter_api_key`, `openrouter_model` and `openrouter_url` (default `https://openrouter.ai/api/v1`). The key is stored only in `config.json` on this PC.

## 3. Android app

Requirements: Android Studio (current stable), JDK 17.

```
cd android
python scripts/fetch_model.py      # downloads the offline speech model into app/src/main/assets/model
```

Open `android/` in Android Studio, let it sync, and run on the phone (enable USB debugging) or, from that folder, build with `./gradlew assembleDebug` and install the APK. The Gradle wrapper is included, so a separate Gradle install is not needed.

In the app:
1. Tap "Grant permissions" (microphone, notifications).
2. Tap "Battery: unrestricted" and allow it, so the system does not kill the service.
3. Enter the PC hosts, port and token, then "Start listening".
4. Say "jarvis" or "friday", wait for the short tick, then say a command. You can also say it in one go: "jarvis pause".

If speech mishears you, type the command in the "Send a command" box and tap Send. It goes to the PC exactly like a spoken command.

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
- Always-on listening costs battery. Expect noticeable drain; the wake word stage runs a small offline recogniser continuously.

### Follow-up listening and stop

In the phone app, turn on **Follow-up listening** under Voice. After a command, VoiceDeck keeps listening for 5 more seconds without a wake word. Every command opens a fresh 5-second window. Say **"stop"** to end it. The switch is off by default because it uses more battery.

"stop" also stops the screen agent and cancels every timer on the PC.

### Share text and links to the PC

With listening on, share text or a link from any Android app to VoiceDeck. The PC types it into the window that has focus. Text is limited to 8000 characters and is sent only after the PC accepts the phone's token. The phone must be listening when you share; if it is not, the app asks you to start listening first.

### Timers and reminders

Say "timer", wait for the buzz, then say any length, for example "seven minutes". Or say it in one breath: "timer ten minutes", "set a timer for ten minutes" or "remind me in ten minutes" (one, two, three, five, ten, fifteen, twenty, thirty, forty five, sixty minutes, and thirty seconds are in the one-breath list). The PC rings when it ends and sends a notification to the phone. **"stop"** cancels all running timers. Timers live in the PC app, so they stop if the PC app closes.

### Wake words and commands

By default, VoiceDeck answers to **"jarvis"** or **"friday"**. You do not need to say "hey" in front. In the phone app under Voice, the **Wake words** field takes one or more wake words separated by commas, for example `jarvis, friday, computer`. Old "hey computer"/"hey jarvis" settings, and a single saved "jarvis" or "friday", move to the new two-word default by themselves.

Recognition is restricted to your wake words and the command list the PC sends on connect, which keeps false triggers low and means the list stays in sync with the desktop. Because "jarvis" and "friday" are single common words, other speech can trigger them more easily than "hey jarvis" did. Add a longer wake word in the field if that happens. Words missing from the small speech model's vocabulary (unusual app names) cannot be recognised; stick to common words for app names.

## Protocol

JSON text frames over WebSocket, port 8765 by default.

The pairing sound is a version 2 modem frame with the port, one-time code, a random placeholder, and the host, protected by a CRC-16. The phone gets its real token in the reply to the pairing code.

```
phone -> pc   {"type":"hello","token":"...","device":"Pixel 8"}      first frame, within 5 s
pc -> phone   {"type":"welcome","os":"windows","phrases":["pause", ...],
               "macs":["aa:bb:cc:dd:ee:ff"]}
              {"type":"error","message":"unauthorized"}               then the connection closes
phone -> pc   {"type":"pair","code":"73c7f11f67","device":"Pixel 8"}     instead of hello, only while a code is pending
pc -> phone   {"type":"paired","token":"<this phone's token>","os":"windows"}
phone -> pc   {"type":"command","id":7,"text":"pause"}
pc -> phone   {"type":"result","id":7,"ok":true,"message":"Play/pause"}
phone -> pc   {"type":"input","id":8,"text":"shared text"}       typed into the active window
pc -> phone   {"type":"notify","title":"Timer","message":"10 minute timer"}
```

## Screen agent (experimental)

The PC can let the AI model look at the screen and act on it. It works with a local Ollama model or an OpenRouter model.

1. For Ollama, say "load model" first. For OpenRouter, set the provider and API key in Settings, restart, then say "load model" to check the key and model. OpenRouter needs no loading.
2. Say "jarvis, agent", wait for the buzz, then say the task. Or type it in the phone app and tap Run.
3. The PC takes a screenshot, asks the model for one action (click, type, key, scroll), performs it, and repeats.

Safety rules, all enforced on the PC:

- Starting a task asks for approval first (`agent_confirm_start` in config.json).
- Anything the model marks risky, and key combos such as Alt+F4, Ctrl+W, Delete, Cmd+Q, pause for "approve" or "reject". Unanswered requests are rejected after 2 minutes.
- It stops after 15 steps (`agent_max_steps`).
- Say "stop agent", use "Stop agent" in the tray menu, or just move the mouse yourself.
- Only one task runs at a time. "approve" does nothing unless a request is waiting.

Calibration: with `agent_debug` on, every step's screenshot (with a red cross where it clicked) and the model's reply are saved in `%TEMP%\voicedeck-agent`. If clicks land in the wrong place, look there first.

Status: the loop, parsing, safety rules, coordinate mapping and the phone link are tested with fakes. Real screen capture, real clicks and a real model (Ollama or OpenRouter) are untested; expect to tune the prompt. A 7B local model will be slow (several seconds per step) and unreliable on small targets. OpenRouter calls are tested with a fake server, not yet with a real key.

On macOS, allow Screen Recording and Accessibility for VoiceDeck.

### AI passthrough

Say "jarvis, enable ai pass through" (or "jarvis, ai mode on"). The speech model has no word "passthrough", so it is written as two words. From then on, the phrase list is skipped: say "jarvis" or "friday", wait for the buzz, then say anything ("close all windows", "pause the music") and it goes to the screen agent as a task. "stop agent", "cancel agent", "approve", "reject" and "disable ai pass through" / "ai mode off" still work as plain commands. The setting survives restarts. Every task still asks for approval before starting unless you set `agent_confirm_start` to false in the PC config, and the agent is much slower than a built-in command.

## Fine volume

- "volume up a bit" / "volume down a bit": one small step (2 %).
- "volume ten", "volume twenty" ... "volume one hundred", "volume zero": exact level. On Windows this drops to zero and climbs back up, so you may hear a brief dip.

## Smart Life lights (Tuya)

Commands: "lights on", "lights off", "lights brighter", "lights dimmer" (applies to every light listed). The Status tab of the PC window has a Lights card with the same buttons, so you can test the setup without the phone. "Check devices" shows each light's online state, which shows a wrong device ID or local key at once.
Colour bulbs also understand "lights red / orange / yellow / green / cyan / blue / purple / pink" and the whites "lights warm", "lights white", "lights cool".

VoiceDeck can control the lights on your own Wi-Fi with a **local key**. This needs no cloud project, no internet and no IoT Core trial. Use the cloud only to copy the IDs and keys once. A light with a local key is controlled on the LAN; the cloud is the fallback for lights without one.

One-time setup (cloud account needed only to copy the key):
1. Create a free account at iot.tuya.com and make a Cloud project (Industry: Smart Home, data centre closest to you).
2. In the project, subscribe to the "IoT Core" and "Authorization Token Management" API services.
3. Devices tab > Link App Account > Add App Account, and scan the QR code with the Smart Life app (Me > top-right scan icon). Your lights now appear in the project.
4. Open a light in the project, then Device Details, and copy its **Local Key** (16 characters) and Device ID.
5. In VoiceDeck open Settings > Lights and add one line under "Local keys": `device id = local key`. Save, then restart VoiceDeck.
6. Press "Check devices". It says "local" when the light answered on your network.

You can also write it in the `lights` block of `%APPDATA%\voicedeck\config.json`:

```json
"lights": {
  "local_keys": { "device id 1": "0123456789abcdef" },
  "local_ips": {}
}
```

The light and the PC must be on the same network. VoiceDeck finds the address by broadcast. If your router blocks that, add the light's fixed address under "Local IP addresses": `device id = 192.168.1.50`. A new local key is needed if you remove and add the light in Smart Life again.

Local control speaks Tuya protocol 3.3, 3.4 and 3.5. If a light uses another protocol, the Lights card says so.

Cloud fallback (optional): fill in the project's Access ID, Access Secret and the lights' Device IDs, with region us (western America), ueus (eastern America), eu, in or cn. The secret stays on your PC; the phone never sees it.

The IoT Core trial expires. It is free to extend: in iot.tuya.com open Cloud > Project Management > your project > Service API, then extend the trial for 1, 3 or 6 months. A short form is reviewed; Tuya says one to two workdays. The Lights card names this cause. The Smart Life app keeps working, because it uses Tuya's consumer cloud, not your project. A light with a local key also keeps working.

Named lights: in Settings > Lights, add lines under **Light names** as `name = device id`. Then say "desk light on", "desk light off", "desk light brighter" or "desk light dimmer". Exact brightness works for every light: "lights zero percent" to "lights one hundred percent" in steps of ten.

Local control was checked against reference frames from the tinytuya project and a fake bulb, not yet against a real 3Stone bulb. The cloud calls were not tested against the real Tuya servers: the request signing matches an independent reference, but the first real run may show a Tuya error message on your phone. Send it to me and I'll adjust.

## Kill

Both forms look for `jarvis.mp3` in the same folder as `ready_sound` (Documents by default).

- "jarvis, kill this guy" plays `jarvis.mp3` straight away.
- "jarvis, kill", wait for the buzz, then say a name or any words: the PC says "killing <what you said>" through its speakers, then plays `jarvis.mp3`.

The speech recogniser can't catch arbitrary words in the same breath as the wake word, which is why the name comes after the buzz.

### Custom voice for "kill"

Set `tts_command` in config.json to a program that speaks the text. It receives the words in the `VOICEDECK_TTS` environment variable and on standard input, and must exit when the audio has finished. Example: `"tts_command": "python C:\\tts\\speak.py"`. Leave it empty to use the system voice. If the program fails, the phone shows its error.

#### Piper voice for "kill" (recommended)

1. `pip install piper-tts`
2. Download the voice into a folder of your choice, e.g.:
   `mkdir C:\piper` then `cd C:\piper` then `python -m piper.download_voices en_US-danny-low`
   (this makes `en_US-danny-low.onnx` and `.onnx.json` there).
3. In config.json set `"piper_model": "C:\\piper\\en_US-danny-low.onnx"`. If the `piper` command isn't found on the PATH, also set `"piper_exe"` to the full path of `piper.exe` (usually in Python's `Scripts` folder).
4. Restart VoiceDeck. If piper fails, the phone shows the last line of its error.

## Spoken answers

"what time is it" and "what is the date" are answered out loud on the PC, using the Piper voice (or the system voice). "describe screen" is also read out. Turn this off with "Speak answers aloud" in the PC app's Settings.

## Wake PC

Say "jarvis, wake computer" (or "friday, wake computer"), or tap Wake PC in the phone app. The phone sends a Wake-on-LAN packet to the PC's hardware address, which the PC tells the phone the first time they connect (you can also type it in under Connection).

It only works when:
- Wake-on-LAN is enabled in the PC's BIOS/UEFI and in the network adapter's properties (Windows: Device Manager, the adapter, Power Management and Advanced). Wired Ethernet is far more reliable than Wi-Fi.
- The phone is on the same home network as the PC. A packet sent over Tailscale or mobile data will not reach a sleeping PC.
- A dual-boot PC wakes into whichever system the boot menu starts by default.

## The PC app window

Open it from the tray icon ("Pair a phone / info"). Tabs: Status (server state, connection details, wake address, pairing, voice test), Commands (everything you can say), Settings (voice, model, agent, lights, apps, connection, updates), Updates. Settings are saved to config.json and take effect after a restart (the Restart button appears after saving).

The Status tab shows whether the phone server is listening, and the address the phone should use. With "0.0.0.0" as the listen address, it shows this PC's own address (the same one the pairing sound carries). If the port is already in use, it shows the error there instead of failing silently. The wake address is what the phone needs for "wake computer"; it fills the field itself after the first connection.

## Updates

The project is private, so the PC app needs a read-only GitHub token to see releases:
1. GitHub, Settings, Developer settings, Fine-grained tokens, Generate new token.
2. Repository access: only `apersonig/voicedeck`. Permissions: Contents, read-only. Nothing else.
3. Paste it into the PC app: Settings, Updates, GitHub token. Save and restart.

The app then checks at startup and every six hours. A banner appears in the window and the phone gets a notification when a new version is out. On the Updates tab, "Download and install" fetches the Windows installer and starts it (VoiceDeck closes so it can be replaced); this button only appears on Windows, because the release installer is a Windows .exe. "Save phone app to Downloads" fetches the Android APK; copy it to the phone and open it.

Releases are made by `.github/workflows/release.yml`. It runs the Android and Rust tests, builds the Windows installer and the Android APK, and publishes them. Nothing else makes a release.

Two ways to start it:
- Push a tag: `git tag v0.2.0` then `git push origin v0.2.0`.
- GitHub > Actions > release > Run workflow, and type `0.2.0`.

The manual run creates the tag and the release for you, so you can release from the GitHub page without a local clone. The button appears once this workflow is on the main branch.

The tag number becomes the app's version. Every release must be a higher number than the last. The old build workflow is manual only now. It makes a debug APK and builds both desktop systems, but it publishes nothing; use Release for that.

The Android APK is now signed with one fixed key (`android/voicedeck.keystore`, password "voicedeck"), so each new APK installs over the old one. The first install after this change needs the old app uninstalled once, because it was signed with a different key. This key exists only to keep updates installable. If the repo is ever made public, replace it with a private one.

## My commands (prompt and response)

In the PC app, Settings, My commands: add a prompt (what you say after the wake word) and a response (what happens).

- Plain text is spoken aloud, e.g. prompt "good morning", response "Good morning, boss".
- A path to an audio file (mp3, wav, m4a) plays it.
- `do: lights off, volume thirty` runs those commands one after another.
  Inside `do:` you can also use `say: some words`, `play: C:\path\file.mp3` and `wait: 3` (seconds). Separate steps with semicolons if any step contains a comma, e.g. `do: open spotify; say: Opening Spotify, and playing your playlist.; play: C:\Users\you\Documents\vinyl.mp3; play pause`.
- `agent: open spotify and play my liked songs` gives the screen agent a task (model must be loaded).

Prompts can't repeat a built-in command, a phrase the phone handles itself ("wake computer", "ai mode on" and the like), or start with "kill", "agent" or "open". Use ordinary English words, because the phone only recognises words its speech model knows. After saving and restarting the PC app, the phone picks up the new prompts the next time it connects.

## Routines (time and connect)

In the PC app, Settings, **Routines**, add lines under **Schedules**:

```
08:00 weekdays = do: lights warm; say: Good morning
18:00 = lights warm
connect = do: say: Phone connected
unlock = do: say: Welcome back
```

- The key is a time (`HH:MM`, 24-hour clock) and optional days: `daily`, `weekdays`, `weekends`, or a list like `mon,wed,fri` or `mon-fri`. No days means every day.
- The value is a command, or a `do:` chain like the one in My commands.
- `connect` runs when a phone connects. It does not run at a time.
- `unlock` runs on Windows when the lock screen goes away. On macOS it is not used yet.
- Routines run while VoiceDeck is open in the tray. A missed time while the PC is off does not run later.
- The unlock watcher is best effort. A secure desktop prompt can look like a lock, so test it on your PC.

## Pairing confirmation

When a phone decodes the pairing sound, it redeems the one-time code. The PC stops playing the sound at once, sends that phone its own token, plays a short confirmation chime, and the PC window shows "Phone paired." The phone's token appears under Paired phones.
