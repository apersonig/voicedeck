//! Pairing by sound. The PC plays a short burst of tones that carries its address,
//! port and a one-time code. The phone decodes it, then asks the PC over the network
//! to exchange that code for the real token. The token itself never goes through the air.

use crate::{config::Config, modem};
use rand::Rng;
use std::{
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

pub const VERSION: u8 = 1;
pub const CODE_TTL: Duration = Duration::from_secs(120);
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
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl PairState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a fresh single-use code, replacing any earlier one.
    pub fn begin(&self, ttl: Duration) -> [u8; 5] {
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
                    if p.failures >= 3 { Outcome::Cancel } else { Outcome::Wrong }
                }
            }
        };
        match outcome {
            Outcome::Accept => {
                *guard = None;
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

/// version, port (2), code (5), then host: 4 + IPv4 octets, or 0 + length + name.
pub fn build_payload(port: u16, code: &[u8; 5], host: &str) -> Vec<u8> {
    let mut p = vec![VERSION];
    p.extend(port.to_be_bytes());
    p.extend(code);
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

/// This PC's Tailscale IPv4 address if the CLI is available, else its host name.
pub fn detect_host() -> Option<String> {
    for exe in [
        "tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        r"C:\Program Files\Tailscale\tailscale.exe",
    ] {
        let mut cmd = Command::new(exe);
        cmd.args(["ip", "-4"]);
        crate::actions::quiet(&mut cmd);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(line) = text.lines().next() {
                    let ip = line.trim();
                    if ip.parse::<std::net::Ipv4Addr>().is_ok() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.is_empty() {
            return Some(name);
        }
    }
    let mut cmd = Command::new("hostname");
    crate::actions::quiet(&mut cmd);
    let out = cmd.output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() { None } else { Some(name) }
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

/// Starts a new pairing window and returns the WAV to play: the burst `repeats` times.
pub fn pairing_wav(cfg: &Config, state: &PairState, host: &str, repeats: usize) -> Vec<u8> {
    let code = state.begin(CODE_TTL);
    let burst = modem::encode(&build_payload(cfg.port, &code, host), SAMPLE_RATE);
    let gap = vec![0.0f32; (SAMPLE_RATE as f32 * 0.8) as usize];
    let mut all = Vec::new();
    for _ in 0..repeats.max(1) {
        all.extend_from_slice(&burst);
        all.extend_from_slice(&gap);
    }
    wav_bytes(&all, SAMPLE_RATE)
}

/// Plays a WAV through the default speakers using the OS's own player. Blocks until done.
pub fn play_wav(wav: &[u8]) -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("voicedeck-pair-{}.wav", std::process::id()));
    std::fs::write(&path, wav).map_err(|e| e.to_string())?;
    let p = path.display().to_string();

    let mut cmd;
    if cfg!(target_os = "windows") {
        cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-Command",
            &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", p.replace('\'', "''")),
        ]);
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("afplay");
        cmd.arg(&p);
    } else {
        cmd = Command::new("aplay");
        cmd.arg(&p);
    }
    crate::actions::quiet(&mut cmd);
    let result = cmd.status().map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    match result {
        Ok(s) if s.success() => Ok(()),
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
            build_payload(8765, &code, "100.64.1.2"),
            vec![1, 0x22, 0x3D, 1, 2, 3, 4, 5, 4, 100, 64, 1, 2]
        );
        let named = build_payload(8765, &code, "desk-win");
        assert_eq!(&named[8..10], &[0, 8]);
        assert_eq!(&named[10..], b"desk-win");
    }

    #[test]
    fn full_chain_payload_through_sound() {
        let code = [9, 8, 7, 6, 5];
        let p = build_payload(8765, &code, "100.101.102.103");
        let samples = crate::modem::encode(&p, 44100);
        assert_eq!(crate::modem::decode(&samples, 44100), Some(p));
    }
}
