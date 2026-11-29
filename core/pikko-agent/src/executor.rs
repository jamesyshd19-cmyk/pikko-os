//! The one place actions run: policy, approval, snapshot, apply, history.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use uuid::Uuid;

use crate::tier::{Policy, PolicyError, Tier};
use crate::tool::{ActionPlan, Outcome, Registry, ToolCall};
use crate::undo::{Snapshot, SnapshotKind, UndoStore};

#[derive(Debug, Clone)]
pub enum Submit {
    Done(Outcome),
    NeedsApproval { id: Uuid, plan: ActionPlan },
    Refused(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("That request isn't waiting any more, so nothing was changed.")]
    UnknownApproval,
    #[error("That request ran out of time, so nothing was changed. Please ask again.")]
    Expired,
    #[error("I couldn't save a way to undo this first, so nothing was changed.")]
    UndoUnavailable(String),
    #[error("That action isn't allowed any more, so nothing was changed.")]
    NotAllowed,
    #[error("{0}")]
    Tool(String),
    #[error("There's nothing to put back.")]
    NothingToUndo,
    #[error("I couldn't put that back: {0}")]
    UndoFailed(String),
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub at: SystemTime,
    pub summary: String,
    pub snapshot: Option<Snapshot>,
}

struct Pending {
    call: ToolCall,
    plan: ActionPlan,
    created: Instant,
}

pub struct Executor {
    policy: Mutex<Policy>,
    registry: Registry,
    undo: Box<dyn UndoStore>,
    pending: Mutex<HashMap<Uuid, Pending>>,
    history: Mutex<Vec<HistoryEntry>>,
    undone: Mutex<HashSet<String>>,
    /// Restore points that can never be used again.
    unrecoverable: Mutex<HashSet<String>>,
    /// Restore points being restored right now, so two undos can't pick the same one.
    restoring: Mutex<HashSet<String>>,
    ttl: Duration,
}

impl Executor {
    pub fn new(policy: Policy, registry: Registry, undo: Box<dyn UndoStore>) -> Self {
        Executor {
            policy: Mutex::new(policy),
            registry,
            undo,
            pending: Mutex::new(HashMap::new()),
            history: Mutex::new(Vec::new()),
            undone: Mutex::new(HashSet::new()),
            unrecoverable: Mutex::new(HashSet::new()),
            restoring: Mutex::new(HashSet::new()),
            ttl: Duration::from_secs(10 * 60),
        }
    }

    pub fn with_approval_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn tool_schemas(&self) -> Vec<Value> {
        self.registry.schemas()
    }

    /// Adds undo history rebuilt from disk after a restart (oldest first).
    pub fn load_history(&self, entries: Vec<(String, std::time::SystemTime, Snapshot)>) {
        let mut history = self.history.lock().unwrap();
        let mut loaded: Vec<HistoryEntry> = entries
            .into_iter()
            .map(|(summary, at, snap)| HistoryEntry { at, summary, snapshot: Some(snap) })
            .collect();
        loaded.append(&mut history);
        loaded.sort_by_key(|h| h.at);
        *history = loaded;
    }

    /// After something was permanently removed, restore points whose files are
    /// gone are marked as unusable.
    fn mark_gone_snapshots(&self) {
        let gone: Vec<String> = self
            .history
            .lock()
            .unwrap()
            .iter()
            .filter_map(|h| h.snapshot.as_ref())
            .filter(|s| crate::undo::files_gone(s))
            .map(|s| s.id.clone())
            .collect();
        self.unrecoverable.lock().unwrap().extend(gone);
    }

    /// Approvals still waiting for an answer (expired ones don't count).
    pub fn pending_count(&self) -> usize {
        self.purge_expired();
        self.pending.lock().unwrap().len()
    }

    fn purge_expired(&self) {
        let ttl = self.ttl;
        self.pending.lock().unwrap().retain(|_, p| p.created.elapsed() <= ttl);
    }

    pub fn reads_untrusted(&self, tool: &str) -> bool {
        self.registry.get(tool).map(|t| t.reads_untrusted()).unwrap_or(false)
    }

    pub fn tiers(&self) -> Vec<(String, Tier)> {
        self.policy.lock().unwrap().listing()
    }

    pub fn set_tier(&self, action: &str, tier: Tier) -> Result<String, PolicyError> {
        let mut p = self.policy.lock().unwrap();
        p.set(action, tier)?;
        Ok(p.to_toml())
    }

    pub fn clear_safe_mode(&self) -> String {
        let mut p = self.policy.lock().unwrap();
        p.clear_safe_mode();
        p.to_toml()
    }

    pub async fn submit(&self, call: ToolCall, tainted: bool) -> Submit {
        self.purge_expired();
        let Some(tool) = self.registry.get(&call.tool) else {
            return Submit::Refused("I don't know how to do that.".into());
        };
        let mut tier = self.policy.lock().unwrap().tier_for(tool.action());
        match tier {
            Tier::UserOnly => {
                return Submit::Refused("That's something only you can do, so I won't.".into());
            }
            Tier::Off => {
                return Submit::Refused("That's turned off in your settings.".into());
            }
            // Anything proposed after reading untrusted content needs a yes.
            Tier::JustDoesIt if tainted => tier = Tier::AsksFirst,
            _ => {}
        }
        let plan = match tool.plan(&call.args).await {
            Ok(p) => p,
            Err(e) => return Submit::Refused(e.to_string()),
        };
        // Whatever the policy says, a change that needs an undo path is never silent.
        if tier == Tier::JustDoesIt && (plan.needs_undo || tool.irreversible()) {
            tier = Tier::AsksFirst;
        }
        if tier == Tier::JustDoesIt {
            return match tool.apply(&plan, &call.args).await {
                Ok(outcome) => {
                    self.record(&plan, None);
                    Submit::Done(outcome)
                }
                Err(e) => Submit::Refused(e.to_string()),
            };
        }
        if !tool.irreversible() && !self.undo.can_undo(tool.action()) {
            return Submit::Refused(
                "I can't do that because it can't be undone on this computer, and I only make changes you can take back."
                    .into(),
            );
        }
        let id = Uuid::new_v4();
        self.pending.lock().unwrap().insert(
            id,
            Pending { call, plan: plan.clone(), created: Instant::now() },
        );
        Submit::NeedsApproval { id, plan }
    }

