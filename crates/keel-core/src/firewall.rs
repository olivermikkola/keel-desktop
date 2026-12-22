//! Detects whether the computer's firewall is likely to block phones (or the
//! Xbox) from reaching a Keel host port, and opens that port with one
//! graphical password prompt (`pkexec`) when the user asks.
//!
//! Background (2026-12-10): on a stock Ubuntu install with ufw enabled and a
//! DROP input policy, Keel Desktop listened on 11488 but every packet from the
//! phone was dropped, so pairing timed out with no useful hint. Reading ufw's
//! rules needs root, so for ufw we cannot know for sure whether the port is
//! open; we know it is once a phone has actually connected (the host records
//! that), or after the user pressed "Allow phones to connect".

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FirewallKind {
    Ufw,
    Firewalld,
}

impl FirewallKind {
    pub fn label(self) -> &'static str {
        match self {
            FirewallKind::Ufw => "ufw",
            FirewallKind::Firewalld => "firewalld",
        }
    }
}

/// What the UI needs to decide whether to show the "Allow phones to connect" button.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FirewallStatus {
    /// The active firewall, if one was found.
    pub kind: Option<FirewallKind>,
    /// `Some(true)`: the port is known to be reachable. `Some(false)`: known blocked.
    /// `None`: a firewall is on and we cannot tell without root.
    pub port_open: Option<bool>,
    /// True when Keel can open the port itself (a supported firewall and `pkexec`).
    pub can_allow: bool,
    /// One plain sentence for the UI, empty when nothing needs saying.
    pub message: String,
}

impl FirewallStatus {
    pub fn clear() -> Self {
        FirewallStatus {
            kind: None,
            port_open: Some(true),
            can_allow: false,
            message: String::new(),
        }
    }

    pub fn needs_attention(&self) -> bool {
        self.kind.is_some() && self.port_open != Some(true)
    }
}

fn marker_path(data_dir: &Path, port: u16) -> PathBuf {
    data_dir.join(format!("firewall-open-{port}"))
}

/// Remember that `port` is reachable from the network (a phone connected, or
/// the user opened it). Cheap and idempotent.
pub fn remember_port_reachable(data_dir: &Path, port: u16) {
    let path = marker_path(data_dir, port);
    if !path.exists() {
        let _ = std::fs::write(path, b"reachable\n");
    }
}

pub fn port_known_reachable(data_dir: &Path, port: u16) -> bool {
    marker_path(data_dir, port).exists()
}

/// Facts read from the machine, kept separate so the decision logic is testable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirewallProbe {
    pub ufw_enabled: bool,
    pub ufw_input_policy_accept: bool,
    pub firewalld_active: bool,
    /// Output of `firewall-cmd --list-ports` for the default zone, when readable.
    pub firewalld_ports: Option<String>,
    pub pkexec_available: bool,
    pub known_reachable: bool,
}

pub fn decide(probe: &FirewallProbe, port: u16) -> FirewallStatus {
    let kind = if probe.firewalld_active {
        Some(FirewallKind::Firewalld)
    } else if probe.ufw_enabled {
        Some(FirewallKind::Ufw)
    } else {
        None
    };
    let Some(kind) = kind else {
        return FirewallStatus::clear();
    };
    let port_open = if probe.known_reachable {
        Some(true)
    } else {
        match kind {
            FirewallKind::Ufw if probe.ufw_input_policy_accept => Some(true),
            FirewallKind::Ufw => None,
            FirewallKind::Firewalld => probe
                .firewalld_ports
                .as_deref()
                .map(|ports| firewalld_ports_allow(ports, port)),
        }
    };
    let can_allow = probe.pkexec_available;
    let message = match port_open {
        Some(true) => String::new(),
        Some(false) => format!(
            "This computer's firewall ({}) is blocking port {port}, so phones can't connect.",
            kind.label()
        ),
        None => format!(
            "This computer's firewall ({}) is on and will probably block phones on port {port}.",
            kind.label()
        ),
    };
    FirewallStatus {
        kind: Some(kind),
        port_open,
        can_allow,
        message,
    }
}

/// True when firewalld's `--list-ports` output (`"1025-65535/tcp 8080/udp"`) covers `port/tcp`.
pub fn firewalld_ports_allow(list: &str, port: u16) -> bool {
    list.split_whitespace().any(|entry| {
        let Some((range, proto)) = entry.split_once('/') else {
            return false;
        };
        if proto != "tcp" {
            return false;
        }
        match range.split_once('-') {
            Some((lo, hi)) => match (lo.parse::<u16>(), hi.parse::<u16>()) {
                (Ok(lo), Ok(hi)) => (lo..=hi).contains(&port),
                _ => false,
            },
            None => range.parse::<u16>().ok() == Some(port),
        }
    })
}

fn read_kv(path: &str, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let line = line.trim();
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_string())
    })
}

