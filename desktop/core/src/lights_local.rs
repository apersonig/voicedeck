//! Local (LAN) control of Tuya / Smart Life lights.
//!
//! This speaks the protocol the bulbs use on port 6668, so it needs no cloud project and no
//! IoT Core trial. The local key still comes from the Tuya cloud once; see the README.
//!
//! Three wire formats exist, and each bulb uses one of them:
//! * 3.3: frame prefix 55AA, CRC32, AES-128-ECB with the local key.
//! * 3.4: frame prefix 55AA, HMAC-SHA256, AES-128-ECB, plus a session key per connection.
//! * 3.5: frame prefix 6699, AES-128-GCM, plus a session key per connection.
//!
//! The reference is the tinytuya project. Tests use frames made with Python's `cryptography`,
//! so the crypto is not just checked against itself.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use aes_gcm::{
    aead::{Aead, Payload},
    Aes128Gcm, Nonce,
};
use hmac::{Hmac, KeyInit as HmacKeyInit, Mac};
use rand::RngCore;
use serde_json::{Map, Value};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, UdpSocket},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Every bulb listens here for local commands.
pub const PORT: u16 = 6668;
/// Bulbs broadcast their address and version on these UDP ports.
const UDP_PORTS: [u16; 3] = [6666, 6667, 7000];
/// The public key Tuya uses for its own discovery broadcasts (md5 of "yGAdlopoPVldABfn").
const UDP_KEY: [u8; 16] = [
    0x6c, 0x1e, 0xc8, 0xe2, 0xbb, 0x9b, 0xb5, 0x9a, 0xb5, 0x0b, 0x0d, 0xaf, 0x64, 0x9b, 0x41, 0x0a,
];

const PREFIX_55AA: u32 = 0x0000_55AA;
const SUFFIX_55AA: u32 = 0x0000_AA55;
const PREFIX_6699: u32 = 0x0000_6699;
const SUFFIX_6699: u32 = 0x0000_9966;

const CMD_SESS_START: u32 = 3;
const CMD_SESS_RESP: u32 = 4;
const CMD_SESS_FINISH: u32 = 5;
const CMD_CONTROL: u32 = 7;
const CMD_HEARTBEAT: u32 = 9;
const CMD_DP_QUERY: u32 = 10;
const CMD_DP_QUERY_NEW: u32 = 16;

/// Commands that never carry the "3.x" text header. Tuya's own code uses the same list.
fn no_header(cmd: u32) -> bool {
    matches!(cmd, 3 | 4 | 5 | 9 | 10 | 16 | 18 | 64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V32,
    V33,
    V34,
    V35,
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        match text.trim() {
            "3.2" => Some(Version::V32),
            "3.3" => Some(Version::V33),
            "3.4" => Some(Version::V34),
            "3.5" => Some(Version::V35),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Version::V32 => "3.2",
            Version::V33 => "3.3",
            Version::V34 => "3.4",
            Version::V35 => "3.5",
        }
    }

    /// The 15-byte "3.3" + 12 zero bytes header.
    fn header(self) -> [u8; 15] {
        let mut h = [0u8; 15];
        h[..3].copy_from_slice(self.label().as_bytes());
        h
    }

    fn is_gcm(self) -> bool {
        matches!(self, Version::V35)
    }

    fn is_hmac(self) -> bool {
        matches!(self, Version::V34)
    }
}

/// One TCP conversation with one bulb. Drop it when the command is done.
pub struct Session {
    stream: TcpStream,
    version: Version,
    key: [u8; 16],
    id: String,
    seq: u32,
    ip: String,
}

