//! Tiny acoustic modem: DTMF, two tones at once, 4 bits per symbol, like a phone keypad.
//!
//! Frame = header (12 symbols) + length byte + payload + CRC-16, all as symbols.
//! A symbol is one keypad digit: a low row tone and a high column tone together (55 ms),
//! then a 25 ms gap. The decoder scans the recording at 1/8-symbol steps for the header,
//! so it does not need to know when the sound started. The Kotlin decoder in the
//! Android app (`Modem.kt`) must stay identical to this file.

use std::f32::consts::PI;

const ROWS: [f32; 4] = [697.0, 770.0, 852.0, 941.0];
const COLS: [f32; 4] = [1209.0, 1336.0, 1477.0, 1633.0];
const TONE_MS: u32 = 55;
const GAP_MS: u32 = 25;
const SYMBOL_MS: u32 = TONE_MS + GAP_MS;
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

/// One byte is two keypad digits: high nibble first.
fn push_byte(syms: &mut Vec<u8>, b: u8) {
    syms.push(b >> 4);
    syms.push(b & 0xF);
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
    let tone_n = (rate * TONE_MS / 1000) as usize;
    let gap_n = (rate * GAP_MS / 1000) as usize;
    let fade = (rate as f32 * 0.004) as usize;
    let pad = (rate as f32 * 0.3) as usize;
    let mut out = vec![0.0f32; pad];
    for sym in frame_symbols(payload) {
        let row = ROWS[(sym >> 2) as usize];
        let col = COLS[(sym & 3) as usize];
        for i in 0..tone_n {
            let t = i as f32 / rate as f32;
            let env = if i < fade {
                0.5 - 0.5 * (PI * i as f32 / fade as f32).cos()
            } else if i >= tone_n - fade {
                0.5 - 0.5 * (PI * (tone_n - 1 - i) as f32 / fade as f32).cos()
            } else {
                1.0
            };
            // Each tone at 0.3 so the pair together peaks at 0.6, the same level as before.
            let wave = (2.0 * PI * row * t).sin() + (2.0 * PI * col * t).sin();
            out.push(0.3 * env * wave);
        }
        out.extend(std::iter::repeat_n(0.0, gap_n));
    }
    out.extend(std::iter::repeat_n(0.0, pad));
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

/// Which keypad digit sounds at `start`: strongest row tone and strongest column tone,
/// measured on the middle 80% of the tone, before the gap.
fn classify(x: &[f32], start: usize, rate: u32) -> Option<u8> {
    let tone = (rate * TONE_MS / 1000) as usize;
    let a = start + tone / 10;
    let b = start + tone - tone / 10;
    if b > x.len() {
        return None;
    }
    let w = &x[a..b];
    let (mut row, mut row_e) = (0usize, -1.0f32);
    for (i, f) in ROWS.iter().enumerate() {
        let e = goertzel(w, *f, rate as f32);
        if e > row_e {
            row_e = e;
            row = i;
        }
    }
    let (mut col, mut col_e) = (0usize, -1.0f32);
    for (i, f) in COLS.iter().enumerate() {
        let e = goertzel(w, *f, rate as f32);
        if e > col_e {
            col_e = e;
            col = i;
        }
    }
    Some((row as u8) << 2 | col as u8)
}

fn read_byte(x: &[f32], start: usize, n: usize, rate: u32, first_symbol: usize) -> Option<u8> {
    let mut v = 0u8;
    for k in 0..2 {
        let s = classify(x, start + (first_symbol + k) * n, rate)?;
        v = (v << 4) | s;
    }
    Some(v)
}

fn read_frame(x: &[f32], start: usize, n: usize, rate: u32) -> Option<Vec<u8>> {
    let hdr = HEADER.len();
    let len = read_byte(x, start, n, rate, hdr)? as usize;
    let mut covered = vec![len as u8];
    for i in 0..len {
        covered.push(read_byte(x, start, n, rate, hdr + 2 + i * 2)?);
    }
    let crc_hi = read_byte(x, start, n, rate, hdr + 2 + len * 2)? as u16;
    let crc_lo = read_byte(x, start, n, rate, hdr + 4 + len * 2)? as u16;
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
    let min_symbols = HEADER.len() + 2 + 4;
    if x.len() < n * min_symbols {
        return None;
    }
    let mut start = 0;
    while start + n * min_symbols <= x.len() {
        let mut matched = true;
        for (i, want) in HEADER.iter().enumerate() {
            if classify(x, start + i * n, rate) != Some(*want) {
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
    fn one_byte_is_two_keypad_digits() {
        let s = frame_symbols(&[0x12]);
        let body = HEADER.len() + 2; // skip the header and the length byte
        assert_eq!(&s[body..body + 2], &[1, 2]);
        // header + length + one byte + CRC = 12 + 2 + 2 + 4 symbols, 80 ms each
        assert_eq!(s.len(), 20);
        assert_eq!(s.len() as u32 * SYMBOL_MS, 1600);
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
        let s: Vec<f32> = (0..16000 * 3).map(|_| lcg(&mut seed) * 0.3).collect();
        assert_eq!(decode(&s, 16000), None);
    }

    #[test]
    fn corrupted_frame_is_rejected() {
        let mut s = encode(PAYLOAD, 44100);
        // wipe out five whole symbols inside the payload, so no shifted window can recover them
        let n = (44100 * SYMBOL_MS / 1000) as usize;
        let pad = (44100.0 * 0.3) as usize;
        let (from, to) = (pad + 16 * n, pad + 21 * n);
        for v in &mut s[from..to] {
            *v = 0.0;
        }
        assert_eq!(decode(&s, 44100), None);
    }
}
