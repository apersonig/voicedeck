use crate::config::Config;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    PlayPause,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    Mute,
    Lock,
    DisplayOff,
    Sleep,
    ShowDesktop,
    Screenshot,
    CloseAll,
    LoadModel,
    UnloadModel,
    OpenApp(String),
    /// Let the model drive the screen to do this task.
    Agent(String),
    AgentStop,
    /// Look at the screen and say what is on it.
    Describe,
    /// Plays jarvis.mp3 from the same folder as model.mp3.
    Jarvis,
    /// A user-defined prompt; carries its response.
    Custom(String),
    WhatTime,
    WhatDate,
    /// "kill <anything>": say "killing <anything>", then play jarvis.mp3.
    Kill(String),
    VolumeUpBit,
    VolumeDownBit,
    /// Exact volume, 0 to 100.
    SetVolume(u8),
    LightsOn,
    LightsOff,
    LightsBrighter,
    LightsDimmer,
    /// Colour name from lights::COLOURS.
    LightsColour(&'static str),
    /// 0 = warm white, 100 = cool white.
    LightsWhite(u8),
    Approve,
    Reject,
}

/// Built-in phrases. Keep them short and acoustically distinct; the phone
/// restricts its speech recogniser to exactly these (plus "open <app>").
fn builtin() -> Vec<(&'static str, Action)> {
    use Action::*;
    vec![
        ("play", PlayPause),
        ("pause", PlayPause),
        ("resume", PlayPause),
        ("play pause", PlayPause),
        ("next", Next),
        ("next track", Next),
        ("skip", Next),
        ("previous", Previous),
        ("previous track", Previous),
        ("go back", Previous),
        ("next song", Next),
        ("previous song", Previous),
        ("volume up", VolumeUp),
        ("louder", VolumeUp),
        ("sound up", VolumeUp),
        ("turn it up", VolumeUp),
        ("volume down", VolumeDown),
        ("quieter", VolumeDown),
        ("sound down", VolumeDown),
        ("turn it down", VolumeDown),
        ("mute", Mute),
        ("unmute", Mute),
        ("lock", Lock),
        ("lock screen", Lock),
        ("screen off", DisplayOff),
        ("sleep computer", Sleep),
        ("show desktop", ShowDesktop),
        ("screenshot", Screenshot),
        ("close all windows", CloseAll),
        ("load model", LoadModel),
        ("unload model", UnloadModel),
        ("model off", UnloadModel),
        ("stop agent", AgentStop),
        ("cancel agent", AgentStop),
        ("describe screen", Describe),
        ("what is on screen", Describe),
        ("kill this guy", Jarvis),
        ("what time is it", WhatTime),
        ("tell me the time", WhatTime),
        ("what is the date", WhatDate),
        ("what day is it", WhatDate),
        ("volume up a bit", VolumeUpBit),
        ("volume down a bit", VolumeDownBit),
        ("volume zero", SetVolume(0)),
        ("volume ten", SetVolume(10)),
        ("volume twenty", SetVolume(20)),
        ("volume thirty", SetVolume(30)),
        ("volume forty", SetVolume(40)),
        ("volume fifty", SetVolume(50)),
        ("volume sixty", SetVolume(60)),
        ("volume seventy", SetVolume(70)),
        ("volume eighty", SetVolume(80)),
        ("volume ninety", SetVolume(90)),
        ("volume one hundred", SetVolume(100)),
        ("lights on", LightsOn),
        ("lights off", LightsOff),
        ("lights brighter", LightsBrighter),
        ("lights dimmer", LightsDimmer),
        ("lights red", LightsColour("red")),
        ("lights orange", LightsColour("orange")),
        ("lights yellow", LightsColour("yellow")),
        ("lights green", LightsColour("green")),
        ("lights cyan", LightsColour("cyan")),
        ("lights blue", LightsColour("blue")),
        ("lights purple", LightsColour("purple")),
        ("lights pink", LightsColour("pink")),
        ("lights warm", LightsWhite(0)),
        ("lights white", LightsWhite(50)),
        ("lights cool", LightsWhite(100)),
        ("approve", Approve),
        ("reject", Reject),
    ]
}

/// Phrases the phone handles itself and never sends to the PC, so the PC never sees them.
/// A custom prompt that matches one of these would be swallowed by the phone.
pub const PHONE_LOCAL: [&str; 5] = [
    "wake computer",
    "enable ai pass through",
    "ai mode on",
    "disable ai pass through",
    "ai mode off",
];

/// Is this (already normalised) phrase one of the built-in commands?
pub fn is_builtin(norm: &str) -> bool {
    builtin().iter().any(|(p, _)| *p == norm)
}

/// Is this (already normalised) phrase handled on the phone instead of the PC?
pub fn is_phone_local(norm: &str) -> bool {
    PHONE_LOCAL.contains(&norm)
}

/// Every phrase the desktop understands, sent to the phone on connect.
pub fn phrases(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = builtin().into_iter().map(|(p, _)| p.to_string()).collect();
    // The phone switches to free dictation after this word; the task itself is not in the list.
    out.push("agent".to_string());
    out.push("kill".to_string()); // the phone then takes down the name
    out.extend(cfg.custom.iter().map(|c| normalize(&c.prompt)).filter(|p| !p.is_empty()));
    out.extend(cfg.apps.keys().map(|name| format!("open {}", normalize(name))));
    out
}

pub fn normalize(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect();
    if words.first() == Some(&"please") {
        words.remove(0);
    }
    if words.last() == Some(&"please") {
        words.pop();
    }
    words.join(" ")
}

