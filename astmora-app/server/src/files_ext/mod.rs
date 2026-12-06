pub mod archive;
pub mod search;
pub mod shares;
pub mod store;
pub mod webdav;

use std::path::PathBuf;

use crate::config::ConfigStore;
use store::FileMetaStore;

#[derive(Clone)]
pub struct FileWorkbench {
    pub store: FileMetaStore,
    pub workspace_root: PathBuf,
    pub data_dir: PathBuf,
    pub library_vault_root: PathBuf,
    pub config: ConfigStore,
}

impl FileWorkbench {
    pub fn open(
        data_dir: PathBuf,
        workspace_root: PathBuf,
        library_vault_root: PathBuf,
        config: ConfigStore,
    ) -> Result<Self, String> {
        let store = FileMetaStore::open(&data_dir)?;
        Ok(Self {
            store,
            workspace_root,
            data_dir,
            library_vault_root,
            config,
        })
    }
}
