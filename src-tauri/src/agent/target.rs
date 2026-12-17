//! Which tab an Agent Bridge call acts on, and which saved host
//! `open_saved_host` means.
//!
//! Only identifiers the operator controls are ever matched: tab ids, saved-host
//! names, and the address the operator connected to. The desktop name a remote
//! server reports is never used, because a hostile server chooses it and could
//! use it to impersonate another host.

use crate::session::Protocol;
use crate::settings::SavedHost;

pub const MAX_TARGET_LEN: usize = 256;

pub struct TabInfo {
    pub id: u32,
    pub host: String,
    pub port: u16,
    pub protocol: Protocol,
    /// The operator is viewing this tab.
    pub active: bool,
    /// The operator shared this tab with agents.
    pub shared: bool,
}

/// Tabs an agent may address: the ones the operator shared or, when none are
/// shared, the tab being viewed. Only these tabs keep publishing frames, so
/// any other tab's framebuffer would be stale anyway.
pub fn addressable(tabs: &[TabInfo]) -> Vec<&TabInfo> {
    let any_shared = tabs.iter().any(|t| t.shared);
    tabs.iter()
        .filter(|t| if any_shared { t.shared } else { t.active })
        .collect()
}

fn same_endpoint(s: &SavedHost, host: &str, port: u16, protocol: Protocol) -> bool {
    s.protocol == protocol && s.port == port && s.host.eq_ignore_ascii_case(host)
}

/// The saved-host name for an address when it has one, else `host:port`.
pub fn label(host: &str, port: u16, protocol: Protocol, saved: &[SavedHost]) -> String {
    saved
        .iter()
        .find(|s| same_endpoint(s, host, port, protocol) && !s.name.trim().is_empty())
        .map(|s| s.name.clone())
        .unwrap_or_else(|| format!("{host}:{port}"))
}

/// Resolve a call's `target` to a tab id among the addressable tabs. With no
/// target there must be exactly one addressable tab; the bridge never guesses.
pub fn resolve(tabs: &[TabInfo], saved: &[SavedHost], target: Option<&str>) -> Result<u32, String> {
    let open = addressable(tabs);
    let Some(target) = target.map(str::trim).filter(|t| !t.is_empty()) else {
        return match open.as_slice() {
            [] => Err(
                "no session is available to agents: open a host, or share its tab in the Agent Bridge panel"
                    .into(),
            ),
            [only] => Ok(only.id),
            _ => Err(
                "several sessions are shared with agents; pass `target` (see list_targets)".into(),
            ),
        };
    };
    if target.len() > MAX_TARGET_LEN {
        return Err(format!("target is longer than {MAX_TARGET_LEN} characters"));
    }

    let found = if target.bytes().all(|b| b.is_ascii_digit()) {
        let id = target.parse::<u32>().ok();
        filter(&open, |t| Some(t.id) == id)
    } else {
        let by_name = filter(&open, |t| {
            saved.iter().any(|s| {
                s.name.trim().eq_ignore_ascii_case(target)
                    && same_endpoint(s, &t.host, t.port, t.protocol)
            })
        });
        let by_addr = match target.rsplit_once(':') {
            Some((h, p)) => match p.parse::<u16>() {
                Ok(p) => filter(&open, |t| t.port == p && t.host.eq_ignore_ascii_case(h)),
                Err(_) => Vec::new(),
            },
            None => Vec::new(),
        };
        let by_host = filter(&open, |t| t.host.eq_ignore_ascii_case(target));
        [by_name, by_addr, by_host]
            .into_iter()
            .find(|m| !m.is_empty())
            .unwrap_or_default()
    };

    match found.as_slice() {
        [] => Err(format!(
            "no session available to agents matches `{target}`; call list_targets, or ask the operator to share it"
        )),
        [only] => Ok(only.id),
        many => Err(format!(
            "`{target}` matches {} sessions; pass a tab id from list_targets",
            many.len()
        )),
    }
}

fn filter<'a>(open: &[&'a TabInfo], f: impl Fn(&TabInfo) -> bool) -> Vec<&'a TabInfo> {
    open.iter().copied().filter(|t| f(t)).collect()
}