fn command_ok(program: &str, args: &[&str]) -> Option<String> {
    let out = crate::appimage::std_command(program)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// Reads the current machine. Never needs root and never prompts.
pub fn probe(data_dir: &Path, port: u16) -> FirewallProbe {
    if !cfg!(target_os = "linux") {
        return FirewallProbe {
            known_reachable: true,
            ..Default::default()
        };
    }
    let firewalld_active =
        command_ok("systemctl", &["is-active", "--quiet", "firewalld"]).is_some();
    FirewallProbe {
        ufw_enabled: read_kv("/etc/ufw/ufw.conf", "ENABLED")
            .map(|v| v.eq_ignore_ascii_case("yes"))
            .unwrap_or(false),
        ufw_input_policy_accept: read_kv("/etc/default/ufw", "DEFAULT_INPUT_POLICY")
            .map(|v| v.eq_ignore_ascii_case("ACCEPT"))
            .unwrap_or(false),
        firewalld_active,
        firewalld_ports: if firewalld_active {
            command_ok("firewall-cmd", &["--list-ports"])
        } else {
            None
        },
        pkexec_available: on_path("pkexec"),
        known_reachable: port_known_reachable(data_dir, port),
    }
}

pub fn status(data_dir: &Path, port: u16) -> FirewallStatus {
    decide(&probe(data_dir, port), port)
}

/// Interfaces a phone can arrive on: real LAN interfaces with a private IPv4
/// address, plus Tailscale. Container and VM bridges are left closed.
/// `ip_output` is `ip -o -4 addr show`.
pub fn phone_facing_interfaces(ip_output: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in ip_output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(_idx), Some(iface), Some(family), Some(cidr)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if family != "inet" {
            continue;
        }
        let iface = iface.trim_end_matches(':');
        let skip_prefixes = [
            "lo", "docker", "virbr", "br-", "veth", "vnet", "podman", "cni", "flannel", "lxc",
        ];
        if skip_prefixes.iter().any(|p| iface.starts_with(p)) {
            continue;
        }
        if !valid_iface(iface) {
            continue;
        }
        let ip = cidr.split('/').next().unwrap_or("");
        let Ok(addr) = ip.parse::<std::net::Ipv4Addr>() else {
            continue;
        };
        let o = addr.octets();
        let tailscale = o[0] == 100 && (64..=127).contains(&o[1]);
        if (addr.is_private() || tailscale) && !out.iter().any(|i| i == iface) {
            out.push(iface.to_string());
        }
    }
    out
}

fn valid_iface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The single shell script run under `pkexec` to open `port`. Interface names
/// are validated, so nothing user-controlled reaches the shell.
pub fn allow_script(kind: FirewallKind, port: u16, interfaces: &[String]) -> Result<String> {
    match kind {
        FirewallKind::Firewalld => Ok(format!(
            "firewall-cmd --permanent --add-port={port}/tcp && firewall-cmd --reload"
        )),
        FirewallKind::Ufw => {
            if interfaces.is_empty() {
                bail!("No home-network or Tailscale connection found to open the port on.");
            }
            let mut cmds = Vec::new();
            for iface in interfaces {
                if !valid_iface(iface) {
                    bail!("Unexpected network interface name: {iface}");
                }
                cmds.push(format!(
                    "ufw allow in on {iface} to any port {port} proto tcp comment 'Keel Desktop'"
                ));
            }
            Ok(cmds.join(" && "))
        }
    }
}