/// "agent open spotify and play jazz" -> the task, with the original capitalisation.
fn agent_task(text: &str) -> Option<String> {
    let t = text.trim();
    let first = t.split_whitespace().next()?;
    if !first.eq_ignore_ascii_case("agent") {
        return None;
    }
    let task = t[first.len()..].trim().trim_matches(|c: char| c == '.' || c == ',').trim();
    (!task.is_empty()).then(|| task.to_string())
}

/// "kill Bob" -> "Bob", with the original capitalisation.
fn kill_target(text: &str) -> Option<String> {
    let t = text.trim();
    let first = t.split_whitespace().next()?;
    if !first.eq_ignore_ascii_case("kill") {
        return None;
    }
    let target = t[first.len()..].trim().trim_matches(|c: char| c == '.' || c == ',' || c == '!').trim();
    (!target.is_empty()).then(|| target.to_string())
}

pub fn parse(text: &str, cfg: &Config) -> Option<Action> {
    let norm = normalize(text);
    if let Some((_, action)) = builtin().into_iter().find(|(p, _)| *p == norm) {
        return Some(action);
    }
    if let Some(c) = cfg.custom.iter().find(|c| normalize(&c.prompt) == norm) {
        return Some(Action::Custom(c.response.clone()));
    }
    if let Some(target) = kill_target(text) {
        return Some(Action::Kill(target));
    }
    if let Some(task) = agent_task(text) {
        return Some(Action::Agent(task));
    }
    let name = norm.strip_prefix("open ")?;
    cfg.apps
        .keys()
        .find(|k| normalize(k) == name)
        .map(|k| Action::OpenApp(k.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::generate();
        c.apps.clear();
        c.apps.insert("Notepad".into(), "notepad".into());
        c
    }

    #[test]
    fn parses_builtin_and_polite_forms() {
        let c = cfg();
        assert_eq!(parse("Pause", &c), Some(Action::PlayPause));
        assert_eq!(parse("  please   next track ", &c), Some(Action::Next));
        assert_eq!(parse("Volume up, please!", &c), Some(Action::VolumeUp));
        assert_eq!(parse("Close all windows", &c), Some(Action::CloseAll));
        assert_eq!(parse("load model", &c), Some(Action::LoadModel));
        assert_eq!(parse("model off", &c), Some(Action::UnloadModel));
        assert_eq!(parse("make me a sandwich", &c), None);
    }

    #[test]
    fn agent_tasks_keep_their_words() {
        let c = cfg();
        assert_eq!(
            parse("Agent open Spotify and play Jazz.", &c),
            Some(Action::Agent("open Spotify and play Jazz".into()))
        );
        assert_eq!(parse("agent", &c), None, "no task given");
        assert_eq!(parse("agentless", &c), None);
        assert_eq!(parse("stop agent", &c), Some(Action::AgentStop));
        assert_eq!(parse("What is on screen?", &c), Some(Action::Describe));
        assert_eq!(parse("What time is it?", &c), Some(Action::WhatTime));
        assert_eq!(parse("what is the date", &c), Some(Action::WhatDate));
        assert_eq!(parse("Kill this guy", &c), Some(Action::Jarvis));
        assert_eq!(parse("Volume forty", &c), Some(Action::SetVolume(40)));
        assert_eq!(parse("Sound up", &c), Some(Action::VolumeUp));
        assert_eq!(parse("turn it down", &c), Some(Action::VolumeDown));
        assert_eq!(parse("next song", &c), Some(Action::Next));
        assert_eq!(parse("what day is it", &c), Some(Action::WhatDate));
        assert_eq!(parse("tell me the time", &c), Some(Action::WhatTime));
        assert!(is_phone_local(&normalize("Wake computer")));
        assert!(!is_builtin("wake computer"), "the phone answers this one");
        assert_eq!(parse("lights off please", &c), Some(Action::LightsOff));
        assert_eq!(parse("Lights Blue", &c), Some(Action::LightsColour("blue")));
        assert_eq!(parse("lights warm", &c), Some(Action::LightsWhite(0)));
        assert_eq!(parse("kill this guy", &c), Some(Action::Jarvis), "the exact phrase stays silent");
        assert_eq!(parse("Kill Bob the builder!", &c), Some(Action::Kill("Bob the builder".into())));
        assert_eq!(parse("kill", &c), None);
        assert_eq!(parse("Approve", &c), Some(Action::Approve));
        assert_eq!(parse("reject", &c), Some(Action::Reject));
        assert!(phrases(&c).contains(&"agent".to_string()));
    }

    #[test]
    fn custom_prompts_parse_and_are_listed() {
        let mut c = cfg();
        c.custom.push(crate::config::CustomCommand { prompt: "Good morning!".into(), response: "Morning, boss".into() });
        assert_eq!(parse("good morning", &c), Some(Action::Custom("Morning, boss".into())));
        assert!(phrases(&c).contains(&"good morning".to_string()));
        assert_eq!(parse("pause", &c), Some(Action::PlayPause), "built-ins are untouched");
    }

    #[test]
    fn open_only_matches_configured_apps() {
        let c = cfg();
        assert_eq!(parse("open notepad", &c), Some(Action::OpenApp("Notepad".into())));
        assert_eq!(parse("open powershell", &c), None);
    }

    #[test]
    fn phrases_include_open_entries() {
        let c = cfg();
        assert!(phrases(&c).contains(&"open notepad".to_string()));
    }
}
