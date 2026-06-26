//! `AgentPresenceFeature` — the per-(worktree/surface) presence state machine.
//!
//! Ported from `AgentPresenceFeature` (port spec §2.14, §3.9). Hook events (all
//! synthesized from OSC now) drive a map of `PresenceKey → PresenceRecord`; a
//! parallel `bySurface` index tracks which agents are visible per surface. A
//! liveness sweep reaps records whose local pids have died.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use supacode_core::SkillAgent;
use uuid::Uuid;

use crate::hook_event::{AgentHookEvent, EventName};

/// What an agent is doing (raw value = case name, persisted). Distinct from
/// `supacode_core::AgentActivity` only in naming (`busy` vs `working`); convert
/// with [`Activity::to_core`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    AwaitingInput,
    Busy,
    #[default]
    Idle,
}

impl Activity {
    pub fn raw(self) -> &'static str {
        match self {
            Activity::AwaitingInput => "awaiting_input",
            Activity::Busy => "busy",
            Activity::Idle => "idle",
        }
    }

    pub fn to_core(self) -> supacode_core::AgentActivity {
        match self {
            Activity::AwaitingInput => supacode_core::AgentActivity::AwaitingInput,
            Activity::Busy => supacode_core::AgentActivity::Working,
            Activity::Idle => supacode_core::AgentActivity::Idle,
        }
    }
}

/// A tracked agent instance shown as a badge (port spec §2.14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInstance {
    pub agent: SkillAgent,
    pub activity: Activity,
}

impl AgentInstance {
    pub fn awaiting_input(&self) -> bool {
        self.activity == Activity::AwaitingInput
    }
}

/// Map key (port spec §2.14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PresenceKey {
    pub agent: SkillAgent,
    pub surface_id: Uuid,
}

/// Per-key record. Empty `pids` ⇒ a pid-less OSC-over-SSH record (skipped by the
/// liveness sweep).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresenceRecord {
    pub activity: Activity,
    pub pids: HashSet<i32>,
}

/// The durable per-surface row written into the terminal-layout snapshot
/// (pids sorted, agents sorted ⇒ diff-stable JSON). Port spec §2.14.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceAgentRecord {
    pub agent: String,
    pub pids: Vec<i32>,
    pub activity: String,
}

/// The presence state.
#[derive(Default)]
pub struct AgentPresenceState {
    records: HashMap<PresenceKey, PresenceRecord>,
    by_surface: HashMap<Uuid, HashSet<SkillAgent>>,
}

impl AgentPresenceState {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn record(&self, agent: SkillAgent, surface: Uuid) -> Option<&PresenceRecord> {
        self.records.get(&PresenceKey {
            agent,
            surface_id: surface,
        })
    }

    /// `apply(event)` → the set of surface IDs whose row-visible state changed.
    pub fn apply(&mut self, event: &AgentHookEvent) -> HashSet<Uuid> {
        let mut changed = HashSet::new();
        let agent = match SkillAgent::from_raw(&event.agent) {
            Some(a) => a,
            None => return changed, // unknown agent → no change
        };
        let surface = event.surface_id;
        let key = PresenceKey {
            agent,
            surface_id: surface,
        };
        match event.event_name() {
            Some(EventName::SessionStart) => match event.pid {
                Some(pid) => {
                    let inserted = self.records.entry(key).or_default().pids.insert(pid);
                    if inserted {
                        self.rebuild(surface);
                        changed.insert(surface);
                    }
                }
                None => {
                    // SSH seed: only create if no record exists (don't clobber a
                    // pid-bearing record).
                    if !self.records.contains_key(&key) {
                        self.records.insert(key, PresenceRecord::default());
                        self.rebuild(surface);
                        changed.insert(surface);
                    }
                }
            },
            Some(EventName::SessionEnd) => match event.pid {
                Some(pid) => {
                    if let Some(rec) = self.records.get_mut(&key) {
                        if rec.pids.remove(&pid) {
                            if rec.pids.is_empty() {
                                self.records.remove(&key);
                            }
                            self.rebuild(surface);
                            changed.insert(surface);
                        }
                    }
                }
                None => {
                    // Only tear down a record whose pids are empty (never one
                    // with tracked local pids).
                    if let Some(rec) = self.records.get(&key) {
                        if rec.pids.is_empty() {
                            self.records.remove(&key);
                            self.rebuild(surface);
                            changed.insert(surface);
                        }
                    }
                }
            },
            Some(EventName::Busy) => {
                self.apply_activity(key, surface, Activity::Busy, event.pid, &mut changed)
            }
            Some(EventName::AwaitingInput) => {
                self.apply_activity(key, surface, Activity::AwaitingInput, event.pid, &mut changed)
            }
            Some(EventName::Idle) => {
                self.apply_activity(key, surface, Activity::Idle, event.pid, &mut changed)
            }
            Some(EventName::Notification) | None => {}
        }
        changed
    }

