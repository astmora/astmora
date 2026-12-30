use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Snapshot of an active workspace/domain write lock held by a dispatched worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeLockInfo {
    pub scope_key: String,
    pub owner_session_id: String,
    pub work_id: String,
    pub acquired_at: String,
}

/// Returned when a non-forced write worker collides with an already-running write worker
/// operating on the same `scope_key`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeLockConflict {
    pub scope_key: String,
    pub held_by_work_id: String,
    pub held_by_session_id: String,
    pub acquired_at: String,
}

impl std::fmt::Display for ScopeLockConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "scope_lock conflict on `{}`: already locked by work `{}` (owner `{}` since {}); pass `worktree: true` for isolated parallel edits, wait for the active worker, or set `force: true` to take over",
            self.scope_key, self.held_by_work_id, self.held_by_session_id, self.acquired_at
        )
    }
}

impl std::error::Error for ScopeLockConflict {}

/// Normalize a scope key (canonical filesystem path when it exists on disk, otherwise trimmed
/// logical scope key) so equivalent relative/trailing-slash paths lock the exact same key.
pub fn normalize_scope_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let path = Path::new(trimmed);
    if path.exists() {
        if let Ok(canon) = std::fs::canonicalize(path) {
            return canon.to_string_lossy().into_owned();
        }
    }
    trimmed.trim_end_matches(['/', '\\']).to_owned()
}

/// Process-wide RAII write-scope lock table owned by `HubControlService`.
///
/// Enforces physical mutual exclusion across concurrent non-worktree write workers (`dispatch_work`),
/// while allowing read-only research workers and `worktree: true` isolated edits to run in parallel.
#[derive(Clone, Debug, Default)]
pub struct ScopeLockRegistry {
    locks: Arc<Mutex<HashMap<String, ScopeLockInfo>>>,
}

/// RAII guard for synchronous workers: automatically releases the lock on drop unless superseded
/// by a forced takeover from another `work_id`.
#[derive(Debug)]
pub struct ScopeLockGuard {
    registry: ScopeLockRegistry,
    scope_key: String,
    work_id: String,
    disarmed: bool,
}

impl ScopeLockGuard {
    pub fn scope_key(&self) -> &str {
        &self.scope_key
    }

    pub fn work_id(&self) -> &str {
        &self.work_id
    }

    /// Re-key this held lock to a concrete spawned `work_id` (e.g. `fork-xxxx`) and convert it
    /// into a detached lock whose lifecycle is closed when the background worker finishes or stops.
    pub fn detach_as(mut self, concrete_work_id: &str) -> ScopeLockInfo {
        let next_id = concrete_work_id.trim();
        let mut map = self.registry.locks.lock().unwrap_or_else(|e| e.into_inner());
        let info = if let Some(entry) = map.get_mut(&self.scope_key) {
            if entry.work_id == self.work_id && !next_id.is_empty() {
                entry.work_id = next_id.to_owned();
            }
            entry.clone()
        } else {
            let fallback = ScopeLockInfo {
                scope_key: self.scope_key.clone(),
                owner_session_id: String::new(),
                work_id: if next_id.is_empty() {
                    self.work_id.clone()
                } else {
                    next_id.to_owned()
                },
                acquired_at: Utc::now().to_rfc3339(),
            };
            map.insert(self.scope_key.clone(), fallback.clone());
            fallback
        };
        self.disarmed = true;
        info
    }
}

impl Drop for ScopeLockGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let mut map = self.registry.locks.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.scope_key)
            .is_some_and(|e| e.work_id == self.work_id)
        {
            map.remove(&self.scope_key);
        }
    }
}

