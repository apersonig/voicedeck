//! Pairing by sound. The PC plays a short 56k-style modem call that carries its address,
//! port, a one-time code and a throwaway placeholder. The phone decodes it, redeems the code
//! over the network, and gets its own token in the reply. The shared config token is never in
//! the sound. The PC only plays it when the user asks.

use crate::{config::Config, modem};
use rand::{distributions::Alphanumeric, Rng};
use std::{
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const VERSION: u8 = 2;
pub const CODE_TTL: Duration = Duration::from_secs(120);
pub const MAX_TOKEN: usize = 64;
const SAMPLE_RATE: u32 = 44100;

struct Pending {
    code: [u8; 5],
    expires: Instant,
    failures: u8,
}

/// Holds at most one pending pairing code.
#[derive(Default)]
pub struct PairState {
    inner: Mutex<Option<Pending>>,
    /// True from the moment a phone redeems the code until the next pairing starts.
    paired: std::sync::atomic::AtomicBool,
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl PairState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Has a phone completed pairing since the last sound was started?
    pub fn is_paired(&self) -> bool {
        self.paired.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Creates a fresh single-use code, replacing any earlier one.
    pub fn begin(&self, ttl: Duration) -> [u8; 5] {
        self.paired
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let code: [u8; 5] = rand::thread_rng().gen();
        *self.inner.lock().unwrap() = Some(Pending {
            code,
            expires: Instant::now() + ttl,
            failures: 0,
        });
        code
    }

    /// True once, for the right code, before it expires. Three wrong guesses cancel it.
    pub fn redeem(&self, hex: &str) -> bool {
        enum Outcome {
            Accept,
            Cancel,
            Wrong,
        }
        let mut guard = self.inner.lock().unwrap();
        let outcome = match guard.as_mut() {
            None => return false,
            Some(p) => {
                if Instant::now() > p.expires {
                    Outcome::Cancel
                } else if crate::server::token_matches(&to_hex(&p.code), &hex.to_lowercase()) {
                    Outcome::Accept
                } else {
                    p.failures += 1;
                    if p.failures >= 3 {
                        Outcome::Cancel
                    } else {
                        Outcome::Wrong
                    }
                }
            }
        };
        match outcome {
            Outcome::Accept => {
                *guard = None;
                self.paired.store(true, std::sync::atomic::Ordering::SeqCst);
                true
            }
            Outcome::Cancel => {
                *guard = None;
                false
            }
            Outcome::Wrong => false,
        }
    }
}

/// version, port (2), code (5), token length, token (up to 64 bytes), then host:
/// 4 + IPv4 octets, or 0 + length + name.
pub fn build_payload(port: u16, code: &[u8; 5], token: &str, host: &str) -> Vec<u8> {
    let mut p = vec![VERSION];
    p.extend(port.to_be_bytes());
    p.extend(code);
    let t = token.as_bytes();
    let t = &t[..t.len().min(MAX_TOKEN)];
    p.push(t.len() as u8);
    p.extend(t);
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        p.push(4);
        p.extend(ip.octets());
    } else {
        let b = host.as_bytes();
        let b = &b[..b.len().min(60)];
        p.push(0);
        p.push(b.len() as u8);
        p.extend(b);
    }
    p
}

pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend(b"RIFF");
    w.extend((36 + data_len).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); // PCM
    w.extend(1u16.to_le_bytes()); // mono
    w.extend(rate.to_le_bytes());
    w.extend((rate * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(data_len.to_le_bytes());
    for s in samples {
        w.extend(((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    w
}

fn silence(secs: f32, out: &mut Vec<f32>) {
    out.extend(std::iter::repeat_n(
        0.0,
        (SAMPLE_RATE as f32 * secs) as usize,
    ));
}

/// Fade in at the start and out at the end, so the joins do not click.
fn envelope(i: usize, n: usize, fade: usize) -> f32 {
    if i < fade {
        0.5 - 0.5 * (std::f32::consts::PI * i as f32 / fade as f32).cos()
    } else if i >= n.saturating_sub(fade) {
        0.5 - 0.5 * (std::f32::consts::PI * (n - 1 - i) as f32 / fade as f32).cos()
    } else {
        1.0
    }
}

/// One tone with a short fade in and out, so the joins do not click.
fn tone(hz: f32, secs: f32, level: f32, out: &mut Vec<f32>) {
    let n = (SAMPLE_RATE as f32 * secs) as usize;
    let fade = ((SAMPLE_RATE as f32 * 0.005) as usize).max(1);
    for i in 0..n {
        let env = envelope(i, n, fade);
        let phase = 2.0 * std::f32::consts::PI * hz * i as f32 / SAMPLE_RATE as f32;
        out.push(level * env * phase.sin());
    }
}

fn dual(f1: f32, f2: f32, secs: f32, level: f32, out: &mut Vec<f32>) {
    let n = (SAMPLE_RATE as f32 * secs) as usize;
    let fade = ((SAMPLE_RATE as f32 * 0.005) as usize).max(1);
    for i in 0..n {
        let env = envelope(i, n, fade);
        let t = i as f32 / SAMPLE_RATE as f32;
        let wave = (2.0 * std::f32::consts::PI * f1 * t).sin()
            + (2.0 * std::f32::consts::PI * f2 * t).sin();
        out.push(level * env * wave);
    }
}

/// The usual dial tone before the number.
fn dial_tone(out: &mut Vec<f32>) {
    dual(350.0, 440.0, 0.6, 0.18, out);
    silence(0.08, out);
}

/// One touch-tone digit, 70 ms on and 50 ms off.
fn dial_digit(row: f32, col: f32, out: &mut Vec<f32>) {
    dual(row, col, 0.07, 0.18, out);
    silence(0.05, out);
}

/// Dial 555-0142, the way a modem would dial a number.
fn dial_number(out: &mut Vec<f32>) {
    const DIGITS: [(f32, f32); 7] = [
        (770.0, 1336.0), // 5
        (770.0, 1336.0), // 5
        (770.0, 1336.0), // 5
        (941.0, 1336.0), // 0
        (697.0, 1209.0), // 1
        (770.0, 1209.0), // 4
        (697.0, 1336.0), // 2
    ];
    for (row, col) in DIGITS {
        dial_digit(row, col, out);
    }
}

/// The answering modem's 2100 Hz tone, with the phase reversal that real answer tones use.
fn answer_tone(out: &mut Vec<f32>) {
    let n = (SAMPLE_RATE as f32 * 0.9) as usize;
    let half = n / 2;
    let fade = ((SAMPLE_RATE as f32 * 0.006) as usize).max(1);
    for i in 0..n {
        let env = envelope(i, n, fade);
        let phase = 2.0 * std::f32::consts::PI * 2100.0 * i as f32 / SAMPLE_RATE as f32
            + if i >= half { std::f32::consts::PI } else { 0.0 };
        out.push(0.22 * env * phase.sin());
    }
    silence(0.05, out);
}

/// A short line-probe and training sequence before the data.
fn training(out: &mut Vec<f32>) {
    for (hz, ms) in [
        (1800.0, 180.0),
        (2400.0, 120.0),
        (1800.0, 120.0),
        (3000.0, 100.0),
        (1200.0, 100.0),
        (2400.0, 120.0),
    ] {
        tone(hz, ms / 1000.0, 0.22, out);
        silence(0.01, out);
    }
    silence(0.05, out);
}

/// The whole call before the data: dial tone, number, answer tone and training.
fn dial_up() -> Vec<f32> {
    let mut v = Vec::new();
    silence(0.05, &mut v);
    dial_tone(&mut v);
    dial_number(&mut v);
    silence(0.05, &mut v);
    answer_tone(&mut v);
    training(&mut v);
    v
}

/// The carrier drop and pause after the data.
fn hangup() -> Vec<f32> {
    let mut v = Vec::new();
    tone(1800.0, 0.12, 0.2, &mut v);
    silence(0.18, &mut v);
    v
}

/// Two quick high blips, like a console confirming.
fn sweep(from_hz: f32, to_hz: f32, secs: f32, level: f32, out: &mut Vec<f32>) {
    let n = (SAMPLE_RATE as f32 * secs) as usize;
    let mut phase = 0.0f32;
    for i in 0..n {
        let k = i as f32 / n as f32;
        let hz = from_hz * (to_hz / from_hz).powf(k); // exponential glide
        phase += 2.0 * std::f32::consts::PI * hz / SAMPLE_RATE as f32;
        // Swell in and out. A faint octave above gives the glide a metallic edge.
        let env = (std::f32::consts::PI * k).sin().powf(0.6);
        out.push(level * env * (phase.sin() + 0.35 * (2.0 * phase).sin()) / 1.35);
    }
}

fn confirm_chime() -> Vec<f32> {
    let mut v = vec![0.0f32; (SAMPLE_RATE as f32 * 0.1) as usize];
    for (hz, secs) in [(4200.0, 0.07), (5600.0, 0.12)] {
        sweep(hz, hz * 1.04, secs, 0.28, &mut v);
        v.extend(std::iter::repeat_n(
            0.0,
            (SAMPLE_RATE as f32 * 0.04) as usize,
        ));
    }
    v
}

/// Starts a new pairing window and returns the WAV to play: one 56k-style call, played once.
/// The token field holds random bytes, not the shared token, so a recording is not a key.
pub fn pairing_wav(cfg: &Config, state: &PairState, host: &str) -> Vec<u8> {
    let code = state.begin(CODE_TTL);
    let placeholder: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(32)
        .map(char::from)
        .collect();
    let payload = build_payload(cfg.port, &code, &placeholder, host);
    let burst = modem::encode(&payload, SAMPLE_RATE);
    let mut all = dial_up();
    all.extend_from_slice(&burst);
    all.extend_from_slice(&hangup());
    wav_bytes(&all, SAMPLE_RATE)
}

/// Plays a WAV through the default speakers using the OS's own player. Blocks until done.
pub fn play_wav(wav: &[u8]) -> Result<(), String> {
    play_wav_until(wav, &|| false)
}

/// The short two-blip "confirmed" sound, as a WAV.
pub fn confirmation_wav() -> Vec<u8> {
    wav_bytes(&confirm_chime(), SAMPLE_RATE)
}

/// Makes a directory only this user can enter. The WAV inside carries a pairing code.
#[cfg(unix)]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(dir)
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir)
}

/// Like `play_wav`, but cuts the sound off as soon as `stop()` returns true.
pub fn play_wav_until(wav: &[u8], stop: &dyn Fn() -> bool) -> Result<(), String> {
    // A number and a timestamp keep a new pairing sound from overwriting one that is
    // still playing, or reusing a directory left by an earlier run.
    static SOUNDS: AtomicUsize = AtomicUsize::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "voicedeck-pair-{}-{}-{}",
        std::process::id(),
        stamp,
        SOUNDS.fetch_add(1, Ordering::Relaxed)
    ));
    private_dir(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("pair.wav");
    if let Err(e) = std::fs::write(&path, wav) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e.to_string());
    }
    let p = path.display().to_string();

    let mut cmd;
    if cfg!(target_os = "windows") {
        cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-Command",
            &format!(
                "(New-Object Media.SoundPlayer '{}').PlaySync()",
                p.replace('\'', "''")
            ),
        ]);
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("afplay");
        cmd.arg(&p);
    } else {
        cmd = Command::new("aplay");
        cmd.arg(&p);
    }
    crate::actions::quiet(&mut cmd);
    let result = cmd
        .spawn()
        .map_err(|e| e.to_string())
        .and_then(|mut child| loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if stop() => {
                    let _ = child.kill();
                    break child.wait().map_err(|e| e.to_string());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(80)),
                Err(e) => break Err(e.to_string()),
            }
        });
    let _ = std::fs::remove_dir_all(&dir);
    match result {
        Ok(s) if s.success() || stop() => Ok(()),
        Ok(s) => Err(format!("player exited with {s}")),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_works_once_and_only_when_right() {
        let s = PairState::new();
        assert!(!s.redeem("0000000000"), "nothing pending");
        let code = s.begin(Duration::from_secs(60));
        assert!(!s.redeem("ffffffffff"));
        assert!(s.redeem(&to_hex(&code).to_uppercase()));
        assert!(!s.redeem(&to_hex(&code)), "single use");
        assert!(s.is_paired(), "the PC can tell that a phone paired");
        s.begin(Duration::from_secs(60));
        assert!(!s.is_paired(), "a new pairing starts unpaired");
    }

    #[test]
    fn three_wrong_guesses_cancel_the_code() {
        let s = PairState::new();
        let code = s.begin(Duration::from_secs(60));
        for _ in 0..3 {
            assert!(!s.redeem("deadbeef00"));
        }
        assert!(!s.redeem(&to_hex(&code)));
    }

    #[test]
    fn expired_code_is_refused() {
        let s = PairState::new();
        let code = s.begin(Duration::from_millis(0));
        std::thread::sleep(Duration::from_millis(5));
        assert!(!s.redeem(&to_hex(&code)));
    }

    #[test]
    fn payload_layouts() {
        let code = [1, 2, 3, 4, 5];
        assert_eq!(
            build_payload(8765, &code, "abc", "100.64.1.2"),
            vec![2, 0x22, 0x3D, 1, 2, 3, 4, 5, 3, b'a', b'b', b'c', 4, 100, 64, 1, 2]
        );
        let named = build_payload(8765, &code, "abc", "desk-win");
        assert_eq!(&named[12..14], &[0, 8], "named host starts after the token");
        assert_eq!(&named[14..], b"desk-win");
        let long = build_payload(8765, &code, &"x".repeat(100), "desk-win");
        assert_eq!(long[8], MAX_TOKEN as u8, "the token is capped");
    }

    #[test]
    fn full_chain_payload_through_sound() {
        let code = [9, 8, 7, 6, 5];
        let p = build_payload(8765, &code, "tok3n", "100.101.102.103");
        let samples = crate::modem::encode(&p, 44100);
        assert_eq!(crate::modem::decode(&samples, 44100), Some(p));
    }

    #[test]
    fn decorated_pairing_sound_still_decodes_on_a_16khz_phone() {
        let cfg = Config::generate();
        let state = PairState::new();
        let wav = pairing_wav(&cfg, &state, "100.101.102.103");
        let x: Vec<f32> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair) as f32 / 32768.0)
            .collect();
        // what a phone microphone at 16 kHz would hear (linear resampling) plus a little noise
        let ratio = 44100.0 / 16000.0;
        let mut seed = 12345u32;
        let phone: Vec<f32> = (0..(x.len() as f32 / ratio) as usize - 1)
            .map(|i| {
                let pos = i as f32 * ratio;
                let (a, f) = (pos as usize, pos.fract());
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = ((seed >> 16) as f32 / 65536.0 - 0.5) * 0.04;
                x[a] * (1.0 - f) + x[a + 1] * f + noise
            })
            .collect();
        let got = crate::modem::decode(&phone, 16000).expect("the data must survive the call");
        assert_eq!(got[0], VERSION);
        assert_eq!(&got[1..3], &cfg.port.to_be_bytes());
        let token_len = got[8] as usize;
        assert_eq!(
            token_len, 32,
            "the placeholder keeps the frame the same size"
        );
        assert_ne!(
            &got[9..9 + token_len],
            cfg.token.as_bytes(),
            "the shared token is not in the sound"
        );
        // One call, played once: the dial-up part is about 3.4 s and a 46-byte payload
        // is 110 symbols of 60 ms, so the whole sound is about 10.7 s.
        let secs = (wav.len() - 44) as f32 / 2.0 / SAMPLE_RATE as f32;
        assert!(
            (9.5..12.0).contains(&secs),
            "the pairing sound is {secs} s, expected about 10.7"
        );
    }
}
