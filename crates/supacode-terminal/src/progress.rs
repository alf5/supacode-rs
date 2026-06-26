//! Per-tab progress display, ported from
//! `Features/Terminal/Reducer/TerminalTabFeature.swift`
//! (`TerminalTabProgressDisplay`) and the ConEmu OSC 9;4 state enum.
//!
//! Pure value logic: maps a surface's progress report into the tab stripe
//! summary, with the exact 5%-bucketing the Swift code uses to keep a 0→100
//! sweep from churning 100 distinct states.

/// ConEmu OSC 9;4 progress state (`ghostty_action_progress_report_state_e`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalProgressState {
    /// REMOVE — clear progress.
    Remove,
    /// SET — a determinate (or, if no percent, indeterminate) value.
    Set,
    /// INDETERMINATE — busy with no measurable progress.
    Indeterminate,
    /// PAUSE — paused.
    Pause,
    /// ERROR — errored.
    Error,
}

impl TerminalProgressState {
    /// Whether this state counts as "running" for task-status aggregation
    /// (SET / INDETERMINATE / PAUSE / ERROR — everything but REMOVE).
    pub fn is_running(self) -> bool {
        !matches!(self, TerminalProgressState::Remove)
    }
}

/// The visual style of a tab's progress stripe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalTabProgressStyle {
    Error,
    Paused,
    Indeterminate,
    /// Determinate, snapped to 5% buckets (0..=100).
    Determinate(u32),
}

/// A tab's progress summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalTabProgressDisplay {
    pub style: TerminalTabProgressStyle,
}

impl TerminalTabProgressDisplay {
    /// Build a display from a progress report. Returns `None` for the REMOVE
    /// state (no stripe). ERROR/PAUSE/INDETERMINATE map directly; SET maps to a
    /// bucketed determinate value when a percent is present, else indeterminate.
    pub fn make(state: TerminalProgressState, value: Option<i64>) -> Option<Self> {
        let style = match state {
            TerminalProgressState::Remove => return None,
            TerminalProgressState::Error => TerminalTabProgressStyle::Error,
            TerminalProgressState::Pause => TerminalTabProgressStyle::Paused,
            TerminalProgressState::Indeterminate => TerminalTabProgressStyle::Indeterminate,
            TerminalProgressState::Set => match value {
                Some(percent) => TerminalTabProgressStyle::Determinate(bucketed_percent(percent)),
                None => TerminalTabProgressStyle::Indeterminate,
            },
        };
        Some(Self { style })
    }

    /// Worst-of priority used to aggregate across surfaces:
    /// error=4, paused=3, determinate=2, indeterminate=1.
    pub fn severity(&self) -> u8 {
        match self.style {
            TerminalTabProgressStyle::Error => 4,
            TerminalTabProgressStyle::Paused => 3,
            TerminalTabProgressStyle::Determinate(_) => 2,
            TerminalTabProgressStyle::Indeterminate => 1,
        }
    }

    /// Accessibility label.
    pub fn accessibility_value(&self) -> String {
        match self.style {
            TerminalTabProgressStyle::Error => "Errored".to_string(),
            TerminalTabProgressStyle::Paused => "Paused".to_string(),
            TerminalTabProgressStyle::Indeterminate => "Busy".to_string(),
            TerminalTabProgressStyle::Determinate(p) => format!("{p} percent complete"),
        }
    }
}

/// Snap a raw percent to 5% buckets, capping at 95 mid-run so the bar only hits
/// 100 on an explicit completion. Reimplements the Swift `bucketedPercent`
/// exactly: `p<=0 → 0`; `p>=100 → 100`; else `min(95, (p+2)/5*5)`.
pub fn bucketed_percent(percent: i64) -> u32 {
    if percent <= 0 {
        0
    } else if percent >= 100 {
        100
    } else {
        std::cmp::min(95, ((percent + 2) / 5 * 5) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucketing_matches_swift() {
        assert_eq!(bucketed_percent(-5), 0);
        assert_eq!(bucketed_percent(0), 0);
        assert_eq!(bucketed_percent(2), 0); // (2+2)/5*5 = 0
        assert_eq!(bucketed_percent(3), 5); // (5)/5*5 = 5
        assert_eq!(bucketed_percent(50), 50);
        assert_eq!(bucketed_percent(98), 95); // capped mid-run
        assert_eq!(bucketed_percent(100), 100);
        assert_eq!(bucketed_percent(150), 100);
    }

    #[test]
    fn make_handles_each_state() {
        assert_eq!(
            TerminalTabProgressDisplay::make(TerminalProgressState::Remove, Some(50)),
            None
        );
        assert_eq!(
            TerminalTabProgressDisplay::make(TerminalProgressState::Error, None)
                .unwrap()
                .style,
            TerminalTabProgressStyle::Error
        );
        assert_eq!(
            TerminalTabProgressDisplay::make(TerminalProgressState::Set, None)
                .unwrap()
                .style,
            TerminalTabProgressStyle::Indeterminate
        );
        assert_eq!(
            TerminalTabProgressDisplay::make(TerminalProgressState::Set, Some(48))
                .unwrap()
                .style,
            TerminalTabProgressStyle::Determinate(50)
        );
    }

    #[test]
    fn severity_ordering() {
        let error = TerminalTabProgressDisplay {
            style: TerminalTabProgressStyle::Error,
        };
        let determinate = TerminalTabProgressDisplay {
            style: TerminalTabProgressStyle::Determinate(50),
        };
        assert!(error.severity() > determinate.severity());
        assert_eq!(determinate.accessibility_value(), "50 percent complete");
    }
}