impl ScopeLockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_acquire(
        &self,
        raw_scope_key: &str,
        owner_session_id: &str,
        work_id: &str,
        force: bool,
    ) -> Result<ScopeLockGuard, ScopeLockConflict> {
        let scope_key = normalize_scope_key(raw_scope_key);
        if scope_key.is_empty() {
            return Err(ScopeLockConflict {
                scope_key: "<empty>".to_owned(),
                held_by_work_id: String::new(),
                held_by_session_id: String::new(),
                acquired_at: Utc::now().to_rfc3339(),
            });
        }
        let work_id = work_id.trim().to_owned();
        let owner_session_id = owner_session_id.trim().to_owned();
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&scope_key) {
            if !force && existing.work_id != work_id {
                return Err(ScopeLockConflict {
                    scope_key: existing.scope_key.clone(),
                    held_by_work_id: existing.work_id.clone(),
                    held_by_session_id: existing.owner_session_id.clone(),
                    acquired_at: existing.acquired_at.clone(),
                });
            }
        }
        map.insert(
            scope_key.clone(),
            ScopeLockInfo {
                scope_key: scope_key.clone(),
                owner_session_id,
                work_id: work_id.clone(),
                acquired_at: Utc::now().to_rfc3339(),
            },
        );
        Ok(ScopeLockGuard {
            registry: self.clone(),
            scope_key,
            work_id,
            disarmed: false,
        })
    }

    /// Release any lock(s) owned by `work_id` (used when background forks finish or are stopped).
    pub fn release_by_work_id(&self, work_id: &str) -> usize {
        let target = work_id.trim();
        if target.is_empty() {
            return 0;
        }
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, info| info.work_id != target);
        before.saturating_sub(map.len())
    }

    /// Prune detached locks whose backing worker is no longer running.
    pub fn prune_stale<F>(&self, is_live: F) -> usize
    where
        F: Fn(&ScopeLockInfo) -> bool,
    {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, info| is_live(info));
        before.saturating_sub(map.len())
    }

    pub fn list_active(&self) -> Vec<ScopeLockInfo> {
        let map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<ScopeLockInfo> = map.values().cloned().collect();
        out.sort_by(|a, b| a.scope_key.cmp(&b.scope_key));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_lock_enforces_mutual_exclusion_and_raii_drop() {
        let reg = ScopeLockRegistry::new();
        let g1 = reg
            .try_acquire("/tmp/project-a/", "brain-ops", "work-1", false)
            .expect("first acquire should succeed");
        assert_eq!(reg.list_active().len(), 1);

        let err = reg
            .try_acquire("/tmp/project-a", "brain-ops", "work-2", false)
            .expect_err("second concurrent non-forced acquire on same scope must conflict");
        assert_eq!(err.held_by_work_id, "work-1");

        // Distinct worktree scope runs in parallel without conflict.
        let g_wt = reg
            .try_acquire("worktree:work-3", "brain-ops", "work-3", false)
            .expect("worktree scope must not collide");
        assert_eq!(reg.list_active().len(), 2);

        drop(g1);
        assert_eq!(reg.list_active().len(), 1);

        let g2 = reg
            .try_acquire("/tmp/project-a", "brain-ops", "work-2", false)
            .expect("acquire after drop must succeed");
        drop(g2);
        drop(g_wt);
        assert!(reg.list_active().is_empty());
    }

    #[test]
    fn force_takeover_is_not_clobbered_when_old_guard_drops() {
        let reg = ScopeLockRegistry::new();
        let g1 = reg
            .try_acquire("repo:/srv/app", "brain-ops", "work-old", false)
            .unwrap();
        let g2 = reg
            .try_acquire("repo:/srv/app", "brain-ops", "work-new", true)
            .expect("force acquire must take over lock");

        // Dropping superseded guard must NOT release the new owner's lock.
        drop(g1);
        let active = reg.list_active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].work_id, "work-new");

        drop(g2);
        assert!(reg.list_active().is_empty());
    }

    #[test]
    fn detached_lock_rekeys_and_releases_by_work_id() {
        let reg = ScopeLockRegistry::new();
        let g = reg
            .try_acquire("repo:/srv/app", "brain-ops", "pending-1", false)
            .unwrap();
        let info = g.detach_as("fork-abcd1234");
        assert_eq!(info.work_id, "fork-abcd1234");
        assert_eq!(reg.list_active().len(), 1);

        assert_eq!(reg.release_by_work_id("fork-abcd1234"), 1);
        assert!(reg.list_active().is_empty());
    }
}
