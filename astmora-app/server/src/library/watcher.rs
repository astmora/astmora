use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::Utc;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use tokio::sync::{mpsc, Notify};

use super::{agents::MindAgentTeam, media_ai::analyze_pending_media, store::MindStore};

#[derive(Clone, Debug, Default, Serialize)]
pub struct WatcherStatus {
    pub active: bool,
    pub watched_dirs: usize,
    pub last_auto_sync_at: Option<String>,
    pub auto_synced_count: usize,
}

#[derive(Clone)]
pub struct MediaVaultWatcher {
    status: Arc<Mutex<WatcherStatus>>,
    reload_notify: Arc<Notify>,
    store: MindStore,
    team: Arc<MindAgentTeam>,
    vault_root: PathBuf,
}

impl MediaVaultWatcher {
    pub fn new(store: MindStore, team: Arc<MindAgentTeam>, vault_root: PathBuf) -> Self {
        Self {
            status: Arc::new(Mutex::new(WatcherStatus::default())),
            reload_notify: Arc::new(Notify::new()),
            store,
            team,
            vault_root,
        }
    }

    pub fn status(&self) -> WatcherStatus {
        self.status.lock().expect("watcher status poisoned").clone()
    }

    /// Ask the live watcher loop to re-register directory watches (e.g. after mounting/unmounting an external folder).
    pub fn notify_libraries_changed(&self) {
        self.reload_notify.notify_one();
    }

    /// Scan all libraries immediately + run privacy-gated AI indexing on newly discovered items.
    pub async fn sync_all_now(&self) -> Result<(usize, usize), String> {
        let libs = self.store.list_media_libraries()?;
        let mut total_added = 0usize;
        let mut total_updated = 0usize;
        for lib in libs {
            if Path::new(&lib.root_path).is_dir() {
                if let Ok(rep) = self
                    .store
                    .scan_media_library(&lib.id, &self.vault_root)
                    .await
                {
                    total_added += rep.added;
                    total_updated += rep.updated;
                }
            }
        }
        if total_added > 0 || total_updated > 0 {
            let _ = analyze_pending_media(&self.store, &self.team, &self.vault_root, 12).await;
            let mut st = self.status.lock().expect("watcher status poisoned");
            st.last_auto_sync_at = Some(Utc::now().to_rfc3339());
            st.auto_synced_count += total_added + total_updated;
        }
        Ok((total_added, total_updated))
    }

    /// Spawn the real-time OS filesystem watcher (`inotify` on Linux) + debounced sync + 60s NAS/FUSE fallback!
    pub fn spawn(self) {
        tokio::spawn(async move {
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<PathBuf>();

            let mut watcher: Option<RecommendedWatcher> =
                notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
                    let Ok(ev) = res else { return };
                    match ev.kind {
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {
                            for p in ev.paths {
                                let _ = ev_tx.send(p);
                            }
                        }
                        _ => {}
                    }
                })
                .ok();

            let mut watched_map: HashMap<PathBuf, String> = HashMap::new();
            let refresh_watches =
                |w: &mut Option<RecommendedWatcher>,
                 watched: &mut HashMap<PathBuf, String>,
                 store: &MindStore,
                 status: &Arc<Mutex<WatcherStatus>>| {
                    let Ok(libs) = store.list_media_libraries() else {
                        return;
                    };
                    let mut desired: HashMap<PathBuf, String> = HashMap::new();
                    for lib in libs {
                        let p = PathBuf::from(&lib.root_path);
                        if p.is_dir() {
                            desired.insert(p, lib.id);
                        }
                    }
                    if let Some(ref mut rw) = w {
                        for old in watched.keys() {
                            if !desired.contains_key(old) {
                                let _ = rw.unwatch(old);
                            }
                        }
                        for new_dir in desired.keys() {
                            if !watched.contains_key(new_dir) {
                                let _ = rw.watch(new_dir, RecursiveMode::Recursive);
                            }
                        }
                    }
                    *watched = desired;
                    let mut st = status.lock().expect("watcher status poisoned");
                    st.active = w.is_some();
                    st.watched_dirs = watched.len();
                };

            refresh_watches(&mut watcher, &mut watched_map, &self.store, &self.status);
            tracing::info!(
                active = watcher.is_some(),
                watched_dirs = watched_map.len(),
                "media vault filesystem watcher started"
            );

            let mut dirty_libs: HashSet<String> = HashSet::new();
            let mut debounce = tokio::time::interval(Duration::from_millis(1600));
            debounce.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut fallback_poll = tokio::time::interval(Duration::from_secs(60));
            fallback_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Skip immediate first fallback tick
            fallback_poll.tick().await;

            loop {
                tokio::select! {
                    Some(changed_path) = ev_rx.recv() => {
                        for (root, lib_id) in &watched_map {
                            if let Ok(rel) = changed_path.strip_prefix(root) {
                                if !is_ignorable_rel_path(rel) {
                                    dirty_libs.insert(lib_id.clone());
                                }
                            }
                        }
                    }
                    _ = self.reload_notify.notified() => {
                        refresh_watches(&mut watcher, &mut watched_map, &self.store, &self.status);
                    }
                    _ = debounce.tick() => {
                        if dirty_libs.is_empty() {
                            continue;
                        }
                        let batch: Vec<String> = dirty_libs.drain().collect();
                        let mut changed_total = 0usize;
                        for lib_id in batch {
                            if let Ok(rep) = self.store.scan_media_library(&lib_id, &self.vault_root).await {
                                changed_total += rep.added + rep.updated;
                            }
                        }
                        if changed_total > 0 {
                            tracing::info!(changed_total, "live watcher auto-synced media changes");
                            let _ = analyze_pending_media(&self.store, &self.team, &self.vault_root, 8).await;
                            let mut st = self.status.lock().expect("watcher status poisoned");
                            st.last_auto_sync_at = Some(Utc::now().to_rfc3339());
                            st.auto_synced_count += changed_total;
                        }
                    }
                    _ = fallback_poll.tick() => {
                        refresh_watches(&mut watcher, &mut watched_map, &self.store, &self.status);
                        // Gentle background catch-up for NAS/FUSE mounts & pending local_only indexing
                        let _ = self.sync_all_now().await;
                    }
                }
            }
        });
    }
}

fn is_ignorable_rel_path(rel: &Path) -> bool {
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        if s.starts_with('.') {
            return true;
        }
    }
    if let Some(ext) = rel.extension().and_then(|s| s.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if matches!(lower.as_str(), "tmp" | "part" | "crdownload" | "download") {
            return true;
        }
    }
    false
}
