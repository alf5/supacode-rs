//! The small string/int enum contracts persisted inside the global and
//! per-repository settings files. Ported from the matching
//! `SupacodeSettingsShared/Models/*.swift` value types.
//!
//! Raw values are a compatibility contract — they appear verbatim in
//! `settings.json` — so the serde rename rules here must not change.

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

/// `AppearanceMode` — app theme. Default `dark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    System,
    Light,
    Dark,
}

impl Default for AppearanceMode {
    fn default() -> Self {
        AppearanceMode::Dark
    }
}

impl AppearanceMode {
    /// The settings-view label (`Auto`/`Light`/`Dark`).
    pub fn title(self) -> &'static str {
        match self {
            AppearanceMode::System => "Auto",
            AppearanceMode::Light => "Light",
            AppearanceMode::Dark => "Dark",
        }
    }
}

/// `UpdateChannel` — Sparkle update feed. Default `stable`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Tip,
}

impl Default for UpdateChannel {
    fn default() -> Self {
        UpdateChannel::Stable
    }
}

/// `ConfirmQuitMode` — whether quitting prompts. Default `auto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmQuitMode {
    Auto,
    Always,
    Never,
}

impl Default for ConfirmQuitMode {
    fn default() -> Self {
        ConfirmQuitMode::Auto
    }
}

impl ConfirmQuitMode {
    pub fn label(self) -> &'static str {
        match self {
            ConfirmQuitMode::Auto => "Automatic",
            ConfirmQuitMode::Always => "Always",
            ConfirmQuitMode::Never => "Never",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            ConfirmQuitMode::Auto => "Ask only when sessions are running",
            ConfirmQuitMode::Always => "Always ask before quitting",
            ConfirmQuitMode::Never => "Quit immediately",
        }
    }
}

/// `PullRequestMergeStrategy` — `gh pr merge --<strategy>`. Default `merge`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestMergeStrategy {
    Merge,
    Squash,
    Rebase,
}

impl Default for PullRequestMergeStrategy {
    fn default() -> Self {
        PullRequestMergeStrategy::Merge
    }
}

impl PullRequestMergeStrategy {
    /// The flag passed to `gh pr merge` (`== rawValue`).
    pub fn gh_argument(self) -> &'static str {
        match self {
            PullRequestMergeStrategy::Merge => "merge",
            PullRequestMergeStrategy::Squash => "squash",
            PullRequestMergeStrategy::Rebase => "rebase",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            PullRequestMergeStrategy::Merge => "Merge",
            PullRequestMergeStrategy::Squash => "Squash",
            PullRequestMergeStrategy::Rebase => "Rebase",
        }
    }
}

/// `MergedWorktreeAction` — what to do with a worktree once its PR merges.
/// Always carried as an `Option` (`None` = no automatic action).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergedWorktreeAction {
    Archive,
    Delete,
}

/// Origin of an automated worktree action; gates deeplink/socket bypasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionSource {
    /// A local unix-socket request (the `supacode` CLI).
    Socket,
    /// A `supacode://` URL-scheme deeplink.
    UrlScheme,
}

/// `AutomatedActionPolicy` — which sources may bypass confirmation prompts.
/// ⚠ camelCase raw values (`cliOnly`, `deeplinksOnly`). Default `cliOnly`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomatedActionPolicy {
    Always,
    CliOnly,
    DeeplinksOnly,
    Never,
}

impl Default for AutomatedActionPolicy {
    fn default() -> Self {
        AutomatedActionPolicy::CliOnly
    }
}

impl AutomatedActionPolicy {
    /// Whether an action arriving from `source` may skip the confirmation UI.
    pub fn allows_bypass(self, source: ActionSource) -> bool {
        match self {
            AutomatedActionPolicy::Always => true,
            AutomatedActionPolicy::Never => false,
            AutomatedActionPolicy::CliOnly => source == ActionSource::Socket,
            AutomatedActionPolicy::DeeplinksOnly => source == ActionSource::UrlScheme,
        }
    }
}

/// `AutoDeletePeriod` — an `Int`-raw-value enum (wire form: a JSON integer).
/// `Immediately`/`0` exists for DEBUG builds; we accept it on the wire and gate
/// it out of the UI elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AutoDeletePeriod {
    Immediately,
    OneDay,
    ThreeDays,
    SevenDays,
    FourteenDays,
    ThirtyDays,
}

impl AutoDeletePeriod {
    /// The persisted integer raw value.
    pub fn raw(self) -> i64 {
        match self {
            AutoDeletePeriod::Immediately => 0,
            AutoDeletePeriod::OneDay => 1,
            AutoDeletePeriod::ThreeDays => 3,
            AutoDeletePeriod::SevenDays => 7,
            AutoDeletePeriod::FourteenDays => 14,
            AutoDeletePeriod::ThirtyDays => 30,
        }
    }

    /// Map an integer back to a known period; unrecognised ints yield `None`
    /// (the caller then stores `None`).
    pub fn from_raw(raw: i64) -> Option<Self> {
        Some(match raw {
            0 => AutoDeletePeriod::Immediately,
            1 => AutoDeletePeriod::OneDay,
            3 => AutoDeletePeriod::ThreeDays,
            7 => AutoDeletePeriod::SevenDays,
            14 => AutoDeletePeriod::FourteenDays,
            30 => AutoDeletePeriod::ThirtyDays,
            _ => return None,
        })
    }
}

impl Serialize for AutoDeletePeriod {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.raw())
    }
}

impl<'de> Deserialize<'de> for AutoDeletePeriod {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        AutoDeletePeriod::from_raw(raw)
            .ok_or_else(|| de::Error::custom(format!("unknown AutoDeletePeriod raw value: {raw}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automated_policy_raw_values() {
        assert_eq!(
            serde_json::to_string(&AutomatedActionPolicy::CliOnly).unwrap(),
            "\"cliOnly\""
        );
        assert_eq!(
            serde_json::to_string(&AutomatedActionPolicy::DeeplinksOnly).unwrap(),
            "\"deeplinksOnly\""
        );
    }

    #[test]
    fn automated_policy_bypass() {
        assert!(AutomatedActionPolicy::CliOnly.allows_bypass(ActionSource::Socket));
        assert!(!AutomatedActionPolicy::CliOnly.allows_bypass(ActionSource::UrlScheme));
        assert!(AutomatedActionPolicy::DeeplinksOnly.allows_bypass(ActionSource::UrlScheme));
        assert!(!AutomatedActionPolicy::DeeplinksOnly.allows_bypass(ActionSource::Socket));
    }

    #[test]
    fn auto_delete_period_is_an_integer() {
        assert_eq!(serde_json::to_string(&AutoDeletePeriod::SevenDays).unwrap(), "7");
        let back: AutoDeletePeriod = serde_json::from_str("14").unwrap();
        assert_eq!(back, AutoDeletePeriod::FourteenDays);
        assert!(serde_json::from_str::<AutoDeletePeriod>("2").is_err());
    }

    #[test]
    fn auto_delete_period_orders_by_raw_value() {
        assert!(AutoDeletePeriod::OneDay < AutoDeletePeriod::ThirtyDays);
        assert!(AutoDeletePeriod::Immediately < AutoDeletePeriod::OneDay);
    }
}
