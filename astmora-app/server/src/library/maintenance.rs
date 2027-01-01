use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

use chrono::Utc;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock};

use astmora_core::{
    domain::{ArchiveStore, TelemetryPruneReport, TelemetryRetentionPolicy},
    llm::{LlmLogPruneReport, LlmStore},
    memory::{
        MemoryEmbedder, MemoryHotBudget, MemoryMaintenanceReport, MemoryStore,
        MemoryVaultSyncReport,
    },
};

use super::{
    doc_vault::{self, DocsRebuildReport},
    experiences::{ExperienceRebuildReport, ExperienceService},
    media_vault::{self, MediaRebuildReport},
    session_sync::SessionSyncService,
    store::MindStore,
    vault_layout::{
        detect_network_filesystem, effective_poll_interval_secs, ensure_vault_scaffold,
        is_archive_rel_path, is_private_rel_path, is_sync_conflict_filename, resolve_vault_root,
    },
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StartupReconcileReport {
    pub ran_at: String,
    pub duration_ms: u64,
    pub docs: DocsRebuildReport,
    pub experiences: ExperienceRebuildReport,
    pub memory: MemoryVaultSyncReport,
    pub memory_reembedded: usize,
    pub media: MediaRebuildReport,
}

/// Stale offline pure-web device GC policy: a browser-tab device with no live
/// connection whose `last_seen` is older than this many days is GC-eligible.
pub const STALE_WEB_DEVICE_GC_AFTER_DAYS: i64 = 14;
/// Hard per-cycle cap for the stale web-device GC so one maintenance run can
/// never turn into a long transaction (381 offline devices converge over ~2
/// cycles at 200/round, still bounded by SQLite transaction size).
pub const STALE_WEB_DEVICE_GC_MAX_PER_CYCLE: usize = 200;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MarkdownWatcherStatus {
    pub active: bool,
    pub watched_dirs: Vec<String>,
    pub last_sync_at: Option<String>,
    pub docs_synced_total: usize,
    pub experiences_synced_total: usize,
    pub memory_synced_total: usize,
    pub media_synced_total: usize,
    pub poll_active: bool,
    pub poll_interval_secs: u64,
    pub is_network_fs: bool,
    pub poll_syncs_total: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VectorHealReport {
    pub core_memory_healed: usize,
    pub experiences_healed: usize,
    pub kb_reindexed: bool,
    pub target_dim: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EnduranceMaintenanceReport {
    pub ran_at: String,
    pub duration_ms: u64,
    pub llm_logs: Option<LlmLogPruneReport>,
    pub telemetry: Option<TelemetryPruneReport>,
    pub memory: Option<MemoryMaintenanceReport>,
    pub library_wal_checkpointed: bool,
    pub session_locks_swept: usize,
    #[serde(default)]
    pub experiences_graduated: usize,
    pub experience_hits_flushed: usize,
    pub vectors: VectorHealReport,
    /// Stale offline pure-web devices removed this cycle (idempotent, capped).
    #[serde(default)]
    pub stale_web_devices_removed: usize,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EnduranceStatus {
    pub watcher: MarkdownWatcherStatus,
    pub startup_reconcile: Option<StartupReconcileReport>,
    pub last_maintenance: Option<EnduranceMaintenanceReport>,
}

/// Long-term unattended reliability & self-healing daemon for Astmora's MD-SSOT architecture:
/// 1. Startup MD Reconciliation (recovers 100% if `library.db` was deleted or `.md` edited offline)
/// 2. Live debounced OS filesystem watcher (`notify`) for external edits in `.data/{docs,experiences,memory-vault/scopes}`
/// 3. Periodic self-healing maintenance (LLM log body pruning, telemetry/memory pruning, WAL truncate,
///    idle lock sweep, experience `hits` persistence, and degraded vector self-healing).
#[derive(Clone)]
pub struct EnduranceService {
    store: MindStore,
    core_memory: MemoryStore,
    core_embedder: MemoryEmbedder,
    experiences: ExperienceService,
    session_sync: Option<SessionSyncService>,
    archive: Option<ArchiveStore>,
    llm_store: Option<LlmStore>,
    /// Optional device hub for periodic stale offline web-device GC
    /// (idempotent, capped per cycle; attached by the HTTP layer at boot).
    devices: Option<crate::devices::DeviceHub>,
    data_dir: PathBuf,
    watcher_status: Arc<Mutex<MarkdownWatcherStatus>>,
    startup_reconcile: Arc<Mutex<Option<StartupReconcileReport>>>,
    last_maintenance: Arc<RwLock<Option<EnduranceMaintenanceReport>>>,
    run_lock: Arc<AsyncMutex<()>>,
}

impl EnduranceService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: MindStore,
        core_memory: MemoryStore,
        core_embedder: MemoryEmbedder,
        experiences: ExperienceService,
        session_sync: Option<SessionSyncService>,
        archive: Option<ArchiveStore>,
        llm_store: Option<LlmStore>,
        data_dir: PathBuf,
    ) -> Self {
        Self {
            store,
            core_memory,
            core_embedder,
            experiences,
            session_sync,
            archive,
            llm_store,
            devices: None,
            data_dir,
            watcher_status: Arc::new(Mutex::new(MarkdownWatcherStatus::default())),
            startup_reconcile: Arc::new(Mutex::new(None)),
            last_maintenance: Arc::new(RwLock::new(None)),
            run_lock: Arc::new(AsyncMutex::new(())),
        }
    }

    /// Attach the device hub so the periodic maintenance daemon can run the
    /// idempotent stale offline web-device GC (`gc_stale_web_devices`).
    /// Soft-optional: cycles proceed without it when not attached.
    pub fn attach_devices(&mut self, devices: crate::devices::DeviceHub) {
        self.devices = Some(devices);
    }

    pub async fn status(&self) -> EnduranceStatus {
        let watcher = self
            .watcher_status
            .lock()
            .expect("md watcher status poisoned")
            .clone();
        let startup_reconcile = self
            .startup_reconcile
            .lock()
            .expect("startup reconcile status poisoned")
            .clone();
        let last_maintenance = self.last_maintenance.read().await.clone();
        EnduranceStatus {
            watcher,
            startup_reconcile,
            last_maintenance,
        }
    }

    /// Reconcile `vault/` (`projects/`, `work/`, `knowledge/`, `life/`, `memory/`, `media/_meta/`)
    /// into SQLite at startup. Completely content-idempotent (zero extra embedding calls when
    /// unchanged, full recovery if `library.db` was deleted or files were edited offline).
    pub async fn reconcile_on_startup(&self) -> StartupReconcileReport {
        let _guard = self.run_lock.lock().await;
        let started = Instant::now();

        let vault_root = resolve_vault_root(&self.data_dir);
        let _ = ensure_vault_scaffold(&vault_root);

        // Materialize any SQLite-only KB docs / media sidecars onto disk off the async runtime
        // before running the bidirectional disk -> SQLite reconciliation pass.
        {
            let mat_store = self.store.clone();
            let mat_data_dir = self.data_dir.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = doc_vault::materialize_existing_docs_to_disk(&mat_store, &mat_data_dir);
                let _ = media_vault::materialize_all_sidecars(&mat_store, &mat_data_dir);
            })
            .await;
        }

        let docs = doc_vault::rebuild_docs_from_disk(&self.store, &self.data_dir).await;
        let experiences = self.experiences.sync_from_disk_incremental().await;
        let media =
            media_vault::reconcile_media_from_disk(&self.store, &self.data_dir, &vault_root).await;

        // When bulk startup doc rebuild deferred remote 2560d embeddings for instant UI availability,
        // kick off batched (32-chunk) background vector backfill without blocking startup completion.
        if docs.added_or_updated > 0 && !self.store.embedder().is_local_hash() {
            let bg_store = self.store.clone();
            tokio::spawn(async move {
                match bg_store.reindex_vectors(false).await {
                    Ok(rep) => tracing::info!(
                        report = %rep,
                        "background batched KB vector backfill completed after startup rebuild"
                    ),
                    Err(err) => tracing::warn!(
                        %err,
                        "background batched KB vector backfill failed; periodic heal will retry"
                    ),
                }
            });
        }

        let (memory, memory_reembedded) = match self.core_memory.rebuild_index_from_vault() {
            Ok(rep) => {
                let reembedded = self.embed_memory_ids(&rep.changed_ids).await;
                (rep, reembedded)
            }
            Err(err) => {
                tracing::warn!(%err, "startup core memory vault reconcile failed");
                (MemoryVaultSyncReport::default(), 0)
            }
        };

        let report = StartupReconcileReport {
            ran_at: Utc::now().to_rfc3339(),
            duration_ms: started.elapsed().as_millis() as u64,
            docs,
            experiences,
            memory,
            memory_reembedded,
            media,
        };
        *self
            .startup_reconcile
            .lock()
            .expect("startup reconcile status poisoned") = Some(report.clone());
        tracing::info!(
            duration_ms = report.duration_ms,
            docs_scanned = report.docs.scanned,
            docs_changed = report.docs.added_or_updated,
            exp_scanned = report.experiences.scanned,
            exp_indexed = report.experiences.indexed,
            mem_added = report.memory.added,
            mem_updated = report.memory.updated,
            mem_reembedded = report.memory_reembedded,
            "startup markdown SSOT reconciliation completed"
        );
        report
    }

    /// Spawn a live debounced OS filesystem watcher (`notify`) over `vault/{projects,work,knowledge,life,memory,media/_meta}`
    /// plus a lightweight metadata-only mtime poller for FUSE / cloud-drive / NAS mounts where `inotify` does not fire.
    pub fn spawn_markdown_watcher(&self) {
        self.spawn_vault_poller();
        let svc = self.clone();
        tokio::spawn(async move {
            let vault_root = resolve_vault_root(&svc.data_dir);
            let _ = ensure_vault_scaffold(&vault_root);

            let recursive_targets = [
                vault_root.join("work"),
                vault_root.join("knowledge"),
                vault_root.join("life"),
                vault_root.join("_ai").join("memory"),
                vault_root.join("_ai").join("experiences"),
                media_vault::media_meta_dir(&svc.data_dir),
            ];
            for dir in &recursive_targets {
                let _ = std::fs::create_dir_all(dir);
            }
            let projects_dir = vault_root.join("projects");
            let _ = std::fs::create_dir_all(&projects_dir);

            let docs_dirty = Arc::new(AtomicBool::new(false));
            let exp_dirty = Arc::new(AtomicBool::new(false));
            let mem_dirty = Arc::new(AtomicBool::new(false));
            let media_dirty = Arc::new(AtomicBool::new(false));
            let wake = Arc::new(Notify::new());

            let v_root = vault_root.clone();
            let d_flag = docs_dirty.clone();
            let e_flag = exp_dirty.clone();
            let m_flag = mem_dirty.clone();
            let med_flag = media_dirty.clone();
            let wake_cb = wake.clone();

            let mut watcher: Option<RecommendedWatcher> =
                notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
                    let Ok(ev) = res else { return };
                    match ev.kind {
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {}
                        _ => return,
                    }
                    let mut touched = false;
                    for path in ev.paths {
                        if !is_relevant_markdown_path(&path) {
                            continue;
                        }
                        let Ok(rel_p) = path.strip_prefix(&v_root) else {
                            continue;
                        };
                        let rel = rel_p.to_string_lossy().replace('\\', "/");
                        if is_private_rel_path(&rel) || is_archive_rel_path(&rel) {
                            continue;
                        }
                        if rel.starts_with("media/_meta/") {
                            med_flag.store(true, Ordering::Release);
                            touched = true;
                        } else if rel == "_ai/memory/user.md"
                            || rel.starts_with("_ai/memory/agents/")
                            || rel.starts_with("_ai/memory/projects/")
                            || rel.starts_with("_ai/memory/scopes/")
                            || is_project_astmora_memory_rel(&rel)
                        {
                            m_flag.store(true, Ordering::Release);
                            touched = true;
                        } else if rel.starts_with("_ai/experiences/")
                            || is_project_astmora_experiences_rel(&rel)
                        {
                            e_flag.store(true, Ordering::Release);
                            touched = true;
                        } else if is_project_astmora_docs_rel(&rel)
                            || rel.starts_with("work/")
                            || rel.starts_with("knowledge/")
                            || rel.starts_with("life/")
                        {
                            d_flag.store(true, Ordering::Release);
                            touched = true;
                        }
                    }
                    if touched {
                        wake_cb.notify_one();
                    }
                })
                .ok();

            let mut watched_dirs = Vec::new();
            if let Some(ref mut rw) = watcher {
                for dir in &recursive_targets {
                    if rw.watch(dir, RecursiveMode::Recursive).is_ok() {
                        watched_dirs.push(dir.display().to_string());
                    }
                }
                for (dir, mode) in collect_project_watch_targets(&projects_dir) {
                    if rw.watch(&dir, mode).is_ok() {
                        watched_dirs.push(dir.display().to_string());
                    }
                }
            }
            {
                let mut st = svc
                    .watcher_status
                    .lock()
                    .expect("md watcher status poisoned");
                st.active = watcher.is_some() && !watched_dirs.is_empty();
                st.watched_dirs = watched_dirs.clone();
            }
            tracing::info!(
                active = watcher.is_some(),
                watched_dirs = watched_dirs.len(),
                "markdown SSOT live filesystem watcher started"
            );

            // Keep `_watcher` alive for the lifetime of this task.
            let _watcher = watcher;
            loop {
                wake.notified().await;
                // 600ms debounce settle window so editor atomic-save bursts coalesce cleanly.
                tokio::time::sleep(Duration::from_millis(600)).await;

                let run_docs = docs_dirty.swap(false, Ordering::AcqRel);
                let run_exp = exp_dirty.swap(false, Ordering::AcqRel);
                let run_mem = mem_dirty.swap(false, Ordering::AcqRel);
                let run_media = media_dirty.swap(false, Ordering::AcqRel);
                if !run_docs && !run_exp && !run_mem && !run_media {
                    continue;
                }

                let _guard = svc.run_lock.lock().await;
                let mut docs_synced = 0usize;
                let mut exp_synced = 0usize;
                let mut mem_synced = 0usize;
                let mut media_synced = 0usize;

                if run_docs {
                    let rep = doc_vault::rebuild_docs_from_disk(&svc.store, &svc.data_dir).await;
                    docs_synced = rep.added_or_updated + rep.removed;
                }
                if run_exp {
                    let rep = svc.experiences.sync_from_disk_incremental().await;
                    exp_synced = rep.indexed;
                }
                if run_mem {
                    if let Ok(rep) = svc.core_memory.rebuild_index_from_vault() {
                        let _ = svc.embed_memory_ids(&rep.changed_ids).await;
                        mem_synced = rep.added + rep.updated + rep.removed;
                    }
                }
                if run_media {
                    let vault_root = resolve_vault_root(&svc.data_dir);
                    let rep = media_vault::reconcile_media_from_disk(
                        &svc.store,
                        &svc.data_dir,
                        &vault_root,
                    )
                    .await;
                    media_synced = rep.metadata_restored + rep.files_discovered;
                }

                if docs_synced > 0 || exp_synced > 0 || mem_synced > 0 || media_synced > 0 {
                    let mut st = svc
                        .watcher_status
                        .lock()
                        .expect("md watcher status poisoned");
                    st.last_sync_at = Some(Utc::now().to_rfc3339());
                    st.docs_synced_total += docs_synced;
                    st.experiences_synced_total += exp_synced;
                    st.memory_synced_total += mem_synced;
                    st.media_synced_total += media_synced;
                    tracing::info!(
                        docs_synced,
                        exp_synced,
                        mem_synced,
                        media_synced,
                        "markdown SSOT live watcher synced external changes"
                    );
                }
            }
        });
    }

    /// Execute one complete self-healing & anti-bloat maintenance cycle:
    /// - Prune old `llm_call_logs` request/response JSON bodies (keeps telemetry + recent 100 bodies)
    /// - Prune aged archive telemetry rows (`ArchiveStore::prune_telemetry`)
    /// - Enforce hot memory budget & decay (`MemoryStore::run_maintenance`)
    /// - Truncate `library.db` SQLite WAL
    /// - Sweep idle per-session locks in `SessionSyncService`
    /// - Flush dirty experience `hits` counts back to `.data/experiences/**/*.md`
    /// - Silently self-heal missing or degraded (256d -> 2560d) vectors when remote embedder is healthy.
    pub async fn run_maintenance_cycle(&self, vacuum_db: bool) -> EnduranceMaintenanceReport {
        let _guard = self.run_lock.lock().await;
        let started = Instant::now();
        let mut notes = Vec::new();

        // 1. Prune heavy LLM call request/response JSON bodies (biggest source of DB bloat)
        let llm_logs = if let Some(ref llm_store) = self.llm_store {
            match llm_store.prune_old_call_log_bodies(100, 7, vacuum_db) {
                Ok(rep) => Some(rep),
                Err(err) => {
                    notes.push(format!("llm_call_logs prune failed: {err}"));
                    None
                }
            }
        } else {
            None
        };

        // 2. Prune aged archive telemetry (`run_events` / `kernel_metrics`) + expired ephemeral
        //    worker `chat_history` (>14d `background`/`fork`/`compact`/`review`/`coach`, keeping `main` forever)
        let telemetry = if let Some(ref archive) = self.archive {
            let retention_days =
                astmora_core::domain::ArchiveStore::ephemeral_chat_retention_days_from_env();
            match archive.prune_ephemeral_chat_history(retention_days, 5_000) {
                Ok(pruned) if pruned > 0 => {
                    notes.push(format!(
                        "ephemeral chat_history pruned: {pruned} rows (retention={retention_days}d)"
                    ));
                }
                Ok(_) => {}
                Err(err) => {
                    notes.push(format!("ephemeral chat_history prune failed: {err}"));
                }
            }
            match archive.prune_telemetry(&TelemetryRetentionPolicy::default()) {
                Ok(rep) => Some(rep),
                Err(err) => {
                    notes.push(format!("archive telemetry prune failed: {err}"));
                    None
                }
            }
        } else {
            None
        };

        // 3. Enforce hot memory budget + obsolete record retention
        let memory = match self
            .core_memory
            .run_maintenance(&MemoryHotBudget::from_env())
        {
            Ok(rep) => Some(rep),
            Err(err) => {
                notes.push(format!("core memory maintenance failed: {err}"));
                None
            }
        };

        // 4. Checkpoint & truncate `library.db` WAL so disk footprint stays flat
        let library_wal_checkpointed = {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .is_ok()
        };

        // 5. Sweep idle per-session locks to prevent unbounded HashMap growth
        let session_locks_swept = self
            .session_sync
            .as_ref()
            .map(|s| s.sweep_idle_locks())
            .unwrap_or(0);

        // 6. Run experience lifecycle metabolism (`hits >= 2` -> `verified`, `always <= 3/project`,
        //    30d 0-hit archival) and flush remaining `hits` counters to Markdown SSOT.
        let (experiences_graduated, always_demoted, stale_archived) =
            self.experiences.run_metabolism_cycle();
        if always_demoted > 0 || stale_archived > 0 {
            notes.push(format!(
                "experience metabolism: always_demoted={always_demoted}, stale_archived={stale_archived}"
            ));
        }
        let experience_hits_flushed = self.experiences.flush_hits_to_disk();

        // 7. Silent vector self-healing when high-dimensional remote embedder is reachable
        let vectors = self.heal_vectors(&mut notes).await;

        // 8. Idempotent stale offline pure-web device GC (14d+ last_seen, no
        //    live connections, never hands/control/full-disk/mesh-bound; at
        //    most STALE_WEB_DEVICE_GC_MAX_PER_CYCLE per run so the 6h daemon
        //    incrementally converges `devices_offline_count` without long
        //    transactions). No-op when no device hub is attached.
        let stale_web_devices_removed = match self.devices.as_ref() {
            Some(devices) => match devices.gc_stale_web_devices(
                STALE_WEB_DEVICE_GC_AFTER_DAYS,
                STALE_WEB_DEVICE_GC_MAX_PER_CYCLE,
            ) {
                Ok(removed) => removed,
                Err(err) => {
                    notes.push(format!("stale web device gc failed: {err}"));
                    0
                }
            },
            None => 0,
        };
        if stale_web_devices_removed > 0 {
            notes.push(format!(
                "stale web devices removed: {stale_web_devices_removed}"
            ));
        }

        let report = EnduranceMaintenanceReport {
            ran_at: Utc::now().to_rfc3339(),
            duration_ms: started.elapsed().as_millis() as u64,
            llm_logs,
            telemetry,
            memory,
            library_wal_checkpointed,
            session_locks_swept,
            experiences_graduated,
            experience_hits_flushed,
            vectors,
            stale_web_devices_removed,
            notes,
        };
        *self.last_maintenance.write().await = Some(report.clone());
        tracing::info!(
            duration_ms = report.duration_ms,
            llm_bodies_cleared = report
                .llm_logs
                .as_ref()
                .map(|r| r.bodies_cleared)
                .unwrap_or(0),
            llm_vacuumed = report
                .llm_logs
                .as_ref()
                .map(|r| r.vacuumed)
                .unwrap_or(false),
            experiences_graduated = report.experiences_graduated,
            hits_flushed = report.experience_hits_flushed,
            locks_swept = report.session_locks_swept,
            mem_vecs_healed = report.vectors.core_memory_healed,
            exp_vecs_healed = report.vectors.experiences_healed,
            kb_reindexed = report.vectors.kb_reindexed,
            "endurance self-healing maintenance cycle completed"
        );
        report
    }

    /// Lightweight metadata-only mtime poller for FUSE / cloud-drive / SMB / NFS mounts
    /// where kernel `inotify` events do not fire for remote changes.
    /// Does ZERO file reads and ZERO DB writes when `(len, mtime)` fingerprints are unchanged.
    fn spawn_vault_poller(&self) {
        let svc = self.clone();
        tokio::spawn(async move {
            let mut prev_root: Option<PathBuf> = None;
            let mut prev_fp: BTreeMap<String, (u64, i64)> = BTreeMap::new();
            let mut last_scan = Instant::now();

            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                let vault_root = resolve_vault_root(&svc.data_dir);
                let (is_net, _) = detect_network_filesystem(&vault_root);
                let interval_secs = effective_poll_interval_secs(&svc.data_dir, &vault_root);

                {
                    let mut st = svc
                        .watcher_status
                        .lock()
                        .expect("md watcher status poisoned");
                    st.is_network_fs = is_net;
                    st.poll_interval_secs = interval_secs;
                    st.poll_active = interval_secs > 0;
                }

                if interval_secs == 0 {
                    prev_root = None;
                    prev_fp.clear();
                    continue;
                }
                if prev_root.as_ref() == Some(&vault_root)
                    && last_scan.elapsed() < Duration::from_secs(interval_secs)
                {
                    continue;
                }
                last_scan = Instant::now();

                let scan_root = vault_root.clone();
                let next_fp = tokio::task::spawn_blocking(move || snapshot_vault_mtime(&scan_root))
                    .await
                    .unwrap_or_default();

                // First baseline capture (or vault path switched) — don't fire a redundant rebuild.
                if prev_root.as_ref() != Some(&vault_root) {
                    prev_root = Some(vault_root);
                    prev_fp = next_fp;
                    continue;
                }
                if next_fp == prev_fp {
                    continue;
                }

                // Determine which Vault domains changed so we only touch what actually moved.
                let mut run_docs = false;
                let mut run_exp = false;
                let mut run_mem = false;
                let mut run_media = false;
                for (rel, sig) in &next_fp {
                    if prev_fp.get(rel) != Some(sig) {
                        classify_vault_rel(
                            rel,
                            &mut run_docs,
                            &mut run_exp,
                            &mut run_mem,
                            &mut run_media,
                        );
                    }
                }
                for rel in prev_fp.keys() {
                    if !next_fp.contains_key(rel) {
                        classify_vault_rel(
                            rel,
                            &mut run_docs,
                            &mut run_exp,
                            &mut run_mem,
                            &mut run_media,
                        );
                    }
                }
                prev_fp = next_fp;

                if !run_docs && !run_exp && !run_mem && !run_media {
                    continue;
                }

                let _guard = svc.run_lock.lock().await;
                let mut docs_synced = 0usize;
                let mut exp_synced = 0usize;
                let mut mem_synced = 0usize;
                let mut media_synced = 0usize;

                if run_docs {
                    let rep = doc_vault::rebuild_docs_from_disk(&svc.store, &svc.data_dir).await;
                    docs_synced = rep.added_or_updated + rep.removed;
                }
                if run_exp {
                    let rep = svc.experiences.sync_from_disk_incremental().await;
                    exp_synced = rep.indexed;
                }
                if run_mem {
                    if let Ok(rep) = svc.core_memory.rebuild_index_from_vault() {
                        let _ = svc.embed_memory_ids(&rep.changed_ids).await;
                        mem_synced = rep.added + rep.updated + rep.removed;
                    }
                }
                if run_media {
                    let rep = media_vault::reconcile_media_from_disk(
                        &svc.store,
                        &svc.data_dir,
                        &vault_root,
                    )
                    .await;
                    media_synced = rep.metadata_restored + rep.files_discovered;
                }

                if docs_synced > 0 || exp_synced > 0 || mem_synced > 0 || media_synced > 0 {
                    let mut st = svc
                        .watcher_status
                        .lock()
                        .expect("md watcher status poisoned");
                    st.last_sync_at = Some(Utc::now().to_rfc3339());
                    st.docs_synced_total += docs_synced;
                    st.experiences_synced_total += exp_synced;
                    st.memory_synced_total += mem_synced;
                    st.media_synced_total += media_synced;
                    st.poll_syncs_total += 1;
                    tracing::info!(
                        docs_synced,
                        exp_synced,
                        mem_synced,
                        media_synced,
                        "vault mtime poller synced remote/FUSE changes"
                    );
                }
            }
        });
    }

    /// Spawn background maintenance loop: 45s after boot (initial pass), then every 6 hours.
    pub fn spawn_periodic_daemon(&self) {
        let svc = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(45)).await;
            let _ = svc.run_maintenance_cycle(false).await;
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 3600));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Skip immediate first tick since we just ran the boot pass.
            interval.tick().await;
            loop {
                interval.tick().await;
                let _ = svc.run_maintenance_cycle(false).await;
            }
        });
    }

    async fn embed_memory_ids(&self, ids: &[String]) -> usize {
        if !self.core_embedder.is_enabled() || ids.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for id in ids {
            let Ok(Some(rec)) = self.core_memory.get_record(id) else {
                continue;
            };
            if rec.status != "active" {
                continue;
            }
            if let Some(vec) = self
                .core_embedder
                .embed_text_with_timeout(&rec.content, Duration::from_secs(3))
                .await
            {
                if self
                    .core_memory
                    .upsert_vector(&rec.id, self.core_embedder.model_key(), &vec)
                    .is_ok()
                {
                    count += 1;
                }
            }
        }
        count
    }

    async fn heal_vectors(&self, notes: &mut Vec<String>) -> VectorHealReport {
        let mut rep = VectorHealReport::default();

        // A. Core Memory vector self-healing (up to 64 active records per cycle)
        if self.core_embedder.is_enabled() {
            if let Some(probe) = self
                .core_embedder
                .embed_text_with_timeout("astmora health probe", Duration::from_millis(1200))
                .await
            {
                let target_dim = probe.len();
                rep.target_dim = Some(target_dim);
                if let Ok(pending) = self.core_memory.list_active_records_needing_vector(
                    self.core_embedder.model_key(),
                    target_dim,
                    64,
                ) {
                    for (id, content) in pending {
                        if let Some(vec) = self
                            .core_embedder
                            .embed_text_with_timeout(&content, Duration::from_secs(3))
                            .await
                        {
                            if self
                                .core_memory
                                .upsert_vector(&id, self.core_embedder.model_key(), &vec)
                                .is_ok()
                            {
                                rep.core_memory_healed += 1;
                            }
                        } else {
                            notes.push("core embedder timed out mid-heal; stopping batch".into());
                            break;
                        }
                    }
                }
            }
        }

        // B. Experiences + Knowledge Base vector self-healing (upgrade degraded 256d -> remote dim)
        if !self.store.embedder().is_local_hash() {
            let probe = self.store.embedder().embed("astmora health probe").await;
            if probe.len() > 256 {
                let target_dim = probe.len();
                rep.target_dim = Some(target_dim);
                rep.experiences_healed =
                    self.experiences.heal_degraded_vectors(target_dim, 64).await;

                let model_key = self.store.embedder().model_key().to_owned();
                let has_degraded_kb = {
                    let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                    conn.query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM kb_sections s
                            JOIN kb_documents d ON d.id = s.doc_id
                            LEFT JOIN kb_vectors v ON v.section_id = s.id
                            WHERE d.status = 'active'
                              AND LOWER(d.collection_id) != 'agent-sessions'
                              AND (v.section_id IS NULL OR v.dim != ?1 OR (v.model_key != '' AND v.model_key != ?2))
                            LIMIT 1
                        )",
                        rusqlite::params![target_dim as i64, model_key],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                        != 0
                };
                if has_degraded_kb {
                    match self.store.reindex_vectors(false).await {
                        Ok(_) => rep.kb_reindexed = true,
                        Err(err) => notes.push(format!("kb vector heal failed: {err}")),
                    }
                }
            }
        }

        rep
    }
}

