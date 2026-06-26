//! `DeeplinkURLBuilder`: the inverse of [`supacode_core::parse_deeplink`].
//!
//! Ported from the Swift `DeeplinkURLBuilder` used by the CLI. The builder is the
//! single source of truth that produces the `supacode://` URL strings that the
//! parser in `supacode-core` consumes, so the two always stay in sync. The hard
//! invariant tested here is the round-trip:
//!
//! ```text
//! parse_deeplink(build_deeplink(&d)) == Some(d)
//! ```
//!
//! ## Percent-encoding (see spec §4.1)
//!
//! Swift uses two `CharacterSet`s — `urlQueryAllowed \ {& =}` for query values
//! and `urlPathAllowed \ {/}` for path ids. Byte-for-byte parity only matters for
//! *which* characters get `%`-escaped, and the receiver always percent-decodes,
//! so **over-encoding is safe** (the spec explicitly says "when in doubt, encode
//! more"). We therefore use one conservative set for both: encode everything that
//! is not an RFC 3986 *unreserved* character (`A–Z a–z 0–9 - . _ ~`). That
//! guarantees `/`, `&`, `=`, ` `, `+`, `#`, `%` all become `%XX` and never break
//! either the path-segment grammar or the `?a=b&c=d` query grammar (and `+` is
//! escaped so the form-urlencoded query decoder can't turn it into a space).

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use supacode_core::{Deeplink, DeeplinkSettingsSection, WorktreeAction, WorktreeId};

/// Encode everything except the RFC 3986 unreserved set `A–Z a–z 0–9 - . _ ~`.
/// Used for percent-encoding filesystem-path ids in URL path segments (so the
/// `/`s become `%2F` and do not split into extra segments).
pub const PATH_ID_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Encode everything except the unreserved set. Used for `?key=<value>` query
/// values (`input`, `path`, `branch`, `base`, `name`, `location`). Conservative
/// superset of Swift's `urlQueryAllowed \ {& =}`; safe because the receiver
/// always decodes.
pub const QUERY_VALUE_SET: &AsciiSet = PATH_ID_SET;

/// Percent-encode a filesystem-path id for use as a single URL path segment.
pub fn encode_path_id(raw: &str) -> String {
    utf8_percent_encode(raw, PATH_ID_SET).to_string()
}

/// Percent-encode a query-string value.
pub fn encode_query_value(raw: &str) -> String {
    utf8_percent_encode(raw, QUERY_VALUE_SET).to_string()
}

/// Build the `supacode://` URL string for a [`Deeplink`].
///
/// This is the inverse of [`supacode_core::parse_deeplink`] for every
/// representative variant. Note: the parser strips a single trailing `/` from a
/// worktree id, so a `WorktreeId` carrying a trailing slash will not survive the
/// round-trip unchanged (it is normalised away) — that mirrors the Swift app.
pub fn build_deeplink(deeplink: &Deeplink) -> String {
    match deeplink {
        Deeplink::Open => "supacode://".to_string(),
        Deeplink::Help => "supacode://help".to_string(),
        Deeplink::Worktree { id, action } => build_worktree(id, action),
        Deeplink::RepoOpen { path } => {
            format!("supacode://repo/open?path={}", encode_query_value(path))
        }
        Deeplink::RepoWorktreeNew {
            repository_id,
            branch,
            base_ref,
            fetch_origin,
            worktree_name,
            worktree_path,
        } => {
            let mut q = QueryBuilder::new();
            if let Some(b) = branch {
                q.push("branch", &encode_query_value(b));
            }
            if let Some(b) = base_ref {
                q.push("base", &encode_query_value(b));
            }
            if *fetch_origin {
                q.push("fetch", "true");
            }
            if let Some(n) = worktree_name {
                q.push("name", &encode_query_value(n));
            }
            if let Some(l) = worktree_path {
                q.push("location", &encode_query_value(l));
            }
            format!(
                "supacode://repo/{}/worktree/new{}",
                encode_path_id(repository_id.raw_value()),
                q.finish()
            )
        }
        Deeplink::Settings { section } => match section {
            None => "supacode://settings".to_string(),
            Some(s) => format!("supacode://settings/{}", settings_section_raw(*s)),
        },
        Deeplink::SettingsRepo { repository_id } => format!(
            "supacode://settings/repo/{}",
            encode_path_id(repository_id.raw_value())
        ),
        Deeplink::SettingsRepoScripts { repository_id } => format!(
            "supacode://settings/repo/{}/scripts",
            encode_path_id(repository_id.raw_value())
        ),
    }
}

