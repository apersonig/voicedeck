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
        ("volume up", VolumeUp),
        ("louder", VolumeUp),
        ("volume down", VolumeDown),
        ("quieter", VolumeDown),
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
        ("approve", Approve),
        ("reject", Reject),
    ]
}

/// Every phrase the desktop understands, sent to the phone on connect.
pub fn phrases(cfg: &Config) -> Vec<String> {
    let mut out: Vec<String> = builtin().into_iter().map(|(p, _)| p.to_string()).collect();
    // The phone switches to free dictation after this word; the task itself is not in the list.
    out.push("agent".to_string());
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

pub fn parse(text: &str, cfg: &Config) -> Option<Action> {
    let norm = normalize(text);
    if let Some((_, action)) = builtin().into_iter().find(|(p, _)| *p == norm) {
        return Some(action);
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
        assert_eq!(parse("Kill this guy", &c), Some(Action::Jarvis));
        assert_eq!(parse("Approve", &c), Some(Action::Approve));
        assert_eq!(parse("reject", &c), Some(Action::Reject));
        assert!(phrases(&c).contains(&"agent".to_string()));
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
