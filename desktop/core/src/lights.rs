//! Smart Life / Tuya lights: local control on the LAN, with the cloud as a fallback.
//!
//! A light with a local key is controlled through `lights_local` and needs no cloud or trial. The
//! cloud path needs a (free) Tuya IoT Platform project linked to your Smart Life account; see the
//! README. Cloud requests are signed with HMAC-SHA256 as described in Tuya's documentation.

use crate::lights_local::{self, Version};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LightsConfig {
    /// "Access ID / Client ID" of the cloud project.
    pub access_id: String,
    /// "Access Secret / Client Secret" of the cloud project.
    pub access_secret: String,
    /// Data centre: us (western America), ueus (eastern America), eu, in, cn.
    pub region: String,
    /// Device IDs of the lights to control (Cloud project, Devices tab).
    pub devices: Vec<String>,
    /// Local keys: device ID -> 16-character key. A light with a key is controlled on the LAN,
    /// with no cloud and no trial.
    #[serde(default)]
    pub local_keys: BTreeMap<String, String>,
    /// Optional fixed addresses: device ID -> IP. Usually the light is found by broadcast.
    #[serde(default)]
    pub local_ips: BTreeMap<String, String>,
    /// Spoken names: name -> device ID, so "desk light on" can change one bulb.
    #[serde(default)]
    pub names: BTreeMap<String, String>,
}

impl Default for LightsConfig {
    fn default() -> Self {
        LightsConfig {
            access_id: String::new(),
            access_secret: String::new(),
            region: "us".into(),
            devices: vec![],
            local_keys: BTreeMap::new(),
            local_ips: BTreeMap::new(),
            names: BTreeMap::new(),
        }
    }
}

impl LightsConfig {
    /// Cloud keys are present. The trial may still have expired.
    pub fn cloud_ready(&self) -> bool {
        !self.access_id.trim().is_empty() && !self.access_secret.trim().is_empty()
    }

    /// Every light, from the cloud list, the local keys and the local addresses, without duplicates.
    pub fn device_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in self
            .devices
            .iter()
            .chain(self.local_keys.keys())
            .chain(self.local_ips.keys())
            .chain(self.names.values())
        {
            let id = id.trim();
            if !id.is_empty() && !out.iter().any(|seen| seen == id) {
                out.push(id.to_string());
            }
        }
        out
    }

    pub fn configured(&self) -> bool {
        !self.device_ids().is_empty() && (self.cloud_ready() || !self.local_keys.is_empty())
    }

    fn base_url(&self) -> String {
        match self.region.trim().to_lowercase().as_str() {
            "ueus" | "us-east" => "https://openapi-ueaz.tuyaus.com",
            "eu" => "https://openapi.tuyaeu.com",
            "in" => "https://openapi.tuyain.com",
            "cn" => "https://openapi.tuyacn.com",
            _ => "https://openapi.tuyaus.com",
        }
        .to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightCmd {
    On,
    Off,
    Brighter,
    Dimmer,
    /// Hue in degrees, full colour.
    Colour(u16),
    /// White light: 0 = warmest, 100 = coolest.
    White(u8),
    /// Exact brightness: 0 = dimmest, 100 = brightest.
    Brightness(u8),
}

/// Named colours the phone can ask for.
pub const COLOURS: [(&str, u16); 8] = [
    ("red", 0),
    ("orange", 30),
    ("yellow", 60),
    ("green", 120),
    ("cyan", 180),
    ("blue", 240),
    ("purple", 275),
    ("pink", 320),
];

pub fn colour_hue(name: &str) -> Option<u16> {
    COLOURS.iter().find(|(n, _)| *n == name).map(|(_, h)| *h)
}

/// A light as Tuya describes it: its name and whether it is online.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub online: bool,
    /// True when the light was read on the local network, with no cloud call.
    pub local: bool,
    /// Why this light could not be read, if it could not. The other lights still show up.
    pub error: Option<String>,
}