fn build_worktree(id: &WorktreeId, action: &WorktreeAction) -> String {
    let base = format!("supacode://worktree/{}", encode_path_id(id.raw_value()));
    match action {
        WorktreeAction::Select => base,
        WorktreeAction::Run => format!("{base}/run"),
        WorktreeAction::Stop => format!("{base}/stop"),
        WorktreeAction::RunScript { script_id } => format!("{base}/script/{script_id}/run"),
        WorktreeAction::StopScript { script_id } => format!("{base}/script/{script_id}/stop"),
        WorktreeAction::Archive => format!("{base}/archive"),
        WorktreeAction::Unarchive => format!("{base}/unarchive"),
        WorktreeAction::Delete => format!("{base}/delete"),
        WorktreeAction::Pin => format!("{base}/pin"),
        WorktreeAction::Unpin => format!("{base}/unpin"),
        WorktreeAction::Tab { tab_id } => format!("{base}/tab/{tab_id}"),
        WorktreeAction::TabNew { input, id } => {
            let mut q = QueryBuilder::new();
            if let Some(i) = input {
                q.push("input", &encode_query_value(i));
            }
            if let Some(u) = id {
                q.push("id", &u.to_string());
            }
            format!("{base}/tab/new{}", q.finish())
        }
        WorktreeAction::TabDestroy { tab_id } => format!("{base}/tab/{tab_id}/destroy"),
        WorktreeAction::Surface {
            tab_id,
            surface_id,
            input,
        } => {
            let mut q = QueryBuilder::new();
            if let Some(i) = input {
                q.push("input", &encode_query_value(i));
            }
            format!("{base}/tab/{tab_id}/surface/{surface_id}{}", q.finish())
        }
        WorktreeAction::SurfaceSplit {
            tab_id,
            surface_id,
            direction,
            input,
            id,
        } => {
            let mut q = QueryBuilder::new();
            // Always emit direction; the parser defaults to horizontal when absent
            // but emitting it keeps the URL self-describing and unambiguous.
            q.push("direction", direction.as_raw());
            if let Some(i) = input {
                q.push("input", &encode_query_value(i));
            }
            if let Some(u) = id {
                q.push("id", &u.to_string());
            }
            format!(
                "{base}/tab/{tab_id}/surface/{surface_id}/split{}",
                q.finish()
            )
        }
        WorktreeAction::SurfaceDestroy { tab_id, surface_id } => {
            format!("{base}/tab/{tab_id}/surface/{surface_id}/destroy")
        }
    }
}

/// Raw string value for a settings section, matching the lowercase identifiers
/// the parser (`DeeplinkSettingsSection::from_raw`) accepts.
fn settings_section_raw(s: DeeplinkSettingsSection) -> &'static str {
    use DeeplinkSettingsSection::*;
    match s {
        General => "general",
        Notifications => "notifications",
        Worktrees => "worktrees",
        Developer => "developer",
        Shortcuts => "shortcuts",
        Scripts => "scripts",
        Updates => "updates",
        Github => "github",
    }
}

/// Accumulates `key=value` pairs and renders the `?a=b&c=d` suffix (empty when
/// there are no pairs). Values must already be percent-encoded.
struct QueryBuilder {
    parts: Vec<String>,
}

impl QueryBuilder {
    fn new() -> Self {
        Self { parts: Vec::new() }
    }

    fn push(&mut self, key: &str, encoded_value: &str) {
        self.parts.push(format!("{key}={encoded_value}"));
    }

