use deck_core::{hub::Hub, pairing, server, Action, Config, Executor, PairState, Phones};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Default)]
struct Recorder(Mutex<Vec<Action>>);
impl Executor for Recorder {
    fn run(&self, a: &Action) -> Result<String, String> {
        self.0.lock().unwrap().push(a.clone());
        Ok("done".into())
    }
}

async fn start() -> (
    String,
    Arc<Config>,
    Arc<Recorder>,
    Arc<PairState>,
    Arc<Hub>,
    Arc<Phones>,
) {
    let mut cfg = Config::generate();
    cfg.apps.clear();
    cfg.apps.insert("notepad".into(), "notepad".into());
    let cfg = Arc::new(cfg);
    let rec = Arc::new(Recorder::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let pair = Arc::new(PairState::new());
    let hub = Arc::new(Hub::new());
    let phones_path = std::env::temp_dir().join(format!(
        "voicedeck-server-phones-{}-{}.json",
        std::process::id(),
        listener.local_addr().unwrap().port()
    ));
    let phones = Arc::new(Phones::load_or_create_at(&phones_path));
    tokio::spawn(server::serve(
        listener,
        cfg.clone(),
        rec.clone(),
        pair.clone(),
        hub.clone(),
        phones.clone(),
    ));
    (url, cfg, rec, pair, hub, phones)
}

async fn next_json<S>(ws: &mut S) -> Value
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => return serde_json::from_str(t.as_str()).unwrap(),
            _ => continue,
        }
    }
}

#[tokio::test]
async fn good_token_gets_phrases_and_can_run_commands() {
    let (url, cfg, rec, _pair, _hub, _phones) = start().await;
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"hello","token":cfg.token}).to_string(),
    ))
    .await
    .unwrap();
    let welcome = next_json(&mut ws).await;
    assert_eq!(welcome["type"], "welcome");
    assert!(welcome["phrases"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "open notepad"));
    assert!(
        welcome["macs"].is_array(),
        "the phone needs these to wake the PC"
    );

    ws.send(Message::text(
        json!({"type":"command","id":1,"text":"Pause"}).to_string(),
    ))
    .await
    .unwrap();
    let r = next_json(&mut ws).await;
    assert_eq!((r["id"].clone(), r["ok"].clone()), (json!(1), json!(true)));

    ws.send(Message::text(
        json!({"type":"command","id":2,"text":"format c drive"}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["ok"], json!(false));
    assert_eq!(*rec.0.lock().unwrap(), vec![Action::PlayPause]);
}

#[tokio::test]
async fn bad_token_is_rejected_and_nothing_runs() {
    let (url, _cfg, rec, _pair, _hub, _phones) = start().await;
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"hello","token":"wrong"}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["type"], "error");
    let _ = ws
        .send(Message::text(
            json!({"type":"command","id":1,"text":"pause"}).to_string(),
        ))
        .await;
    assert!(rec.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pairing_code_buys_the_token_exactly_once() {
    let (url, cfg, _rec, pair, _hub, phones) = start().await;
    let code = pairing::to_hex(&pair.begin(std::time::Duration::from_secs(60)));

    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"pair","code":code,"device":"Pixel 8","device_id":"dev-1"}).to_string(),
    ))
    .await
    .unwrap();
    let r = next_json(&mut ws).await;
    assert_eq!(r["type"], "paired");
    let token = r["token"].as_str().unwrap().to_string();
    assert_ne!(token, cfg.token, "each phone gets its own secret");
    assert_eq!(token.len(), 32);
    assert_eq!(phones.list()[0].name, "Pixel 8");
    assert_eq!(phones.list()[0].id, "dev-1");

    // the same code must not work a second time
    let (mut ws2, _) = connect_async(&url).await.unwrap();
    ws2.send(Message::text(
        json!({"type":"pair","code":code}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws2).await["type"], "error");

    // the new phone token connects, and the old shared token still works for manual setup
    let (mut phone, _) = connect_async(&url).await.unwrap();
    phone
        .send(Message::text(
            json!({"type":"hello","token":token}).to_string(),
        ))
        .await
        .unwrap();
    assert_eq!(next_json(&mut phone).await["type"], "welcome");
}

#[tokio::test]
async fn pairing_without_a_pending_code_is_refused() {
    let (url, _cfg, _rec, _pair, _hub, _phones) = start().await;
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"pair","code":"0000000000"}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["type"], "error");
}

#[tokio::test]
async fn shared_text_is_typed_and_not_treated_as_a_command() {
    let (url, cfg, rec, _pair, _hub, _phones) = start().await;
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"hello","token":cfg.token}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["type"], "welcome");

    ws.send(Message::text(
        json!({"type":"input","id":4,"text":"https://example.com/a b"}).to_string(),
    ))
    .await
    .unwrap();
    let r = next_json(&mut ws).await;
    assert_eq!((r["id"].clone(), r["ok"].clone()), (json!(4), json!(true)));
    assert_eq!(
        *rec.0.lock().unwrap(),
        vec![Action::Type("https://example.com/a b".into())]
    );
}

#[tokio::test]
async fn a_connect_routine_runs_when_a_phone_connects() {
    let mut cfg = Config::generate();
    cfg.routines.insert("connect".into(), "pause".into());
    let cfg = Arc::new(cfg);
    let rec = Arc::new(Recorder::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let pair = Arc::new(PairState::new());
    let hub = Arc::new(Hub::new());
    let phones = Arc::new(Phones::load_or_create_at(
        &std::env::temp_dir().join(format!("voicedeck-routine-{}.json", std::process::id())),
    ));
    tokio::spawn(server::serve(
        listener,
        cfg.clone(),
        rec.clone(),
        pair,
        hub,
        phones,
    ));
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"hello","token":cfg.token}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["type"], "welcome");
    for _ in 0..40 {
        if !rec.0.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(*rec.0.lock().unwrap(), vec![Action::PlayPause]);
}

#[tokio::test]
async fn agent_progress_is_pushed_to_the_phone() {
    let (url, cfg, _rec, _pair, hub, _phones) = start().await;
    let (mut ws, _) = connect_async(&url).await.unwrap();
    ws.send(Message::text(
        json!({"type":"hello","token":cfg.token}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["type"], "welcome");

    hub.send(json!({"type":"agent","status":"paused","message":"Click Send?"}).to_string());
    let e = next_json(&mut ws).await;
    assert_eq!(
        (e["type"].clone(), e["status"].clone()),
        (json!("agent"), json!("paused"))
    );

    // commands still work after an event was pushed
    ws.send(Message::text(
        json!({"type":"command","id":9,"text":"pause"}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["id"], 9);
}