fn is_project_astmora_docs_rel(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.len() >= 5
        && parts[0] == "projects"
        && !parts[1].is_empty()
        && !parts[1].starts_with('.')
        && !parts[1].starts_with('_')
        && parts[2] == ".astmora"
        && parts[3] == "docs"
}

fn is_project_astmora_experiences_rel(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.len() >= 5
        && parts[0] == "projects"
        && !parts[1].is_empty()
        && !parts[1].starts_with('.')
        && !parts[1].starts_with('_')
        && parts[2] == ".astmora"
        && parts[3] == "experiences"
}

fn is_project_astmora_memory_rel(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.len() == 4
        && parts[0] == "projects"
        && !parts[1].is_empty()
        && !parts[1].starts_with('.')
        && !parts[1].starts_with('_')
        && parts[2] == ".astmora"
        && parts[3] == "memory.md"
}

/// Ignore runtime artifacts under `projects/<p>/.astmora/` (`worktrees/`, `rollback/`, logs, keys)
/// that are NOT one of the three allowlisted knowledge subpaths (`docs/`, `experiences/`, `memory.md`).
fn is_project_astmora_ignored_rel(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.len() >= 3
        && parts[0] == "projects"
        && parts[2] == ".astmora"
        && !is_project_astmora_docs_rel(rel)
        && !is_project_astmora_experiences_rel(rel)
        && !is_project_astmora_memory_rel(rel)
}