/// Opens `port` for phones. Shows the system password prompt once. Blocking.
pub fn allow_port(data_dir: &Path, port: u16) -> Result<FirewallStatus> {
    let current = probe(data_dir, port);
    let decided = decide(&current, port);
    let Some(kind) = decided.kind else {
        return Ok(decided);
    };
    if !current.pkexec_available {
        bail!("Keel can't ask for your password here (pkexec is missing). Open port {port}/tcp in your firewall settings.");
    }
    let interfaces = match kind {
        FirewallKind::Ufw => {
            let out = crate::appimage::std_command("ip")
                .args(["-o", "-4", "addr", "show"])
                .output()
                .context("Could not list network connections")?;
            phone_facing_interfaces(&String::from_utf8_lossy(&out.stdout))
        }
        FirewallKind::Firewalld => Vec::new(),
    };
    let script = allow_script(kind, port, &interfaces)?;
    let out = crate::appimage::std_command("pkexec")
        .args(["/bin/sh", "-c", &script])
        .output()
        .context("Could not start the password prompt")?;
    match out.status.code() {
        Some(0) => {}
        // pkexec: 126 = the user dismissed the prompt, 127 = not authorized.
        Some(126) | Some(127) => {
            bail!("The password prompt was cancelled, so the firewall wasn't changed.")
        }
        _ => bail!(
            "The firewall change failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
    remember_port_reachable(data_dir, port);
    Ok(decide(&probe(data_dir, port), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ubuntu_ufw() -> FirewallProbe {
        FirewallProbe {
            ufw_enabled: true,
            ufw_input_policy_accept: false,
            pkexec_available: true,
            ..Default::default()
        }
    }

    #[test]
    fn no_firewall_needs_nothing() {
        let s = decide(&FirewallProbe::default(), 11488);
        assert!(!s.needs_attention());
        assert!(s.message.is_empty());
    }

    #[test]
    fn ufw_with_drop_policy_is_flagged_until_reachable() {
        let s = decide(&ubuntu_ufw(), 11488);
        assert_eq!(s.kind, Some(FirewallKind::Ufw));
        assert_eq!(s.port_open, None);
        assert!(s.needs_attention());
        assert!(s.can_allow);
        assert!(s.message.contains("11488"));

        let reached = FirewallProbe {
            known_reachable: true,
            ..ubuntu_ufw()
        };
        assert!(!decide(&reached, 11488).needs_attention());
    }

    #[test]
    fn ufw_with_accept_policy_is_open() {
        let p = FirewallProbe {
            ufw_input_policy_accept: true,
            ..ubuntu_ufw()
        };
        assert!(!decide(&p, 11488).needs_attention());
    }

    #[test]
    fn firewalld_reads_port_ranges() {
        // Fedora Workstation's default zone opens 1025-65535, which is why
        // pairing with the Fedora laptop just worked.
        assert!(firewalld_ports_allow(
            "1025-65535/tcp 1025-65535/udp",
            11488
        ));
        assert!(firewalld_ports_allow("11488/tcp", 11488));
        assert!(!firewalld_ports_allow("11488/udp 8080/tcp", 11488));
        assert!(!firewalld_ports_allow("", 11488));

        let p = FirewallProbe {
            firewalld_active: true,
            firewalld_ports: Some("8080/tcp".into()),
            pkexec_available: true,
            ..Default::default()
        };
        let s = decide(&p, 11488);
        assert_eq!(s.port_open, Some(false));
        assert!(s.needs_attention());
    }

    #[test]
    fn picks_lan_and_tailscale_but_not_bridges() {
        // Real `ip -o -4 addr show` from the Beelink, 2026-12-10.
        let out = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: eno1    inet 192.168.0.123/24 brd 192.168.0.255 scope global dynamic noprefixroute eno1\\       valid_lft 80000sec
3: wlp194s0    inet 192.168.0.190/24 brd 192.168.0.255 scope global dynamic noprefixroute wlp194s0\\       valid_lft 80000sec
4: tailscale0    inet 100.98.194.12/32 scope global tailscale0\\       valid_lft forever preferred_lft forever
5: virbr-lab    inet 10.13.37.1/24 brd 10.13.37.255 scope global virbr-lab\\       valid_lft forever
6: virbr0    inet 192.168.122.1/24 brd 192.168.122.255 scope global virbr0\\       valid_lft forever
7: docker0    inet 172.17.0.1/16 brd 172.17.255.255 scope global docker0\\       valid_lft forever
";
        assert_eq!(
            phone_facing_interfaces(out),
            vec!["eno1", "wlp194s0", "tailscale0"]
        );
    }

    #[test]
    fn allow_script_is_one_prompt_and_rejects_odd_names() {
        let ifaces = vec!["eno1".to_string(), "tailscale0".to_string()];
        let s = allow_script(FirewallKind::Ufw, 11488, &ifaces).unwrap();
        assert_eq!(
            s,
            "ufw allow in on eno1 to any port 11488 proto tcp comment 'Keel Desktop' && ufw allow in on tailscale0 to any port 11488 proto tcp comment 'Keel Desktop'"
        );
        assert!(allow_script(FirewallKind::Ufw, 11488, &["eth0;reboot".to_string()]).is_err());
        assert!(allow_script(FirewallKind::Ufw, 11488, &[]).is_err());
        assert_eq!(
            allow_script(FirewallKind::Firewalld, 11488, &[]).unwrap(),
            "firewall-cmd --permanent --add-port=11488/tcp && firewall-cmd --reload"
        );
    }

    /// Prints what this machine reports, with no prompts and no changes.
    #[test]
    fn this_machine_probe() {
        let dir = std::env::temp_dir().join(format!("keel-fw-live-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = probe(&dir, 11488);
        println!("probe: {p:?}");
        println!("status: {:?}", decide(&p, 11488));
        if let Ok(out) = crate::appimage::std_command("ip")
            .args(["-o", "-4", "addr", "show"])
            .output()
        {
            println!(
                "interfaces: {:?}",
                phone_facing_interfaces(&String::from_utf8_lossy(&out.stdout))
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_round_trip() {
        let dir = std::env::temp_dir().join(format!("keel-firewall-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!port_known_reachable(&dir, 11488));
        remember_port_reachable(&dir, 11488);
        assert!(port_known_reachable(&dir, 11488));
        assert!(!port_known_reachable(&dir, 11489));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
