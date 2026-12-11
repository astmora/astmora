use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use super::{
    bookmarks, current_host_os, AppGroup, AppItem, AppPrefs, AppsStateSnapshot,
    ImportBookmarksRequest, ImportBookmarksResult, ReorderItemEntry, UpdatePrefsInput,
    UpsertAppItemInput, UpsertGroupInput,
};

#[derive(Clone)]
pub struct AppsStore {
    conn: Arc<Mutex<Connection>>,
}

fn now_ts() -> String {
    Utc::now().to_rfc3339()
}

fn short_id(prefix: &str) -> String {
    let raw = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &raw[..10])
}

fn normalize_kind(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local" => "local".to_owned(),
        "route" => "route".to_owned(),
        "agent" => "agent".to_owned(),
        _ => "web".to_owned(),
    }
}

fn normalize_open_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "external" => "external".to_owned(),
        _ => "embed".to_owned(),
    }
}

fn normalize_icon_kind(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "favicon" => "favicon".to_owned(),
        "image" => "image".to_owned(),
        "lucide" => "lucide".to_owned(),
        "text" => "text".to_owned(),
        _ => "auto".to_owned(),
    }
}

fn normalize_os_hint(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "linux" => "linux".to_owned(),
        "windows" => "windows".to_owned(),
        "macos" => "macos".to_owned(),
        _ => "all".to_owned(),
    }
}

