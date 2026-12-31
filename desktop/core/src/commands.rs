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
    /// One named light, from `lights.names`.
    LightsNamed(String, crate::lights::LightCmd),
    /// All lights at an exact brightness, 0 to 100.
    LightsPercent(u8),
    /// Sets a timer. The PC rings and tells the phone when it ends.
    Timer {
        seconds: u64,
        label: String,
    },
    /// Stops the screen agent and every running timer.
    Stop,
    /// Types text into the active window. Sent by the share menu, never spoken.
    Type(String),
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
        ("stop", Stop),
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

/// Numbers the phone can recognise in timer phrases.
const TIMER_NUMBERS: [(u64, &str); 10] = [
    (1, "one"),
    (2, "two"),
    (3, "three"),
    (5, "five"),
    (10, "ten"),
    (15, "fifteen"),
    (20, "twenty"),
    (30, "thirty"),
    (45, "forty five"),
    (60, "sixty"),
];

fn number_value(word: &str) -> Option<u64> {
    Some(match word {
        "zero" | "oh" => 0,
        "a" | "an" | "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        "hundred" => 100,
        _ => return None,
    })
}

/// Reads digits or words up to 199: "15", "fifteen", "forty five".
fn words_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(n) = text.parse::<u64>() {
        return Some(n);
    }
    let mut total = 0u64;
    let mut any = false;
    for word in text.split_whitespace() {
        let v = number_value(word)?;
        if v == 100 {
            total = total.max(1) * 100;
        } else {
            total += v;
        }
        any = true;
    }
    any.then_some(total)
}

fn unit_seconds(word: &str) -> Option<(u64, &'static str)> {
    Some(match word {
        "second" | "seconds" | "sec" | "secs" => (1, "second"),
        "minute" | "minutes" | "min" | "mins" => (60, "minute"),
        "hour" | "hours" | "hr" | "hrs" => (3600, "hour"),
        _ => return None,
    })
}

/// "timer ten minutes" / "set a timer for 10 minutes" / "remind me in ten minutes".
fn timer_action(norm: &str) -> Option<Action> {
    let (rest, reminder) = [
        ("set a timer for ", false),
        ("set timer for ", false),
        ("timer ", false),
        ("remind me in ", true),
    ]
    .iter()
    .find_map(|(prefix, reminder)| norm.strip_prefix(prefix).map(|rest| (rest, *reminder)))?;
    let (n, unit) = if rest == "half an hour" || rest == "half hour" {
        (1u64, (3600u64, "hour"))
    } else {
        let (num, unit_word) = rest.rsplit_once(' ')?;
        let n = words_number(num)?;
        let unit = unit_seconds(unit_word)?;
        // "half an hour" handled above; a bare number needs a unit.
        (n, unit)
    };
    let seconds = n.checked_mul(unit.0)?;
    if seconds == 0 || seconds > 24 * 3600 {
        return None;
    }
    let label = format!(
        "{n} {} {}",
        unit.1,
        if reminder { "reminder" } else { "timer" }
    );
    Some(Action::Timer { seconds, label })
}

fn timer_phrases() -> Vec<String> {
    let mut out = Vec::new();
    for (n, word) in TIMER_NUMBERS {
        let unit = if n == 1 { "minute" } else { "minutes" };
        out.push(format!("timer {word} {unit}"));
        out.push(format!("set a timer for {word} {unit}"));
        out.push(format!("remind me in {word} {unit}"));
    }
    out.push("timer thirty seconds".into());
    out.push("remind me in thirty seconds".into());
    out
}

fn brightness_percent(norm: &str) -> Option<u8> {
    let rest = norm.strip_prefix("lights ")?;
    let num = rest.strip_suffix(" percent")?;
    let n = words_number(num)?;
    (n <= 100).then_some(n as u8)
}

fn brightness_phrases() -> Vec<String> {
    const WORDS: [&str; 11] = [
        "zero",
        "ten",
        "twenty",
        "thirty",
        "forty",
        "fifty",
        "sixty",
        "seventy",
        "eighty",
        "ninety",
        "one hundred",
    ];
    WORDS
        .iter()
        .map(|w| format!("lights {w} percent"))
        .collect()
}

fn named_light(norm: &str, cfg: &Config) -> Option<Action> {
    for name in cfg.lights.names.keys() {
        let key = normalize(name);
        if key.is_empty() {
            continue;
        }
        let Some(rest) = norm.strip_prefix(&key) else {
            continue;
        };
        let rest = rest.trim_start();
        let cmd = match rest {
            "light on" => Some(crate::lights::LightCmd::On),
            "light off" => Some(crate::lights::LightCmd::Off),
            "light brighter" => Some(crate::lights::LightCmd::Brighter),
            "light dimmer" => Some(crate::lights::LightCmd::Dimmer),
            _ => None,
        };
        if let Some(cmd) = cmd {
            return Some(Action::LightsNamed(name.clone(), cmd));
        }
    }
    None
}

fn named_light_phrases(cfg: &Config) -> Vec<String> {
    let mut out = Vec::new();
    for name in cfg.lights.names.keys() {
        let key = normalize(name);
        if key.is_empty() {
            continue;
        }
        for action in ["on", "off", "brighter", "dimmer"] {
            out.push(format!("{key} light {action}"));
        }
    }
    out
}

/// True for phrases built from the config (`lights 30 percent`, `desk light on`, timers).
pub fn is_generated(norm: &str, cfg: &Config) -> bool {
    timer_action(norm).is_some()
        || brightness_percent(norm).is_some()
        || named_light(norm, cfg).is_some()
}

