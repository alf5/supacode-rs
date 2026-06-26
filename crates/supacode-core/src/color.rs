//! `RepositoryColor` ported from `SupacodeSettingsShared/Models/RepositoryColor.swift`.
//!
//! The canonical user-customizable tint. Predefined cases serialize as their
//! lowercase name; `Custom(hex)` serializes as `#RRGGBB` / `#RRGGBBAA`
//! (uppercased when parsed). Used by sidebar headers, script icons, terminal
//! tab tints, etc.

use serde::de::{self, Deserialize, Deserializer};
use serde::{Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RepositoryColor {
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    /// `#RRGGBB` or `#RRGGBBAA`, stored uppercased.
    Custom(String),
}

impl RepositoryColor {
    /// The 7 predefined cases in listed order.
    pub fn predefined() -> [RepositoryColor; 7] {
        use RepositoryColor::*;
        [Red, Orange, Yellow, Green, Teal, Blue, Purple]
    }

    pub fn as_raw(&self) -> String {
        match self {
            RepositoryColor::Red => "red".into(),
            RepositoryColor::Orange => "orange".into(),
            RepositoryColor::Yellow => "yellow".into(),
            RepositoryColor::Green => "green".into(),
            RepositoryColor::Teal => "teal".into(),
            RepositoryColor::Blue => "blue".into(),
            RepositoryColor::Purple => "purple".into(),
            RepositoryColor::Custom(hex) => hex.clone(),
        }
    }

    /// Parse a wire value: a predefined name (case-insensitive) or a `#`-prefixed
    /// 6/8-digit hex. Returns `None` on anything else.
    pub fn parse(raw: &str) -> Option<RepositoryColor> {
        match raw.to_lowercase().as_str() {
            "red" => return Some(RepositoryColor::Red),
            "orange" => return Some(RepositoryColor::Orange),
            "yellow" => return Some(RepositoryColor::Yellow),
            "green" => return Some(RepositoryColor::Green),
            "teal" => return Some(RepositoryColor::Teal),
            "blue" => return Some(RepositoryColor::Blue),
            "purple" => return Some(RepositoryColor::Purple),
            _ => {}
        }
        let hex = raw.strip_prefix('#')?;
        if (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            Some(RepositoryColor::Custom(raw.to_uppercase()))
        } else {
            None
        }
    }

    /// A CSS color string for the web UI (replaces the AppKit `nsColor`).
    pub fn css(&self) -> String {
        match self {
            RepositoryColor::Red => "#f85149".into(),
            RepositoryColor::Orange => "#db6d28".into(),
            RepositoryColor::Yellow => "#d29922".into(),
            RepositoryColor::Green => "#3fb950".into(),
            RepositoryColor::Teal => "#39c5cf".into(),
            RepositoryColor::Blue => "#2f81f7".into(),
            RepositoryColor::Purple => "#a371f7".into(),
            RepositoryColor::Custom(hex) => hex.clone(),
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            RepositoryColor::Custom(_) => "Custom".into(),
            other => {
                let raw = other.as_raw();
                let mut chars = raw.chars();
                match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => raw,
                }
            }
        }
    }
}

impl Serialize for RepositoryColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_raw())
    }
}

impl<'de> Deserialize<'de> for RepositoryColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        RepositoryColor::parse(&raw)
            .ok_or_else(|| de::Error::custom(format!("invalid repository color: {raw:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predefined_round_trip() {
        let json = serde_json::to_string(&RepositoryColor::Teal).unwrap();
        assert_eq!(json, "\"teal\"");
        let back: RepositoryColor = serde_json::from_str("\"TEAL\"").unwrap();
        assert_eq!(back, RepositoryColor::Teal);
    }

    #[test]
    fn custom_hex() {
        let c = RepositoryColor::parse("#aabbcc").unwrap();
        assert_eq!(c, RepositoryColor::Custom("#AABBCC".into()));
        assert_eq!(RepositoryColor::parse("#zzzz"), None);
        assert_eq!(RepositoryColor::parse("nope"), None);
    }
}
