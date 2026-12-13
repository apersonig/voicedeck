//! This PC's network addresses: the IPv4 address other devices can use, and the hardware
//! (MAC) addresses the phone needs for Wake-on-LAN.

use std::{process::Command, sync::OnceLock};

/// The IPv4 address this PC uses for the default route. No packet is sent.
/// None when there is no route (and on a machine with only a loopback address).
pub fn local_ipv4() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // TEST-NET-1; connecting a UDP socket only asks the OS for a route.
    socket.connect("192.0.2.1:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

/// The address to show and give to the phone. A wildcard bind (0.0.0.0) is replaced by
/// the PC's own address, because "0.0.0.0" is not something a phone can connect to.
pub fn reachable_address(bind: &str, port: u16, host: Option<&str>) -> String {
    let bind = bind.trim();
    let wildcard = bind.is_empty() || bind == "0.0.0.0" || bind == "::" || bind == "[::]";
    match (wildcard, host.map(str::trim).filter(|h| !h.is_empty())) {
        (true, Some(host)) => format!("{host}:{port}"),
        _ => format!("{bind}:{port}"),
    }
}

/// The host the phone must use. A fixed listen address wins; a wildcard one needs this PC's
/// own address. Pairing and the Status tab both call this, so they cannot disagree.
pub fn host_for_bind(bind: &str) -> Option<String> {
    let bind = bind.trim();
    let wildcard = bind.is_empty() || bind == "0.0.0.0" || bind == "::" || bind == "[::]";
    if wildcard {
        detect_host()
    } else {
        Some(bind.trim_matches(['[', ']']).to_string())
    }
}

/// This PC's Tailscale IPv4 address if the CLI is available, else its address on the default
/// route, else its host name.
pub fn detect_host() -> Option<String> {
    for exe in [
        "tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        r"C:\Program Files\Tailscale\tailscale.exe",
    ] {
        let mut cmd = Command::new(exe);
        cmd.args(["ip", "-4"]);
        crate::actions::quiet(&mut cmd);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(line) = text.lines().next() {
                    let ip = line.trim();
                    if ip.parse::<std::net::Ipv4Addr>().is_ok() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    // No Tailscale: the address on the home Wi-Fi is better than a name the phone may not resolve.
    if let Some(ip) = local_ipv4() {
        return Some(ip);
    }
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.is_empty() {
            return Some(name);
        }
    }
    let mut cmd = Command::new("hostname");
    crate::actions::quiet(&mut cmd);
    let out = cmd.output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() { None } else { Some(name) }
}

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
    fn a_wildcard_bind_shows_a_usable_address() {
        assert_eq!(reachable_address("0.0.0.0", 8765, Some("100.64.1.2")), "100.64.1.2:8765");
        assert_eq!(reachable_address("::", 8765, Some("100.64.1.2")), "100.64.1.2:8765");
        assert_eq!(reachable_address(" 10.0.0.5 ", 8765, Some("100.64.1.2")), "10.0.0.5:8765", "a chosen address stays");
        assert_eq!(reachable_address("0.0.0.0", 8765, None), "0.0.0.0:8765", "no better answer");
        assert_eq!(reachable_address("0.0.0.0", 8765, Some("  ")), "0.0.0.0:8765");
    }

    #[test]
    fn a_fixed_bind_is_the_host_to_use() {
        assert_eq!(host_for_bind("10.0.0.5").as_deref(), Some("10.0.0.5"));
        assert_eq!(host_for_bind(" 10.0.0.5 ").as_deref(), Some("10.0.0.5"));
    }

    #[test]
    fn local_address_lookup_never_panics() {
        if let Some(ip) = local_ipv4() {
            assert!(ip.parse::<std::net::Ipv4Addr>().is_ok(), "{ip}");
        }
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