/// Every phrase the desktop understands, sent to the phone on connect.
pub fn phrases(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = builtin().into_iter().map(|(p, _)| p.to_string()).collect();
    // The phone switches to free dictation after this word; the task itself is not in the list.
    out.push("agent".to_string());
    out.push("kill".to_string()); // the phone then takes down the name
    out.push("timer".to_string()); // the phone then takes down any length
    for p in timer_phrases()
        .into_iter()
        .chain(brightness_phrases())
        .chain(named_light_phrases(cfg))
        .chain(cfg.custom.iter().map(|c| normalize(&c.prompt)))
        .chain(
            cfg.apps
                .keys()
                .map(|name| format!("open {}", normalize(name))),
        )
    {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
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
    let task = t[first.len()..]
        .trim()
        .trim_matches(|c: char| c == '.' || c == ',')
        .trim();
    (!task.is_empty()).then(|| task.to_string())
}

/// "kill Bob" -> "Bob", with the original capitalisation.
fn kill_target(text: &str) -> Option<String> {
    let t = text.trim();
    let first = t.split_whitespace().next()?;
    if !first.eq_ignore_ascii_case("kill") {
        return None;
    }
    let target = t[first.len()..]
        .trim()
        .trim_matches(|c: char| c == '.' || c == ',' || c == '!')
        .trim();
    (!target.is_empty()).then(|| target.to_string())
}

pub fn parse(text: &str, cfg: &Config) -> Option<Action> {
    let norm = normalize(text);
    if let Some((_, action)) = builtin().into_iter().find(|(p, _)| *p == norm) {
        return Some(action);
    }
    if let Some(action) = timer_action(&norm) {
        return Some(action);
    }
    if let Some(action) = named_light(&norm, cfg) {
        return Some(action);
    }
    if let Some(percent) = brightness_percent(&norm) {
        return Some(Action::LightsPercent(percent));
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
        assert_eq!(
            parse("kill this guy", &c),
            Some(Action::Jarvis),
            "the exact phrase stays silent"
        );
        assert_eq!(
            parse("Kill Bob the builder!", &c),
            Some(Action::Kill("Bob the builder".into()))
        );
        assert_eq!(parse("kill", &c), None);
        assert_eq!(parse("Approve", &c), Some(Action::Approve));
        assert_eq!(parse("reject", &c), Some(Action::Reject));
        assert!(phrases(&c).contains(&"agent".to_string()));
        assert_eq!(parse("stop", &c), Some(Action::Stop));
    }

    #[test]
    fn custom_prompts_parse_and_are_listed() {
        let mut c = cfg();
        c.custom.push(crate::config::CustomCommand {
            prompt: "Good morning!".into(),
            response: "Morning, boss".into(),
        });
        assert_eq!(
            parse("good morning", &c),
            Some(Action::Custom("Morning, boss".into()))
        );
        assert!(phrases(&c).contains(&"good morning".to_string()));
        assert_eq!(
            parse("pause", &c),
            Some(Action::PlayPause),
            "built-ins are untouched"
        );
    }

    #[test]
    fn open_only_matches_configured_apps() {
        let c = cfg();
        assert_eq!(
            parse("open notepad", &c),
            Some(Action::OpenApp("Notepad".into()))
        );
        assert_eq!(parse("open powershell", &c), None);
    }

    #[test]
    fn phrases_include_open_entries() {
        let c = cfg();
        assert!(phrases(&c).contains(&"open notepad".to_string()));
    }

    #[test]
    fn timers_parse_numbers_words_and_units() {
        let c = cfg();
        assert_eq!(
            parse("timer ten minutes", &c),
            Some(Action::Timer {
                seconds: 600,
                label: "10 minute timer".into()
            })
        );
        assert_eq!(
            parse("Set a timer for two minutes.", &c),
            Some(Action::Timer {
                seconds: 120,
                label: "2 minute timer".into()
            })
        );
        assert_eq!(
            parse("remind me in thirty seconds", &c),
            Some(Action::Timer {
                seconds: 30,
                label: "30 second reminder".into()
            })
        );
        assert_eq!(
            parse("timer half an hour", &c),
            Some(Action::Timer {
                seconds: 3600,
                label: "1 hour timer".into()
            })
        );
        assert_eq!(parse("timer 0 minutes", &c), None);
        assert_eq!(
            parse("timer 25 hours", &c),
            None,
            "a timer is capped at 24 hours"
        );
        assert!(phrases(&c).contains(&"timer ten minutes".to_string()));
        assert!(phrases(&c).contains(&"timer".to_string()));
        assert!(is_generated(&normalize("timer ten minutes"), &c));
    }

    #[test]
    fn named_lights_and_brightness_parse() {
        let mut c = cfg();
        c.lights.names.insert("Desk".into(), "abc".into());
        assert_eq!(
            parse("desk light on", &c),
            Some(Action::LightsNamed(
                "Desk".into(),
                crate::lights::LightCmd::On
            ))
        );
        assert_eq!(
            parse("DESK LIGHT dimmer", &c),
            Some(Action::LightsNamed(
                "Desk".into(),
                crate::lights::LightCmd::Dimmer
            ))
        );
        assert_eq!(
            parse("lights thirty percent", &c),
            Some(Action::LightsPercent(30))
        );
        assert_eq!(
            parse("lights one hundred percent", &c),
            Some(Action::LightsPercent(100))
        );
        assert_eq!(parse("lights 101 percent", &c), None);
        let list = phrases(&c);
        assert!(list.contains(&"desk light on".to_string()));
        assert!(list.contains(&"lights thirty percent".to_string()));
        assert!(is_generated(&normalize("desk light off"), &c));
    }
}
