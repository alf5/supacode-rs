//! Persisted layout snapshot, ported from
//! `Features/Terminal/Models/TerminalLayoutSnapshot.swift`.
//!
//! These types are a **file-format contract** with the original Swift app: the
//! on-disk shape of `~/.supacode/layouts.json` must round-trip with a Swift
//! build. The two subtle parts the spec (§6 Risks) warns about are reproduced
//! faithfully here:
//!
//! 1. **`LayoutNode` enum wrapping.** Swift's synthesized enum `Codable` emits
//!    `{"leaf":{"_0":{…}}}` / `{"split":{"_0":{…}}}` — an externally-tagged
//!    object whose value carries a mandatory `_0` key. serde's *tuple* variant
//!    drops the `_0`, so we model each variant as a struct variant with a single
//!    field renamed `_0`, which serializes to exactly the Swift shape.
//! 2. **UUID casing.** Swift `UUID` Codable emits uppercase; we serialize ids
//!    uppercase via [`opt_uuid_upper`].
//!
//! [`SplitDirection`] and [`RepositoryColor`] are reused from `supacode-core`
//! (both already carry the single-value-string wire format the contract needs).

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use supacode_core::{RepositoryColor, SplitDirection, WorktreeId};
use uuid::Uuid;

use crate::error::TerminalError;

/// Top-level persisted layout for one worktree.
///
/// JSON keys: `tabs`, `selectedTabIndex`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerminalLayoutSnapshot {
    pub tabs: Vec<TabSnapshot>,
    /// Restored selection; clamped into range on restore.
    #[serde(rename = "selectedTabIndex")]
    pub selected_tab_index: i64,
}

/// One persisted tab.
///
/// `id`, `customTitle`, `icon`, `tintColor` are optional. `tintColor` is decoded
/// leniently (an unrecognized value drops the field, never the tab) to mirror
/// Swift's `try?`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabSnapshot {
    #[serde(
        default,
        with = "opt_uuid_upper",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<Uuid>,
    pub title: String,
    #[serde(rename = "customTitle", default, skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(
        rename = "tintColor",
        default,
        deserialize_with = "lenient_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub tint_color: Option<RepositoryColor>,
    pub layout: LayoutNode,
    #[serde(rename = "focusedLeafIndex")]
    pub focused_leaf_index: i64,
}

/// The split tree as persisted. Encodes to the Swift `indirect enum` shape:
/// `{"leaf":{"_0":SurfaceSnapshot}}` / `{"split":{"_0":SplitSnapshot}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutNode {
    Leaf {
        #[serde(rename = "_0")]
        surface: SurfaceSnapshot,
    },
    Split {
        #[serde(rename = "_0")]
        split: Box<SplitSnapshot>,
    },
}

impl LayoutNode {
    pub fn leaf(surface: SurfaceSnapshot) -> Self {
        LayoutNode::Leaf { surface }
    }

    pub fn split(split: SplitSnapshot) -> Self {
        LayoutNode::Split {
            split: Box::new(split),
        }
    }
}

/// A persisted binary split.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SplitSnapshot {
    pub direction: SplitDirection,
    pub ratio: f64,
    pub left: LayoutNode,
    pub right: LayoutNode,
}

/// A persisted leaf surface.
///
/// All fields optional: `id`, `workingDirectory`, and `agents` (decoded
/// leniently, matching Swift's `try?`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SurfaceSnapshot {
    #[serde(
        default,
        with = "opt_uuid_upper",
        skip_serializing_if = "Option::is_none"
    )]
    pub id: Option<Uuid>,
    #[serde(
        rename = "workingDirectory",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub working_directory: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub agents: Option<Vec<SurfaceAgentRecord>>,
}

/// Agent presence captured at quit, used by a launch-time liveness check.
/// `agent`/`activity` are stored as raw strings so an enum rename can't break
/// decode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceAgentRecord {
    pub agent: String,
    pub pids: Vec<i32>,
    pub activity: String,
}