/// Resolve `open_saved_host`'s arguments to one saved host: by name or address
/// (case-insensitive), optionally narrowed by group and protocol. Ambiguity is
/// an error, never a guess.
pub fn find_saved<'a>(
    hosts: &'a [SavedHost],
    name: &str,
    group: Option<&str>,
    protocol: Option<Protocol>,
) -> Result<&'a SavedHost, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("open_saved_host requires a `name` (see list_saved_hosts)".into());
    }
    if name.len() > MAX_TARGET_LEN {
        return Err(format!("name is longer than {MAX_TARGET_LEN} characters"));
    }
    let candidates = || {
        hosts
            .iter()
            .filter(move |h| protocol.is_none_or(|p| h.protocol == p))
            .filter(move |h| {
                group.is_none_or(|g| {
                    h.group
                        .as_deref()
                        .unwrap_or("")
                        .eq_ignore_ascii_case(g.trim())
                })
            })
    };
    // a saved name wins over an address that happens to read the same
    let mut matches: Vec<&SavedHost> = candidates()
        .filter(|h| h.name.trim().eq_ignore_ascii_case(name))
        .collect();
    if matches.is_empty() {
        matches = candidates()
            .filter(|h| {
                h.host.eq_ignore_ascii_case(name)
                    || format!("{}:{}", h.host, h.port).eq_ignore_ascii_case(name)
            })
            .collect();
    }
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(format!(
            "no saved host matches `{name}`; see list_saved_hosts"
        )),
        many => Err(format!(
            "{} saved hosts match `{name}`; pass `group` or `protocol` to pick one",
            many.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: u32, host: &str, port: u16, active: bool, shared: bool) -> TabInfo {
        TabInfo {
            id,
            host: host.into(),
            port,
            protocol: Protocol::Vnc,
            active,
            shared,
        }
    }

    fn rdp_tab(id: u32, host: &str, active: bool, shared: bool) -> TabInfo {
        TabInfo {
            protocol: Protocol::Rdp,
            ..tab(id, host, 3389, active, shared)
        }
    }

    fn saved(name: &str, host: &str, port: u16) -> SavedHost {
        SavedHost {
            protocol: Protocol::Vnc,
            rdp_auth: Default::default(),
            width: None,
            height: None,
            name: name.into(),
            host: host.into(),
            port,
            username: None,
            has_password: false,
            group: None,
        }
    }

    fn saved_rdp(name: &str, host: &str) -> SavedHost {
        SavedHost {
            protocol: Protocol::Rdp,
            ..saved(name, host, 3389)
        }
    }

    fn lab() -> Vec<SavedHost> {
        vec![
            saved("AGENT01", "192.0.2.10", 5900),
            saved("AGENT02", "192.0.2.11", 5900),
        ]
    }

    #[test]
    fn nothing_shared_follows_the_active_tab_only() {
        let tabs = [
            tab(1, "192.0.2.10", 5900, true, false),
            tab(2, "192.0.2.11", 5900, false, false),
        ];
        assert_eq!(resolve(&tabs, &lab(), None), Ok(1));
        assert_eq!(resolve(&tabs, &lab(), Some("agent01")), Ok(1));
        assert!(resolve(&tabs, &lab(), Some("AGENT02")).is_err());
        assert!(resolve(&tabs, &lab(), Some("2")).is_err());
    }

    #[test]
    fn one_shared_tab_is_the_default_target() {
        let tabs = [
            tab(1, "192.0.2.10", 5900, true, false),
            tab(2, "192.0.2.11", 5900, false, true),
        ];
        assert_eq!(resolve(&tabs, &lab(), None), Ok(2));
        // the viewed tab is not addressable once something is shared
        assert!(resolve(&tabs, &lab(), Some("AGENT01")).is_err());
    }

    #[test]
    fn several_shared_tabs_need_an_explicit_target() {
        let tabs = [
            tab(1, "192.0.2.10", 5900, true, true),
            tab(2, "192.0.2.11", 5900, false, true),
        ];
        let err = resolve(&tabs, &lab(), None).unwrap_err();
        assert!(err.contains("pass `target`"));
        assert_eq!(resolve(&tabs, &lab(), Some("agent02")), Ok(2));
        assert_eq!(resolve(&tabs, &lab(), Some("192.0.2.11:5900")), Ok(2));
        assert_eq!(resolve(&tabs, &lab(), Some("192.0.2.10")), Ok(1));
        assert_eq!(resolve(&tabs, &lab(), Some(" 2 ")), Ok(2));
    }

    #[test]
    fn the_same_host_twice_is_ambiguous_until_a_tab_id_is_given() {
        let tabs = [
            tab(1, "192.0.2.10", 5900, true, true),
            tab(2, "192.0.2.10", 5900, false, true),
        ];
        let err = resolve(&tabs, &lab(), Some("AGENT01")).unwrap_err();
        assert!(err.contains("matches 2"));
        assert_eq!(resolve(&tabs, &lab(), Some("2")), Ok(2));
    }

    #[test]
    fn saved_name_wins_over_a_host_with_the_same_text() {
        let tabs = [
            tab(1, "dc02", 5900, false, true),
            tab(2, "192.0.2.12", 5900, true, true),
        ];
        let saved = [saved("dc02", "192.0.2.12", 5900)];
        assert_eq!(resolve(&tabs, &saved, Some("DC02")), Ok(2));
    }

    #[test]
    fn saved_names_only_match_their_own_protocol() {
        // one machine saved twice: VNC as "LAB-VNC", RDP as "LAB-RDP"
        let saved = [
            saved("LAB-VNC", "192.0.2.20", 5900),
            saved_rdp("LAB-RDP", "192.0.2.20"),
        ];
        let tabs = [
            tab(1, "192.0.2.20", 5900, true, true),
            rdp_tab(2, "192.0.2.20", false, true),
        ];
        assert_eq!(resolve(&tabs, &saved, Some("lab-rdp")), Ok(2));
        assert_eq!(resolve(&tabs, &saved, Some("lab-vnc")), Ok(1));
        // a bare host is ambiguous across both protocols
        assert!(resolve(&tabs, &saved, Some("192.0.2.20")).is_err());
        assert_eq!(resolve(&tabs, &saved, Some("192.0.2.20:3389")), Ok(2));
        assert_eq!(label("192.0.2.20", 3389, Protocol::Rdp, &saved), "LAB-RDP");
        assert_eq!(
            label("192.0.2.20", 3389, Protocol::Vnc, &saved),
            "192.0.2.20:3389"
        );
    }

    #[test]
    fn unknown_and_oversized_targets_are_refused_without_listing_tabs() {
        let tabs = [tab(1, "192.0.2.10", 5900, true, true)];
        let err = resolve(&tabs, &lab(), Some("nope")).unwrap_err();
        assert!(!err.contains("192.0.2.10") && !err.contains("AGENT01"));
        assert!(resolve(&tabs, &lab(), Some(&"x".repeat(MAX_TARGET_LEN + 1))).is_err());
    }

    #[test]
    fn nothing_open_is_an_error() {
        assert!(resolve(&[], &lab(), None).is_err());
    }

    #[test]
    fn label_prefers_the_saved_name() {
        assert_eq!(label("192.0.2.10", 5900, Protocol::Vnc, &lab()), "AGENT01");
        assert_eq!(
            label("192.0.2.13", 5900, Protocol::Vnc, &lab()),
            "192.0.2.13:5900"
        );
    }

    #[test]
    fn find_saved_matches_name_then_address_and_refuses_ambiguity() {
        let mut hosts = lab();
        hosts.push(SavedHost {
            group: Some("A".into()),
            ..saved("dup", "192.0.2.30", 5900)
        });
        hosts.push(SavedHost {
            group: Some("B".into()),
            ..saved("dup", "192.0.2.31", 5900)
        });
        hosts.push(saved_rdp("AGENT01", "192.0.2.10"));

        assert_eq!(
            find_saved(&hosts, "192.0.2.11", None, None).unwrap().name,
            "AGENT02"
        );
        assert_eq!(
            find_saved(&hosts, "192.0.2.11:5900", None, None)
                .unwrap()
                .name,
            "AGENT02"
        );
        assert!(find_saved(&hosts, "dup", None, None).is_err());
        assert_eq!(
            find_saved(&hosts, "dup", Some("b"), None).unwrap().host,
            "192.0.2.31"
        );
        // AGENT01 exists for both protocols
        assert!(find_saved(&hosts, "agent01", None, None).is_err());
        assert_eq!(
            find_saved(&hosts, "agent01", None, Some(Protocol::Rdp))
                .unwrap()
                .port,
            3389
        );
        assert!(find_saved(&hosts, "nope", None, None).is_err());
        assert!(find_saved(&hosts, "  ", None, None).is_err());
    }
}
