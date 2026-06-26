//! `supacode://` deeplink grammar, ported from `Domain/Deeplink.swift` and
//! `Clients/Deeplink/DeeplinkClient.swift`.
//!
//! The grammar is an external compatibility contract: the CLI builds these URLs
//! and users bookmark them. Parsing uses the percent-encoded path (so a `%2F`
//! inside a worktree id is not mis-split) and decodes each segment individually.

use crate::ids::{RepositoryId, WorktreeId};
use crate::split::SplitDirection;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Deeplink {
    Open,
    Help,
    Worktree {
        id: WorktreeId,
        action: WorktreeAction,
    },
    RepoOpen {
        path: String,
    },
    RepoWorktreeNew {
        repository_id: RepositoryId,
        branch: Option<String>,
        base_ref: Option<String>,
        fetch_origin: bool,
        worktree_name: Option<String>,
        worktree_path: Option<String>,
    },
    Settings {
        section: Option<DeeplinkSettingsSection>,
    },
    SettingsRepo {
        repository_id: RepositoryId,
    },
    SettingsRepoScripts {
        repository_id: RepositoryId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WorktreeAction {
    Select,
    Run,
    Stop,
    RunScript { script_id: Uuid },
    StopScript { script_id: Uuid },
    Archive,
    Unarchive,
    Delete,
    Pin,
    Unpin,
    Tab { tab_id: Uuid },
    TabNew { input: Option<String>, id: Option<Uuid> },
    TabDestroy { tab_id: Uuid },
    Surface { tab_id: Uuid, surface_id: Uuid, input: Option<String> },
    SurfaceSplit {
        tab_id: Uuid,
        surface_id: Uuid,
        direction: SplitDirection,
        input: Option<String>,
        id: Option<Uuid>,
    },
    SurfaceDestroy { tab_id: Uuid, surface_id: Uuid },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeeplinkSettingsSection {
    General,
    Notifications,
    Worktrees,
    Developer,
    Shortcuts,
    Scripts,
    Updates,
    Github,
}

impl DeeplinkSettingsSection {
    pub fn from_raw(raw: &str) -> Option<DeeplinkSettingsSection> {
        use DeeplinkSettingsSection::*;
        match raw {
            "general" => Some(General),
            "notifications" => Some(Notifications),
            "worktrees" => Some(Worktrees),
            "developer" => Some(Developer),
            "shortcuts" => Some(Shortcuts),
            "scripts" => Some(Scripts),
            "updates" => Some(Updates),
            "github" => Some(Github),
            _ => None,
        }
    }
}

/// Parse a `supacode://` URL. Returns `None` for a non-`supacode` scheme or a
/// malformed route. Lenient only on unknown settings sections (falls back to
/// `Settings { section: None }`).
pub fn parse_deeplink(raw: &str) -> Option<Deeplink> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "supacode" {
        return None;
    }
    let host = url.host_str().unwrap_or("");
    let segments = decoded_segments(&url);

    match host {
        "" => Some(Deeplink::Open),
        "help" => Some(Deeplink::Help),
        "worktree" => parse_worktree(&url, &segments),
        "repo" => parse_repo(&url, &segments),
        "settings" => Some(parse_settings(&segments)),
        _ => None,
    }
}

fn decoded_segments(url: &Url) -> Vec<String> {
    url.path_segments()
        .map(|segs| {
            segs.filter(|s| !s.is_empty())
                .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn query(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn query_uuid(url: &Url, key: &str) -> Option<Uuid> {
    query(url, key).and_then(|v| Uuid::parse_str(&v).ok())
}

fn parse_worktree(url: &Url, segments: &[String]) -> Option<Deeplink> {
    let raw_id = segments.first()?;
    if raw_id.is_empty() {
        return None;
    }
    // Strip a single trailing slash from the decoded id.
    let id = WorktreeId::new(raw_id.strip_suffix('/').unwrap_or(raw_id).to_string());

    let action = match segments.get(1).map(String::as_str) {
        None => WorktreeAction::Select,
        Some("run") => WorktreeAction::Run,
        Some("stop") => WorktreeAction::Stop,
        Some("archive") => WorktreeAction::Archive,
        Some("unarchive") => WorktreeAction::Unarchive,
        Some("delete") => WorktreeAction::Delete,
        Some("pin") => WorktreeAction::Pin,
        Some("unpin") => WorktreeAction::Unpin,
        Some("tab") => parse_worktree_tab(url, segments)?,
        Some("script") => parse_worktree_script(segments)?,
        Some(_) => return None,
    };
    Some(Deeplink::Worktree { id, action })
}

fn parse_worktree_tab(url: &Url, segments: &[String]) -> Option<WorktreeAction> {
    // segments: [<id>, "tab", ...]
    let third = segments.get(2).map(String::as_str)?;
    if third == "new" {
        return Some(WorktreeAction::TabNew {
            input: query(url, "input"),
            id: query_uuid(url, "id"),
        });
    }
    let tab_id = Uuid::parse_str(third).ok()?;
    match segments.get(3).map(String::as_str) {
        None => Some(WorktreeAction::Tab { tab_id }),
        Some("destroy") => Some(WorktreeAction::TabDestroy { tab_id }),
        Some("surface") => parse_worktree_surface(url, segments, tab_id),
        Some(_) => None,
    }
}

fn parse_worktree_surface(
    url: &Url,
    segments: &[String],
    tab_id: Uuid,
) -> Option<WorktreeAction> {
    // segments: [<id>, "tab", <uuid>, "surface", <uuid>, ...]
    let surface_id = Uuid::parse_str(segments.get(4)?).ok()?;
    match segments.get(5).map(String::as_str) {
        None => Some(WorktreeAction::Surface {
            tab_id,
            surface_id,
            input: query(url, "input"),
        }),
        Some("destroy") => Some(WorktreeAction::SurfaceDestroy { tab_id, surface_id }),
        Some("split") => {
            let direction = SplitDirection::from_raw(
                &query(url, "direction").unwrap_or_else(|| "horizontal".to_string()),
            )?;
            Some(WorktreeAction::SurfaceSplit {
                tab_id,
                surface_id,
                direction,
                input: query(url, "input"),
                id: query_uuid(url, "id"),
            })
        }
        Some(_) => None,
    }
}

fn parse_worktree_script(segments: &[String]) -> Option<WorktreeAction> {
    // segments: [<id>, "script", <uuid>, <verb>]
    let script_id = Uuid::parse_str(segments.get(2)?).ok()?;
    match segments.get(3).map(String::as_str)? {
        "run" => Some(WorktreeAction::RunScript { script_id }),
        "stop" => Some(WorktreeAction::StopScript { script_id }),
        _ => None,
    }
}

fn parse_repo(url: &Url, segments: &[String]) -> Option<Deeplink> {
    let first = segments.first().map(String::as_str)?;
    if first == "open" {
        let path = query(url, "path")?;
        if path.is_empty() || !path.starts_with('/') {
            return None;
        }
        return Some(Deeplink::RepoOpen { path });
    }
    // repo/<encoded-id>/worktree/new?...
    if segments.get(1).map(String::as_str) == Some("worktree")
        && segments.get(2).map(String::as_str) == Some("new")
    {
        let repository_id = RepositoryId::new(first.to_string());
        return Some(Deeplink::RepoWorktreeNew {
            repository_id,
            branch: query(url, "branch"),
            base_ref: query(url, "base"),
            fetch_origin: query(url, "fetch").as_deref() == Some("true"),
            worktree_name: query(url, "name"),
            worktree_path: query(url, "location"),
        });
    }
    None
}

fn parse_settings(segments: &[String]) -> Deeplink {
    if segments.first().map(String::as_str) == Some("repo") {
        if let Some(repo_seg) = segments.get(1) {
            if !repo_seg.is_empty() {
                let repository_id = RepositoryId::new(repo_seg.clone());
                return match segments.get(2).map(String::as_str) {
                    None => Deeplink::SettingsRepo { repository_id },
                    Some("scripts") => Deeplink::SettingsRepoScripts { repository_id },
                    // Any other third segment is malformed; the Swift returns nil
                    // here, but at the settings layer we degrade to plain settings.
                    Some(_) => Deeplink::SettingsRepo { repository_id },
                };
            }
        }
    }
    let section = match segments.first().map(String::as_str) {
        Some("codingAgents") => Some(DeeplinkSettingsSection::Developer), // legacy alias
        Some(raw) => DeeplinkSettingsSection::from_raw(raw),
        None => None,
    };
    Deeplink::Settings { section }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_is_open() {
        assert_eq!(parse_deeplink("supacode://"), Some(Deeplink::Open));
    }

    #[test]
    fn wrong_scheme() {
        assert_eq!(parse_deeplink("https://worktree/x"), None);
    }

    #[test]
    fn worktree_select() {
        let d = parse_deeplink("supacode://worktree/%2Fhome%2Fme%2Fproj").unwrap();
        assert_eq!(
            d,
            Deeplink::Worktree {
                id: WorktreeId::new("/home/me/proj"),
                action: WorktreeAction::Select
            }
        );
    }

    #[test]
    fn worktree_tab_new_with_input() {
        let d = parse_deeplink("supacode://worktree/abc/tab/new?input=hello").unwrap();
        match d {
            Deeplink::Worktree { action: WorktreeAction::TabNew { input, .. }, .. } => {
                assert_eq!(input.as_deref(), Some("hello"));
            }
            _ => panic!("wrong: {d:?}"),
        }
    }

    #[test]
    fn surface_split_direction() {
        let d = parse_deeplink(
            "supacode://worktree/abc/tab/3f8b9c2e-0000-0000-0000-000000000000/surface/3f8b9c2e-1111-1111-1111-111111111111/split?direction=v",
        )
        .unwrap();
        match d {
            Deeplink::Worktree { action: WorktreeAction::SurfaceSplit { direction, .. }, .. } => {
                assert_eq!(direction, SplitDirection::Vertical);
            }
            _ => panic!("wrong: {d:?}"),
        }
    }

    #[test]
    fn repo_open_requires_abs() {
        assert!(parse_deeplink("supacode://repo/open?path=relative").is_none());
        assert_eq!(
            parse_deeplink("supacode://repo/open?path=%2Fhome%2Fme").unwrap(),
            Deeplink::RepoOpen { path: "/home/me".into() }
        );
    }

    #[test]
    fn settings_section_and_legacy() {
        assert_eq!(
            parse_deeplink("supacode://settings/github"),
            Some(Deeplink::Settings { section: Some(DeeplinkSettingsSection::Github) })
        );
        assert_eq!(
            parse_deeplink("supacode://settings/codingAgents"),
            Some(Deeplink::Settings { section: Some(DeeplinkSettingsSection::Developer) })
        );
        assert_eq!(
            parse_deeplink("supacode://settings/bogus"),
            Some(Deeplink::Settings { section: None })
        );
    }
}