/// Serde adapter for `Option<Uuid>` that serializes the **uppercase** UUID
/// string (matching Swift's `UUID` Codable) and parses case-insensitively.
mod opt_uuid_upper {
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};
    use uuid::Uuid;

    pub fn serialize<S: Serializer>(value: &Option<Uuid>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(u) => s.serialize_str(&u.as_hyphenated().to_string().to_uppercase()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Uuid>, D::Error> {
        match Option::<String>::deserialize(d)? {
            Some(raw) => Uuid::parse_str(&raw).map(Some).map_err(D::Error::custom),
            None => Ok(None),
        }
    }
}

/// Decode an optional value, mapping any decode failure to `None` (mirrors
/// Swift's `try?`). The field is consumed, so an unrecognized value drops the
/// field rather than failing the whole snapshot.
fn lenient_opt<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: for<'a> Deserialize<'a>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<T>(value).ok())
}

// ---------------------------------------------------------------------------
// Persistence: `~/.supacode/layouts.json`
// ---------------------------------------------------------------------------

/// The whole `layouts.json` document: a map keyed by the worktree-id string.
/// `BTreeMap` keeps keys sorted, matching the Swift encoder's `.sortedKeys`.
pub type LayoutsFile = BTreeMap<WorktreeId, TerminalLayoutSnapshot>;

/// `$HOME/.supacode` (the Swift `SupacodePaths.baseDirectory`).
pub fn base_directory() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".supacode")
}

/// `$HOME/.supacode/layouts.json` (`SupacodePaths.layoutsURL`).
pub fn layouts_path() -> PathBuf {
    base_directory().join("layouts.json")
}

/// Load the layouts document from the default path. An absent file is a fresh
/// start (empty map).
pub fn load_layouts() -> Result<LayoutsFile, TerminalError> {
    load_layouts_from(&layouts_path())
}

/// Load the layouts document from an explicit path.
pub fn load_layouts_from(path: &Path) -> Result<LayoutsFile, TerminalError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

/// Persist the layouts document to the default path.
pub fn save_layouts(file: &LayoutsFile) -> Result<(), TerminalError> {
    save_layouts_to(&layouts_path(), file)
}