fn classify_vault_rel(
    rel: &str,
    run_docs: &mut bool,
    run_exp: &mut bool,
    run_mem: &mut bool,
    run_media: &mut bool,
) {
    if is_project_astmora_ignored_rel(rel) {
        return;
    }
    if rel.starts_with("media/")
        || rel.starts_with("inbox/")
        || rel.starts_with("work/contracts/")
        || (rel.starts_with("projects/") && rel.contains("/ui/"))
    {
        *run_media = true;
    } else if rel == "_ai/memory/user.md"
        || rel.starts_with("_ai/memory/agents/")
        || rel.starts_with("_ai/memory/projects/")
        || rel.starts_with("_ai/memory/scopes/")
        || is_project_astmora_memory_rel(rel)
    {
        *run_mem = true;
    } else if rel.starts_with("_ai/experiences/") || is_project_astmora_experiences_rel(rel) {
        *run_exp = true;
    } else if is_project_astmora_docs_rel(rel)
        || rel.starts_with("work/")
        || rel.starts_with("knowledge/")
        || rel.starts_with("life/")
    {
        *run_docs = true;
    }
}

fn snapshot_vault_mtime(vault_root: &Path) -> BTreeMap<String, (u64, i64)> {
    let mut out = BTreeMap::new();
    let roots = [
        "projects",
        "work",
        "knowledge",
        "life",
        "_ai/memory",
        "_ai/experiences",
        "media",
        "inbox",
    ];
    for sub in roots {
        let dir = vault_root.join(sub);
        if dir.is_dir() {
            walk_mtime(vault_root, &dir, 0, &mut out);
        }
    }
    out
}