    pub async fn approve(&self, id: Uuid) -> Result<Outcome, ExecError> {
        // Remove first so a second approve can never run it again.
        let pending = self
            .pending
            .lock()
            .unwrap()
            .remove(&id)
            .ok_or(ExecError::UnknownApproval)?;
        if pending.created.elapsed() > self.ttl {
            return Err(ExecError::Expired);
        }
        let tool = self.registry.get(&pending.call.tool).ok_or(ExecError::UnknownApproval)?;
        let tier = self.policy.lock().unwrap().tier_for(tool.action());
        if matches!(tier, Tier::Off | Tier::UserOnly) {
            return Err(ExecError::NotAllowed);
        }
        if tool.irreversible() {
            // No undo exists for this one; its summary already said so.
            let outcome = tool
                .apply(&pending.plan, &pending.call.args)
                .await
                .map_err(|e| ExecError::Tool(e.to_string()))?;
            self.record(&pending.plan, None);
            self.mark_gone_snapshots();
            return Ok(outcome);
        }
        let snapshot = self
            .undo
            .before(&pending.plan)
            .await
            .map_err(|e| match e {
                crate::undo::UndoError::PartiallyChanged(m) => ExecError::Tool(m),
                other => ExecError::UndoUnavailable(other.to_string()),
            })?;
        match tool.apply(&pending.plan, &pending.call.args).await {
            Ok(Outcome::Refused { message }) if matches!(snapshot.kind, SnapshotKind::System) => {
                // A system snapshot rolls back everything since it was taken, so it
                // is never applied on its own. Keep it for the user to decide.
                self.record(&pending.plan, Some(snapshot));
                Ok(Outcome::Refused {
                    message: format!(
                        "{message} This was only partly done. Running `pikko undo` can put things back the way they were."
                    ),
                })
            }
            Ok(Outcome::Refused { message }) => {
                // The tool changed its mind: nothing happened, so undo the snapshot work.
                match self.undo.restore(&snapshot).await {
                    Ok(()) => Ok(Outcome::Refused { message }),
                    Err(r) => Err(ExecError::Tool(format!(
                        "{message} I also couldn't put things back the way they were: {r}"
                    ))),
                }
            }
            Ok(outcome) => {
                self.record(&pending.plan, Some(snapshot));
                Ok(outcome)
            }
            Err(e) => {
                // Put things back as they were; the change didn't finish.
                match self.undo.restore(&snapshot).await {
                    Ok(()) => Err(ExecError::Tool(e.to_string())),
                    Err(r) => Err(ExecError::Tool(format!(
                        "{e} I also couldn't put things back the way they were: {r}"
                    ))),
                }
            }
        }
    }

    pub async fn decline(&self, id: Uuid) {
        self.pending.lock().unwrap().remove(&id);
    }

    pub async fn undo_last(&self) -> Result<String, ExecError> {
        // Choose and claim the entry under the locks, so a second undo that
        // arrives meanwhile moves on to the next one.
        let (summary, snapshot) = {
            let history = self.history.lock().unwrap();
            let undone = self.undone.lock().unwrap();
            let unusable = self.unrecoverable.lock().unwrap();
            let mut restoring = self.restoring.lock().unwrap();
            let (summary, snapshot) = history
                .iter()
                .rev()
                .find_map(|h| {
                    h.snapshot
                        .as_ref()
                        .filter(|s| {
                            !undone.contains(&s.id)
                                && !unusable.contains(&s.id)
                                && !restoring.contains(&s.id)
                        })
                        .map(|s| (h.summary.clone(), s.clone()))
                })
                .ok_or(ExecError::NothingToUndo)?;
            restoring.insert(snapshot.id.clone());
            (summary, snapshot)
        };
        let result = self.undo.restore(&snapshot).await;
        // Record the outcome before letting go of the claim.
        let outcome = match result {
            Ok(()) => {
                self.undone.lock().unwrap().insert(snapshot.id.clone());
                Ok(())
            }
            Err(e) => {
                if matches!(e, crate::undo::UndoError::Unrecoverable(_)) {
                    self.unrecoverable.lock().unwrap().insert(snapshot.id.clone());
                }
                Err(ExecError::UndoFailed(e.to_string()))
            }
        };
        self.restoring.lock().unwrap().remove(&snapshot.id);
        outcome?;
        Ok(format!("Put back: {summary}"))
    }

    pub fn history(&self) -> Vec<HistoryEntry> {
        self.history.lock().unwrap().clone()
    }

    fn record(&self, plan: &ActionPlan, snapshot: Option<Snapshot>) {
        self.history.lock().unwrap().push(HistoryEntry {
            at: SystemTime::now(),
            summary: plan.summary.clone(),
            snapshot,
        });
    }
}