/// Persist to an explicit path with an atomic temp-file + rename (mirrors
/// Swift's `Data.write(.atomic)`), creating the parent directory if needed.
pub fn save_layouts_to(path: &Path, file: &LayoutsFile) -> Result<(), TerminalError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(file)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_split_tab() -> TabSnapshot {
        let left = LayoutNode::leaf(SurfaceSnapshot {
            id: Some(Uuid::new_v4()),
            working_directory: Some("/a".to_string()),
            agents: Some(vec![SurfaceAgentRecord {
                agent: "claude".to_string(),
                pids: vec![42, 43],
                activity: "working".to_string(),
            }]),
        });
        let right = LayoutNode::leaf(SurfaceSnapshot {
            id: Some(Uuid::new_v4()),
            working_directory: None,
            agents: None,
        });
        TabSnapshot {
            id: Some(Uuid::new_v4()),
            title: "main 1".to_string(),
            custom_title: Some("Build".to_string()),
            icon: Some("hammer".to_string()),
            tint_color: Some(RepositoryColor::Custom("#AABBCC".to_string())),
            layout: LayoutNode::split(SplitSnapshot {
                direction: SplitDirection::Vertical,
                ratio: 0.5,
                left,
                right,
            }),
            focused_leaf_index: 1,
        }
    }

    #[test]
    fn snapshot_round_trip() {
        let snapshot = TerminalLayoutSnapshot {
            tabs: vec![
                sample_split_tab(),
                TabSnapshot {
                    id: None,
                    title: "legacy".to_string(),
                    custom_title: None,
                    icon: None,
                    tint_color: None,
                    layout: LayoutNode::leaf(SurfaceSnapshot::default()),
                    focused_leaf_index: 0,
                },
            ],
            selected_tab_index: 0,
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        let back: TerminalLayoutSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snapshot, back);
    }

    #[test]
    fn layout_node_uses_underscore_zero_wrapping() {
        let node = LayoutNode::split(SplitSnapshot {
            direction: SplitDirection::Horizontal,
            ratio: 0.25,
            left: LayoutNode::leaf(SurfaceSnapshot::default()),
            right: LayoutNode::leaf(SurfaceSnapshot::default()),
        });
        let value: serde_json::Value = serde_json::to_value(&node).unwrap();
        // {"split":{"_0":{...}}}
        let split = value.get("split").expect("split key");
        let inner = split.get("_0").expect("_0 wrapper");
        assert_eq!(inner.get("direction").unwrap(), "horizontal");
        // recursive leaf: {"leaf":{"_0":{...}}}
        let left = inner.get("left").unwrap();
        assert!(left.get("leaf").and_then(|l| l.get("_0")).is_some());
    }

    #[test]
    fn uuid_serializes_uppercase() {
        let id = Uuid::parse_str("deadbeef-0000-4000-8000-000000000001").unwrap();
        let surface = SurfaceSnapshot {
            id: Some(id),
            ..Default::default()
        };
        let json = serde_json::to_string(&surface).unwrap();
        assert!(
            json.contains("DEADBEEF-0000-4000-8000-000000000001"),
            "expected uppercase uuid, got {json}"
        );
    }

    #[test]
    fn decodes_swift_shaped_json() {
        // Hand-written in the exact Swift on-disk shape (uppercase uuids, `_0`
        // wrapping, short "vertical" direction, omitted optionals).
        let raw = r#"{
            "tabs": [
                {
                    "id": "11111111-1111-4111-8111-111111111111",
                    "title": "main 1",
                    "customTitle": "Build",
                    "tintColor": "teal",
                    "focusedLeafIndex": 1,
                    "layout": {
                        "split": {
                            "_0": {
                                "direction": "vertical",
                                "ratio": 0.5,
                                "left": { "leaf": { "_0": { "id": "22222222-2222-4222-8222-222222222222", "workingDirectory": "/a" } } },
                                "right": { "leaf": { "_0": { "id": "33333333-3333-4333-8333-333333333333" } } }
                            }
                        }
                    }
                }
            ],
            "selectedTabIndex": 0
        }"#;
        let snapshot: TerminalLayoutSnapshot = serde_json::from_str(raw).unwrap();
        assert_eq!(snapshot.tabs.len(), 1);
        let tab = &snapshot.tabs[0];
        assert_eq!(tab.custom_title.as_deref(), Some("Build"));
        assert_eq!(tab.tint_color, Some(RepositoryColor::Teal));
        assert_eq!(tab.focused_leaf_index, 1);
        match &tab.layout {
            LayoutNode::Split { split } => {
                assert_eq!(split.direction, SplitDirection::Vertical);
                assert!(matches!(split.left, LayoutNode::Leaf { .. }));
                assert!(matches!(split.right, LayoutNode::Leaf { .. }));
            }
            _ => panic!("expected split layout"),
        }
    }

    #[test]
    fn unrecognized_tint_drops_field_not_tab() {
        // tintColor is junk; tab must still decode with tint_color == None.
        let raw = r#"{
            "tabs": [
                { "title": "t", "tintColor": "not-a-color", "focusedLeafIndex": 0,
                  "layout": { "leaf": { "_0": {} } } }
            ],
            "selectedTabIndex": 0
        }"#;
        let snapshot: TerminalLayoutSnapshot = serde_json::from_str(raw).unwrap();
        assert_eq!(snapshot.tabs.len(), 1);
        assert_eq!(snapshot.tabs[0].tint_color, None);
    }

    #[test]
    fn load_save_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("supacode-layouts-test-{}", Uuid::new_v4()));
        let path = dir.join("layouts.json");
        let mut file = LayoutsFile::new();
        file.insert(
            WorktreeId::new("/home/me/proj/wt-a"),
            TerminalLayoutSnapshot {
                tabs: vec![sample_split_tab()],
                selected_tab_index: 0,
            },
        );
        save_layouts_to(&path, &file).unwrap();
        let loaded = load_layouts_from(&path).unwrap();
        assert_eq!(loaded, file);

        // Absent file → empty map.
        let missing = dir.join("nope.json");
        assert!(load_layouts_from(&missing).unwrap().is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }
}
