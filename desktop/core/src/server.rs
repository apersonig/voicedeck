//! WebSocket server. Protocol (JSON text frames):
//!
//! phone -> desktop  {"type":"hello","token":"...","device":"pixel"}   (first frame, within 5 s)
//! desktop -> phone  {"type":"welcome","os":"windows","phrases":[...],"macs":["aa:bb:..."]}  or  {"type":"error","message":"..."}
//! phone -> desktop  {"type":"command","id":7,"text":"pause"}
//! desktop -> phone  {"type":"result","id":7,"ok":true,"message":"Play/pause"}
//!
//! desktop -> phone  {"type":"agent","status":"running|paused|done|failed|stopped","message":"..."}  (pushed any time)
//! desktop -> phone  {"type":"notify","title":"Timer","message":"10 minute timer"}  (pushed any time)
//! phone -> desktop  {"type":"input","id":8,"text":"..."}   types text into the active window
//!
//! Pairing (first frame instead of hello, only while a pairing code is pending):
//! phone -> desktop  {"type":"pair","code":"<10 hex>","device":"pixel"}
//! desktop -> phone  {"type":"paired","token":"<this phone's token>","os":"windows"}  or  {"type":"error",...}

use crate::{
    actions::Executor, commands, config::Config, devices::Phones, hub::Hub, pairing::PairState,
    Action,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{accept_async, tungstenite::Message};

pub fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

pub(crate) fn token_matches(a: &str, b: &str) -> bool {
    // A config without a token must never authorise an empty token from a client.
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // Constant-time comparison so response timing does not leak the secret.
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().min(b.len()) {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub async fn serve(
    listener: TcpListener,
    cfg: Arc<Config>,
    exec: Arc<dyn Executor>,
    pair: Arc<PairState>,
    hub: Arc<Hub>,
    phones: Arc<Phones>,
) -> std::io::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let (cfg, exec, pair, hub, phones) = (
            cfg.clone(),
            exec.clone(),
            pair.clone(),
            hub.clone(),
            phones.clone(),
        );
        tokio::spawn(async move {
            let _ = handle(stream, cfg, exec, pair, hub, phones).await;
        });
    }
}

async fn handle(
    stream: tokio::net::TcpStream,
    cfg: Arc<Config>,
    exec: Arc<dyn Executor>,
    pair: Arc<PairState>,
    hub: Arc<Hub>,
    phones: Arc<Phones>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut ws = accept_async(stream).await?;

    let first = timeout(Duration::from_secs(5), ws.next())
        .await
        .ok()
        .flatten();
    let first: Option<Value> = match first {
        Some(Ok(Message::Text(t))) => serde_json::from_str(t.as_str()).ok(),
        _ => None,
    };

    // Pairing: swap a valid one-time code for a token that belongs to this phone, then hang up.
    // The shared token in the config is never sent over the sound or the network here.
    if let Some(v) = first.as_ref().filter(|v| v["type"] == "pair") {
        let ok = v["code"].as_str().map(|c| pair.redeem(c)).unwrap_or(false);
        let reply = if ok {
            let device = v["device"].as_str().unwrap_or("Phone");
            let device_id = v["device_id"].as_str().unwrap_or("");
            let (_, token) = phones.add(device_id, device);
            json!({"type":"paired","token":token,"os":os_name()})
        } else {
            tokio::time::sleep(Duration::from_secs(1)).await; // slow down guessing
            json!({"type":"error","message":"bad or expired pairing code"})
        };
        ws.send(Message::text(reply.to_string())).await?;
        ws.close(None).await?;
        return Ok(());
    }

    // The shared token is for manual setup. A phone that paired by sound uses its own token.
    let authed = first
        .as_ref()
        .filter(|v| v["type"] == "hello")
        .and_then(|v| v["token"].as_str())
        .map(|s| token_matches(s, &cfg.token) || phones.authorize(s).is_some())
        .unwrap_or(false);
    if !authed {
        tokio::time::sleep(Duration::from_secs(1)).await;
        ws.send(Message::text(
            json!({"type":"error","message":"unauthorized"}).to_string(),
        ))
        .await?;
        ws.close(None).await?;
        return Ok(());
    }

    // Hardware addresses let the phone wake this PC later (Wake-on-LAN). Looked up once, then cached.
    let macs = tokio::task::spawn_blocking(crate::net::mac_addresses)
        .await
        .unwrap_or_default();
    let welcome =
        json!({"type":"welcome","os":os_name(),"phrases":commands::phrases(&cfg),"macs":macs});
    ws.send(Message::text(welcome.to_string())).await?;

    // An optional "connect" routine runs once for each phone that connects.
    if let Some(text) = cfg
        .routines
        .get("connect")
        .filter(|t| !t.trim().is_empty())
        .cloned()
    {
        let (exec, cfg) = (exec.clone(), cfg.clone());
        tokio::spawn(async move {
            let action = commands::parse(&text, &cfg).unwrap_or(Action::Custom(text));
            let _ = tokio::task::spawn_blocking(move || exec.run(&action)).await;
        });
    }

    let mut events = hub.subscribe();
    loop {
        let msg = tokio::select! {
            m = ws.next() => match m {
                Some(m) => m?,
                None => break,
            },
            ev = events.recv() => {
                match ev {
                    Ok(json) => ws.send(Message::text(json)).await?,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
                continue;
            }
        };
        let Message::Text(text) = msg else {
            if msg.is_close() {
                break;
            }
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else {
            continue;
        };
        let id = v["id"].clone();
        let action = if v["type"] == "input" {
            let text = v["text"].as_str().unwrap_or("");
            if text.trim().is_empty() {
                let reply = json!({"type":"result","id":id,"ok":false,"message":"There is no text to type."});
                ws.send(Message::text(reply.to_string())).await?;
                continue;
            }
            Action::Type(text.to_string())
        } else if v["type"] == "command" {
            let spoken = v["text"].as_str().unwrap_or("");
            match commands::parse(spoken, &cfg) {
                Some(action) => action,
                None => {
                    let reply = json!({"type":"result","id":id,"ok":false,"message":format!("Not a command: {spoken}")});
                    ws.send(Message::text(reply.to_string())).await?;
                    continue;
                }
            }
        } else {
            continue;
        };
        let exec = exec.clone();
        let outcome = tokio::task::spawn_blocking(move || exec.run(&action))
            .await
            .unwrap_or_else(|_| Err("action crashed".into()));
        let reply = match outcome {
            Ok(m) => json!({"type":"result","id":id,"ok":true,"message":m}),
            Err(m) => json!({"type":"result","id":id,"ok":false,"message":m}),
        };
        ws.send(Message::text(reply.to_string())).await?;
    }
    Ok(())
}

#[cfg(test)]
mod auth_tests {
    use super::token_matches;

    #[test]
    fn empty_tokens_never_match() {
        assert!(!token_matches("", ""));
        assert!(!token_matches("secret", ""));
        assert!(!token_matches("", "secret"));
        assert!(token_matches("secret", "secret"));
        assert!(!token_matches("secret", "secreu"));
    }
}