impl Session {
    /// Connects and, for protocol 3.4 and 3.5, agrees a session key.
    pub fn open_at(
        addr: SocketAddr,
        id: &str,
        key: &str,
        version: Version,
        timeout: Duration,
    ) -> Result<Session, String> {
        let key = key_bytes(key)?;
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("could not reach the light at {addr}: {e}"))?;
        stream.set_read_timeout(Some(timeout)).ok();
        stream.set_write_timeout(Some(timeout)).ok();
        stream.set_nodelay(true).ok();
        let mut s = Session {
            stream,
            version,
            key,
            id: id.to_string(),
            seq: 1,
            ip: addr.ip().to_string(),
        };
        if version.is_hmac() || version.is_gcm() {
            s.negotiate()?;
        }
        Ok(s)
    }

    /// The address this session used, so the caller can remember it.
    pub fn ip(&self) -> &str {
        &self.ip
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// Current data points, keyed by their number as text ("20", "22", ...).
    pub fn dps(&mut self) -> Result<BTreeMap<String, Value>, String> {
        let body = self.query_payload();
        self.send(CMD_DP_QUERY, body.as_bytes(), self.key)?;
        let frame = self.receive()?;
        if frame.retcode != 0 {
            return Err(format!(
                "the light refused the status request (code {})",
                frame.retcode
            ));
        }
        let first = parse_dps(&frame.payload);
        if first.is_ok() {
            return first;
        }
        // A few bulbs only answer the newer query command.
        self.send(CMD_DP_QUERY_NEW, body.as_bytes(), self.key)?;
        let frame = self.receive()?;
        if frame.retcode != 0 {
            return Err(format!(
                "the light refused the status request (code {})",
                frame.retcode
            ));
        }
        parse_dps(&frame.payload)
    }

    /// Sends one state change, e.g. {"20": true}.
    pub fn control(&mut self, dps: Value) -> Result<(), String> {
        let body = serde_json::json!({
            "devId": self.id,
            "uid": self.id,
            "t": now(),
            "dps": dps,
        })
        .to_string();
        self.send(CMD_CONTROL, body.as_bytes(), self.key)?;
        // Do not report a change we could not confirm. A dead connection or a refusal is an error.
        let frame = self.receive()?;
        if frame.retcode != 0 {
            return Err(format!(
                "the light refused the command (code {})",
                frame.retcode
            ));
        }
        Ok(())
    }

    fn query_payload(&self) -> String {
        serde_json::json!({
            "gwId": self.id,
            "devId": self.id,
            "uid": self.id,
            "t": now(),
        })
        .to_string()
    }

    /// 3.4 and 3.5: exchange nonces, prove the local key, then use the XOR as the session key.
    fn negotiate(&mut self) -> Result<(), String> {
        let real = self.key;
        let mut nonce = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut nonce);
        self.send(CMD_SESS_START, &nonce, real)?;
        let frame = self.receive()?;
        if frame.cmd != CMD_SESS_RESP {
            return Err("the light did not agree a session key".into());
        }
        if frame.payload.len() < 48 {
            return Err("the light sent a short session key answer".into());
        }
        let mut remote = [0u8; 16];
        remote.copy_from_slice(&frame.payload[..16]);
        if hmac_sha(&real, &nonce) != frame.payload[16..48] {
            return Err("the light did not accept the local key".into());
        }
        let finish = hmac_sha(&real, &remote);
        self.send(CMD_SESS_FINISH, &finish, real)?;
        for i in 0..16 {
            self.key[i] = nonce[i] ^ remote[i];
        }
        Ok(())
    }

    fn send(&mut self, cmd: u32, plain: &[u8], key: [u8; 16]) -> Result<(), String> {
        let nonce = rand::random::<[u8; 12]>();
        let frame = encode_frame(self.version, &key, self.seq, cmd, plain, nonce);
        self.seq = self.seq.wrapping_add(1);
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("could not send to the light: {e}"))
    }

    fn receive(&mut self) -> Result<Frame, String> {
        loop {
            let mut header = [0u8; 20];
            self.stream
                .read_exact(&mut header[..4])
                .map_err(|e| format!("no answer from the light: {e}"))?;
            let prefix = be32(&header, 0);
            let (header_len, total) = match prefix {
                PREFIX_55AA => {
                    self.stream
                        .read_exact(&mut header[4..16])
                        .map_err(|e| format!("short answer from the light: {e}"))?;
                    let len = be32(&header, 12) as usize;
                    (16, 16 + len)
                }
                PREFIX_6699 => {
                    self.stream
                        .read_exact(&mut header[4..20])
                        .map_err(|e| format!("short answer from the light: {e}"))?;
                    let len = be32(&header, 16) as usize;
                    (20, 20 + len + 4)
                }
                other => return Err(format!("unexpected answer from the light (0x{other:08x})")),
            };
            if total > 64 * 1024 {
                return Err("the light sent an oversized answer".into());
            }
            let mut frame = vec![0u8; total];
            frame[..header_len].copy_from_slice(&header[..header_len]);
            self.stream
                .read_exact(&mut frame[header_len..])
                .map_err(|e| format!("short answer from the light: {e}"))?;
            let decoded = decode_frame(&frame, self.version, self.key)?;
            if decoded.cmd == CMD_HEARTBEAT {
                continue;
            }
            return Ok(decoded);
        }
    }
}

/// One decoded message: command number, return code and (decrypted) payload.
#[derive(Debug)]
struct Frame {
    cmd: u32,
    retcode: u32,
    payload: Vec<u8>,
}

fn key_bytes(key: &str) -> Result<[u8; 16], String> {
    let bytes = key.trim().as_bytes();
    if bytes.len() != 16 {
        return Err(format!(
            "the local key must be exactly 16 characters, not {}",
            bytes.len()
        ));
    }
    let mut k = [0u8; 16];
    k.copy_from_slice(bytes);
    Ok(k)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hmac_sha(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as HmacKeyInit>::new_from_slice(key).expect("HMAC accepts any key");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn pad(data: &[u8]) -> Vec<u8> {
    let n = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.extend(std::iter::repeat_n(n as u8, n));
    out
}

fn unpad(data: &[u8]) -> Result<Vec<u8>, String> {
    let n = *data.last().ok_or("the light sent an empty payload")? as usize;
    if n == 0
        || n > 16
        || n > data.len()
        || !data[data.len() - n..].iter().all(|b| *b as usize == n)
    {
        return Err("could not read the answer from the light. Check the local key.".into());
    }
    Ok(data[..data.len() - n].to_vec())
}

fn ecb(key: &[u8; 16], data: &[u8], encrypt: bool) -> Vec<u8> {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    for chunk in out.chunks_mut(16) {
        let block = GenericArray::from_mut_slice(chunk);
        if encrypt {
            cipher.encrypt_block(block);
        } else {
            cipher.decrypt_block(block);
        }
    }
    out
}

fn gcm_encrypt(
    key: &[u8; 16],
    nonce: [u8; 12],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, String> {
    let cipher = Aes128Gcm::new_from_slice(key).map_err(|_| "bad local key length")?;
    cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad })
        .map_err(|_| "could not encrypt the message".to_string())
}

fn gcm_decrypt(key: &[u8; 16], nonce: &[u8], aad: &[u8], body: &[u8]) -> Result<Vec<u8>, String> {
    if body.len() < 16 {
        return Err("short encrypted answer from the light".into());
    }
    let cipher = Aes128Gcm::new_from_slice(key).map_err(|_| "bad local key length")?;
    cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: body, aad })
        .map_err(|_| "could not decrypt the answer. Check the local key.".to_string())
}