    fn finish(self) -> String {
        if self.parts.is_empty() {
            String::new()
        } else {
            format!("?{}", self.parts.join("&"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use supacode_core::{parse_deeplink, RepositoryId, SplitDirection};
    use uuid::Uuid;

    fn round_trip(d: &Deeplink) {
        let url = build_deeplink(d);
        let parsed = parse_deeplink(&url)
            .unwrap_or_else(|| panic!("failed to parse built url {url:?} for {d:?}"));
        assert_eq!(&parsed, d, "round-trip mismatch via url {url:?}");
    }

    #[test]
    fn open_and_help() {
        assert_eq!(build_deeplink(&Deeplink::Open), "supacode://");
        assert_eq!(build_deeplink(&Deeplink::Help), "supacode://help");
        round_trip(&Deeplink::Open);
        round_trip(&Deeplink::Help);
    }

    #[test]
    fn worktree_select_with_path_id() {
        let d = Deeplink::Worktree {
            id: WorktreeId::new("/home/me/proj"),
            action: WorktreeAction::Select,
        };
        let url = build_deeplink(&d);
        assert_eq!(url, "supacode://worktree/%2Fhome%2Fme%2Fproj");
        round_trip(&d);
    }

    #[test]
    fn worktree_path_id_with_space_and_amp() {
        let d = Deeplink::Worktree {
            id: WorktreeId::new("/home/a b&c/proj"),
            action: WorktreeAction::Run,
        };
        round_trip(&d);
    }

    #[test]
    fn worktree_simple_actions() {
        for action in [
            WorktreeAction::Run,
            WorktreeAction::Stop,
            WorktreeAction::Archive,
            WorktreeAction::Unarchive,
            WorktreeAction::Delete,
            WorktreeAction::Pin,
            WorktreeAction::Unpin,
        ] {
            round_trip(&Deeplink::Worktree {
                id: WorktreeId::new("abc"),
                action,
            });
        }
    }

    #[test]
    fn worktree_scripts() {
        let id = Uuid::new_v4();
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::RunScript { script_id: id },
        });
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::StopScript { script_id: id },
        });
    }

    #[test]
    fn tab_new_and_focus_and_destroy() {
        let tab = Uuid::new_v4();
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::Tab { tab_id: tab },
        });
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::TabDestroy { tab_id: tab },
        });
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::TabNew {
                input: Some("echo hi & bye".to_string()),
                id: Some(Uuid::new_v4()),
            },
        });
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::TabNew {
                input: None,
                id: None,
            },
        });
    }

    #[test]
    fn surface_focus_split_destroy() {
        let tab = Uuid::new_v4();
        let surface = Uuid::new_v4();
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::Surface {
                tab_id: tab,
                surface_id: surface,
                input: Some("ls -la".to_string()),
            },
        });
        round_trip(&Deeplink::Worktree {
            id: WorktreeId::new("abc"),
            action: WorktreeAction::SurfaceDestroy {
                tab_id: tab,
                surface_id: surface,
            },
        });
        for direction in [SplitDirection::Horizontal, SplitDirection::Vertical] {
            round_trip(&Deeplink::Worktree {
                id: WorktreeId::new("abc"),
                action: WorktreeAction::SurfaceSplit {
                    tab_id: tab,
                    surface_id: surface,
                    direction,
                    input: Some("vim".to_string()),
                    id: Some(Uuid::new_v4()),
                },
            });
        }
    }

    #[test]
    fn repo_open_and_worktree_new() {
        round_trip(&Deeplink::RepoOpen {
            path: "/home/me/my project".to_string(),
        });
        round_trip(&Deeplink::RepoWorktreeNew {
            repository_id: RepositoryId::new("/home/me/proj"),
            branch: Some("feature/x".to_string()),
            base_ref: Some("main".to_string()),
            fetch_origin: true,
            worktree_name: Some("cool name".to_string()),
            worktree_path: Some("/tmp/wt".to_string()),
        });
        // minimal: no optional params, fetch false
        round_trip(&Deeplink::RepoWorktreeNew {
            repository_id: RepositoryId::new("/home/me/proj"),
            branch: None,
            base_ref: None,
            fetch_origin: false,
            worktree_name: None,
            worktree_path: None,
        });
    }

    #[test]
    fn settings_variants() {
        round_trip(&Deeplink::Settings { section: None });
        for s in [
            DeeplinkSettingsSection::General,
            DeeplinkSettingsSection::Notifications,
            DeeplinkSettingsSection::Worktrees,
            DeeplinkSettingsSection::Developer,
            DeeplinkSettingsSection::Shortcuts,
            DeeplinkSettingsSection::Scripts,
            DeeplinkSettingsSection::Updates,
            DeeplinkSettingsSection::Github,
        ] {
            round_trip(&Deeplink::Settings { section: Some(s) });
        }
        round_trip(&Deeplink::SettingsRepo {
            repository_id: RepositoryId::new("/home/me/proj"),
        });
        round_trip(&Deeplink::SettingsRepoScripts {
            repository_id: RepositoryId::new("/home/me/proj"),
        });
    }
}