/// Reads `GET /v1.0/devices/{id}`. A missing name falls back to the device ID.
pub fn parse_device(id: &str, v: &Value) -> DeviceInfo {
    DeviceInfo {
        id: id.to_string(),
        name: v["name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(id)
            .to_string(),
        online: v["online"].as_bool().unwrap_or(false),
        local: false,
        error: None,
    }
}

type HmacSha256 = Hmac<Sha256>;

/// Tuya request signature: HMAC-SHA256(client_id + token + t + stringToSign), upper-case hex.
pub fn sign(
    secret: &str,
    client_id: &str,
    token: &str,
    t: &str,
    method: &str,
    path: &str,
    body: &str,
) -> String {
    let body_hash = hex::encode(Sha256::digest(body.as_bytes()));
    let string_to_sign = format!("{method}\n{body_hash}\n\n{path}");
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac accepts any key length");
    mac.update(format!("{client_id}{token}{t}{string_to_sign}").as_bytes());
    hex::encode(mac.finalize().into_bytes()).to_uppercase()
}

/// Brightness data points differ between bulbs: (code, minimum, maximum).
const BRIGHTNESS: [(&str, i64, i64); 2] =
    [("bright_value_v2", 10, 1000), ("bright_value", 25, 255)];
const SWITCHES: [&str; 3] = ["switch_led", "switch_1", "switch"];

/// New brightness after a step of 20 % of the range, kept inside the bulb's limits.
pub fn step_brightness(current: i64, min: i64, max: i64, up: bool) -> i64 {
    let step = ((max - min) / 5).max(1);
    (if up { current + step } else { current - step }).clamp(min, max)
}

/// Plain advice for the Tuya errors a first-time setup hits.
pub fn hint(code: i64) -> Option<&'static str> {
    match code {
        28841002 => Some(
            "The Tuya IoT Core trial has expired. Renew it for free in iot.tuya.com: Cloud > Project Management > your project > Service API.",
        ),
        1106 => Some(
            "Tuya refused permission. Check that the Smart Life account is linked to the project, that the device ID is right, and that the data centre matches. An expired trial also causes this.",
        ),
        1004 => Some("The Access ID, Access secret or data centre is wrong. Check all three in Settings."),
        _ => None,
    }
}

pub struct Lights {
    cfg: LightsConfig,
    token: Mutex<Option<(String, Instant)>>,
    /// Where each light was found, and which wire format it uses.
    local: Mutex<HashMap<String, (String, Version)>>,
}

impl Lights {
    pub fn new(cfg: LightsConfig) -> Self {
        Lights {
            cfg,
            token: Mutex::new(None),
            local: Mutex::new(HashMap::new()),
        }
    }

    pub fn run(&self, cmd: LightCmd) -> Result<String, String> {
        self.run_ids(self.cfg.device_ids(), cmd)
    }

    /// Changes one light by its spoken name. Names are matched without case.
    pub fn run_named(&self, name: &str, cmd: LightCmd) -> Result<String, String> {
        let id = self
            .cfg
            .names
            .iter()
            .find(|(spoken, _)| spoken.eq_ignore_ascii_case(name.trim()))
            .map(|(_, id)| id.clone())
            .ok_or_else(|| {
                format!("There is no light named \"{name}\". Add it in Settings, Lights.")
            })?;
        self.run_ids(vec![id], cmd)
    }

    fn run_ids(&self, ids: Vec<String>, cmd: LightCmd) -> Result<String, String> {
        if !self.cfg.configured() {
            return Err("Lights aren't set up. Add a local key, or your Tuya keys and device IDs, in Settings (see the README).".into());
        }
        let mut failures = Vec::new();
        for id in &ids {
            if let Err(e) = self.run_one(id, cmd) {
                failures.push(format!("{id}: {e}"));
            }
        }
        if failures.is_empty() {
            let message = match cmd {
                LightCmd::On => "Lights on".to_string(),
                LightCmd::Off => "Lights off".to_string(),
                LightCmd::Brighter => "Lights brighter".to_string(),
                LightCmd::Dimmer => "Lights dimmer".to_string(),
                LightCmd::Colour(_) => "Lights colour changed".to_string(),
                LightCmd::White(_) => "Lights white".to_string(),
                LightCmd::Brightness(n) => format!("Lights {n} percent"),
            };
            Ok(message)
        } else {
            Err(failures.join("; "))
        }
    }