/// True when the bytes start with "3.x" and 12 zero bytes.
fn strip_version_header(data: &[u8]) -> Option<&[u8]> {
    if data.len() >= 15 && data[0] == b'3' && data[1] == b'.' && data[3..15].iter().all(|b| *b == 0)
    {
        Some(&data[15..])
    } else {
        None
    }
}

/// The 55AA frame with a CRC32 (3.3) or HMAC-SHA256 (3.4).
fn frame_55aa(seq: u32, cmd: u32, body: &[u8], hmac: bool, key: &[u8; 16]) -> Vec<u8> {
    let tail = if hmac { 32 + 4 } else { 4 + 4 };
    let mut out = Vec::with_capacity(16 + body.len() + tail);
    out.extend_from_slice(&PREFIX_55AA.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&cmd.to_be_bytes());
    out.extend_from_slice(&((body.len() + tail) as u32).to_be_bytes());
    out.extend_from_slice(body);
    if hmac {
        out.extend_from_slice(&hmac_sha(key, &out));
    } else {
        out.extend_from_slice(&crc32(&out).to_be_bytes());
    }
    out.extend_from_slice(&SUFFIX_55AA.to_be_bytes());
    out
}

/// The 6699 frame with AES-GCM (3.5). `plain` is encrypted as is.
fn frame_6699(seq: u32, cmd: u32, plain: &[u8], key: &[u8; 16], nonce: [u8; 12]) -> Vec<u8> {
    let mut header = Vec::with_capacity(20);
    header.extend_from_slice(&PREFIX_6699.to_be_bytes());
    header.extend_from_slice(&0u32.to_be_bytes());
    header.extend_from_slice(&seq.to_be_bytes());
    header.extend_from_slice(&cmd.to_be_bytes());
    header.extend_from_slice(&((plain.len() + 28) as u32).to_be_bytes());
    let aad = header[4..20].to_vec();
    let mut out = header;
    out.extend_from_slice(&nonce);
    let mut body = gcm_encrypt(key, nonce, &aad, plain).expect("AES-GCM accepts a 16-byte key");
    out.append(&mut body);
    out.extend_from_slice(&SUFFIX_6699.to_be_bytes());
    out
}

/// Builds a client request. Control commands carry the "3.x" text header; queries do not.
fn encode_frame(
    version: Version,
    key: &[u8; 16],
    seq: u32,
    cmd: u32,
    plain: &[u8],
    nonce: [u8; 12],
) -> Vec<u8> {
    let header = version.header();
    match version {
        Version::V32 | Version::V33 => {
            let mut body = Vec::new();
            if !no_header(cmd) {
                body.extend_from_slice(&header);
            }
            body.extend_from_slice(&ecb(key, &pad(plain), true));
            frame_55aa(seq, cmd, &body, false, key)
        }
        Version::V34 => {
            let mut data = Vec::new();
            if !no_header(cmd) {
                data.extend_from_slice(&header);
            }
            data.extend_from_slice(plain);
            frame_55aa(seq, cmd, &ecb(key, &pad(&data), true), true, key)
        }
        Version::V35 => {
            let mut data = Vec::new();
            if !no_header(cmd) {
                data.extend_from_slice(&header);
            }
            data.extend_from_slice(plain);
            frame_6699(seq, cmd, &data, key, nonce)
        }
    }
}