fn walk_mtime(vault_root: &Path, dir: &Path, depth: usize, out: &mut BTreeMap<String, (u64, i64)>) {
    if depth > 8 || out.len() >= 25_000 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let Ok(rel_p) = path.strip_prefix(vault_root) else {
            continue;
        };
        let rel = rel_p.to_string_lossy().replace('\\', "/");
        if name == ".astmora" && rel.starts_with("projects/") && path.is_dir() {
            // Explicitly poll allowlisted per-project `.astmora` knowledge paths while skipping
            // `worktrees/`, logs, keys, and rollback artifacts.
            for sub in ["docs", "experiences"] {
                let sub_dir = path.join(sub);
                if sub_dir.is_dir() {
                    walk_mtime(vault_root, &sub_dir, depth + 2, out);
                }
            }
            let mem_file = path.join("memory.md");
            if let Ok(meta) = mem_file.metadata() {
                if meta.is_file() {
                    if let Ok(mem_rel) = mem_file.strip_prefix(vault_root) {
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        out.insert(
                            mem_rel.to_string_lossy().replace('\\', "/"),
                            (meta.len(), mtime),
                        );
                    }
                }
            }
            continue;
        }
        if name.starts_with('.')
            || name.eq_ignore_ascii_case("node_modules")
            || name.eq_ignore_ascii_case("target")
            || is_sync_conflict_filename(&name)
        {
            continue;
        }
        if is_archive_rel_path(&rel) || rel.starts_with("life/private/") || rel == "life/private" {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk_mtime(vault_root, &path, depth + 1, out);
        } else if meta.is_file() {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            out.insert(rel, (meta.len(), mtime));
        }
    }
}

