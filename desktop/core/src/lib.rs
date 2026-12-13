//! VoiceDeck desktop core: config, command parsing, OS actions and the
//! WebSocket server the phone connects to. No UI code lives here so it can be
//! tested on any OS.

pub mod actions;
pub mod agent;
pub mod agent_io;
pub mod hub;
pub mod lights;
pub mod lights_local;
pub mod net;
pub mod update;
pub mod commands;
pub mod config;
pub mod model;
pub mod modem;
pub mod pairing;
pub mod server;

pub use actions::{Executor, SystemExecutor};
pub use commands::{parse, phrases, Action};
pub use config::{Config, CustomCommand};
pub use pairing::PairState;