fn be32(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Decodes one complete frame from a bulb.
fn decode_frame(frame: &[u8], version: Version, key: [u8; 16]) -> Result<Frame, String> {
    if frame.len() < 24 {
        return Err("short answer from the light".into());
    }
    let prefix = be32(frame, 0);
    if prefix == PREFIX_55AA {
        let cmd = be32(frame, 8);
        let len = be32(frame, 12) as usize;
        if frame.len() < 16 + len || len < 12 {
            return Err("short answer from the light".into());
        }
        let body = &frame[16..16 + len];
        let tail = if version.is_hmac() { 32 + 4 } else { 4 + 4 };
        if len < tail + 4 {
            return Err("short answer from the light".into());
        }
        let signed = &frame[..16 + len - tail];
        if version.is_hmac() {
            if hmac_sha(&key, signed) != body[len - tail..len - 4] {
                return Err(
                    "the answer from the light did not pass its check. Check the local key.".into(),
                );
            }
        } else if crc32(signed) != be32(frame, 16 + len - 8) {
            return Err("the answer from the light was damaged".into());
        }
        let retcode = be32(body, 0);
        let mut encrypted = &body[4..len - tail];
        if let Some(rest) = strip_version_header(encrypted) {
            encrypted = rest;
        }
        let plain = if version.is_hmac() {
            let clear = ecb(&key, encrypted, false);
            strip_version_header(&clear).unwrap_or(&clear).to_vec()
        } else {
            ecb(&key, encrypted, false)
        };
        return Ok(Frame {
            cmd,
            retcode,
            payload: unpad(&plain)?,
        });
    }
    if prefix == PREFIX_6699 {
        let cmd = be32(frame, 12);
        let len = be32(frame, 16) as usize;
        if len < 28 || frame.len() < 20 + len + 4 {
            return Err("short answer from the light".into());
        }
        let body = &frame[20..20 + len];
        let nonce = &body[..12];
        let mut plain = gcm_decrypt(&key, nonce, &frame[4..20], &body[12..])?;
        if let Some(rest) = strip_version_header(&plain) {
            plain = rest.to_vec();
        }
        // A return code is present on some answers, but not on the session key handshake.
        let (retcode, payload) = if plain.first() == Some(&b'{') || plain.len() < 4 {
            (0, plain)
        } else if plain.get(4) == Some(&b'{') {
            (be32(&plain, 0), plain[4..].to_vec())
        } else {
            (0, plain)
        };
        return Ok(Frame {
            cmd,
            retcode,
            payload,
        });
    }
    Err("the light did not answer with a Tuya message".into())
}

fn parse_dps(payload: &[u8]) -> Result<BTreeMap<String, Value>, String> {
    let value: Value = serde_json::from_slice(payload)
        .map_err(|_| "could not read the light's state".to_string())?;
    let dps = value
        .get("dps")
        .or_else(|| value.get("data").and_then(|d| d.get("dps")))
        .and_then(|d| d.as_object())
        .ok_or("the light sent no data points")?;
    Ok(dps.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Finds one bulb by its device ID using the broadcast it sends on the local network.
pub fn discover(id: &str, timeout: Duration) -> Result<(String, Option<Version>), String> {
    let sockets: Vec<UdpSocket> = UDP_PORTS
        .iter()
        .filter_map(|port| UdpSocket::bind(("0.0.0.0", *port)).ok())
        .collect();
    if sockets.is_empty() {
        return Err("could not listen for lights on this PC.".into());
    }
    for s in &sockets {
        s.set_read_timeout(Some(Duration::from_millis(250))).ok();
    }
    let start = Instant::now();
    while start.elapsed() < timeout {
        for s in &sockets {
            let mut buf = [0u8; 2048];
            if let Ok((n, from)) = s.recv_from(&mut buf) {
                if let Some(found) = parse_broadcast(&buf[..n], from) {
                    if found.0 == id {
                        return Ok((found.1, found.2));
                    }
                }
            }
        }
    }
    Err(format!("did not find the light {id} on this Wi-Fi."))
}

/// Reads a Tuya discovery datagram and returns (device id, address, version).
fn parse_broadcast(data: &[u8], from: SocketAddr) -> Option<(String, String, Option<Version>)> {
    let mut candidates = Vec::new();
    if let Some(v) = json_bytes(data) {
        candidates.push(v);
    }
    if data.len() > 16 && be32(data, 0) == PREFIX_55AA {
        let len = be32(data, 12) as usize;
        if data.len() >= 16 + len && len >= 8 {
            let payload = &data[16..16 + len - 8];
            if let Some(v) = json_bytes(payload) {
                candidates.push(v);
            }
            if let Some(clear) = open_udp(payload) {
                candidates.push(clear);
            }
        }
    }
    // 3.5 bulbs report in a 6699 frame, encrypted with the public UDP key and no session.
    if data.len() > 24 && be32(data, 0) == PREFIX_6699 {
        let len = be32(data, 16) as usize;
        if len >= 28 && data.len() >= 20 + len + 4 {
            let body = &data[20..20 + len];
            if let Ok(clear) = gcm_decrypt(&UDP_KEY, &body[..12], &data[4..20], &body[12..]) {
                if let Some(v) = json_bytes(&clear) {
                    candidates.push(v);
                }
            }
        }
    }
    if let Some(clear) = open_udp(data) {
        candidates.push(clear);
    }
    for v in candidates {
        let id = v["gwId"]
            .as_str()
            .or_else(|| v["devId"].as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let ip = v["ip"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| from.ip().to_string());
        let version = v["version"]
            .as_str()
            .map(str::to_string)
            .or_else(|| v["version"].as_f64().map(|n| format!("{n}")))
            .and_then(|s| Version::parse(&s));
        return Some((id, ip, version));
    }
    None
}

fn open_udp(data: &[u8]) -> Option<Value> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let clear = unpad(&ecb(&UDP_KEY, data, false)).ok()?;
    json_bytes(&clear)
}

/// Parses a broadcast JSON, ignoring the zero padding some bulbs add.
fn json_bytes(data: &[u8]) -> Option<Value> {
    let end = data
        .iter()
        .rposition(|b| *b != 0)
        .map(|i| i + 1)
        .unwrap_or(0);
    serde_json::from_slice(&data[..end]).ok()
}

fn addr(ip: &str) -> Result<SocketAddr, String> {
    let ip: IpAddr = ip
        .trim()
        .parse()
        .map_err(|_| format!("\"{ip}\" is not an IP address."))?;
    Ok(SocketAddr::new(ip, PORT))
}

/// Opens a session, finding the bulb and its protocol version when needed.
pub fn open(
    id: &str,
    key: &str,
    ip_hint: Option<&str>,
    cached: Option<(String, Version)>,
    timeout: Duration,
) -> Result<Session, String> {
    if let Some((ip, version)) = cached {
        if let Ok(a) = addr(&ip) {
            if let Ok(s) = Session::open_at(a, id, key, version, timeout) {
                return Ok(s);
            }
        }
    }
    let (ip, version) = match discover(id, Duration::from_secs(3)) {
        Ok((ip, version)) => (ip, version),
        Err(e) => match ip_hint.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ip) => (ip.to_string(), None),
            None => {
                return Err(format!(
                    "{e} Add the light's IP under Local IPs in Settings, or check that the light is on the same Wi-Fi."
                ))
            }
        },
    };
    let a = addr(&ip)?;
    let version = match version {
        Some(v) => v,
        None => probe(a, id, key, timeout)?,
    };
    Session::open_at(a, id, key, version, timeout)
}

/// Tries the three wire formats. A wrong format gets no answer, so this is slow but only runs
/// when discovery did not tell us the version.
fn probe(a: SocketAddr, id: &str, key: &str, timeout: Duration) -> Result<Version, String> {
    let short = timeout.min(Duration::from_millis(1500));
    let mut last = String::new();
    for version in [Version::V33, Version::V35, Version::V34] {
        match Session::open_at(a, id, key, version, short) {
            Ok(mut s) => match s.dps() {
                Ok(_) => return Ok(version),
                Err(e) => last = e,
            },
            Err(e) => last = e,
        }
    }
    Err(format!(
        "the light did not answer on the local network: {last}"
    ))
}

/// One command as local data points, built from the current state of the bulb.
///
/// Bulbs use standard numbers: 20 = on/off, 21 = mode, 22 = brightness, 23 = white
/// temperature, 24 = colour. A few old bulbs use 1, 2, 3 and 5 instead, so those are accepted
/// when they are the ones the bulb reports.
pub fn change(
    cmd: crate::lights::LightCmd,
    dps: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    use crate::lights::LightCmd;
    let present = |ids: &[&str]| {
        ids.iter()
            .find(|id| dps.contains_key(**id))
            .map(|id| id.to_string())
    };
    let mut out = Map::new();

    match cmd {
        LightCmd::On | LightCmd::Off => {
            let key = present(&["20", "1"]).unwrap_or_else(|| "20".into());
            out.insert(key, Value::Bool(cmd == LightCmd::On));
        }
        LightCmd::Brighter | LightCmd::Dimmer => {
            // 22 is the modern 10..1000 range; older bulbs use 2 with 25..255.
            let (key, min, max) = if let Some(k) = present(&["22"]) {
                (k, 10, 1000)
            } else if let Some(k) = present(&["2"]) {
                (k, 25, 255)
            } else {
                return Err("this light cannot be dimmed".into());
            };
            let current = dps
                .get(&key)
                .and_then(Value::as_i64)
                .unwrap_or((min + max) / 2);
            let next = crate::lights::step_brightness(current, min, max, cmd == LightCmd::Brighter);
            out.insert(key, Value::from(next));
        }
        LightCmd::Brightness(percent) => {
            let (key, min, max) = if let Some(k) = present(&["22"]) {
                (k, 10, 1000)
            } else if let Some(k) = present(&["2"]) {
                (k, 25, 255)
            } else {
                return Err("this light cannot be dimmed".into());
            };
            let value = min + (max - min) * percent.min(100) as i64 / 100;
            out.insert(key, Value::from(value));
        }
        LightCmd::White(cool) => {
            if let Some(key) = present(&["23"]) {
                if dps.contains_key("21") {
                    out.insert("21".into(), Value::from("white"));
                }
                out.insert(key, Value::from(cool as i64 * 10));
            } else if let Some(key) = present(&["3"]) {
                out.insert(key, Value::from(cool as i64 * 255 / 100));
            } else {
                return Err("this light has no white temperature control".into());
            }
        }
        LightCmd::Colour(hue) => {
            let (key, saturation, max) = if let Some(k) = present(&["24"]) {
                (k, 1000, 1000)
            } else if let Some(k) = present(&["5"]) {
                (k, 255, 255)
            } else {
                return Err("this light cannot show colours".into());
            };
            if dps.contains_key("21") {
                out.insert("21".into(), Value::from("colour"));
            }
            let v = colour_value(dps.get(&key)).clamp(1, max);
            out.insert(
                key,
                Value::from(format!("{hue:04x}{saturation:04x}{v:04x}")),
            );
        }
    }
    Ok(Value::Object(out))
}

/// The value (brightness) part of a stored colour, as 0 to 1000.
fn colour_value(value: Option<&Value>) -> u16 {
    match value {
        Some(Value::String(s)) if s.len() == 12 => {
            u16::from_str_radix(&s[8..12], 16).unwrap_or(1000)
        }
        Some(Value::Object(o)) => o.get("v").and_then(Value::as_u64).unwrap_or(1000) as u16,
        _ => 1000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;
    use std::thread;

    const KEY: &str = "0123456789abcdef";
    const DATA: &[u8] = br#"{"gwId":"abc","devId":"abc","uid":"abc","t":"1700000000"}"#;
    const NONCE: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn k() -> [u8; 16] {
        key_bytes(KEY).unwrap()
    }

    #[test]
    fn crc_matches_the_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn ecb_and_padding_match_the_reference() {
        // Made with Python's cryptography: AES-128-ECB, PKCS7, key 0123456789abcdef.
        let cipher = "4fccec16027646a67de7d69a81745b28f453edabddc7e4a952cbebbac1e4aed6\
                      552ae08abc57c95ce6eea621e55242e765ac5e1d1e3c3c395817ca95740225b4";
        let encrypted = ecb(&k(), &pad(DATA), true);
        assert_eq!(hex(cipher), encrypted);
        assert_eq!(unpad(&ecb(&k(), &encrypted, false)).unwrap(), DATA);
    }

    #[test]
    fn frames_match_the_reference() {
        // 3.3 status query: no text header, CRC32.
        let want = "000055aa000000010000000a000000484fccec16027646a67de7d69a81745b28f453edabddc7e4a952cbebbac1e4aed6552ae08abc57c95ce6eea621e55242e765ac5e1d1e3c3c395817ca95740225b43360e9580000aa55";
        assert_eq!(
            encode_frame(Version::V33, &k(), 1, CMD_DP_QUERY, DATA, NONCE),
            hex(want)
        );

        // 3.3 control: "3.3" + 12 zeros sits outside the encryption.
        let want = "000055aa000000010000000700000057332e330000000000000000000000004fccec16027646a67de7d69a81745b28f453edabddc7e4a952cbebbac1e4aed6552ae08abc57c95ce6eea621e55242e765ac5e1d1e3c3c395817ca95740225b47b3427790000aa55";
        assert_eq!(
            encode_frame(Version::V33, &k(), 1, CMD_CONTROL, DATA, NONCE),
            hex(want)
        );

        // 3.4 status query: HMAC-SHA256 instead of CRC32.
        let want = "000055aa000000010000000a000000644fccec16027646a67de7d69a81745b28f453edabddc7e4a952cbebbac1e4aed6552ae08abc57c95ce6eea621e55242e765ac5e1d1e3c3c395817ca95740225b44ab9921c3905a8f50c3bb3c2c92f2c988db471941dae309fd8890ebf3b57cae00000aa55";
        assert_eq!(
            encode_frame(Version::V34, &k(), 1, CMD_DP_QUERY, DATA, NONCE),
            hex(want)
        );

        // 3.5 status query: 6699 prefix and AES-GCM.
        let want = "0000669900000000000000010000000a00000055000102030405060708090a0b861da36a5710190cca476579e2b7924965a11e9e2589682a150ac8dfcddec2087c2dbd8f928dbaeb485385a45c5c6a115352391e044173547f19dc40fdd01edf53a5d4b6a52d596c0300009966";
        assert_eq!(
            encode_frame(Version::V35, &k(), 1, CMD_DP_QUERY, DATA, NONCE),
            hex(want)
        );
    }

    #[test]
    fn decodes_a_reference_answer() {
        // 3.3 status answer: return code 0, then the encrypted JSON above.
        let frame = "000055aa000000010000000a0000004c000000004fccec16027646a67de7d69a81745b28f453edabddc7e4a952cbebbac1e4aed6552ae08abc57c95ce6eea621e55242e765ac5e1d1e3c3c395817ca95740225b4af559a690000aa55";
        let f = decode_frame(&hex(frame), Version::V33, k()).unwrap();
        assert_eq!(f.retcode, 0);
        assert_eq!(f.cmd, CMD_DP_QUERY);
        assert_eq!(f.payload, DATA);
    }

    #[test]
    fn a_bad_checksum_is_refused() {
        let mut frame = hex("000055aa000000010000000a0000004c000000004fccec16027646a67de7d69a81745b28f453edabddc7e4a952cbebbac1e4aed6552ae08abc57c95ce6eea621e55242e765ac5e1d1e3c3c395817ca95740225b4af559a690000aa55");
        frame[30] ^= 1;
        assert!(decode_frame(&frame, Version::V33, k()).is_err());
    }

    #[test]
    fn colour_keeps_brightness_and_uses_degrees() {
        let dps: BTreeMap<String, Value> = serde_json::from_value(
            json!({"20": true, "21": "white", "22": 500, "23": 250, "24": "000003e801f4"}),
        )
        .unwrap();
        assert_eq!(
            change(crate::lights::LightCmd::Colour(240), &dps).unwrap(),
            json!({"21": "colour", "24": "00f003e801f4"})
        );
        assert_eq!(
            change(crate::lights::LightCmd::White(50), &dps).unwrap(),
            json!({"21": "white", "23": 500})
        );
        assert_eq!(
            change(crate::lights::LightCmd::On, &dps).unwrap(),
            json!({"20": true})
        );
        assert_eq!(
            change(crate::lights::LightCmd::Off, &dps).unwrap(),
            json!({"20": false})
        );
        assert_eq!(
            change(crate::lights::LightCmd::Brighter, &dps).unwrap(),
            json!({"22": 698})
        );
        assert_eq!(
            change(crate::lights::LightCmd::Brightness(30), &dps).unwrap(),
            json!({"22": 307})
        );
    }

    #[test]
    fn old_bulbs_use_their_own_ranges() {
        let dps: BTreeMap<String, Value> =
            serde_json::from_value(json!({"1": true, "2": 100, "3": 0, "5": "000003e803e8"}))
                .unwrap();
        assert_eq!(
            change(crate::lights::LightCmd::Off, &dps).unwrap(),
            json!({"1": false})
        );
        // DP 2 is 25..255, so a step is 46.
        assert_eq!(
            change(crate::lights::LightCmd::Dimmer, &dps).unwrap(),
            json!({"2": 54})
        );
        assert_eq!(
            change(crate::lights::LightCmd::Brightness(50), &dps).unwrap(),
            json!({"2": 140})
        );
        // DP 3 is 0..255.
        assert_eq!(
            change(crate::lights::LightCmd::White(50), &dps).unwrap(),
            json!({"3": 127})
        );
        // DP 5 uses 0..255 for saturation and value.
        assert_eq!(
            change(crate::lights::LightCmd::Colour(0), &dps).unwrap(),
            json!({"5": "000000ff00ff"})
        );
    }

    #[test]
    fn discovery_reads_the_three_datagram_shapes() {
        let from: SocketAddr = "192.168.1.9:6667".parse().unwrap();
        let text = br#"{"ip":"192.168.1.50","gwId":"abc","version":"3.3"}"#;
        let (id, ip, v) = parse_broadcast(text, from).unwrap();
        assert_eq!(
            (id.as_str(), ip.as_str(), v),
            ("abc", "192.168.1.50", Some(Version::V33))
        );

        // 3.3 bulbs encrypt with the public key.
        let encrypted = ecb(&UDP_KEY, &pad(text), true);
        let (id, ip, v) = parse_broadcast(&encrypted, from).unwrap();
        assert_eq!(
            (id.as_str(), ip.as_str(), v),
            ("abc", "192.168.1.50", Some(Version::V33))
        );

        // 3.5 bulbs send a 6699 AES-GCM frame with the same public key.
        let text = br#"{"ip":"192.168.1.51","gwId":"abc","version":"3.5"}"#;
        let frame = frame_6699(1, 19, text, &UDP_KEY, NONCE);
        let (id, ip, v) = parse_broadcast(&frame, from).unwrap();
        assert_eq!(
            (id.as_str(), ip.as_str(), v),
            ("abc", "192.168.1.51", Some(Version::V35))
        );

        assert!(parse_broadcast(b"not a tuya packet", from).is_none());
    }

    #[test]
    fn a_bad_local_key_is_refused_before_connecting() {
        let a: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let e = match Session::open_at(a, "abc", "short", Version::V33, Duration::from_millis(50)) {
            Err(e) => e,
            Ok(_) => panic!("a short key must be refused"),
        };
        assert!(e.contains("16 characters"), "{e}");
    }

    /// Reads a request (no return code) from the test bulb.
    fn read_request(stream: &mut TcpStream, version: Version) -> (u32, Vec<u8>) {
        let mut head = [0u8; 16];
        stream.read_exact(&mut head).unwrap();
        assert_eq!(be32(&head, 0), PREFIX_55AA);
        let cmd = be32(&head, 8);
        let len = be32(&head, 12) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).unwrap();
        assert_eq!(
            crc32(
                &head[..16]
                    .iter()
                    .copied()
                    .chain(body[..len - 8].iter().copied())
                    .collect::<Vec<_>>()
            ),
            be32(&body, len - 8)
        );
        let encrypted = &body[..len - 8];
        let clear = if version == Version::V34 {
            ecb(&k(), encrypted, false)
        } else {
            let enc = strip_version_header(encrypted).unwrap_or(encrypted);
            ecb(&k(), enc, false)
        };
        (cmd, unpad(&clear).unwrap())
    }

    /// Builds an answer the way a 3.3 bulb does: return code, then the encrypted JSON.
    fn answer_33(seq: u32, cmd: u32, text: &str) -> Vec<u8> {
        let mut body = 0u32.to_be_bytes().to_vec();
        body.extend(ecb(&k(), &pad(text.as_bytes()), true));
        frame_55aa(seq, cmd, &body, false, &k())
    }

    #[test]
    fn talks_to_a_fake_bulb() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = listener.local_addr().unwrap();
        let bulb = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (cmd, body) = read_request(&mut s, Version::V33);
            assert_eq!(cmd, CMD_DP_QUERY);
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["devId"], "abc");
            s.write_all(&answer_33(
                2,
                CMD_DP_QUERY,
                r#"{"devId":"abc","dps":{"20":false,"21":"white","22":500,"24":"000003e803e8"}}"#,
            ))
            .unwrap();

            let (cmd, body) = read_request(&mut s, Version::V33);
            assert_eq!(cmd, CMD_CONTROL);
            let request: Value = serde_json::from_slice(&body).unwrap();
            s.write_all(&answer_33(3, CMD_CONTROL, r#"{"devId":"abc"}"#))
                .unwrap();
            request
        });

        let mut session =
            Session::open_at(a, "abc", KEY, Version::V33, Duration::from_secs(2)).unwrap();
        let dps = session.dps().unwrap();
        assert_eq!(dps["20"], json!(false));
        let change = change(crate::lights::LightCmd::Colour(240), &dps).unwrap();
        session.control(change).unwrap();
        let request = bulb.join().unwrap();
        assert_eq!(
            request["dps"],
            json!({"21": "colour", "24": "00f003e803e8"})
        );
    }

    /// Reads one client request from a fake bulb and decrypts it.
    fn read_client(stream: &mut TcpStream, version: Version, key: &[u8; 16]) -> (u32, Vec<u8>) {
        let mut head = [0u8; 20];
        stream.read_exact(&mut head[..4]).unwrap();
        let prefix = be32(&head, 0);
        let (header_len, body_len) = if prefix == PREFIX_55AA {
            stream.read_exact(&mut head[4..16]).unwrap();
            (16, be32(&head, 12) as usize)
        } else {
            stream.read_exact(&mut head[4..20]).unwrap();
            (20, be32(&head, 16) as usize)
        };
        let mut frame = vec![0u8; header_len + body_len + if header_len == 20 { 4 } else { 0 }];
        frame[..header_len].copy_from_slice(&head[..header_len]);
        stream.read_exact(&mut frame[header_len..]).unwrap();
        let cmd = be32(&frame, if header_len == 16 { 8 } else { 12 });
        let body = &frame[header_len..header_len + body_len];
        let clear = if prefix == PREFIX_55AA {
            let tail = if version.is_hmac() { 36 } else { 8 };
            if version.is_hmac() {
                assert_eq!(
                    hmac_sha(key, &frame[..header_len + body_len - 36]),
                    &body[body_len - 36..body_len - 4]
                );
            }
            unpad(&ecb(key, &body[..body_len - tail], false)).unwrap()
        } else {
            gcm_decrypt(key, &body[..12], &frame[4..20], &body[12..]).unwrap()
        };
        (cmd, clear)
    }

    /// Writes one answer from a fake bulb.
    fn write_reply(
        stream: &mut TcpStream,
        version: Version,
        key: &[u8; 16],
        seq: u32,
        cmd: u32,
        text: &[u8],
    ) {
        let frame = if version.is_hmac() {
            let mut body = 0u32.to_be_bytes().to_vec();
            body.extend(ecb(key, &pad(text), true));
            frame_55aa(seq, cmd, &body, true, key)
        } else {
            frame_6699(seq, cmd, text, key, [7; 12])
        };
        stream.write_all(&frame).unwrap();
    }

    #[test]
    fn negotiates_with_a_34_bulb() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = listener.local_addr().unwrap();
        let bulb = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let real = k();
            let (cmd, nonce) = read_client(&mut s, Version::V34, &real);
            assert_eq!(cmd, CMD_SESS_START);
            assert_eq!(nonce.len(), 16);
            let remote = [9u8; 16];
            let mut answer = remote.to_vec();
            answer.extend_from_slice(&hmac_sha(&real, &nonce));
            write_reply(&mut s, Version::V34, &real, 2, CMD_SESS_RESP, &answer);
            let (cmd, mac) = read_client(&mut s, Version::V34, &real);
            assert_eq!(cmd, CMD_SESS_FINISH);
            assert_eq!(mac, hmac_sha(&real, &remote));
            let mut session = [0u8; 16];
            for i in 0..16 {
                session[i] = nonce[i] ^ remote[i];
            }
            let (cmd, body) = read_client(&mut s, Version::V34, &session);
            assert_eq!(cmd, CMD_DP_QUERY);
            let query: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(query["devId"], "abc");
            write_reply(
                &mut s,
                Version::V34,
                &session,
                4,
                CMD_DP_QUERY,
                br#"{"dps":{"20":true,"22":500}}"#,
            );
            let (cmd, _) = read_client(&mut s, Version::V34, &session);
            assert_eq!(cmd, CMD_CONTROL);
            write_reply(
                &mut s,
                Version::V34,
                &session,
                5,
                CMD_CONTROL,
                br#"{"devId":"abc"}"#,
            );
        });
        let mut session =
            Session::open_at(a, "abc", KEY, Version::V34, Duration::from_secs(2)).unwrap();
        let dps = session.dps().unwrap();
        assert_eq!(dps["20"], json!(true));
        session
            .control(change(crate::lights::LightCmd::Off, &dps).unwrap())
            .unwrap();
        bulb.join().unwrap();
    }

    #[test]
    fn negotiates_with_a_35_bulb() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = listener.local_addr().unwrap();
        let bulb = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let real = k();
            let (cmd, nonce) = read_client(&mut s, Version::V35, &real);
            assert_eq!(cmd, CMD_SESS_START);
            assert_eq!(nonce.len(), 16);
            let remote = [5u8; 16];
            let mut answer = remote.to_vec();
            answer.extend_from_slice(&hmac_sha(&real, &nonce));
            write_reply(&mut s, Version::V35, &real, 2, CMD_SESS_RESP, &answer);
            let (cmd, mac) = read_client(&mut s, Version::V35, &real);
            assert_eq!(cmd, CMD_SESS_FINISH);
            assert_eq!(mac, hmac_sha(&real, &remote));
            let mut session = [0u8; 16];
            for i in 0..16 {
                session[i] = nonce[i] ^ remote[i];
            }
            let (cmd, _) = read_client(&mut s, Version::V35, &session);
            assert_eq!(cmd, CMD_DP_QUERY);
            write_reply(
                &mut s,
                Version::V35,
                &session,
                4,
                CMD_DP_QUERY,
                br#"{"dps":{"20":true,"22":500}}"#,
            );
            let (cmd, body) = read_client(&mut s, Version::V35, &session);
            assert_eq!(cmd, CMD_CONTROL);
            let body = strip_version_header(&body).unwrap_or(&body);
            let request: Value = serde_json::from_slice(body).unwrap();
            assert_eq!(request["dps"], json!({"20": false}));
            write_reply(
                &mut s,
                Version::V35,
                &session,
                5,
                CMD_CONTROL,
                br#"{"devId":"abc"}"#,
            );
        });
        let mut session =
            Session::open_at(a, "abc", KEY, Version::V35, Duration::from_secs(2)).unwrap();
        let dps = session.dps().unwrap();
        assert_eq!(dps["20"], json!(true));
        session
            .control(change(crate::lights::LightCmd::Off, &dps).unwrap())
            .unwrap();
        bulb.join().unwrap();
    }

    #[test]
    fn a_wrong_local_key_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = listener.local_addr().unwrap();
        let bulb = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_request(&mut s, Version::V33);
            // Encrypt with a different key, as a bulb would for the wrong local key.
            let other = key_bytes("ffffffffffffffff").unwrap();
            let mut body = 0u32.to_be_bytes().to_vec();
            body.extend(ecb(&other, &pad(b"{}"), true));
            s.write_all(&frame_55aa(2, CMD_DP_QUERY, &body, false, &other))
                .unwrap();
        });
        let mut session =
            Session::open_at(a, "abc", KEY, Version::V33, Duration::from_secs(2)).unwrap();
        let e = session.dps().unwrap_err();
        assert!(e.contains("local key") || e.contains("padding"), "{e}");
        bulb.join().unwrap();
    }
}