    fn apply_activity(
        &mut self,
        key: PresenceKey,
        surface: Uuid,
        activity: Activity,
        pid: Option<i32>,
        changed: &mut HashSet<Uuid>,
    ) {
        if let Some(rec) = self.records.get_mut(&key) {
            if rec.activity != activity {
                rec.activity = activity;
                changed.insert(surface);
            }
        } else if pid.is_none() && activity != Activity::Idle {
            // Auto-seed ONLY for pid-less (OSC/SSH) non-idle activity: an idle
            // after the session_end+idle shutdown composite must not re-create
            // a record.
            self.records.insert(
                key,
                PresenceRecord {
                    activity,
                    pids: HashSet::new(),
                },
            );
            self.rebuild(surface);
            changed.insert(surface);
        }
    }

    fn rebuild(&mut self, surface: Uuid) {
        let agents: HashSet<SkillAgent> = self
            .records
            .keys()
            .filter(|k| k.surface_id == surface)
            .map(|k| k.agent)
            .collect();
        if agents.is_empty() {
            self.by_surface.remove(&surface);
        } else {
            self.by_surface.insert(surface, agents);
        }
    }

    /// `surfaceClosed` — drop a surface and all its records.
    pub fn surface_closed(&mut self, surface: Uuid) {
        self.by_surface.remove(&surface);
        self.records.retain(|k, _| k.surface_id != surface);
    }

    pub fn surfaces_closed(&mut self, surfaces: &[Uuid]) {
        for s in surfaces {
            self.surface_closed(*s);
        }
    }

    /// Liveness sweep: drop dead pids (records with non-empty pids only; pid-less
    /// records are never reaped here). Records emptied of pids are removed.
    /// Returns the surfaces whose state changed.
    pub fn liveness_sweep<F: Fn(i32) -> bool>(&mut self, is_alive: F) -> HashSet<Uuid> {
        let mut changed = HashSet::new();
        let mut to_remove: Vec<PresenceKey> = Vec::new();
        for (key, rec) in self.records.iter_mut() {
            if rec.pids.is_empty() {
                continue; // pid-less: skip
            }
            let before = rec.pids.len();
            rec.pids.retain(|&pid| is_alive(pid));
            if rec.pids.len() != before {
                changed.insert(key.surface_id);
                if rec.pids.is_empty() {
                    to_remove.push(*key);
                }
            }
        }
        for key in to_remove {
            self.records.remove(&key);
        }
        let surfaces: Vec<Uuid> = changed.iter().copied().collect();
        for s in surfaces {
            self.rebuild(s);
        }
        changed
    }

    /// `agentsBySurface()` — the persisted snapshot map (pids sorted, agents
    /// sorted for diff-stable JSON).
    pub fn agents_by_surface(&self) -> HashMap<Uuid, Vec<SurfaceAgentRecord>> {
        let mut out: HashMap<Uuid, Vec<SurfaceAgentRecord>> = HashMap::new();
        for (key, rec) in &self.records {
            let mut pids: Vec<i32> = rec.pids.iter().copied().collect();
            pids.sort_unstable();
            out.entry(key.surface_id).or_default().push(SurfaceAgentRecord {
                agent: key.agent.raw().to_string(),
                pids,
                activity: rec.activity.raw().to_string(),
            });
        }
        for rows in out.values_mut() {
            rows.sort_by(|a, b| a.agent.cmp(&b.agent));
        }
        out
    }

