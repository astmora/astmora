pub mod bookmarks;
pub mod local;
pub mod router;
pub mod store;
pub mod store_market;

use std::path::PathBuf;

use axum::Router;
use serde::{Deserialize, Serialize};

pub use bookmarks::{
    discover_local_browser_bookmarks, parse_bookmark_file_content, DiscoveredBookmark,
    DiscoveredBookmarkSource,
};
pub use local::{discover_local_apps, launch_local_target, DiscoveredLocalApp};
pub use store::AppsStore;
pub use store_market::{
    AppStoreItem, AppStoreManager, AppStoreResponse, InstallAppStoreRequest,
    PublishAppStoreRequest, PublishAppStoreResult, UninstallAppStoreRequest,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppGroup {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppItem {
    pub id: String,
    pub group_id: String,
    pub title: String,
    pub subtitle: String,
    /// One of: "web" | "local" | "route" | "agent"
    pub kind: String,
    /// Primary URL, local app target/command/.desktop ID/URI, internal route, or agent ID.
    pub target: String,
    /// Optional Sun-Panel style LAN URL for "web" apps.
    pub lan_url: String,
    /// For "web": "embed" (workbench built-in tab/webview) | "external" (system browser).
    pub open_mode: String,
    /// "auto" | "favicon" | "image" | "lucide" | "text"
    pub icon_kind: String,
    /// Lucide icon name, emoji/letter, or image/data URL.
    pub icon_value: String,
    /// Optional hex accent color (e.g. "#07c160").
    pub accent_color: String,
    /// "all" | "linux" | "windows" | "macos"
    pub os_hint: String,
    pub pinned: bool,
    #[serde(default)]
    pub pin_to_sidebar: bool,
    pub sort_order: i64,
    pub launch_count: i64,
    pub last_launched_at: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppPrefs {
    /// "auto" | "lan" | "wan"
    pub network_mode: String,
    /// "card" | "icon"
    pub view_mode: String,
    /// "none" | "pine" | "aurora" | "midnight" | "warm" | "custom"
    pub wallpaper: String,
    pub wallpaper_url: String,
    pub wallpaper_blur: i64,
    pub card_opacity: i64,
    pub show_clock: bool,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            network_mode: "auto".to_owned(),
            view_mode: "card".to_owned(),
            wallpaper: "none".to_owned(),
            wallpaper_url: String::new(),
            wallpaper_blur: 6,
            card_opacity: 92,
            show_clock: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppsStateSnapshot {
    pub groups: Vec<AppGroup>,
    pub items: Vec<AppItem>,
    pub prefs: AppPrefs,
    pub host_os: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpsertGroupInput {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub sort_order: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpsertAppItemInput {
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub lan_url: Option<String>,
    #[serde(default)]
    pub open_mode: Option<String>,
    #[serde(default)]
    pub icon_kind: Option<String>,
    #[serde(default)]
    pub icon_value: Option<String>,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default)]
    pub os_hint: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub pin_to_sidebar: Option<bool>,
    #[serde(default)]
    pub sort_order: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdatePrefsInput {
    #[serde(default)]
    pub network_mode: Option<String>,
    #[serde(default)]
    pub view_mode: Option<String>,
    #[serde(default)]
    pub wallpaper: Option<String>,
    #[serde(default)]
    pub wallpaper_url: Option<String>,
    #[serde(default)]
    pub wallpaper_blur: Option<i64>,
    #[serde(default)]
    pub card_opacity: Option<i64>,
    #[serde(default)]
    pub show_clock: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ReorderItemEntry {
    pub id: String,
    pub group_id: String,
    pub sort_order: i64,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportBookmarkEntry {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub folder_path: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ImportBookmarksRequest {
    #[serde(default)]
    pub items: Vec<ImportBookmarkEntry>,
    #[serde(default)]
    pub group_mode: String,
    #[serde(default)]
    pub target_group_id: Option<String>,
    #[serde(default)]
    pub fallback_group_name: Option<String>,
    #[serde(default)]
    pub open_mode: Option<String>,
    #[serde(default = "default_true")]
    pub skip_duplicates: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportBookmarksResult {
    pub imported_count: usize,
    pub skipped_count: usize,
    pub created_groups: Vec<AppGroup>,
    pub state: AppsStateSnapshot,
}

#[derive(Clone)]
pub struct AppsEngine {
    pub store: AppsStore,
}

impl AppsEngine {
    pub fn open(data_dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("create apps data_dir '{}': {e}", data_dir.display()))?;
        let db_path = data_dir.join("apps.db");
        let store = AppsStore::open(&db_path)?;
        Ok(Self { store })
    }

    pub fn router(&self) -> Router {
        router::apps_router(self.clone())
    }
}

pub fn current_host_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}
