//! Unified Astmora Sync Protocol v1 (`M2` + `M4`).
//!
//! Splits synchronization cleanly into two orthogonal planes:
//! - **State Sync v1 (`state.rs`)**: Record-level incremental sync with monotonic cursors,
//!   deterministic LWW conflict resolution, and 30-day tombstones for `ui_state`, `session_meta`,
//!   `plugin_kv:<id>`, and `plugin_session:<id>`. Never copies raw SQLite files.
//! - **FS Sync v1 (`fs.rs`)**: Three-way Manifest diff, `< 256 KB` inline batch transfer,
//!   `>= 256 KB` resumable binary/xfer ticket transfer, tombstones, conflict copies
//!   (`<stem>.conflict-<node>-<ts><ext>`), and cross-platform path/case-collision guards.

pub mod fs;
pub mod http;
pub mod state;

use std::path::PathBuf;

use crate::{domain::SharedSqlite, plugins::PluginRegistry};

pub use fs::{FsSyncEngine, FsSyncScopeRoots, INLINE_FILE_THRESHOLD_BYTES};
pub use state::{
    StateExchangeRequest, StateExchangeResponse, StateSyncRecord, StateSyncStore, SyncDeltaEvent,
};

#[derive(Clone)]
pub struct SyncService {
    pub state: StateSyncStore,
    pub fs: FsSyncEngine,
}

impl SyncService {
    pub fn open(
        db: SharedSqlite,
        plugin_registry: PluginRegistry,
        vault_root: PathBuf,
        data_dir: PathBuf,
        workspace_root: PathBuf,
    ) -> Result<Self, String> {
        let state = StateSyncStore::open(db.clone())?;
        let roots = FsSyncScopeRoots {
            plugin_registry,
            vault_root,
            attachments_root: data_dir.join("attachments"),
            workspace_root,
        };
        let fs = FsSyncEngine::open(db, roots, state.delta_sender())?;
        Ok(Self { state, fs })
    }
}