    /// `agents(across:badgesEnabled:)` — instances sorted awaiting-input-first
    /// then by agent raw value. `badges_enabled == false` ⇒ empty.
    pub fn agents_across(&self, surfaces: &[Uuid], badges_enabled: bool) -> Vec<AgentInstance> {
        if !badges_enabled {
            return Vec::new();
        }
        let set: HashSet<Uuid> = surfaces.iter().copied().collect();
        let mut instances: Vec<AgentInstance> = self
            .records
            .iter()
            .filter(|(k, _)| set.contains(&k.surface_id))
            .map(|(k, rec)| AgentInstance {
                agent: k.agent,
                activity: rec.activity,
            })
            .collect();
        instances.sort_by(|a, b| {
            let a_await = !a.awaiting_input(); // false (awaiting) sorts first
            let b_await = !b.awaiting_input();
            a_await
                .cmp(&b_await)
                .then_with(|| a.agent.raw().cmp(b.agent.raw()))
        });
        instances
    }

    /// `hasActivity(in:)` — any surface has a `.busy` record (drives the sidebar
    /// shimmer; awaiting-input excluded).
    pub fn has_activity_in(&self, surfaces: &[Uuid]) -> bool {
        let set: HashSet<Uuid> = surfaces.iter().copied().collect();
        self.records
            .iter()
            .any(|(k, rec)| set.contains(&k.surface_id) && rec.activity == Activity::Busy)
    }

    /// The agents currently visible on a surface (for tests / projections).
    pub fn agents_on_surface(&self, surface: Uuid) -> HashSet<SkillAgent> {
        self.by_surface.get(&surface).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(agent: &str, event: &str, surface: Uuid, pid: Option<i32>) -> AgentHookEvent {
        AgentHookEvent::new(agent, event, surface, pid)
    }

    #[test]
    fn working_awaiting_idle_transitions_for_ssh_record() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();

        // pid-less (SSH) busy auto-seeds a record.
        let changed = state.apply(&ev("claude", "busy", s, None));
        assert!(changed.contains(&s));
        assert_eq!(state.record(SkillAgent::Claude, s).unwrap().activity, Activity::Busy);
        assert!(state.has_activity_in(&[s]));

        // busy → awaiting_input.
        let changed = state.apply(&ev("claude", "awaiting_input", s, None));
        assert!(changed.contains(&s));
        assert_eq!(
            state.record(SkillAgent::Claude, s).unwrap().activity,
            Activity::AwaitingInput
        );
        assert!(!state.has_activity_in(&[s])); // awaiting excluded from shimmer

        // awaiting_input → idle.
        let changed = state.apply(&ev("claude", "idle", s, None));
        assert!(changed.contains(&s));
        assert_eq!(state.record(SkillAgent::Claude, s).unwrap().activity, Activity::Idle);

        // Idempotent: re-applying idle changes nothing.
        let changed = state.apply(&ev("claude", "idle", s, None));
        assert!(changed.is_empty());
    }

