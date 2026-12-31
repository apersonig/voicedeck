//! VoiceDeck desktop core: config, command parsing, OS actions and the
//! WebSocket server the phone connects to. No UI code lives here so it can be
//! tested on any OS.

pub mod actions;
pub mod agent;
pub mod agent_io;
pub mod commands;
pub mod config;
pub mod devices;
pub mod hub;
pub mod lights;
pub mod lights_local;
pub mod model;
pub mod modem;
pub mod net;
pub mod pairing;
pub mod routines;
pub mod server;
#[cfg(test)]
mod test_http;
pub mod update;

pub use actions::{Executor, SystemExecutor};
pub use commands::{parse, phrases, Action};
pub use config::{Config, CustomCommand};
pub use devices::{PhoneInfo, Phones};
pub use pairing::PairState;
pub use routines::{Days, Schedule};
