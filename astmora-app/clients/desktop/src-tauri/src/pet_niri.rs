//! Optional niri placement: Wayland deliberately has no absolute window API.
//! Only windows belonging to this process, with exact pet titles, are moved.
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::WebviewWindow;

#[derive(Deserialize)]
struct Window {
    id: u64,
    pid: Option<u32>,
    title: Option<String>,
    app_id: Option<String>,
    workspace_id: Option<u64>,
    layout: Layout,
}

#[derive(Deserialize)]
struct Layout {
    tile_pos_in_workspace_view: Option<[f64; 2]>,
    window_size: [f64; 2],
}

fn request(value: Value) -> Option<Value> {
    let mut socket = UnixStream::connect(std::env::var_os("NIRI_SOCKET")?).ok()?;
    socket
        .set_read_timeout(Some(Duration::from_millis(200)))
        .ok()?;
    socket
        .set_write_timeout(Some(Duration::from_millis(200)))
        .ok()?;
    writeln!(socket, "{value}").ok()?;
    let mut line = String::new();
    BufReader::new(socket).read_line(&mut line).ok()?;
    serde_json::from_str::<Value>(&line)
        .ok()?
        .get("Ok")
        .cloned()
}

fn ours(window: &Window, title: &str) -> bool {
    window.pid == Some(std::process::id())
        && window.app_id.as_deref() == Some("astmora-desktop-tauri")
        && window.title.as_deref() == Some(title)
}

// Logical output coordinates; tail position is relative to the bubble body.
fn placement(
    pet: [f64; 2],
    pet_width: f64,
    size: [f64; 2],
    area: [f64; 2],
) -> (f64, f64, f64, bool) {
    let anchor = pet[0] + pet_width / 2.0;
    let x = (anchor - size[0] + 72.0).clamp(0.0, (area[0] - size[0]).max(0.0));
    let below = pet[1] + 65.0 < size[1];
    let desired_y = if below {
        pet[1] + 180.0
    } else {
        pet[1] - size[1] + 65.0
    };
    let y = desired_y.clamp(0.0, (area[1] - size[1]).max(0.0));
    let tail = (anchor - x - 22.0).clamp(24.0, (size[0] - 64.0).max(24.0));
    (x, y, tail, below)
}

fn align(chat: &WebviewWindow) -> Option<()> {
    let windows: Vec<Window> =
        serde_json::from_value(request(json!("Windows"))?.get("Windows")?.clone()).ok()?;
    let pet = windows.iter().find(|w| ours(w, "小牛 · Astmora 桌宠"))?;
    let bubble = windows.iter().find(|w| ours(w, "和小牛聊聊 · Astmora"))?;
    let position = pet.layout.tile_pos_in_workspace_view?;
    let workspace = pet.workspace_id?;
    let workspaces = request(json!("Workspaces"))?;
    let output = workspaces
        .get("Workspaces")?
        .as_array()?
        .iter()
        .find(|w| w.get("id").and_then(Value::as_u64) == Some(workspace))?
        .get("output")?
        .as_str()?;
    let outputs = request(json!("Outputs"))?;
    let logical = outputs.get("Outputs")?.get(output)?.get("logical")?;
    let area = [
        logical.get("width")?.as_f64()?,
        logical.get("height")?.as_f64()?,
    ];
    if bubble.workspace_id != Some(workspace) {
        request(
            json!({"Action":{"MoveWindowToWorkspace":{"window_id":bubble.id,"reference":{"Id":workspace},"focus":false}}}),
        )?;
    }
    let (x, y, tail, below) = placement(
        position,
        pet.layout.window_size[0],
        bubble.layout.window_size,
        area,
    );
    // Absolute move coordinates are work-area-relative, while IPC layout
    // coordinates include panel offsets. Relative deltas avoid that mismatch.
    let current = bubble.layout.tile_pos_in_workspace_view?;
    request(
        json!({"Action":{"MoveFloatingWindow":{"id":bubble.id,"x":{"AdjustFixed":x-current[0]},"y":{"AdjustFixed":y-current[1]}}}}),
    )?;
    chat.eval(format!(
        "document.documentElement.style.setProperty('--tail-left', '{tail}px'); document.documentElement.dataset.tail = '{}';",
        if below { "top" } else { "bottom" }
    )).ok()?;
    Some(())
}

pub fn align_after_show(chat: WebviewWindow) {
    if std::env::var_os("NIRI_SOCKET").is_none()
        || std::env::var("GDK_BACKEND").is_ok_and(|v| v == "x11")
    {
        return;
    }
    // Mapping is asynchronous. Bounded retry runs off the UI thread; no shell,
    // persistent polling, external dependency, or manipulation of other apps.
    tauri::async_runtime::spawn_blocking(move || {
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(40));
            if !chat.is_visible().unwrap_or(false) || align(&chat).is_some() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubble_follows_a_moved_pet_and_points_at_its_head() {
        assert_eq!(
            placement([1860.0, 891.0], 210.0, [340.0, 300.0], [2194.0, 1234.0]),
            (1697.0, 656.0, 246.0, false)
        );
        assert_eq!(
            placement([900.0, 600.0], 210.0, [340.0, 300.0], [2194.0, 1234.0]),
            (737.0, 365.0, 246.0, false)
        );
    }

    #[test]
    fn flips_below_at_top_and_clamps_tail_at_left_edge() {
        assert_eq!(
            placement([10.0, 20.0], 210.0, [340.0, 300.0], [2194.0, 1234.0]),
            (0.0, 200.0, 93.0, true)
        );
    }

    #[test]
    fn matching_title_from_another_process_is_not_ours() {
        let window = Window {
            id: 1,
            pid: Some(std::process::id() + 1),
            title: Some("小牛 · Astmora 桌宠".into()),
            app_id: Some("astmora-desktop-tauri".into()),
            workspace_id: Some(2),
            layout: Layout {
                tile_pos_in_workspace_view: Some([0.0, 0.0]),
                window_size: [210.0, 224.0],
            },
        };
        assert!(!ours(&window, "小牛 · Astmora 桌宠"));
    }
}
