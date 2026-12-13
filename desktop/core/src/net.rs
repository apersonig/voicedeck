//! This PC's hardware (MAC) addresses, sent to the phone so it can wake the PC with Wake-on-LAN.

use std::{process::Command, sync::OnceLock};

/// "AA-BB-CC-DD-EE-FF" or "aa:bb:cc:dd:ee:ff" -> "aa:bb:cc:dd:ee:ff". None if it isn't a usable MAC.
pub fn normalize_mac(s: &str) -> Option<String> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12 || s.chars().any(|c| !c.is_ascii_hexdigit() && c != ':' && c != '-' && !c.is_whitespace()) {
        return None;
    }
    let hex = hex.to_lowercase();
    if hex == "000000000000" || hex == "ffffffffffff" {
        return None;
    }
    Some(hex.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(":"))
}

/// One MAC per line (Windows PowerShell output, /sys files).
pub fn parse_macs(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(m) = normalize_mac(line.trim()) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

fn detect() -> Vec<String> {
    if cfg!(target_os = "windows") {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-Command",
            "Get-NetAdapter -Physical | Where-Object Status -eq 'Up' | Select-Object -ExpandProperty MacAddress",
        ]);
        crate::actions::quiet(&mut cmd);
        cmd.output().map(|o| parse_macs(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        // "ether aa:bb:..." lines of every interface; the wired/Wi-Fi ones come first.
        Command::new("ifconfig")
            .output()
            .map(|o| {
                let text = String::from_utf8_lossy(&o.stdout).to_string();
                let lines: String = text
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("ether ").map(|m| m.to_string()))
                    .collect::<Vec<_>>()
                    .join("\n");
                parse_macs(&lines)
            })
            .unwrap_or_default()
    } else {
        let mut lines = String::new();
        if let Ok(dir) = std::fs::read_dir("/sys/class/net") {
            for e in dir.flatten() {
                if e.file_name() != "lo" {
                    if let Ok(a) = std::fs::read_to_string(e.path().join("address")) {
                        lines.push_str(&a);
                    }
                }
            }
        }
        parse_macs(&lines)
    }
}

/// Looked up once, because asking Windows takes a moment.
pub fn mac_addresses() -> Vec<String> {
    static MACS: OnceLock<Vec<String>> = OnceLock::new();
    MACS.get_or_init(detect).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_lookup_never_panics_on_this_machine() {
        // Must not fail: the phone asks for these on connect.
        let _ = mac_addresses();
    }

    #[test]
    fn macs_are_normalised() {
        assert_eq!(normalize_mac("AA-BB-CC-DD-EE-0F").as_deref(), Some("aa:bb:cc:dd:ee:0f"));
        assert_eq!(normalize_mac("aa:bb:cc:dd:ee:ff").as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        assert_eq!(normalize_mac("00:00:00:00:00:00"), None);
        assert_eq!(normalize_mac("ff:ff:ff:ff:ff:ff"), None);
        assert_eq!(normalize_mac("not a mac"), None);
        assert_eq!(normalize_mac("aa:bb:cc"), None);
    }

    #[test]
    fn mac_lists_skip_junk_and_duplicates() {
        let text = "AA-BB-CC-DD-EE-01\r\n\r\nAA-BB-CC-DD-EE-01\nwarning: something\n11-22-33-44-55-66\n";
        assert_eq!(parse_macs(text), vec!["aa:bb:cc:dd:ee:01", "11:22:33:44:55:66"]);
    }
}