    /// Names and online state of the configured lights. A wrong device ID shows up here at once.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        if !self.cfg.configured() {
            return Err("Lights aren't set up. Add a local key, or your Tuya keys and device IDs, in Settings (see the README).".into());
        }
        let mut out = Vec::new();
        for id in self.cfg.device_ids() {
            let key = self.local_key(&id).map(str::to_string);
            let mut info = None;
            if let Some(key) = &key {
                match self.local_status(&id, key) {
                    // A local answer proves the bulb is on the network.
                    Ok(_) => {
                        info = Some(DeviceInfo {
                            id: id.clone(),
                            name: id.clone(),
                            online: true,
                            local: true,
                            error: None,
                        })
                    }
                    Err(e) if !self.cfg.cloud_ready() => {
                        info = Some(DeviceInfo {
                            id: id.clone(),
                            name: id.clone(),
                            online: false,
                            local: true,
                            error: Some(e),
                        })
                    }
                    // Local failed, but the cloud may still answer with the real name.
                    Err(_) => {}
                }
            }
            if info.is_none() && self.cfg.cloud_ready() {
                match self.call("GET", &format!("/v1.0/devices/{id}"), "") {
                    Ok(v) => info = Some(parse_device(&id, &v)),
                    // One bad ID must not hide the names of the other lights.
                    Err(e) => {
                        info = Some(DeviceInfo {
                            id: id.clone(),
                            name: id.clone(),
                            online: false,
                            local: key.is_some(),
                            error: Some(e),
                        })
                    }
                }
            }
            out.push(info.expect("a light is either local or cloud controlled"));
        }
        Ok(out)
    }

    /// The local key for a light, if one was given.
    fn local_key(&self, id: &str) -> Option<&str> {
        self.cfg
            .local_keys
            .get(id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|key| !key.is_empty())
    }

    /// Opens a local session and remembers the address and protocol version.
    fn local_session(&self, id: &str, key: &str) -> Result<lights_local::Session, String> {
        let cached = self.local.lock().unwrap().get(id).cloned();
        let session = lights_local::open(
            id,
            key,
            self.cfg.local_ips.get(id).map(String::as_str),
            cached,
            Duration::from_secs(3),
        )?;
        self.local.lock().unwrap().insert(
            id.to_string(),
            (session.ip().to_string(), session.version()),
        );
        Ok(session)
    }

    fn local_status(&self, id: &str, key: &str) -> Result<BTreeMap<String, Value>, String> {
        let mut session = self.local_session(id, key)?;
        session.dps()
    }

    fn run_local(&self, id: &str, key: &str, cmd: LightCmd) -> Result<(), String> {
        let mut session = self.local_session(id, key)?;
        let dps = session.dps()?;
        let change = lights_local::change(cmd, &dps)?;
        session.control(change)
    }

    /// A local key is used first, so the light works without the cloud. The cloud is the fallback.
    fn run_one(&self, id: &str, cmd: LightCmd) -> Result<(), String> {
        let local = self.local_key(id).map(str::to_string);
        let mut local_error = None;
        if let Some(key) = &local {
            match self.run_local(id, key, cmd) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    // The address may have changed, so look the light up again next time.
                    self.local.lock().unwrap().remove(id);
                    local_error = Some(e);
                }
            }
        }
        if self.cfg.cloud_ready() {
            return match self.run_cloud(id, cmd) {
                Ok(()) => Ok(()),
                Err(e) => Err(match local_error {
                    Some(local) => format!("local: {local}; cloud: {e}"),
                    None => e,
                }),
            };
        }
        Err(local_error.unwrap_or_else(|| "this light has no local key".into()))
    }

    fn run_cloud(&self, id: &str, cmd: LightCmd) -> Result<(), String> {
        let status = self.call("GET", &format!("/v1.0/devices/{id}/status"), "")?;
        let items = status.as_array().cloned().unwrap_or_default();
        let find = |code: &str| items.iter().find(|i| i["code"] == code).cloned();

        // Value of a data point as an object (Tuya reports colour as a JSON string on some bulbs).
        let object = |code: &str| {
            find(code).and_then(|i| match &i["value"] {
                Value::String(s) => serde_json::from_str::<Value>(s).ok(),
                v @ Value::Object(_) => Some(v.clone()),
                _ => None,
            })
        };

        let commands = match cmd {
            LightCmd::Colour(hue) => {
                let mut list = Vec::new();
                if find("work_mode").is_some() {
                    list.push(json!({"code": "work_mode", "value": "colour"}));
                }
                if find("colour_data_v2").is_some() {
                    let v = object("colour_data_v2")
                        .and_then(|o| o["v"].as_i64())
                        .unwrap_or(1000)
                        .max(100);
                    list.push(
                        json!({"code": "colour_data_v2", "value": {"h": hue, "s": 1000, "v": v}}),
                    );
                } else if find("colour_data").is_some() {
                    let v = object("colour_data")
                        .and_then(|o| o["v"].as_i64())
                        .unwrap_or(255)
                        .max(25);
                    list.push(
                        json!({"code": "colour_data", "value": {"h": hue, "s": 255, "v": v}}),
                    );
                } else {
                    return Err("this device cannot show colours".into());
                }
                json!(list)
            }
            LightCmd::White(cool) => {
                let mut list = Vec::new();
                if find("work_mode").is_some() {
                    list.push(json!({"code": "work_mode", "value": "white"}));
                }
                if find("temp_value_v2").is_some() {
                    list.push(json!({"code": "temp_value_v2", "value": cool as i64 * 10}));
                } else if find("temp_value").is_some() {
                    list.push(json!({"code": "temp_value", "value": cool as i64 * 255 / 100}));
                } else {
                    return Err("this device has no white temperature control".into());
                }
                json!(list)
            }
            LightCmd::On | LightCmd::Off => {
                let code = SWITCHES
                    .iter()
                    .find(|c| find(c).is_some())
                    .ok_or("this device has no on/off switch")?;
                json!([{"code": code, "value": cmd == LightCmd::On}])
            }
            LightCmd::Brighter | LightCmd::Dimmer => {
                let (code, min, max) = BRIGHTNESS
                    .iter()
                    .find(|(c, _, _)| find(c).is_some())
                    .ok_or("this device can't be dimmed")?;
                let current = find(code)
                    .and_then(|i| i["value"].as_i64())
                    .unwrap_or(*max / 2);
                json!([{"code": code, "value": step_brightness(current, *min, *max, cmd == LightCmd::Brighter)}])
            }
            LightCmd::Brightness(percent) => {
                let (code, min, max) = BRIGHTNESS
                    .iter()
                    .find(|(c, _, _)| find(c).is_some())
                    .ok_or("this device can't be dimmed")?;
                let value = min + (max - min) * percent.min(100) as i64 / 100;
                json!([{"code": code, "value": value}])
            }
        };
        self.call(
            "POST",
            &format!("/v1.0/devices/{id}/commands"),
            &json!({"commands": commands}).to_string(),
        )
        .map(|_| ())
    }

    fn token(&self) -> Result<String, String> {
        let mut guard = self.token.lock().unwrap();
        if let Some((t, until)) = guard.as_ref() {
            if Instant::now() < *until {
                return Ok(t.clone());
            }
        }
        let result = self.request("GET", "/v1.0/token?grant_type=1", "", "")?;
        let t = result["access_token"]
            .as_str()
            .ok_or("Tuya sent no access token")?
            .to_string();
        let secs = result["expire_time"]
            .as_u64()
            .unwrap_or(7200)
            .saturating_sub(120);
        *guard = Some((t.clone(), Instant::now() + Duration::from_secs(secs)));
        Ok(t)
    }

    fn call(&self, method: &str, path: &str, body: &str) -> Result<Value, String> {
        let token = self.token()?;
        self.request(method, path, body, &token)
    }

    fn request(&self, method: &str, path: &str, body: &str, token: &str) -> Result<Value, String> {
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis()
            .to_string();
        let sig = sign(
            &self.cfg.access_secret,
            &self.cfg.access_id,
            token,
            &t,
            method,
            path,
            body,
        );
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("{}{path}", self.cfg.base_url());
        let mut resp = if method == "GET" {
            let mut r = agent.get(&url);
            r = r
                .header("client_id", &self.cfg.access_id)
                .header("sign", &sig)
                .header("t", &t)
                .header("sign_method", "HMAC-SHA256");
            if !token.is_empty() {
                r = r.header("access_token", token);
            }
            r.call()
        } else {
            let mut r = agent.post(&url);
            r = r
                .header("client_id", &self.cfg.access_id)
                .header("sign", &sig)
                .header("t", &t)
                .header("sign_method", "HMAC-SHA256")
                .header("Content-Type", "application/json");
            if !token.is_empty() {
                r = r.header("access_token", token);
            }
            r.send(body)
        }
        .map_err(|e| format!("Could not reach Tuya: {e}"))?;
        let v: Value = resp
            .body_mut()
            .read_json()
            .map_err(|e| format!("Unreadable answer from Tuya: {e}"))?;
        if v["success"].as_bool() == Some(true) {
            Ok(v["result"].clone())
        } else {
            let msg = v["msg"].as_str().unwrap_or("unknown error");
            let code = v["code"].as_i64().unwrap_or(0);
            let advice = hint(code).map(|h| format!(" {h}")).unwrap_or_default();
            Err(format!("Tuya refused: {msg} (code {code}).{advice}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_reference() {
        // Reference value computed independently with Python's hmac/hashlib.
        let s = sign(
            "secret",
            "id",
            "token",
            "t",
            "GET",
            "/v1.0/token?grant_type=1",
            "",
        );
        assert_eq!(s.len(), 64);
        assert!(s
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        let no_token = sign(
            "secret",
            "id",
            "",
            "t",
            "GET",
            "/v1.0/token?grant_type=1",
            "",
        );
        assert_eq!(
            no_token,
            "A6CA8C3E8151E207E43F0CD75D312791E312D5F24E142815B795445E6F961DCE"
        );
        assert_ne!(s, no_token);
    }

    #[test]
    fn colours_are_known() {
        assert_eq!(colour_hue("blue"), Some(240));
        assert_eq!(colour_hue("beige"), None);
    }

    #[test]
    fn brightness_steps_stay_in_range() {
        assert_eq!(step_brightness(500, 10, 1000, true), 698);
        assert_eq!(step_brightness(990, 10, 1000, true), 1000);
        assert_eq!(step_brightness(20, 10, 1000, false), 10);
        assert_eq!(step_brightness(100, 25, 255, false), 54);
    }

    #[test]
    fn device_info_reads_the_name_and_online_state() {
        let v: Value = serde_json::from_str(r#"{"name":"3Stone bulb","online":true}"#).unwrap();
        assert_eq!(
            parse_device("abc", &v),
            DeviceInfo {
                id: "abc".into(),
                name: "3Stone bulb".into(),
                online: true,
                local: false,
                error: None
            }
        );
        let v: Value = serde_json::from_str(r#"{"online":false}"#).unwrap();
        let d = parse_device("abc", &v);
        assert_eq!(d.name, "abc", "no name, so the ID is shown");
        assert!(!d.online);
    }

    #[test]
    fn common_errors_come_with_advice() {
        assert!(hint(28841002).unwrap().contains("trial"));
        assert!(hint(1106).unwrap().contains("data centre"));
        assert!(hint(1106).unwrap().contains("linked"));
        assert!(hint(1004).unwrap().contains("Access ID"));
        assert_eq!(hint(999999), None);
    }

    #[test]
    fn local_keys_are_enough_to_be_configured() {
        let mut c = LightsConfig::default();
        assert!(!c.configured(), "nothing is set up yet");
        c.local_keys.insert("abc".into(), "0123456789abcdef".into());
        assert!(c.configured(), "a local key is enough, with no cloud keys");
        assert_eq!(c.device_ids(), vec!["abc"]);
        c.devices.push("abc".into());
        c.devices.push("other".into());
        assert_eq!(
            c.device_ids(),
            vec!["abc", "other"],
            "the list keeps the order and has no duplicates"
        );
        assert!(!c.cloud_ready());
        c.access_id = "id".into();
        c.access_secret = "secret".into();
        assert!(c.cloud_ready());
    }

    #[test]
    fn unconfigured_lights_explain_themselves() {
        let l = Lights::new(LightsConfig::default());
        assert!(l.run(LightCmd::On).unwrap_err().contains("aren't set up"));
    }

    #[test]
    fn region_picks_the_data_centre() {
        let mut c = LightsConfig::default();
        assert_eq!(c.base_url(), "https://openapi.tuyaus.com");
        c.region = "EU".into();
        assert_eq!(c.base_url(), "https://openapi.tuyaeu.com");
    }
}
