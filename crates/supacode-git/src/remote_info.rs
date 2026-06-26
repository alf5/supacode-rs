//! GitHub remote discovery (§2.9, §3.29). Pure URL parsing — no shell.

use serde::{Deserialize, Serialize};

/// A GitHub remote resolved from an `origin`/remote URL. `host` keeps its
/// original case; `owner`/`repo` come from the first two path components with a
/// trailing `.git` stripped from `repo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRemoteInfo {
    pub host: String,
    pub owner: String,
    pub repo: String,
}

/// Parse a remote URL into [`GithubRemoteInfo`], accepting both `scp`-style
/// (`git@github.com:owner/repo.git`) and URL (`https://…`, `ssh://…`) forms.
/// Returns `None` unless the host contains `"github"` and at least two path
/// components are present (§3.29).
pub fn parse_github_remote_info(remote_url: &str) -> Option<GithubRemoteInfo> {
    let trimmed = remote_url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (host, path) = if trimmed.starts_with("git@") {
        // scp-like: `git@host:owner/repo.git`.
        let host_and_path = trimmed.split_once('@')?.1;
        let (host, path) = host_and_path.split_once(':')?;
        (host.to_string(), path.to_string())
    } else {
        parse_url_host_path(trimmed)?
    };

    build(&host, &path)
}

/// Minimal `scheme://[user@]host[:port]/path` splitter — avoids pulling in a
/// full URL crate. Returns `(host, path)` with the path trimmed of surrounding
/// slashes.
fn parse_url_host_path(url: &str) -> Option<(String, String)> {
    let after_scheme = url.split_once("://")?.1;
    let (authority, path) = match after_scheme.split_once('/') {
        Some((a, p)) => (a, p),
        None => (after_scheme, ""),
    };
    // Strip any `user@` userinfo prefix.
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    // Strip a `:port` suffix (GitHub remotes are never IPv6 literals).
    let host = host_port.split(':').next().unwrap_or(host_port);
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), path.trim_matches('/').to_string()))
}

fn build(host: &str, path: &str) -> Option<GithubRemoteInfo> {
    if !host.to_lowercase().contains("github") {
        return None;
    }
    let comps: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
    if comps.len() < 2 {
        return None;
    }
    let owner = comps[0].to_string();
    let repo = comps[1].strip_suffix(".git").unwrap_or(comps[1]).to_string();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(GithubRemoteInfo {
        host: host.to_string(),
        owner,
        repo,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_form() {
        let info = parse_github_remote_info("https://github.com/khoi/git-wt.git").unwrap();
        assert_eq!(info.host, "github.com");
        assert_eq!(info.owner, "khoi");
        assert_eq!(info.repo, "git-wt");
    }

    #[test]
    fn parses_https_without_dot_git() {
        let info = parse_github_remote_info("https://github.com/octocat/Hello-World").unwrap();
        assert_eq!(info.owner, "octocat");
        assert_eq!(info.repo, "Hello-World");
    }

    #[test]
    fn parses_scp_ssh_form() {
        let info = parse_github_remote_info("git@github.com:khoi/git-wt.git").unwrap();
        assert_eq!(info.host, "github.com");
        assert_eq!(info.owner, "khoi");
        assert_eq!(info.repo, "git-wt");
    }

    #[test]
    fn parses_ssh_url_form_with_userinfo() {
        let info =
            parse_github_remote_info("ssh://git@github.com/supacode/supacode-rs.git").unwrap();
        assert_eq!(info.host, "github.com");
        assert_eq!(info.owner, "supacode");
        assert_eq!(info.repo, "supacode-rs");
    }

    #[test]
    fn keeps_enterprise_host_case() {
        let info = parse_github_remote_info("git@github.Example.COM:org/proj.git").unwrap();
        assert_eq!(info.host, "github.Example.COM");
        assert_eq!(info.owner, "org");
        assert_eq!(info.repo, "proj");
    }

    #[test]
    fn rejects_non_github_and_malformed() {
        assert!(parse_github_remote_info("git@gitlab.com:owner/repo.git").is_none());
        assert!(parse_github_remote_info("https://github.com/onlyowner").is_none());
        assert!(parse_github_remote_info("").is_none());
        assert!(parse_github_remote_info("not a url").is_none());
    }
}