fn collect_project_watch_targets(projects_dir: &Path) -> Vec<(PathBuf, RecursiveMode)> {
    let mut out = Vec::new();
    if !projects_dir.is_dir() {
        return out;
    }
    out.push((projects_dir.to_path_buf(), RecursiveMode::NonRecursive));
    let Ok(rd) = std::fs::read_dir(projects_dir) else {
        return out;
    };
    for entry in rd.filter_map(Result::ok) {
        let p_dir = entry.path();
        if !p_dir.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || name.eq_ignore_ascii_case("node_modules")
            || name.eq_ignore_ascii_case("target")
        {
            continue;
        }
        let dot_astmora = p_dir.join(".astmora");
        if dot_astmora.is_dir() {
            // Watch `.astmora` non-recursively (catches `memory.md` without watching `worktrees/`).
            out.push((dot_astmora, RecursiveMode::NonRecursive));
        }
        for sub in [".astmora/docs", ".astmora/experiences"] {
            let sub_dir = p_dir.join(sub);
            if sub_dir.is_dir() {
                out.push((sub_dir, RecursiveMode::Recursive));
            }
        }
    }
    out
}

fn is_relevant_markdown_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.starts_with('.')
        || name.ends_with(".tmp")
        || name.ends_with(".swp")
        || name.ends_with('~')
        || is_sync_conflict_filename(name)
    {
        return false;
    }
    name.ends_with(".md") || name.ends_with(".markdown")
}
