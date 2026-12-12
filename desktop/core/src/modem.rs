//! Tiny acoustic modem: 4-FSK, 25 symbols per second, 2 bits per symbol.
//!
//! Frame = header (12 symbols) + length byte + payload + CRC-16, all as symbols.
//! The decoder scans a recording at 1/8-symbol steps for the header, so it does
//! not need to know when the sound started. The Kotlin decoder in the Android app
//! (`Modem.kt`) must stay identical to this file.

use std::f32::consts::PI;

pub const TONES: [f32; 4] = [1500.0, 2000.0, 2500.0, 3000.0];
pub const SYMBOL_MS: u32 = 40;
const HEADER: [u8; 12] = [0, 3, 0, 3, 0, 3, 0, 3, 1, 2, 2, 1];

pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

fn push_byte(syms: &mut Vec<u8>, b: u8) {
    for shift in [6, 4, 2, 0] {
        syms.push((b >> shift) & 3);
    }
}

pub fn frame_symbols(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= 255, "payload too long");
    let mut s = HEADER.to_vec();
    push_byte(&mut s, payload.len() as u8);
    for &b in payload {
        push_byte(&mut s, b);
    }
    let mut covered = vec![payload.len() as u8];
    covered.extend_from_slice(payload);
    let crc = crc16(&covered);
    push_byte(&mut s, (crc >> 8) as u8);
    push_byte(&mut s, crc as u8);
    s
}

/// Mono samples in -1..1, with 0.3 s of silence before and after.
pub fn encode(payload: &[u8], rate: u32) -> Vec<f32> {
    let n = (rate * SYMBOL_MS / 1000) as usize;
    let fade = (rate as f32 * 0.004) as usize;
    let pad = (rate as f32 * 0.3) as usize;
    let mut out = vec![0.0f32; pad];
    for sym in frame_symbols(payload) {
        let f = TONES[sym as usize];
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let env = if i < fade {
                0.5 - 0.5 * (PI * i as f32 / fade as f32).cos()
            } else if i >= n - fade {
                0.5 - 0.5 * (PI * (n - 1 - i) as f32 / fade as f32).cos()
            } else {
                1.0
            };
            out.push(0.6 * env * (2.0 * PI * f * t).sin());
        }
    }
    out.extend(std::iter::repeat(0.0).take(pad));
    out
}

fn goertzel(x: &[f32], freq: f32, rate: f32) -> f32 {
    let w = 2.0 * PI * freq / rate;
    let c = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &v in x {
        let s = v + c * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    s1 * s1 + s2 * s2 - c * s1 * s2
}

/// Strongest tone in the middle 80% of the symbol that starts at `start`.
fn classify(x: &[f32], start: usize, n: usize, rate: u32) -> Option<u8> {
    let a = start + n / 10;
    let b = start + n - n / 10;
    if b > x.len() {
        return None;
    }
    let w = &x[a..b];
    let mut best = 0usize;
    let mut best_e = -1.0f32;
    for (i, f) in TONES.iter().enumerate() {
        let e = goertzel(w, *f, rate as f32);
        if e > best_e {
            best_e = e;
            best = i;
        }
    }
    Some(best as u8)
}

fn read_byte(x: &[f32], start: usize, n: usize, rate: u32, first_symbol: usize) -> Option<u8> {
    let mut v = 0u8;
    for k in 0..4 {
        let s = classify(x, start + (first_symbol + k) * n, n, rate)?;
        v = (v << 2) | s;
    }
    Some(v)
}

fn read_frame(x: &[f32], start: usize, n: usize, rate: u32) -> Option<Vec<u8>> {
    let hdr = HEADER.len();
    let len = read_byte(x, start, n, rate, hdr)? as usize;
    let mut covered = vec![len as u8];
    for i in 0..len {
        covered.push(read_byte(x, start, n, rate, hdr + 4 + i * 4)?);
    }
    let crc_hi = read_byte(x, start, n, rate, hdr + 4 + len * 4)? as u16;
    let crc_lo = read_byte(x, start, n, rate, hdr + 8 + len * 4)? as u16;
    if crc16(&covered) == (crc_hi << 8) | crc_lo {
        Some(covered[1..].to_vec())
    } else {
        None
    }
}

/// Finds and decodes one frame anywhere in `x`.
pub fn decode(x: &[f32], rate: u32) -> Option<Vec<u8>> {
    let n = (rate * SYMBOL_MS / 1000) as usize;
    let step = (n / 8).max(1);
    let min_symbols = HEADER.len() + 4 + 8;
    if x.len() < n * min_symbols {
        return None;
    }
    let mut start = 0;
    while start + n * min_symbols <= x.len() {
        let mut matched = true;
        for (i, want) in HEADER.iter().enumerate() {
            if classify(x, start + i * n, n, rate) != Some(*want) {
                matched = false;
                break;
            }
        }
        if matched {
            if let Some(p) = read_frame(x, start, n, rate) {
                return Some(p);
            }
        }
        start += step;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
        let ratio = from as f32 / to as f32;
        let len = (x.len() as f32 / ratio) as usize;
        (0..len)
            .map(|i| {
                let pos = i as f32 * ratio;
                let a = pos as usize;
                let frac = pos - a as f32;
                let b = (a + 1).min(x.len() - 1);
                x[a] * (1.0 - frac) + x[b] * frac
            })
            .collect()
    }

    const PAYLOAD: &[u8] = &[1, 0x22, 0xB8, 9, 8, 7, 6, 5, 4, 100, 101, 102, 103];

    #[test]
    fn crc_known_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn roundtrip_clean() {
        let s = encode(PAYLOAD, 44100);
        assert_eq!(decode(&s, 44100).as_deref(), Some(PAYLOAD));
    }

    #[test]
    fn roundtrip_through_16k_quiet_noisy_with_odd_offset() {
        let mut seed = 7;
        let mut s: Vec<f32> = (0..12345).map(|_| lcg(&mut seed) * 0.05).collect();
        s.extend(encode(PAYLOAD, 44100).iter().map(|v| v * 0.2));
        s.extend((0..9000).map(|_| lcg(&mut seed) * 0.05));
        let noisy: Vec<f32> = s.iter().map(|v| v + lcg(&mut seed) * 0.05).collect();
        let r = resample(&noisy, 44100, 16000);
        assert_eq!(decode(&r, 16000).as_deref(), Some(PAYLOAD));
    }

    #[test]
    fn pure_noise_decodes_nothing() {
        let mut seed = 99;
        let s: Vec<f32> = (0..16000 * 6).map(|_| lcg(&mut seed) * 0.3).collect();
        assert_eq!(decode(&s, 16000), None);
    }

    #[test]
    fn corrupted_frame_is_rejected() {
        let mut s = encode(PAYLOAD, 44100);
        // wipe out a stretch in the middle of the payload
        let mid = s.len() / 2;
        for v in &mut s[mid..mid + 4000] {
            *v = 0.0;
        }
        assert_eq!(decode(&s, 44100), None);
    }
}
