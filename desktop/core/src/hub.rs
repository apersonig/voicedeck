//! Broadcasts messages (agent progress) from the desktop to every connected phone.

use tokio::sync::broadcast;

pub struct Hub {
    tx: broadcast::Sender<String>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        Hub { tx: broadcast::channel(64).0 }
    }

    /// Sends a JSON text frame to all phones. Nobody listening is fine.
    pub fn send(&self, json: String) {
        let _ = self.tx.send(json);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }
}