    #[test]
    fn idle_does_not_seed_a_new_record() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        // A bare idle (e.g. trailing the shutdown composite) must NOT create one.
        let changed = state.apply(&ev("claude", "idle", s, None));
        assert!(changed.is_empty());
        assert!(state.record(SkillAgent::Claude, s).is_none());
    }

    #[test]
    fn unknown_agent_is_ignored() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        assert!(state.apply(&ev("ghost", "busy", s, None)).is_empty());
        assert!(state.agents_on_surface(s).is_empty());
    }

    #[test]
    fn session_start_end_with_pids() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();

        assert!(state.apply(&ev("codex", "session_start", s, Some(100))).contains(&s));
        // duplicate pid → no change.
        assert!(state.apply(&ev("codex", "session_start", s, Some(100))).is_empty());
        // second pid → change.
        assert!(state.apply(&ev("codex", "session_start", s, Some(200))).contains(&s));
        assert_eq!(state.record(SkillAgent::Codex, s).unwrap().pids.len(), 2);

        // remove one pid → record survives.
        assert!(state.apply(&ev("codex", "session_end", s, Some(100))).contains(&s));
        assert_eq!(state.record(SkillAgent::Codex, s).unwrap().pids.len(), 1);
        // remove last pid → record deleted.
        assert!(state.apply(&ev("codex", "session_end", s, Some(200))).contains(&s));
        assert!(state.record(SkillAgent::Codex, s).is_none());
        assert!(state.agents_on_surface(s).is_empty());
    }

    #[test]
    fn pidless_session_start_does_not_clobber_pid_record() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        state.apply(&ev("claude", "session_start", s, Some(7)));
        // pid-less seed on an existing pid-bearing record: no change, pid kept.
        let changed = state.apply(&ev("claude", "session_start", s, None));
        assert!(changed.is_empty());
        assert_eq!(state.record(SkillAgent::Claude, s).unwrap().pids.len(), 1);
    }

    #[test]
    fn liveness_sweep_reaps_dead_pids_but_skips_pidless() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        state.apply(&ev("claude", "session_start", s, Some(111)));
        state.apply(&ev("claude", "session_start", s, Some(222)));
        // a separate pid-less (SSH) busy record for another agent.
        state.apply(&ev("codex", "busy", s, None));

        // Only pid 111 is alive.
        let changed = state.liveness_sweep(|pid| pid == 111);
        assert!(changed.contains(&s));
        assert_eq!(state.record(SkillAgent::Claude, s).unwrap().pids, [111].into());
        // pid-less codex record untouched.
        assert!(state.record(SkillAgent::Codex, s).is_some());

        // Kill the last claude pid → record removed.
        state.liveness_sweep(|_| false);
        assert!(state.record(SkillAgent::Claude, s).is_none());
        // codex (pid-less) still present.
        assert!(state.record(SkillAgent::Codex, s).is_some());
    }

    #[test]
    fn surface_closed_drops_everything() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        state.apply(&ev("claude", "busy", s, None));
        state.apply(&ev("codex", "session_start", s, Some(9)));
        state.surface_closed(s);
        assert!(state.agents_on_surface(s).is_empty());
        assert!(state.agents_across(&[s], true).is_empty());
    }

    #[test]
    fn agents_across_sorts_awaiting_first_then_by_raw() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        state.apply(&ev("codex", "busy", s, None));
        state.apply(&ev("claude", "awaiting_input", s, None));

        let agents = state.agents_across(&[s], true);
        assert_eq!(agents.len(), 2);
        // claude is awaiting-input → first, despite "claude" < "codex" anyway.
        assert_eq!(agents[0].agent, SkillAgent::Claude);
        assert!(agents[0].awaiting_input());
        assert_eq!(agents[1].agent, SkillAgent::Codex);

        // badges disabled → empty.
        assert!(state.agents_across(&[s], false).is_empty());
    }

    #[test]
    fn agents_by_surface_is_sorted_and_durable() {
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();
        state.apply(&ev("codex", "session_start", s, Some(30)));
        state.apply(&ev("codex", "session_start", s, Some(10)));
        state.apply(&ev("claude", "busy", s, None));

        let map = state.agents_by_surface();
        let rows = &map[&s];
        // agents sorted: claude before codex.
        assert_eq!(rows[0].agent, "claude");
        assert_eq!(rows[1].agent, "codex");
        // pids sorted.
        assert_eq!(rows[1].pids, vec![10, 30]);
        assert_eq!(rows[1].activity, "idle");

        // Round-trips through JSON (the persisted shape).
        let json = serde_json::to_string(&rows[1]).unwrap();
        let back: SurfaceAgentRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, rows[1]);
    }

    #[test]
    fn osc_signal_drives_presence_end_to_end() {
        use crate::hook_event::HookEvent;
        use crate::osc;
        let mut state = AgentPresenceState::new();
        let s = Uuid::new_v4();

        // Simulate the OSC ingest path: parse each emitted sequence, synthesize
        // an AgentHookEvent attributed to the RECEIVING surface, and apply it.
        // A local hook emits pid-bearing sequences; session_start establishes
        // the record, then busy updates its activity.
        let apply_seq = |state: &mut AgentPresenceState, event: HookEvent, pid: Option<i32>| {
            let seq = osc::format_presence_osc("claude", event, pid);
            let (_, id, metadata) = osc::extract_context_signal(&seq).unwrap();
            let signal = osc::parse(&id, &metadata).unwrap();
            state.apply(&AgentHookEvent::from_signal(&signal, s))
        };

        assert!(apply_seq(&mut state, HookEvent::SessionStart, Some(42)).contains(&s));
        assert!(apply_seq(&mut state, HookEvent::Busy, Some(42)).contains(&s));

        let rec = state.record(SkillAgent::Claude, s).unwrap();
        assert_eq!(rec.activity, Activity::Busy);
        assert_eq!(rec.pids, [42].into());
    }
}
