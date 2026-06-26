//! Terminal split direction, ported from `Domain/SplitDirection.swift`.
//!
//! This is the persisted / deeplink-grammar form: it serializes as the long
//! string (`"horizontal"` / `"vertical"`) but *accepts* the short forms
//! (`"h"` / `"v"`) on the way in. The CLI's `CLISplitDirection` must stay in
//! sync. A separate [`TerminalSplitMenuDirection`] models the 4-way menu.

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

/// Axis a terminal surface is split along.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitDirection {
    /// Panes side by side.
    Horizontal,
    /// Panes stacked.
    Vertical,
}

impl SplitDirection {
    /// Accepts both the long (`"horizontal"`/`"vertical"`) and short
    /// (`"h"`/`"v"`) forms; case-insensitive on the keyword.
    pub fn from_raw(raw: &str) -> Option<SplitDirection> {
        match raw {
            "horizontal" | "h" => Some(SplitDirection::Horizontal),
            "vertical" | "v" => Some(SplitDirection::Vertical),
            _ => None,
        }
    }

    /// Always the long form.
    pub fn as_raw(self) -> &'static str {
        match self {
            SplitDirection::Horizontal => "horizontal",
            SplitDirection::Vertical => "vertical",
        }
    }
}

impl Serialize for SplitDirection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_raw())
    }
}

impl<'de> Deserialize<'de> for SplitDirection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        SplitDirection::from_raw(&raw)
            .ok_or_else(|| de::Error::custom(format!("invalid split direction: {raw:?}")))
    }
}

/// The 4-way split menu, ported from `TerminalSplitMenuDirection`. Pure
/// presentation; the libghostty `new_split:*` bindings are dropped (the Rust
/// port splits via the PTY/xterm.js pane manager).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalSplitMenuDirection {
    Right,
    Left,
    Down,
    Up,
}

impl TerminalSplitMenuDirection {
    pub const ALL: [TerminalSplitMenuDirection; 4] = [
        TerminalSplitMenuDirection::Right,
        TerminalSplitMenuDirection::Left,
        TerminalSplitMenuDirection::Down,
        TerminalSplitMenuDirection::Up,
    ];

    /// Which axis this menu direction splits along.
    pub fn axis(self) -> SplitDirection {
        match self {
            TerminalSplitMenuDirection::Right | TerminalSplitMenuDirection::Left => {
                SplitDirection::Horizontal
            }
            TerminalSplitMenuDirection::Down | TerminalSplitMenuDirection::Up => {
                SplitDirection::Vertical
            }
        }
    }

    /// Whether the new pane is inserted before (left/up) the existing one.
    pub fn inserts_before(self) -> bool {
        matches!(
            self,
            TerminalSplitMenuDirection::Left | TerminalSplitMenuDirection::Up
        )
    }

    pub fn title(self) -> &'static str {
        match self {
            TerminalSplitMenuDirection::Right => "Split Right",
            TerminalSplitMenuDirection::Left => "Split Left",
            TerminalSplitMenuDirection::Down => "Split Down",
            TerminalSplitMenuDirection::Up => "Split Up",
        }
    }

    pub fn menu_bar_title(self) -> &'static str {
        match self {
            TerminalSplitMenuDirection::Right => "Split Terminal Right",
            TerminalSplitMenuDirection::Left => "Split Terminal Left",
            TerminalSplitMenuDirection::Down => "Split Terminal Down",
            TerminalSplitMenuDirection::Up => "Split Terminal Up",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_short_and_long() {
        assert_eq!(SplitDirection::from_raw("h"), Some(SplitDirection::Horizontal));
        assert_eq!(SplitDirection::from_raw("vertical"), Some(SplitDirection::Vertical));
        assert_eq!(SplitDirection::from_raw("x"), None);
    }

    #[test]
    fn serializes_long_form() {
        let json = serde_json::to_string(&SplitDirection::Horizontal).unwrap();
        assert_eq!(json, "\"horizontal\"");
        let parsed: SplitDirection = serde_json::from_str("\"v\"").unwrap();
        assert_eq!(parsed, SplitDirection::Vertical);
    }
}
