//! `RemoteHost` ported from `SupacodeSettingsShared/Models/RemoteHost.swift`.
//!
//! Describes an SSH destination a worktree can live on. A `None` `RemoteHost`
//! everywhere means "local": the plain process-on-this-machine path.

use serde::{Deserialize, Serialize};

/// An SSH destination. `alias` is whatever `ssh` accepts as a host (a
/// `~/.ssh/config` alias or a bare hostname). `username`/`port` are optional
/// overrides.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteHost {
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl RemoteHost {
    pub fn new(alias: impl Into<String>, username: Option<String>, port: Option<u16>) -> Self {
        Self {
            alias: alias.into(),
            username,
            port,
        }
    }

    /// Inverse of [`RemoteHost::authority`]: parse `[user@]host[:port]` back into
    /// a host. A bracketed IPv6 host keeps its colons inside the brackets.
    /// Returns `None` if the host is empty.
    pub fn from_authority(authority: &str) -> Option<Self> {
        let trimmed = authority.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (user, host_port) = match trimmed.rfind('@') {
            Some(at) => (Some(&trimmed[..at]), &trimmed[at + 1..]),
            None => (None, trimmed),
        };
        if host_port.is_empty() {
            return None;
        }

        let (host, port): (String, Option<u16>) = if let Some(rest) = host_port.strip_prefix('[') {
            // Bracketed IPv6 literal.
            let close = rest.find(']')?;
            let host = rest[..close].to_string();
            let after = &rest[close + 1..];
            let port = after
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok());
            (host, port)
        } else if let Some(colon) = host_port.rfind(':') {
            match host_port[colon + 1..].parse::<u16>() {
                Ok(port) => (host_port[..colon].to_string(), Some(port)),
                Err(_) => (host_port.to_string(), None),
            }
        } else {
            (host_port.to_string(), None)
        };

        if host.is_empty() {
            return None;
        }
        let username = match user {
            Some(u) if !u.is_empty() => Some(u.to_string()),
            _ => None,
        };
        Some(Self {
            alias: host,
            username,
            port,
        })
    }

    /// The `user@host` (or bare `host`) token passed to `ssh`. The host is left
    /// bare even for an IPv6 literal, since the ssh CLI wants `user@::1`.
    pub fn ssh_destination(&self) -> String {
        match &self.username {
            Some(u) if !u.is_empty() => format!("{u}@{}", self.alias),
            _ => self.alias.clone(),
        }
    }

    /// `[user@]host` with an IPv6 literal host bracketed.
    fn bracketed_destination(&self) -> String {
        let host = if self.alias.contains(':') {
            format!("[{}]", self.alias)
        } else {
            self.alias.clone()
        };
        match &self.username {
            Some(u) if !u.is_empty() => format!("{u}@{host}"),
            _ => host,
        }
    }

    /// Friendly `[user@]host[:port]` for display: port only when non-default (22).
    pub fn display_authority(&self) -> String {
        match self.port {
            Some(p) if p != 22 => format!("{}:{}", self.bracketed_destination(), p),
            _ => self.bracketed_destination(),
        }
    }

    /// `[user@]host[:port]` used to brand remote ids and settings keys. Always
    /// folds in the port (unlike [`display_authority`](Self::display_authority)).
    pub fn authority(&self) -> String {
        match self.port {
            Some(p) => format!("{}:{}", self.bracketed_destination(), p),
            None => self.bracketed_destination(),
        }
    }

    /// Extra `ssh` option arguments derived from the host (currently just the port).
    pub fn ssh_option_arguments(&self) -> Vec<String> {
        match self.port {
            Some(p) => vec!["-p".to_string(), p.to_string()],
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authority_round_trips() {
        let host = RemoteHost::new("example.com", Some("alice".into()), Some(2222));
        assert_eq!(host.authority(), "alice@example.com:2222");
        assert_eq!(RemoteHost::from_authority(&host.authority()), Some(host));
    }

    #[test]
    fn ipv6_bracketed() {
        let host = RemoteHost::from_authority("user@[::1]:22").unwrap();
        assert_eq!(host.alias, "::1");
        assert_eq!(host.port, Some(22));
        assert_eq!(host.ssh_destination(), "user@::1");
    }

    #[test]
    fn display_omits_default_port() {
        let host = RemoteHost::new("h", None, Some(22));
        assert_eq!(host.display_authority(), "h");
        assert_eq!(host.authority(), "h:22");
    }
}
