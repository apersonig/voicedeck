//! Smart Life / Tuya lights through the Tuya Cloud API.
//!
//! Needs a (free) Tuya IoT Platform cloud project linked to your Smart Life account; see the README.
//! Requests are signed with HMAC-SHA256 as described in Tuya's "new signature" documentation.

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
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
}

impl Default for LightsConfig {
    fn default() -> Self {
        LightsConfig { access_id: String::new(), access_secret: String::new(), region: "us".into(), devices: vec![] }
    }
}

impl LightsConfig {
    pub fn configured(&self) -> bool {
        !self.access_id.trim().is_empty() && !self.access_secret.trim().is_empty() && !self.devices.is_empty()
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

type HmacSha256 = Hmac<Sha256>;

/// Tuya request signature: HMAC-SHA256(client_id + token + t + stringToSign), upper-case hex.
pub fn sign(secret: &str, client_id: &str, token: &str, t: &str, method: &str, path: &str, body: &str) -> String {
    let body_hash = hex::encode(Sha256::digest(body.as_bytes()));
    let string_to_sign = format!("{method}\n{body_hash}\n\n{path}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac accepts any key length");
    mac.update(format!("{client_id}{token}{t}{string_to_sign}").as_bytes());
    hex::encode(mac.finalize().into_bytes()).to_uppercase()
}

/// Brightness data points differ between bulbs: (code, minimum, maximum).
const BRIGHTNESS: [(&str, i64, i64); 2] = [("bright_value_v2", 10, 1000), ("bright_value", 25, 255)];
const SWITCHES: [&str; 3] = ["switch_led", "switch_1", "switch"];

/// New brightness after a step of 20 % of the range, kept inside the bulb's limits.
pub fn step_brightness(current: i64, min: i64, max: i64, up: bool) -> i64 {
    let step = ((max - min) / 5).max(1);
    (if up { current + step } else { current - step }).clamp(min, max)
}

pub struct Lights {
    cfg: LightsConfig,
    token: Mutex<Option<(String, Instant)>>,
}

impl Lights {
    pub fn new(cfg: LightsConfig) -> Self {
        Lights { cfg, token: Mutex::new(None) }
    }

    pub fn run(&self, cmd: LightCmd) -> Result<String, String> {
        if !self.cfg.configured() {
            return Err("Lights aren't set up. Add your Tuya keys and device IDs to config.json (see the README).".into());
        }
        let mut failures = Vec::new();
        for id in &self.cfg.devices {
            if let Err(e) = self.run_one(id, cmd) {
                failures.push(format!("{id}: {e}"));
            }
        }
        if failures.is_empty() {
            Ok(match cmd {
                LightCmd::On => "Lights on",
                LightCmd::Off => "Lights off",
                LightCmd::Brighter => "Lights brighter",
                LightCmd::Dimmer => "Lights dimmer",
                LightCmd::Colour(_) => "Lights colour changed",
                LightCmd::White(_) => "Lights white",
            }
            .into())
        } else {
            Err(failures.join("; "))
        }
    }

    fn run_one(&self, id: &str, cmd: LightCmd) -> Result<(), String> {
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
                    let v = object("colour_data_v2").and_then(|o| o["v"].as_i64()).unwrap_or(1000).max(100);
                    list.push(json!({"code": "colour_data_v2", "value": {"h": hue, "s": 1000, "v": v}}));
                } else if find("colour_data").is_some() {
                    let v = object("colour_data").and_then(|o| o["v"].as_i64()).unwrap_or(255).max(25);
                    list.push(json!({"code": "colour_data", "value": {"h": hue, "s": 255, "v": v}}));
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
                let current = find(code).and_then(|i| i["value"].as_i64()).unwrap_or(*max / 2);
                json!([{"code": code, "value": step_brightness(current, *min, *max, cmd == LightCmd::Brighter)}])
            }
        };
        self.call("POST", &format!("/v1.0/devices/{id}/commands"), &json!({"commands": commands}).to_string())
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
        let t = result["access_token"].as_str().ok_or("Tuya sent no access token")?.to_string();
        let secs = result["expire_time"].as_u64().unwrap_or(7200).saturating_sub(120);
        *guard = Some((t.clone(), Instant::now() + Duration::from_secs(secs)));
        Ok(t)
    }

    fn call(&self, method: &str, path: &str, body: &str) -> Result<Value, String> {
        let token = self.token()?;
        self.request(method, path, body, &token)
    }

    fn request(&self, method: &str, path: &str, body: &str, token: &str) -> Result<Value, String> {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_millis().to_string();
        let sig = sign(&self.cfg.access_secret, &self.cfg.access_id, token, &t, method, path, body);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("{}{path}", self.cfg.base_url());
        let mut resp = if method == "GET" {
            let mut r = agent.get(&url);
            r = r.header("client_id", &self.cfg.access_id).header("sign", &sig).header("t", &t).header("sign_method", "HMAC-SHA256");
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
        let v: Value = resp.body_mut().read_json().map_err(|e| format!("Unreadable answer from Tuya: {e}"))?;
        if v["success"].as_bool() == Some(true) {
            Ok(v["result"].clone())
        } else {
            let msg = v["msg"].as_str().unwrap_or("unknown error");
            Err(format!("Tuya refused: {msg} (code {})", v["code"]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_reference() {
        // Reference value computed independently with Python's hmac/hashlib.
        let s = sign("secret", "id", "token", "t", "GET", "/v1.0/token?grant_type=1", "");
        assert_eq!(s.len(), 64);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        let no_token = sign("secret", "id", "", "t", "GET", "/v1.0/token?grant_type=1", "");
        assert_eq!(no_token, "A6CA8C3E8151E207E43F0CD75D312791E312D5F24E142815B795445E6F961DCE");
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
