//! One secret per phone. A phone that pairs by sound gets its own token, stored in
//! `phones.json` next to the config. The old shared token in the config still works, so a
//! hand-typed setup keeps working, but a lost phone can be removed without pairing the others again.

use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Phone {
    pub name: String,
    pub token: String,
    /// Seconds since the Unix epoch, or 0 if it never connected.
    #[serde(default)]
    pub last_seen: u64,
}

/// What the window may see. The token never leaves the PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PhoneInfo {
    pub id: String,
    pub name: String,
    pub last_seen: u64,
}

pub struct Phones {
    path: PathBuf,
    inner: Mutex<BTreeMap<String, Phone>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random(count: usize) -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(count)
        .map(char::from)
        .collect()
}

impl Phones {
    /// Loads the list. A missing or broken file starts an empty list; pairing must keep working.
    pub fn load_or_create_at(path: &Path) -> Self {
        let inner = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<BTreeMap<String, Phone>>(&s).ok())
            .unwrap_or_default();
        Phones {
            path: path.to_path_buf(),
            inner: Mutex::new(inner),
        }
    }

    pub fn load_or_create() -> Self {
        let path = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("voicedeck")
            .join("phones.json");
        Self::load_or_create_at(&path)
    }

    fn save_at(&self, path: &Path, phones: &BTreeMap<String, Phone>) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(phones).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn save(&self, phones: &BTreeMap<String, Phone>) {
        // A full disk must not stop a command; the phone can pair again.
        let _ = self.save_at(&self.path, phones);
    }

    /// Adds a phone and returns its id and new token. A phone sends a stable device id, so
    /// pairing it again replaces its old token but leaves other phones alone.
    pub fn add(&self, device_id: &str, name: &str) -> (String, String) {
        let name = name.trim();
        let name = if name.is_empty() { "Phone" } else { name };
        let id = if device_id.trim().is_empty() {
            random(12).to_lowercase()
        } else {
            device_id.trim().chars().take(80).collect()
        };
        let token = random(32);
        let mut guard = self.inner.lock().unwrap();
        guard.insert(
            id.clone(),
            Phone {
                name: name.chars().take(60).collect(),
                token: token.clone(),
                last_seen: now(),
            },
        );
        self.save(&guard);
        (id, token)
    }

    /// The phone id for a token, and a fresh last-seen time.
    pub fn authorize(&self, token: &str) -> Option<String> {
        let mut guard = self.inner.lock().unwrap();
        let (id, phone) = guard
            .iter_mut()
            .find(|(_, p)| crate::server::token_matches(&p.token, token))?;
        phone.last_seen = now();
        let id = id.clone();
        self.save(&guard);
        Some(id)
    }

    pub fn list(&self) -> Vec<PhoneInfo> {
        let guard = self.inner.lock().unwrap();
        let mut out: Vec<PhoneInfo> = guard
            .iter()
            .map(|(id, p)| PhoneInfo {
                id: id.clone(),
                name: p.name.clone(),
                last_seen: p.last_seen,
            })
            .collect();
        out.sort_by(|a, b| {
            b.last_seen
                .cmp(&a.last_seen)
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// Removes one phone. Its token stops working at once.
    pub fn remove(&self, id: &str) -> bool {
        let mut guard = self.inner.lock().unwrap();
        let removed = guard.remove(id).is_some();
        if removed {
            self.save(&guard);
        }
        removed
    }

    /// True when a phone with this id is still paired.
    pub fn contains(&self, id: &str) -> bool {
        self.inner.lock().unwrap().contains_key(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "voicedeck-phones-{}-{}.json",
            std::process::id(),
            random(8)
        ))
    }

    #[test]
    fn a_new_phone_gets_a_unique_token_that_works() {
        let p = path();
        let phones = Phones::load_or_create_at(&p);
        let (id, token) = phones.add("dev-1", "Pixel 8");
        assert_eq!(id, "dev-1");
        assert_eq!(token.len(), 32);
        assert_eq!(phones.authorize(&token), Some(id.clone()));
        assert!(phones.authorize("wrong").is_none());
        assert_eq!(phones.list()[0].name, "Pixel 8");
        let again = Phones::load_or_create_at(&p);
        assert!(
            again.authorize(&token).is_some(),
            "the list survives a restart"
        );
        let _ = fs::remove_file(p);
    }

    #[test]
    fn remove_revokes_only_that_phone() {
        let p = path();
        let phones = Phones::load_or_create_at(&p);
        let (a, ta) = phones.add("a", "A");
        let (_, tb) = phones.add("b", "B");
        assert!(phones.remove(&a));
        assert!(!phones.remove(&a));
        assert!(!phones.contains(&a));
        assert!(phones.authorize(&ta).is_none());
        assert!(phones.authorize(&tb).is_some());
        let _ = fs::remove_file(p);
    }

    #[test]
    fn pairing_the_same_name_again_replaces_the_old_token() {
        let p = path();
        let phones = Phones::load_or_create_at(&p);
        let (_, old) = phones.add("dev-1", "Pixel 8");
        let (_, new) = phones.add("dev-1", "Pixel 8");
        assert!(
            phones.authorize(&old).is_none(),
            "the old token stops working"
        );
        assert!(phones.authorize(&new).is_some());
        assert_eq!(phones.list().len(), 1);

        // Two phones with the same model name stay separate.
        phones.add("dev-2", "Pixel 8");
        assert_eq!(phones.list().len(), 2);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn a_broken_file_does_not_stop_pairing() {
        let p = path();
        fs::write(&p, "{ not json").unwrap();
        let phones = Phones::load_or_create_at(&p);
        let (_, token) = phones.add("", "Phone");
        assert!(phones.authorize(&token).is_some());
        let _ = fs::remove_file(p);
    }
}