fn row_to_group(row: &Row<'_>) -> rusqlite::Result<AppGroup> {
    Ok(AppGroup {
        id: row.get(0)?,
        name: row.get(1)?,
        icon: row.get(2)?,
        sort_order: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn row_to_item(row: &Row<'_>) -> rusqlite::Result<AppItem> {
    let pinned_i64: i64 = row.get(12)?;
    let sidebar_i64: i64 = row.get(18)?;
    Ok(AppItem {
        id: row.get(0)?,
        group_id: row.get(1)?,
        title: row.get(2)?,
        subtitle: row.get(3)?,
        kind: row.get(4)?,
        target: row.get(5)?,
        lan_url: row.get(6)?,
        open_mode: row.get(7)?,
        icon_kind: row.get(8)?,
        icon_value: row.get(9)?,
        accent_color: row.get(10)?,
        os_hint: row.get(11)?,
        pinned: pinned_i64 != 0,
        pin_to_sidebar: sidebar_i64 != 0,
        sort_order: row.get(13)?,
        launch_count: row.get(14)?,
        last_launched_at: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

impl AppsStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path)
            .map_err(|e| format!("open apps sqlite '{}': {e}", path.display()))?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        store.seed_defaults_if_empty()?;
        Ok(store)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| format!("open memory sqlite: {e}"))?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        store.seed_defaults_if_empty()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS app_groups (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                icon TEXT NOT NULL DEFAULT 'layout-grid',
                sort_order INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS app_items (
                id TEXT PRIMARY KEY,
                group_id TEXT NOT NULL,
                title TEXT NOT NULL,
                subtitle TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL DEFAULT 'web',
                target TEXT NOT NULL,
                lan_url TEXT NOT NULL DEFAULT '',
                open_mode TEXT NOT NULL DEFAULT 'embed',
                icon_kind TEXT NOT NULL DEFAULT 'auto',
                icon_value TEXT NOT NULL DEFAULT '',
                accent_color TEXT NOT NULL DEFAULT '',
                os_hint TEXT NOT NULL DEFAULT 'all',
                pinned INTEGER NOT NULL DEFAULT 0,
                pin_to_sidebar INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0,
                launch_count INTEGER NOT NULL DEFAULT 0,
                last_launched_at TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                FOREIGN KEY (group_id) REFERENCES app_groups(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS app_prefs (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
        )
        .map_err(|e| format!("init apps schema: {e}"))?;

        // Idempotent schema migration for existing apps.db files
        let has_pin_to_sidebar = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(app_items)")
                .map_err(|e| format!("inspect app_items schema: {e}"))?;
            let cols = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| format!("read app_items columns: {e}"))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("collect app_items columns: {e}"))?;
            cols.iter().any(|c| c == "pin_to_sidebar")
        };
        if !has_pin_to_sidebar {
            conn.execute(
                "ALTER TABLE app_items ADD COLUMN pin_to_sidebar INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|e| format!("migrate app_items.pin_to_sidebar: {e}"))?;
        }
        Ok(())
    }

    fn seed_defaults_if_empty(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM app_groups", [], |row| row.get(0))
            .map_err(|e| format!("count app_groups: {e}"))?;
        if count > 0 {
            return Ok(());
        }

        let now = now_ts();
        let groups = [
            ("grp_daily", "常用应用", "sparkles", 0_i64),
            ("grp_web", "常用网页", "globe", 1_i64),
            ("grp_workspace", "工作台与服务", "server", 2_i64),
        ];
        for (id, name, icon, order) in groups {
            conn.execute(
                "INSERT INTO app_groups (id, name, icon, sort_order, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, icon, order, now, now],
            )
            .map_err(|e| format!("seed group {id}: {e}"))?;
        }

        struct SeedItem<'a> {
            id: &'a str,
            group: &'a str,
            title: &'a str,
            subtitle: &'a str,
            kind: &'a str,
            target: &'a str,
            lan_url: &'a str,
            open_mode: &'a str,
            icon_kind: &'a str,
            icon_value: &'a str,
            accent: &'a str,
            pinned: i64,
            order: i64,
        }

        let items = [
            SeedItem {
                id: "app_vscode",
                group: "grp_daily",
                title: "VS Code",
                subtitle: "本地代码编辑器 · 一键拉起",
                kind: "local",
                target: "code",
                lan_url: "",
                open_mode: "external",
                icon_kind: "lucide",
                icon_value: "code",
                accent: "#007acc",
                pinned: 1,
                order: 0,
            },
            SeedItem {
                id: "app_github",
                group: "grp_web",
                title: "GitHub",
                subtitle: "代码仓库与 Issue",
                kind: "web",
                target: "https://github.com/",
                lan_url: "",
                open_mode: "embed",
                icon_kind: "auto",
                icon_value: "",
                accent: "#6e7681",
                pinned: 1,
                order: 0,
            },
            SeedItem {
                id: "app_local_dev",
                group: "grp_web",
                title: "本地开发预览",
                subtitle: "本地 Web 服务与调试预览",
                kind: "web",
                target: "http://127.0.0.1:3000/",
                lan_url: "",
                open_mode: "embed",
                icon_kind: "lucide",
                icon_value: "globe",
                accent: "#0ea5e9",
                pinned: 0,
                order: 1,
            },
            SeedItem {
                id: "app_files",
                group: "grp_workspace",
                title: "文件工作区",
                subtitle: "在线编辑与云盘",
                kind: "route",
                target: "/files",
                lan_url: "",
                open_mode: "embed",
                icon_kind: "lucide",
                icon_value: "folder",
                accent: "#20744a",
                pinned: 0,
                order: 0,
            },
            SeedItem {
                id: "app_projects",
                group: "grp_workspace",
                title: "项目管理",
                subtitle: "看板、列表与甘特",
                kind: "route",
                target: "/projects",
                lan_url: "",
                open_mode: "embed",
                icon_kind: "lucide",
                icon_value: "folder-kanban",
                accent: "#3b82f6",
                pinned: 0,
                order: 1,
            },
            SeedItem {
                id: "app_library",
                group: "grp_workspace",
                title: "资料库",
                subtitle: "记忆、知识库与媒资",
                kind: "route",
                target: "/library",
                lan_url: "",
                open_mode: "embed",
                icon_kind: "lucide",
                icon_value: "book-open",
                accent: "#8b5cf6",
                pinned: 0,
                order: 2,
            },
            SeedItem {
                id: "app_moralink",
                group: "grp_workspace",
                title: "MoraLink 控制台",
                subtitle: "零信任跨端设备与内网",
                kind: "web",
                target: "http://127.0.0.1:16889",
                lan_url: "http://127.0.0.1:16889",
                open_mode: "embed",
                icon_kind: "lucide",
                icon_value: "radar",
                accent: "#10b981",
                pinned: 1,
                order: 3,
            },
        ];

        for item in items {
            conn.execute(
                r#"
                INSERT INTO app_items (
                    id, group_id, title, subtitle, kind, target, lan_url, open_mode,
                    icon_kind, icon_value, accent_color, os_hint, pinned, sort_order,
                    launch_count, last_launched_at, created_at, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                    ?9, ?10, ?11, 'all', ?12, ?13,
                    0, '', ?14, ?15
                )
                "#,
                params![
                    item.id,
                    item.group,
                    item.title,
                    item.subtitle,
                    item.kind,
                    item.target,
                    item.lan_url,
                    item.open_mode,
                    item.icon_kind,
                    item.icon_value,
                    item.accent,
                    item.pinned,
                    item.order,
                    now,
                    now
                ],
            )
            .map_err(|e| format!("seed item {}: {e}", item.id))?;
        }

        let default_prefs = AppPrefs::default();
        let prefs_json =
            serde_json::to_string(&default_prefs).map_err(|e| format!("serialize prefs: {e}"))?;
        conn.execute(
            "INSERT OR REPLACE INTO app_prefs (key, value_json, updated_at) VALUES ('workspace', ?1, ?2)",
            params![prefs_json, now],
        )
        .map_err(|e| format!("seed prefs: {e}"))?;

        Ok(())
    }

    pub fn snapshot(&self) -> Result<AppsStateSnapshot, String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let groups = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, icon, sort_order, created_at, updated_at FROM app_groups ORDER BY sort_order ASC, created_at ASC",
                )
                .map_err(|e| format!("prepare groups: {e}"))?;
            let rows = stmt
                .query_map([], row_to_group)
                .map_err(|e| format!("query groups: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("collect groups: {e}"))?
        };
        let items = {
            let mut stmt = conn
                .prepare(
                    r#"
                    SELECT id, group_id, title, subtitle, kind, target, lan_url, open_mode,
                           icon_kind, icon_value, accent_color, os_hint, pinned, sort_order,
                           launch_count, last_launched_at, created_at, updated_at, pin_to_sidebar
                    FROM app_items
                    ORDER BY sort_order ASC, created_at ASC
                    "#,
                )
                .map_err(|e| format!("prepare items: {e}"))?;
            let rows = stmt
                .query_map([], row_to_item)
                .map_err(|e| format!("query items: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("collect items: {e}"))?
        };
        let prefs_raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_prefs WHERE key = 'workspace'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("read prefs: {e}"))?;
        let prefs = prefs_raw
            .and_then(|s| serde_json::from_str::<AppPrefs>(&s).ok())
            .unwrap_or_default();

        Ok(AppsStateSnapshot {
            groups,
            items,
            prefs,
            host_os: current_host_os().to_owned(),
        })
    }

    pub fn update_prefs(&self, input: UpdatePrefsInput) -> Result<AppPrefs, String> {
        let mut current = self.snapshot()?.prefs;
        if let Some(mode) = input.network_mode {
            current.network_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "lan" => "lan".to_owned(),
                "wan" => "wan".to_owned(),
                _ => "auto".to_owned(),
            };
        }
        if let Some(mode) = input.view_mode {
            current.view_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "icon" => "icon".to_owned(),
                _ => "card".to_owned(),
            };
        }
        if let Some(wp) = input.wallpaper {
            current.wallpaper = match wp.trim().to_ascii_lowercase().as_str() {
                "pine" | "aurora" | "midnight" | "warm" | "custom" => {
                    wp.trim().to_ascii_lowercase()
                }
                _ => "none".to_owned(),
            };
        }
        if let Some(url) = input.wallpaper_url {
            current.wallpaper_url = url.trim().chars().take(2048).collect();
        }
        if let Some(blur) = input.wallpaper_blur {
            current.wallpaper_blur = blur.clamp(0, 24);
        }
        if let Some(opacity) = input.card_opacity {
            current.card_opacity = opacity.clamp(45, 100);
        }
        if let Some(show_clock) = input.show_clock {
            current.show_clock = show_clock;
        }
        let now = now_ts();
        let json_str =
            serde_json::to_string(&current).map_err(|e| format!("serialize prefs: {e}"))?;
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        conn.execute(
            "INSERT OR REPLACE INTO app_prefs (key, value_json, updated_at) VALUES ('workspace', ?1, ?2)",
            params![json_str, now],
        )
        .map_err(|e| format!("save prefs: {e}"))?;
        Ok(current)
    }

    pub fn create_group(&self, input: UpsertGroupInput) -> Result<AppGroup, String> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err("分组名称不能为空".to_owned());
        }
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let next_order: i64 = input.sort_order.unwrap_or_else(|| {
            conn.query_row(
                "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM app_groups",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0)
        });
        let id = short_id("grp");
        let icon = input
            .icon
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("layout-grid")
            .to_owned();
        let now = now_ts();
        conn.execute(
            "INSERT INTO app_groups (id, name, icon, sort_order, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, icon, next_order, now, now],
        )
        .map_err(|e| format!("insert group: {e}"))?;
        Ok(AppGroup {
            id,
            name: name.to_owned(),
            icon,
            sort_order: next_order,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update_group(&self, id: &str, input: UpsertGroupInput) -> Result<AppGroup, String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let mut existing: AppGroup = conn
            .query_row(
                "SELECT id, name, icon, sort_order, created_at, updated_at FROM app_groups WHERE id = ?1",
                params![id],
                row_to_group,
            )
            .optional()
            .map_err(|e| format!("read group: {e}"))?
            .ok_or_else(|| "分组不存在".to_owned())?;

        let next_name = input.name.trim();
        if !next_name.is_empty() {
            existing.name = next_name.to_owned();
        }
        if let Some(icon) = input
            .icon
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            existing.icon = icon.to_owned();
        }
        if let Some(order) = input.sort_order {
            existing.sort_order = order;
        }
        existing.updated_at = now_ts();
        conn.execute(
            "UPDATE app_groups SET name = ?1, icon = ?2, sort_order = ?3, updated_at = ?4 WHERE id = ?5",
            params![
                existing.name,
                existing.icon,
                existing.sort_order,
                existing.updated_at,
                id
            ],
        )
        .map_err(|e| format!("update group: {e}"))?;
        Ok(existing)
    }

    pub fn delete_group(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let group_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM app_groups", [], |row| row.get(0))
            .map_err(|e| format!("count groups: {e}"))?;
        if group_count <= 1 {
            return Err("至少需要保留一个分组".to_owned());
        }
        // Move orphaned items to the first remaining group so user data is never silently wiped
        let fallback_group: Option<String> = conn
            .query_row(
                "SELECT id FROM app_groups WHERE id != ?1 ORDER BY sort_order ASC, created_at ASC LIMIT 1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("find fallback group: {e}"))?;
        if let Some(fallback_id) = fallback_group {
            conn.execute(
                "UPDATE app_items SET group_id = ?1, updated_at = ?2 WHERE group_id = ?3",
                params![fallback_id, now_ts(), id],
            )
            .map_err(|e| format!("reassign items before group delete: {e}"))?;
        }
        let changed = conn
            .execute("DELETE FROM app_groups WHERE id = ?1", params![id])
            .map_err(|e| format!("delete group: {e}"))?;
        if changed == 0 {
            return Err("分组不存在".to_owned());
        }
        Ok(())
    }

    pub fn reorder_groups(&self, ordered_ids: &[String]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin tx reorder groups: {e}"))?;
        let now = now_ts();
        for (idx, id) in ordered_ids.iter().enumerate() {
            tx.execute(
                "UPDATE app_groups SET sort_order = ?1, updated_at = ?2 WHERE id = ?3",
                params![idx as i64, now, id],
            )
            .map_err(|e| format!("update group order: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("commit group order: {e}"))?;
        Ok(())
    }

    pub fn create_item(&self, input: UpsertAppItemInput) -> Result<AppItem, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("应用名称不能为空".to_owned());
        }
        let target = input.target.trim();
        if target.is_empty() {
            return Err("启动地址或目标不能为空".to_owned());
        }

        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let group_id = if !input.group_id.trim().is_empty() {
            let candidate = input.group_id.trim().to_owned();
            let exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM app_groups WHERE id = ?1",
                    params![candidate],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| format!("check group: {e}"))?;
            exists.ok_or_else(|| "目标分组不存在".to_owned())?
        } else {
            conn.query_row(
                "SELECT id FROM app_groups ORDER BY sort_order ASC, created_at ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("default group: {e}"))?
            .ok_or_else(|| "请先创建应用分组".to_owned())?
        };

        let kind = normalize_kind(input.kind.as_deref().unwrap_or("web"));
        let open_mode = if kind == "local" {
            "external".to_owned()
        } else {
            normalize_open_mode(input.open_mode.as_deref().unwrap_or("embed"))
        };
        let subtitle = input.subtitle.unwrap_or_default().trim().to_owned();
        let lan_url = input.lan_url.unwrap_or_default().trim().to_owned();
        let icon_kind = normalize_icon_kind(input.icon_kind.as_deref().unwrap_or("auto"));
        let icon_value = input.icon_value.unwrap_or_default().trim().to_owned();
        let accent_color = input.accent_color.unwrap_or_default().trim().to_owned();
        let os_hint = normalize_os_hint(input.os_hint.as_deref().unwrap_or("all"));
        let pinned = input.pinned.unwrap_or(false);
        let pin_to_sidebar = input.pin_to_sidebar.unwrap_or(false);
        let sort_order = input.sort_order.unwrap_or_else(|| {
            conn.query_row(
                "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM app_items WHERE group_id = ?1",
                params![group_id],
                |row| row.get(0),
            )
            .unwrap_or(0)
        });
        let id = short_id("app");
        let now = now_ts();

        conn.execute(
            r#"
            INSERT INTO app_items (
                id, group_id, title, subtitle, kind, target, lan_url, open_mode,
                icon_kind, icon_value, accent_color, os_hint, pinned, pin_to_sidebar, sort_order,
                launch_count, last_launched_at, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                0, '', ?16, ?17
            )
            "#,
            params![
                id,
                group_id,
                title,
                subtitle,
                kind,
                target,
                lan_url,
                open_mode,
                icon_kind,
                icon_value,
                accent_color,
                os_hint,
                if pinned { 1_i64 } else { 0_i64 },
                if pin_to_sidebar { 1_i64 } else { 0_i64 },
                sort_order,
                now,
                now
            ],
        )
        .map_err(|e| format!("insert app item: {e}"))?;

        Ok(AppItem {
            id,
            group_id,
            title: title.to_owned(),
            subtitle,
            kind,
            target: target.to_owned(),
            lan_url,
            open_mode,
            icon_kind,
            icon_value,
            accent_color,
            os_hint,
            pinned,
            pin_to_sidebar,
            sort_order,
            launch_count: 0,
            last_launched_at: String::new(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update_item(&self, id: &str, input: UpsertAppItemInput) -> Result<AppItem, String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let mut existing: AppItem = conn
            .query_row(
                r#"
                SELECT id, group_id, title, subtitle, kind, target, lan_url, open_mode,
                       icon_kind, icon_value, accent_color, os_hint, pinned, sort_order,
                       launch_count, last_launched_at, created_at, updated_at, pin_to_sidebar
                FROM app_items WHERE id = ?1
                "#,
                params![id],
                row_to_item,
            )
            .optional()
            .map_err(|e| format!("read item: {e}"))?
            .ok_or_else(|| "应用不存在".to_owned())?;

        if !input.group_id.trim().is_empty() {
            let gid = input.group_id.trim().to_owned();
            let exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM app_groups WHERE id = ?1",
                    params![gid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| format!("check group: {e}"))?;
            if exists.is_none() {
                return Err("目标分组不存在".to_owned());
            }
            existing.group_id = gid;
        }
        if !input.title.trim().is_empty() {
            existing.title = input.title.trim().to_owned();
        }
        if let Some(sub) = input.subtitle {
            existing.subtitle = sub.trim().to_owned();
        }
        if let Some(kind) = input.kind {
            existing.kind = normalize_kind(&kind);
        }
        if !input.target.trim().is_empty() {
            existing.target = input.target.trim().to_owned();
        }
        if let Some(lan) = input.lan_url {
            existing.lan_url = lan.trim().to_owned();
        }
        if let Some(mode) = input.open_mode {
            existing.open_mode = normalize_open_mode(&mode);
        }
        if let Some(ik) = input.icon_kind {
            existing.icon_kind = normalize_icon_kind(&ik);
        }
        if let Some(iv) = input.icon_value {
            existing.icon_value = iv.trim().to_owned();
        }
        if let Some(ac) = input.accent_color {
            existing.accent_color = ac.trim().to_owned();
        }
        if let Some(os) = input.os_hint {
            existing.os_hint = normalize_os_hint(&os);
        }
        if let Some(pinned) = input.pinned {
            existing.pinned = pinned;
        }
        if let Some(pin_to_sidebar) = input.pin_to_sidebar {
            existing.pin_to_sidebar = pin_to_sidebar;
        }
        if let Some(order) = input.sort_order {
            existing.sort_order = order;
        }
        existing.updated_at = now_ts();

        conn.execute(
            r#"
            UPDATE app_items SET
                group_id = ?1, title = ?2, subtitle = ?3, kind = ?4, target = ?5,
                lan_url = ?6, open_mode = ?7, icon_kind = ?8, icon_value = ?9,
                accent_color = ?10, os_hint = ?11, pinned = ?12, pin_to_sidebar = ?13,
                sort_order = ?14, updated_at = ?15
            WHERE id = ?16
            "#,
            params![
                existing.group_id,
                existing.title,
                existing.subtitle,
                existing.kind,
                existing.target,
                existing.lan_url,
                existing.open_mode,
                existing.icon_kind,
                existing.icon_value,
                existing.accent_color,
                existing.os_hint,
                if existing.pinned { 1_i64 } else { 0_i64 },
                if existing.pin_to_sidebar { 1_i64 } else { 0_i64 },
                existing.sort_order,
                existing.updated_at,
                id
            ],
        )
        .map_err(|e| format!("update item: {e}"))?;
        Ok(existing)
    }

    pub fn delete_item(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let changed = conn
            .execute("DELETE FROM app_items WHERE id = ?1", params![id])
            .map_err(|e| format!("delete item: {e}"))?;
        if changed == 0 {
            return Err("应用不存在".to_owned());
        }
        Ok(())
    }

    pub fn record_launch(&self, id: &str) -> Result<AppItem, String> {
        let conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let now = now_ts();
        let changed = conn
            .execute(
                "UPDATE app_items SET launch_count = launch_count + 1, last_launched_at = ?1, updated_at = ?2 WHERE id = ?3",
                params![now, now, id],
            )
            .map_err(|e| format!("record launch: {e}"))?;
        if changed == 0 {
            return Err("应用不存在".to_owned());
        }
        conn.query_row(
            r#"
            SELECT id, group_id, title, subtitle, kind, target, lan_url, open_mode,
                   icon_kind, icon_value, accent_color, os_hint, pinned, sort_order,
                   launch_count, last_launched_at, created_at, updated_at, pin_to_sidebar
            FROM app_items WHERE id = ?1
            "#,
            params![id],
            row_to_item,
        )
        .map_err(|e| format!("read launched item: {e}"))
    }

    pub fn reorder_items(&self, entries: &[ReorderItemEntry]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin tx reorder items: {e}"))?;
        let now = now_ts();
        for entry in entries {
            tx.execute(
                "UPDATE app_items SET group_id = ?1, sort_order = ?2, updated_at = ?3 WHERE id = ?4",
                params![entry.group_id, entry.sort_order, now, entry.id],
            )
            .map_err(|e| format!("reorder item {}: {e}", entry.id))?;
        }
        tx.commit().map_err(|e| format!("commit item order: {e}"))?;
        Ok(())
    }

    pub fn import_bookmarks(
        &self,
        req: ImportBookmarksRequest,
    ) -> Result<ImportBookmarksResult, String> {
        if req.items.is_empty() {
            return Err("请选择至少一条书签后再导入".to_owned());
        }
        if req.items.len() > 2000 {
            return Err("单次最多支持导入 2000 条书签，请分批勾选导入".to_owned());
        }

        let single_mode = req.group_mode.trim().eq_ignore_ascii_case("single");
        let open_mode = normalize_open_mode(req.open_mode.as_deref().unwrap_or("embed"));
        let fallback_group_name = req
            .fallback_group_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("浏览器书签")
            .to_owned();

        let mut imported_count = 0usize;
        let mut skipped_count = 0usize;
        let mut created_groups = Vec::new();

        {
            let mut conn = self.conn.lock().map_err(|e| format!("lock apps db: {e}"))?;
            let tx = conn
                .transaction()
                .map_err(|e| format!("begin tx import bookmarks: {e}"))?;

            let mut group_ids_by_name: HashMap<String, String> = HashMap::new();
            let mut valid_group_ids: HashSet<String> = HashSet::new();
            let mut first_group_id: Option<String> = None;
            let mut next_group_order: i64 = 0;

            {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, name, sort_order FROM app_groups ORDER BY sort_order ASC, created_at ASC",
                    )
                    .map_err(|e| format!("prepare existing groups: {e}"))?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    })
                    .map_err(|e| format!("query existing groups: {e}"))?;
                for row in rows {
                    let (id, name, sort_order) =
                        row.map_err(|e| format!("read existing group: {e}"))?;
                    if first_group_id.is_none() {
                        first_group_id = Some(id.clone());
                    }
                    valid_group_ids.insert(id.clone());
                    group_ids_by_name
                        .entry(name.trim().to_ascii_lowercase())
                        .or_insert(id);
                    next_group_order = next_group_order.max(sort_order + 1);
                }
            }

            let single_target_group_id = if single_mode {
                let candidate = req
                    .target_group_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| first_group_id.clone())
                    .ok_or_else(|| "请先创建目标分组".to_owned())?;
                if !valid_group_ids.contains(&candidate) {
                    return Err("目标分组不存在".to_owned());
                }
                Some(candidate)
            } else {
                None
            };

            let mut existing_urls: HashSet<String> = HashSet::new();
            {
                let mut stmt = tx
                    .prepare("SELECT target FROM app_items WHERE kind = 'web'")
                    .map_err(|e| format!("prepare existing urls: {e}"))?;
                let rows = stmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(|e| format!("query existing urls: {e}"))?;
                for row in rows {
                    let target = row.map_err(|e| format!("read existing url: {e}"))?;
                    if let Some(norm) = bookmarks::normalize_bookmark_url(&target) {
                        existing_urls.insert(bookmarks::bookmark_dedup_key(&norm));
                    } else if !target.trim().is_empty() {
                        existing_urls.insert(bookmarks::bookmark_dedup_key(&target));
                    }
                }
            }

            let mut next_item_order_by_group: HashMap<String, i64> = HashMap::new();
            {
                let mut stmt = tx
                    .prepare(
                        "SELECT group_id, COALESCE(MAX(sort_order), -1) FROM app_items GROUP BY group_id",
                    )
                    .map_err(|e| format!("prepare group item order: {e}"))?;
                let rows = stmt
                    .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
                    .map_err(|e| format!("query group item order: {e}"))?;
                for row in rows {
                    let (gid, max_ord) = row.map_err(|e| format!("read group item order: {e}"))?;
                    next_item_order_by_group.insert(gid, max_ord + 1);
                }
            }

            let now = now_ts();

            for entry in req.items {
                let Some(url) = bookmarks::normalize_bookmark_url(&entry.url) else {
                    skipped_count += 1;
                    continue;
                };
                let dedup_key = bookmarks::bookmark_dedup_key(&url);
                if req.skip_duplicates && existing_urls.contains(&dedup_key) {
                    skipped_count += 1;
                    continue;
                }

                let group_id = if let Some(ref target_gid) = single_target_group_id {
                    target_gid.clone()
                } else {
                    let folder_raw = entry.folder.trim();
                    let group_name = if folder_raw.is_empty() {
                        fallback_group_name.as_str()
                    } else {
                        folder_raw
                    };
                    let key = group_name.to_ascii_lowercase();
                    if let Some(existing_gid) = group_ids_by_name.get(&key) {
                        existing_gid.clone()
                    } else {
                        let gid = short_id("grp");
                        let sort_order = next_group_order;
                        next_group_order += 1;
                        tx.execute(
                            "INSERT INTO app_groups (id, name, icon, sort_order, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![gid, group_name, "bookmark", sort_order, now, now],
                        )
                        .map_err(|e| format!("insert bookmark group '{}': {e}", group_name))?;
                        let group = AppGroup {
                            id: gid.clone(),
                            name: group_name.to_owned(),
                            icon: "bookmark".to_owned(),
                            sort_order,
                            created_at: now.clone(),
                            updated_at: now.clone(),
                        };
                        created_groups.push(group);
                        group_ids_by_name.insert(key, gid.clone());
                        gid
                    }
                };

                let host = bookmarks::extract_bookmark_host(&url);
                let raw_title = entry.title.trim();
                let title = if raw_title.is_empty() {
                    host.clone()
                } else {
                    raw_title.to_owned()
                };
                let path_parts: Vec<&str> = entry
                    .folder_path
                    .split('/')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                let subtitle = if path_parts.len() >= 3 {
                    let leaf = path_parts.last().copied().unwrap_or("");
                    if leaf.is_empty() {
                        host
                    } else {
                        format!("{host} · {leaf}")
                    }
                } else {
                    host
                };

                let order_slot = next_item_order_by_group.entry(group_id.clone()).or_insert(0);
                let sort_order = *order_slot;
                *order_slot += 1;

                let id = short_id("app");
                tx.execute(
                    r#"
                    INSERT INTO app_items (
                        id, group_id, title, subtitle, kind, target, lan_url, open_mode,
                        icon_kind, icon_value, accent_color, os_hint, pinned, sort_order,
                        launch_count, last_launched_at, created_at, updated_at
                    ) VALUES (
                        ?1, ?2, ?3, ?4, 'web', ?5, '', ?6,
                        'auto', '', '', 'all', 0, ?7,
                        0, '', ?8, ?9
                    )
                    "#,
                    params![id, group_id, title, subtitle, url, open_mode, sort_order, now, now],
                )
                .map_err(|e| format!("insert bookmark item '{}': {e}", title))?;

                existing_urls.insert(dedup_key);
                imported_count += 1;
            }

            tx.commit()
                .map_err(|e| format!("commit imported bookmarks: {e}"))?;
        }

        let state = self.snapshot()?;
        Ok(ImportBookmarksResult {
            imported_count,
            skipped_count,
            created_groups,
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_defaults_and_supports_full_crud() {
        let store = AppsStore::open_in_memory().expect("open memory apps store");
        let snap = store.snapshot().expect("snapshot");
        assert_eq!(snap.groups.len(), 3);
        assert!(snap.items.iter().any(|item| item.id == "app_github"));

        let grp = store
            .create_group(UpsertGroupInput {
                name: "自建服务".into(),
                icon: Some("server".into()),
                sort_order: None,
            })
            .expect("create group");
        let created = store
            .create_item(UpsertAppItemInput {
                group_id: grp.id.clone(),
                title: "NAS 管理".into(),
                subtitle: Some("群晖控制台".into()),
                kind: Some("web".into()),
                target: "https://nas.example.com".into(),
                lan_url: Some("http://192.168.1.10:5000".into()),
                open_mode: Some("embed".into()),
                ..Default::default()
            })
            .expect("create item");
        assert_eq!(created.lan_url, "http://192.168.1.10:5000");

        let launched = store.record_launch(&created.id).expect("record launch");
        assert_eq!(launched.launch_count, 1);

        let prefs = store
            .update_prefs(UpdatePrefsInput {
                network_mode: Some("lan".into()),
                view_mode: Some("icon".into()),
                wallpaper: Some("aurora".into()),
                ..Default::default()
            })
            .expect("update prefs");
        assert_eq!(prefs.network_mode, "lan");
        assert_eq!(prefs.view_mode, "icon");
        assert_eq!(prefs.wallpaper, "aurora");

        store
            .delete_group(&grp.id)
            .expect("delete group moves items safely");
        let after = store.snapshot().expect("snapshot after delete");
        assert!(after.items.iter().any(|item| item.id == created.id));
    }

    #[test]
    fn import_bookmarks_creates_folder_groups_and_skips_duplicates() {
        use super::super::ImportBookmarkEntry;

        let store = AppsStore::open_in_memory().expect("open memory apps store");
        let initial = store.snapshot().expect("initial");
        let first_group_id = initial.groups[0].id.clone();

        // Import in `by_folder` mode: skips existing GitHub URL, rejects javascript:,
        // reuses matching group if same name, and creates new groups for new folders.
        let res = store
            .import_bookmarks(ImportBookmarksRequest {
                items: vec![
                    ImportBookmarkEntry {
                        title: "GitHub Duplicate".into(),
                        url: "https://github.com/".into(),
                        folder: "研发工具".into(),
                        folder_path: "书签栏 / 研发工具".into(),
                    },
                    ImportBookmarkEntry {
                        title: "XSS".into(),
                        url: "javascript:alert(1)".into(),
                        folder: "研发工具".into(),
                        folder_path: "书签栏 / 研发工具".into(),
                    },
                    ImportBookmarkEntry {
                        title: "Rust 官网".into(),
                        url: "https://www.rust-lang.org/".into(),
                        folder: "研发工具".into(),
                        folder_path: "书签栏 / 研发工具".into(),
                    },
                    ImportBookmarkEntry {
                        title: "Docs".into(),
                        url: "https://docs.rs/tokio".into(),
                        folder: "研发工具".into(),
                        folder_path: "书签栏 / 研发工具 / 异步".into(),
                    },
                    ImportBookmarkEntry {
                        title: "Linear Duplicate In Same Batch".into(),
                        url: "https://www.rust-lang.org".into(),
                        folder: "研发工具".into(),
                        folder_path: "书签栏 / 研发工具".into(),
                    },
                ],
                group_mode: "by_folder".into(),
                target_group_id: None,
                fallback_group_name: Some("浏览器书签".into()),
                open_mode: Some("embed".into()),
                skip_duplicates: true,
            })
            .expect("import by folder");

        assert_eq!(res.imported_count, 2);
        assert_eq!(res.skipped_count, 3);
        assert_eq!(res.created_groups.len(), 1);
        assert_eq!(res.created_groups[0].name, "研发工具");
        let docs_item = res
            .state
            .items
            .iter()
            .find(|i| i.title == "Docs")
            .expect("Docs imported");
        assert_eq!(docs_item.subtitle, "docs.rs · 异步");
        assert_eq!(docs_item.open_mode, "embed");

        // Import in `single` mode targeting existing group
        let res_single = store
            .import_bookmarks(ImportBookmarksRequest {
                items: vec![ImportBookmarkEntry {
                    title: "MDN".into(),
                    url: "https://developer.mozilla.org/".into(),
                    folder: "IgnoredFolder".into(),
                    folder_path: "书签栏 / IgnoredFolder".into(),
                }],
                group_mode: "single".into(),
                target_group_id: Some(first_group_id.clone()),
                fallback_group_name: None,
                open_mode: Some("embed".into()),
                skip_duplicates: true,
            })
            .expect("import single");
        assert_eq!(res_single.imported_count, 1);
        assert!(res_single.created_groups.is_empty());
        let mdn = res_single
            .state
            .items
            .iter()
            .find(|i| i.title == "MDN")
            .expect("MDN imported");
        assert_eq!(mdn.group_id, first_group_id);
    }

    #[test]
    fn pin_to_sidebar_persists_on_create_and_update() {
        let store = AppsStore::open_in_memory().expect("open memory apps store");
        let initial = store.snapshot().expect("initial");
        let group_id = initial.groups[0].id.clone();

        let created = store
            .create_item(UpsertAppItemInput {
                group_id,
                title: "Grafana".into(),
                target: "https://grafana.example.com".into(),
                pin_to_sidebar: Some(true),
                ..Default::default()
            })
            .expect("create sidebar-pinned item");
        assert!(created.pin_to_sidebar);

        let updated = store
            .update_item(
                &created.id,
                UpsertAppItemInput {
                    pin_to_sidebar: Some(false),
                    ..Default::default()
                },
            )
            .expect("unpin from sidebar");
        assert!(!updated.pin_to_sidebar);

        let snap = store.snapshot().expect("snapshot");
        let found = snap
            .items
            .iter()
            .find(|i| i.id == created.id)
            .expect("item exists");
        assert!(!found.pin_to_sidebar);
    }
}
