//! Writes the pairing sound to a WAV file so you can listen to it or test decoders.
//! Usage: cargo run --example pair_wav -- out.wav [host] [port] [token]
//! The file contains the token, so delete it after you use it.
use deck_core::{pairing, Config, PairState};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "pair.wav".into());
    let host = args.next().unwrap_or_else(|| "100.101.102.103".into());
    let mut cfg = Config::generate();
    if let Some(p) = args.next() {
        cfg.port = p.parse().expect("port");
    }
    if let Some(t) = args.next() {
        cfg.token = t;
    }
    let state = PairState::new();
    let wav = pairing::pairing_wav(&cfg, &state, &host);
    std::fs::write(&out, wav).expect("write wav");
    println!(
        "wrote {out} for {host}:{}. The file contains the token; delete it after use.",
        cfg.port
    );
}
