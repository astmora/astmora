use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use crossterm::execute;
use futures::StreamExt;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Padding, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::cli::{self, ReplyWatch};
use crate::editor::{self, Draft};
use crate::history;
use crate::markdown::{render_body, wrap_text};
use crate::modals::{
    draw_palette, draw_picker, draw_slash_popup, draw_welcome, matching_slashes, shorten_home,
    truncate_width, Palette, PaletteAction, Picker, SlashSpec,
};
use crate::theme::*;

const TEXT_WIDTH: usize = 120;

/// How many rows the input box may grow to before it scrolls.
const MAX_EDITOR_ROWS: u16 = 8;

/// The columns the prompt takes in the input box.
const PROMPT_WIDTH: u16 = 2;

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const THINK_FRAMES: &[&str] = &["✦", "✧", "✶", "✳"];

struct Note {
    who: String,
    text: String,
    trace: Option<Trace>,
    arguments: Option<String>,
    summary: Option<String>,
    diff: Option<cli::DiffBlock>,
    output: Option<String>,
    stream: Option<String>,
    at: Option<String>,
    device: Option<String>,
    expanded: Option<bool>,
    compaction: bool,
}

impl Note {
    fn plain(who: &str, text: String) -> Self {
        Self {
            who: who.to_owned(),
            text,
            trace: None,
            arguments: None,
            summary: None,
            diff: None,
            output: None,
            stream: None,
            at: None,
            device: None,
            expanded: None,
            compaction: false,
        }
    }

    fn step(text: String, trace: Trace) -> Self {
        Self {
            who: String::new(),
            text,
            trace: Some(trace),
            arguments: None,
            summary: None,
            diff: None,
            output: None,
            stream: None,
            at: None,
            device: None,
            expanded: None,
            compaction: false,
        }
    }

    fn answer(who: &str, key: String, text: String) -> Self {
        Self {
            who: who.to_owned(),
            text,
            trace: None,
            arguments: None,
            summary: None,
            diff: None,
            output: None,
            stream: Some(key),
            at: Some(now_hhmm()),
            device: None,
            expanded: None,
            compaction: false,
        }
    }

    fn compacted(text: String) -> Self {
        Self {
            who: String::new(),
            text,
            trace: None,
            arguments: None,
            summary: None,
            diff: None,
            output: None,
            stream: None,
            at: None,
            device: None,
            expanded: None,
            compaction: true,
        }
    }
}

struct Trace {
    key: String,
    state: cli::StepState,
}

#[derive(Debug, PartialEq, Eq)]
enum UiEffect {
    SetMouse(bool),
    CopyOsc52(String),
}

struct Screen {
    base: String,
    mode: cli::ConnectionMode,
    device: String,
    workspace: Option<PathBuf>,
    target_device: Option<String>,
    local_acp_names: Vec<String>,
    agent: Option<String>,
    session: Option<String>,
    notes: Vec<Note>,
    draft: Draft,
    scroll: u16,
    follow: bool,
    busy: bool,
    watch: Option<ReplyWatch>,
    turn: u64,
    picking: Option<Picker>,
    palette: Option<Palette>,
    loading_agents: bool,
    view_rows: u16,
    chat_area: Rect,
    jump_pill: Option<Rect>,
    note_ranges: Vec<(usize, usize, usize)>,
    show_sidebar: bool,
    expand_steps: bool,
    mouse_capture: bool,
    slash_selected: usize,
    slash_dismissed: bool,
    tick: u64,
    turn_started_at: Option<Instant>,
    pending: Option<Outbound>,
    switch_mode: Option<(cli::ConnectionMode, String)>,
    switch_host: Option<String>,
    typewriter: Vec<(String, String)>,
    history: History,
    quit_hint: Option<Instant>,
    quit: bool,
    effects: Vec<UiEffect>,
}

/// The lines the user sent before, and where we are in them.
struct History {
    lines: Vec<String>,
    at: Option<usize>,
    saved: String,
    path: Option<PathBuf>,
}

impl History {
    fn load() -> Self {
        Self {
            lines: history::load(),
            at: None,
            saved: String::new(),
            path: history::path(),
        }
    }

    /// A history that is not written down.
    #[cfg(test)]
    fn empty() -> Self {
        Self {
            lines: Vec::new(),
            at: None,
            saved: String::new(),
            path: None,
        }
    }

    /// The line before the one in the box.
    fn previous(&mut self, draft: &mut Draft) {
        if self.lines.is_empty() {
            return;
        }
        let next = match self.at {
            Some(at) => match at.checked_sub(1) {
                Some(next) => next,
                None => return,
            },
            None => {
                self.saved = draft.text.clone();
                self.lines.len() - 1
            }
        };
        self.at = Some(next);
        draft.set_text(&self.lines[next]);
    }

    /// The line after the one in the box.
    fn next(&mut self, draft: &mut Draft) {
        let Some(at) = self.at else {
            return;
        };
        if at + 1 < self.lines.len() {
            self.at = Some(at + 1);
            draft.set_text(&self.lines[at + 1]);
        } else {
            self.at = None;
            let saved = self.saved.clone();
            draft.set_text(&saved);
        }
    }

    /// Remember a line that was sent.
    fn remember(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        self.at = None;
        if self.lines.last().map(|last| last == line).unwrap_or(false) {
            return;
        }
        self.lines.push(line.to_owned());
        if self.lines.len() > history::MAX_LINES {
            self.lines.remove(0);
        }
        if let Some(path) = &self.path {
            history::push_to(path, line);
        }
    }

    /// The line in the box was changed, so the walk through the lines ends here.
    fn reset(&mut self) {
        self.at = None;
        self.saved = String::new();
    }
}

enum Outbound {
    Agents,
    Timeline,
    Stop,
    Acp {
        agent: Option<String>,
        mode: Option<String>,
        model: Option<String>,
    },
    Device(Option<String>),
    Web(cli::WebAction),
    Pair,
    Host(Option<String>),
    Say(String),
}

pub enum TuiExit {
    Quit,
    SwitchMode {
        mode: cli::ConnectionMode,
        base: String,
    },
    SwitchHost(String),
}

pub async fn run(
    mut socket: cli::Socket,
    device: String,
    base: &str,
    mode: cli::ConnectionMode,
    agent: Option<String>,
    session: Option<String>,
    node_host: astmora_hands::NodeHost,
) -> Result<TuiExit, String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("对话屏幕要在交互式终端里打开".into());
    }
    let workspace = node_host.workspace();
    let local_acp_names: Vec<String> = node_host
        .local_acp_agents()
        .into_iter()
        .filter(|a| a.available)
        .map(|a| a.id)
        .collect();
    let (node_out_tx, mut node_out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let reaper = node_host.acp().spawn_idle_reaper();
    let mut screen = Screen {
        base: base.to_owned(),
        mode,
        device,
        workspace: workspace.clone(),
        target_device: None,
        local_acp_names,
        agent,
        session,
        notes: Vec::new(),
        draft: Draft::default(),
        scroll: 0,
        follow: true,
        busy: false,
        watch: None,
        turn: 0,
        picking: None,
        palette: None,
        loading_agents: false,
        view_rows: 1,
        chat_area: Rect::default(),
        jump_pill: None,
        note_ranges: Vec::new(),
        show_sidebar: true,
        expand_steps: false,
        mouse_capture: true,
        slash_selected: 0,
        slash_dismissed: false,
        tick: 0,
        turn_started_at: None,
        pending: None,
        switch_mode: None,
        switch_host: None,
        typewriter: Vec::new(),
        history: History::load(),
        quit_hint: None,
        quit: false,
        effects: Vec::new(),
    };
    let mut terminal = ratatui::init();
    enter_tui(screen.mouse_capture);
    let mut events = EventStream::new();
    if screen.agent.is_none() {
        if let Err(error) = request_agents(&mut socket, &mut screen).await {
            leave_tui();
            reaper.abort();
            node_host.shutdown().await;
            return Err(error);
        }
    } else {
        screen.pending = Some(Outbound::Timeline);
    }
    let mut raw = true;
    let result = 'screen: loop {
        flush_effects(&mut screen.effects);
        if let Err(error) = terminal.draw(|frame| draw(frame, &mut screen)) {
            break 'screen Err(format!("画面没有画出来：{error}"));
        }
        let open_shell = tokio::select! {
            Some(out_text) = node_out_rx.recv() => {
                use futures::SinkExt;
                let _ = socket.send(tokio_tungstenite::tungstenite::Message::Text(out_text)).await;
                false
            }
            incoming = socket.next() => {
                let handled = handle_node_frame(&node_host, &node_out_tx, &incoming);
                if !handled && on_socket(&mut screen, incoming) {
                    break 'screen Err("连接中途断开".into());
                }
                false
            }
            event = events.next() => on_input(&mut screen, event),
            _ = tokio::time::sleep(Duration::from_millis(30)) => {
                screen.tick = screen.tick.wrapping_add(1);
                screen.advance_typewriter(6);
                false
            }
        };
        flush_effects(&mut screen.effects);
        if open_shell {
            leave_tui();
            raw = false;
            let shell = tokio::task::spawn_blocking(|| crate::shell::run(None));
            tokio::pin!(shell);
            let finished = loop {
                tokio::select! {
                    finished = &mut shell => break finished,
                    Some(out_text) = node_out_rx.recv() => {
                        use futures::SinkExt;
                        let _ = socket.send(tokio_tungstenite::tungstenite::Message::Text(out_text)).await;
                    }
                    incoming = socket.next() => {
                        let handled = handle_node_frame(&node_host, &node_out_tx, &incoming);
                        if !handled && on_socket(&mut screen, incoming) {
                            break 'screen Err("连接中途断开".into());
                        }
                    }
                }
            };
            terminal = ratatui::init();
            enter_tui(screen.mouse_capture);
            raw = true;
            events = EventStream::new();
            match finished {
                Ok(Err(error)) => screen.say("", error),
                Err(error) => screen.say("", format!("壳子没有跑起来：{error}")),
                Ok(Ok(())) => {}
            }
        }
        if let Some(action) = screen.pending.take() {
            if let Err(error) = send_action(&mut socket, &mut screen, action).await {
                screen.say("", error);
            }
        }
        if let Some((next_mode, next_base)) = screen.switch_mode.take() {
            break 'screen Ok(TuiExit::SwitchMode {
                mode: next_mode,
                base: next_base,
            });
        }
        if let Some(target_host) = screen.switch_host.take() {
            break 'screen Ok(TuiExit::SwitchHost(target_host));
        }
        if screen.quit {
            break 'screen Ok(TuiExit::Quit);
        }
    };
    if raw {
        leave_tui();
    }
    reaper.abort();
    node_host.shutdown().await;
    result
}

fn enter_tui(mouse: bool) {
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    if mouse {
        let _ = execute!(io::stdout(), EnableMouseCapture);
    }
}

fn leave_tui() {
    let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
}

fn flush_effects(effects: &mut Vec<UiEffect>) {
    for effect in effects.drain(..) {
        match effect {
            UiEffect::SetMouse(enable) => {
                if enable {
                    let _ = execute!(io::stdout(), EnableMouseCapture);
                } else {
                    let _ = execute!(io::stdout(), DisableMouseCapture);
                }
            }
            UiEffect::CopyOsc52(text) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
                let _ = write!(io::stdout(), "\x1b]52;c;{encoded}\x07");
                let _ = io::stdout().flush();
            }
        }
    }
}

fn handle_node_frame(
    node_host: &astmora_hands::NodeHost,
    node_out_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    incoming: &Option<
        Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
    >,
) -> bool {
    let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) = incoming else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    node_host.handle_frame(&value, node_out_tx.clone())
}

async fn request_agents(socket: &mut cli::Socket, screen: &mut Screen) -> Result<(), String> {
    screen.loading_agents = true;
    cli::send_frame(
        socket,
        serde_json::json!({
            "type": "fetch_agents_request",
            "requestId": "agents",
        }),
    )
    .await
}

fn on_socket(
    screen: &mut Screen,
    incoming: Option<
        Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>,
    >,
) -> bool {
    let text = match incoming {
        Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => text.to_string(),
        Some(Ok(_)) => return false,
        Some(Err(_)) | None => return true,
    };
    let value = match cli::session_frame(&text) {
        Ok(Some(value)) => value,
        Ok(None) => return false,
        Err(error) => {
            screen.say("", error);
            screen.quit = true;
            return false;
        }
    };
    if let Some(result) = cli::agents_in(&value) {
        screen.loading_agents = false;
        match result {
            Ok(agents) if agents.is_empty() => screen.say("", "没有智能体".into()),
            Ok(agents) => {
                let selected = screen
                    .agent
                    .as_deref()
                    .and_then(|current| agents.iter().position(|(id, _, _)| id == current))
                    .unwrap_or(0);
                screen.picking = Some(Picker {
                    agents,
                    filter: String::new(),
                    selected,
                    current: screen.agent.clone(),
                });
            }
            Err(error) => screen.say("", error),
        }
        return false;
    }
    if take_cancel(screen, &value) {
        return false;
    }
    if let Some(summary) = cli::format_acp_response(&value) {
        if let Some(target) = value
            .get("message")
            .and_then(|m| m.get("payload"))
            .and_then(|p| p.get("targetDevice"))
            .and_then(serde_json::Value::as_str)
        {
            screen.target_device = (!target.is_empty()).then(|| target.to_owned());
        }
        screen.say("", summary);
        return false;
    }
    if let Some((target_update, summary)) = cli::format_target_response(&value) {
        if let Some(next_target) = target_update {
            screen.target_device = next_target;
        }
        screen.say("", summary);
        return false;
    }
    if let Some(summary) = cli::format_devices_response(&value) {
        screen.say("", summary);
        return false;
    }
    if take_timeline(screen, &value) {
        return false;
    }
    let Some(agent) = screen.agent.clone() else {
        return false;
    };
    if screen.session.is_none() {
        if let Some(session) = cli::stream_started_session(&agent, &value) {
            screen.session = Some(session);
        }
    }
    if !cli::stream_matches_session(screen.session.as_deref(), &value) {
        return false;
    }
    if let Some(step) = cli::turn_step(&agent, &value) {
        screen.apply_step(step);
    }
    if let Some((round, text)) = cli::answer_delta(&agent, &value) {
        screen.append_answer(&agent, round, text);
    }
    let Some(watch) = screen.watch.as_mut() else {
        return false;
    };
    if let Some(result) = cli::push_reply(watch, &value) {
        screen.busy = false;
        screen.watch = None;
        screen.turn_started_at = None;
        match result {
            Ok(text) => {
                screen.finish_thinking();
                screen.settle_answer(&agent, text);
            }
            Err(error) => {
                screen.fail_thinking();
                screen.say("", error);
            }
        }
    }
    false
}

fn on_input(screen: &mut Screen, event: Option<Result<Event, io::Error>>) -> bool {
    let event = match event {
        Some(Ok(event)) => event,
        Some(Err(error)) => {
            screen.say("", format!("没有读到按键：{error}"));
            return false;
        }
        None => {
            screen.quit = true;
            return false;
        }
    };
    match event {
        Event::Key(key) => on_key(screen, key),
        Event::Mouse(mouse) => {
            on_mouse(screen, mouse);
            false
        }
        Event::Paste(text) => {
            screen.history.reset();
            screen.slash_dismissed = false;
            on_paste(screen, &text);
            clamp_slash_selection(screen);
            false
        }
        _ => false,
    }
}

fn on_mouse(screen: &mut Screen, mouse: MouseEvent) {
    if screen.picking.is_some() || screen.palette.is_some() {
        match mouse.kind {
            MouseEventKind::ScrollUp => move_active_modal(screen, true),
            MouseEventKind::ScrollDown => move_active_modal(screen, false),
            _ => {}
        }
        return;
    }
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if in_rect(mouse.column, mouse.row, screen.chat_area) {
                screen.follow = false;
                screen.scroll = screen.scroll.saturating_sub(3);
            }
        }
        MouseEventKind::ScrollDown => {
            if in_rect(mouse.column, mouse.row, screen.chat_area) {
                screen.scroll = screen.scroll.saturating_add(3);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(pill) = screen.jump_pill {
                if in_rect(mouse.column, mouse.row, pill) {
                    screen.follow = true;
                    screen.scroll = u16::MAX;
                    return;
                }
            }
            if in_rect(mouse.column, mouse.row, screen.chat_area) {
                let target_line = (screen.scroll as usize)
                    + (mouse.row.saturating_sub(screen.chat_area.y) as usize);
                if let Some(&(note_idx, _, _)) = screen
                    .note_ranges
                    .iter()
                    .find(|&&(_, start, end)| target_line >= start && target_line < end)
                {
                    if let Some(note) = screen.notes.get_mut(note_idx) {
                        if note.trace.is_some() {
                            let cur = note.expanded.unwrap_or(screen.expand_steps);
                            note.expanded = Some(!cur);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn move_active_modal(screen: &mut Screen, up: bool) {
    if let Some(palette) = screen.palette.as_mut() {
        let len = palette.filtered().len();
        if len > 0 {
            palette.selected = if up {
                palette.selected.saturating_sub(1)
            } else {
                (palette.selected + 1).min(len - 1)
            };
        }
        return;
    }
    if let Some(picker) = screen.picking.as_mut() {
        let len = picker.filtered_indices().len();
        if len > 0 {
            picker.selected = if up {
                picker.selected.saturating_sub(1)
            } else {
                (picker.selected + 1).min(len - 1)
            };
        }
    }
}

fn in_rect(x: u16, y: u16, rect: Rect) -> bool {
    x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

/// One key press. It returns true when the shell should take over the screen.
fn on_key(screen: &mut Screen, key: KeyEvent) -> bool {
    if key.kind == KeyEventKind::Release {
        return false;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if control && matches!(key.code, KeyCode::Char('c')) {
        return quit_again(screen);
    }
    if screen.palette.is_some() {
        return on_palette_key(screen, key.code);
    }
    if screen.picking.is_some() {
        on_picker_key(screen, key.code);
        return false;
    }
    if control {
        match key.code {
            KeyCode::Char('k') | KeyCode::Char('p') => {
                screen.palette = Some(Palette::new());
                return false;
            }
            KeyCode::Char('b') => {
                screen.show_sidebar = !screen.show_sidebar;
                return false;
            }
            KeyCode::Char('o') => {
                toggle_expand_all(screen);
                return false;
            }
            KeyCode::Char('y') => {
                copy_last(screen, false);
                return false;
            }
            KeyCode::Char('l') => {
                clear_notes(screen);
                return false;
            }
            KeyCode::Left => {
                screen.draft.word_left();
                return false;
            }
            KeyCode::Right => {
                screen.draft.word_right();
                return false;
            }
            _ => {
                on_control(screen, key.code);
                return false;
            }
        }
    }
    if alt {
        match key.code {
            KeyCode::Enter => {
                screen.draft.newline();
                screen.slash_dismissed = false;
                return false;
            }
            KeyCode::Left => {
                screen.draft.word_left();
                return false;
            }
            KeyCode::Right => {
                screen.draft.word_right();
                return false;
            }
            KeyCode::Char('k') => {
                screen.draft.kill_to_end();
                screen.slash_dismissed = false;
                clamp_slash_selection(screen);
                return false;
            }
            _ => {}
        }
    }

    let slash_matches = slash_matches_if_open(screen);
    if !slash_matches.is_empty() {
        match key.code {
            KeyCode::Up => {
                screen.slash_selected = screen.slash_selected.saturating_sub(1);
                return false;
            }
            KeyCode::Down => {
                screen.slash_selected =
                    (screen.slash_selected + 1).min(slash_matches.len().saturating_sub(1));
                return false;
            }
            KeyCode::Tab => {
                let idx = screen.slash_selected.min(slash_matches.len() - 1);
                screen.draft.set_text(slash_matches[idx].cmd);
                clamp_slash_selection(screen);
                return false;
            }
            KeyCode::Enter if !shift => {
                let idx = screen.slash_selected.min(slash_matches.len() - 1);
                screen.draft.set_text(slash_matches[idx].cmd);
                return submit(screen);
            }
            KeyCode::Esc => {
                screen.slash_dismissed = true;
                return false;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Enter => {
            if shift {
                screen.draft.newline();
                screen.slash_dismissed = false;
            } else {
                return submit(screen);
            }
        }
        KeyCode::Esc => {
            if screen.busy {
                screen.pending = Some(Outbound::Stop);
            }
        }
        KeyCode::Backspace => {
            screen.draft.backspace();
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        KeyCode::Delete => {
            screen.draft.delete();
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        KeyCode::Left => screen.draft.left(),
        KeyCode::Right => screen.draft.right(),
        KeyCode::Home => screen.draft.home(),
        KeyCode::End => screen.draft.end(),
        KeyCode::Up => walk(screen, true),
        KeyCode::Down => walk(screen, false),
        KeyCode::PageUp => {
            screen.follow = false;
            screen.scroll = screen.scroll.saturating_sub(screen.view_rows);
        }
        KeyCode::PageDown => screen.scroll = screen.scroll.saturating_add(screen.view_rows),
        KeyCode::Char(ch) => {
            screen.history.reset();
            screen.draft.insert(ch);
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        _ => {}
    }
    false
}

/// The control keys that edit the line.
fn on_control(screen: &mut Screen, code: KeyCode) {
    match code {
        KeyCode::Char('a') => screen.draft.home(),
        KeyCode::Char('e') => screen.draft.end(),
        KeyCode::Char('u') => {
            screen.draft.kill_to_start();
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        KeyCode::Char('w') => {
            screen.draft.delete_word();
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        KeyCode::Char('d') => {
            screen.draft.delete();
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        KeyCode::Char('h') => {
            screen.draft.backspace();
            screen.slash_dismissed = false;
            clamp_slash_selection(screen);
        }
        _ => {}
    }
}

fn slash_matches_if_open(screen: &Screen) -> Vec<&'static SlashSpec> {
    if screen.picking.is_some() || screen.palette.is_some() || screen.slash_dismissed {
        return Vec::new();
    }
    matching_slashes(&screen.draft.text)
}

fn clamp_slash_selection(screen: &mut Screen) {
    let count = matching_slashes(&screen.draft.text).len();
    if count == 0 {
        screen.slash_selected = 0;
    } else if screen.slash_selected >= count {
        screen.slash_selected = count - 1;
    }
}

/// Pasted text lands in the box with one line break per line.
fn on_paste(screen: &mut Screen, text: &str) {
    for ch in text.chars() {
        match ch {
            '\r' => continue,
            '\n' => screen.draft.newline(),
            _ => screen.draft.insert(ch),
        }
    }
}

/// Ctrl+C closes the screen on the second press, not on the first.
fn quit_again(screen: &mut Screen) -> bool {
    let now = Instant::now();
    let again = screen
        .quit_hint
        .map(|hint| now.duration_since(hint) < Duration::from_secs(2))
        .unwrap_or(false);
    if again {
        screen.quit = true;
    } else {
        screen.quit_hint = Some(now);
        screen.say("", "再按一次 Ctrl+C 退出".into());
    }
    false
}

/// Up and down walk the lines that were sent before, or the transcript.
fn walk(screen: &mut Screen, up: bool) {
    if screen.history.at.is_some() {
        if up {
            screen.history.previous(&mut screen.draft);
        } else {
            screen.history.next(&mut screen.draft);
        }
        return;
    }
    if screen.draft.text.contains('\n') {
        if up {
            screen.draft.up();
        } else {
            screen.draft.down();
        }
        return;
    }
    if up && screen.draft.text.is_empty() {
        screen.history.previous(&mut screen.draft);
        return;
    }
    if up {
        screen.follow = false;
        screen.scroll = screen.scroll.saturating_sub(1);
    } else {
        screen.scroll = screen.scroll.saturating_add(1);
    }
}

fn take_cancel(screen: &mut Screen, value: &serde_json::Value) -> bool {
    let Some(message) = value.get("message") else {
        return false;
    };
    if message.get("type").and_then(serde_json::Value::as_str) != Some("cancel_agent_response") {
        return false;
    }
    let was_busy = screen.busy;
    screen.busy = false;
    screen.watch = None;
    screen.turn_started_at = None;
    screen.fail_thinking();
    let error = message
        .get("payload")
        .and_then(|item| item.get("error"))
        .and_then(serde_json::Value::as_str)
        .filter(|error| !error.is_empty());
    if let Some(error) = error {
        screen.say("", error.to_owned());
    } else if was_busy {
        screen.say("", "已停下".into());
    }
    true
}

fn take_timeline(screen: &mut Screen, value: &serde_json::Value) -> bool {
    let Some(agent) = screen.agent.clone() else {
        return false;
    };
    let Some(result) = cli::timeline_entries(value, &agent) else {
        return false;
    };
    match result {
        Ok(items) => {
            if let Some(session) = cli::timeline_session(value) {
                screen.session = Some(session);
            }
            screen.notes.clear();
            screen.note_ranges.clear();
            screen.typewriter.clear();
            for item in items {
                match item {
                    cli::HistoryItem::User { text, device, at } => {
                        let mut note = Note::plain("你", text);
                        note.device = device;
                        note.at = format_iso_hhmm(at.as_deref());
                        screen.notes.push(note);
                    }
                    cli::HistoryItem::Assistant { text, at } => {
                        let mut note = Note::plain(&agent, text);
                        note.at = format_iso_hhmm(at.as_deref());
                        screen.notes.push(note);
                    }
                    cli::HistoryItem::Tool {
                        id,
                        label,
                        summary,
                        state,
                        arguments,
                        diff,
                        output,
                        at,
                    } => {
                        screen.apply_step(cli::TurnStep::Tool {
                            id: id.clone(),
                            label,
                            summary,
                            state,
                            arguments,
                            diff,
                            output,
                        });
                        if let Some(note) = screen.trace_mut(&id) {
                            note.at = format_iso_hhmm(at.as_deref());
                        }
                    }
                    cli::HistoryItem::Compaction { text, at } => {
                        let mut note = Note::compacted(text);
                        note.at = format_iso_hhmm(at.as_deref());
                        screen.notes.push(note);
                    }
                }
            }
            if screen.follow {
                screen.scroll = u16::MAX;
            }
        }
        Err(error) => screen.say("", error),
    }
    true
}

fn on_picker_key(screen: &mut Screen, code: KeyCode) {
    let Some(picker) = screen.picking.as_mut() else {
        return;
    };
    let indices = picker.filtered_indices();
    match code {
        KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
        KeyCode::Down => {
            if !indices.is_empty() {
                picker.selected = (picker.selected + 1).min(indices.len() - 1);
            }
        }
        KeyCode::Backspace => {
            picker.filter.pop();
            picker.selected = 0;
        }
        KeyCode::Char(ch) => {
            picker.filter.push(ch);
            picker.selected = 0;
        }
        KeyCode::Enter => {
            if let Some(&agent_idx) = indices.get(picker.selected) {
                if let Some(agent) = picker.agents.get(agent_idx) {
                    let id = agent.0.clone();
                    screen.agent = Some(id);
                    screen.picking = None;
                    screen.notes.clear();
                    screen.note_ranges.clear();
                    screen.typewriter.clear();
                    screen.session = None;
                    screen.follow = true;
                    screen.scroll = 0;
                    screen.pending = Some(Outbound::Timeline);
                }
            }
        }
        KeyCode::Esc => {
            if screen.agent.is_some() {
                screen.picking = None;
            } else {
                screen.quit = true;
            }
        }
        _ => {}
    }
}

fn on_palette_key(screen: &mut Screen, code: KeyCode) -> bool {
    let Some(palette) = screen.palette.as_mut() else {
        return false;
    };
    let items = palette.filtered();
    match code {
        KeyCode::Esc => {
            screen.palette = None;
            false
        }
        KeyCode::Up => {
            palette.selected = palette.selected.saturating_sub(1);
            false
        }
        KeyCode::Down => {
            if !items.is_empty() {
                palette.selected = (palette.selected + 1).min(items.len() - 1);
            }
            false
        }
        KeyCode::Backspace => {
            palette.query.pop();
            palette.selected = 0;
            false
        }
        KeyCode::Char(ch) => {
            palette.query.push(ch);
            palette.selected = 0;
            false
        }
        KeyCode::Enter => {
            let chosen = items.get(palette.selected).map(|item| item.action);
            screen.palette = None;
            if let Some(action) = chosen {
                return run_palette_action(screen, action);
            }
            false
        }
        _ => false,
    }
}

fn run_palette_action(screen: &mut Screen, action: PaletteAction) -> bool {
    match action {
        PaletteAction::SwitchAgent => {
            screen.pending = Some(Outbound::Agents);
            false
        }
        PaletteAction::ToggleExpand => {
            toggle_expand_all(screen);
            false
        }
        PaletteAction::ToggleSidebar => {
            screen.show_sidebar = !screen.show_sidebar;
            false
        }
        PaletteAction::CopyReply => {
            copy_last(screen, false);
            false
        }
        PaletteAction::CopyCode => {
            copy_last(screen, true);
            false
        }
        PaletteAction::ReloadTimeline => {
            if screen.agent.is_some() {
                screen.pending = Some(Outbound::Timeline);
            } else {
                screen.say("", "先用 /agent 选一个人".into());
            }
            false
        }
        PaletteAction::ResetSession => {
            switch_session(screen, None);
            false
        }
        PaletteAction::ClearScreen => {
            clear_notes(screen);
            false
        }
        PaletteAction::ToggleMouse => {
            toggle_mouse(screen);
            false
        }
        PaletteAction::ToggleWebAccess => {
            screen.pending = Some(Outbound::Web(cli::WebAction::Toggle));
            false
        }
        PaletteAction::ShowPairCode => {
            screen.pending = Some(Outbound::Pair);
            false
        }
        PaletteAction::ListHosts => {
            screen.pending = Some(Outbound::Host(None));
            false
        }
        PaletteAction::OpenShell => true,
        PaletteAction::StopTurn => {
            screen.pending = Some(Outbound::Stop);
            false
        }
        PaletteAction::Quit => {
            screen.quit = true;
            false
        }
    }
}

fn toggle_expand_all(screen: &mut Screen) {
    screen.expand_steps = !screen.expand_steps;
    for note in &mut screen.notes {
        note.expanded = None;
    }
}

fn clear_notes(screen: &mut Screen) {
    screen.notes.clear();
    screen.note_ranges.clear();
    screen.scroll = 0;
    screen.follow = true;
}

fn toggle_mouse(screen: &mut Screen) {
    screen.mouse_capture = !screen.mouse_capture;
    screen
        .effects
        .push(UiEffect::SetMouse(screen.mouse_capture));
    if screen.mouse_capture {
        screen.say("", "已切回鼠标滚轮 / 点击展开模式".into());
    } else {
        screen.say("", "已进入终端划词复制模式（/mouse 恢复滚轮）".into());
    }
}

fn switch_session(screen: &mut Screen, next: Option<String>) {
    screen.session = next;
    screen.follow = true;
    screen.scroll = 0;
    if screen.agent.is_some() {
        screen.pending = Some(Outbound::Timeline);
    }
}

fn copy_last(screen: &mut Screen, code_only: bool) {
    let payload = if code_only {
        last_code_block(&screen.notes)
    } else {
        screen
            .notes
            .iter()
            .rev()
            .find(|note| {
                note.trace.is_none()
                    && !note.compaction
                    && !note.who.is_empty()
                    && note.who != "你"
                    && !note.text.trim().is_empty()
            })
            .map(|note| note.text.clone())
    };
    let Some(text) = payload else {
        screen.say("", "没有可复制的内容".into());
        return;
    };
    screen.effects.push(UiEffect::CopyOsc52(text));
    screen.say(
        "",
        if code_only {
            "已复制最后一段代码到剪贴板".into()
        } else {
            "已复制最后一条回复到剪贴板".into()
        },
    );
}

fn last_code_block(notes: &[Note]) -> Option<String> {
    for note in notes.iter().rev() {
        if note.trace.is_some() || note.compaction || note.who.is_empty() || note.who == "你" {
            continue;
        }
        let raw: Vec<&str> = note.text.lines().collect();
        let mut last: Option<String> = None;
        let mut i = 0;
        while i < raw.len() {
            if raw[i].trim().starts_with("```") {
                let mut j = i + 1;
                while j < raw.len() && !raw[j].trim().starts_with("```") {
                    j += 1;
                }
                let block = raw[i + 1..j].join("\n");
                if !block.trim().is_empty() {
                    last = Some(block);
                }
                i = if j < raw.len() { j + 1 } else { j };
                continue;
            }
            i += 1;
        }
        if last.is_some() {
            return last;
        }
    }
    None
}

fn submit(screen: &mut Screen) -> bool {
    let text = std::mem::take(&mut screen.draft.text);
    screen.draft.cursor = 0;
    screen.slash_selected = 0;
    screen.slash_dismissed = false;
    let raw = text.clone();
    let Some(line) = cli::chat_line(&text) else {
        return false;
    };
    match line {
        cli::Line::Quit => screen.quit = true,
        cli::Line::Help => {
            screen.say(
                "",
                "/agent 换人  ·  /acp 切换引擎 (api/codex)  ·  /palette 命令面板 (Ctrl+K)  ·  /expand 展开步骤 (Ctrl+O)  ·  /sidebar 侧栏 (Ctrl+B)  ·  /copy 复制 (Ctrl+Y)  ·  /session 切会话  ·  /reload 刷新  ·  /clear 清屏  ·  /mouse 滚轮/划词  ·  /stop 停下  ·  /sh 本机壳子  ·  /quit 离开".into(),
            );
        }
        cli::Line::Shell => return true,
        cli::Line::Agents => screen.pending = Some(Outbound::Agents),
        cli::Line::SwitchAgent(id) => {
            screen.agent = Some(id);
            screen.session = None;
            screen.notes.clear();
            screen.note_ranges.clear();
            screen.typewriter.clear();
            screen.follow = true;
            screen.scroll = 0;
            screen.pending = Some(Outbound::Timeline);
        }
        cli::Line::Session(next) => switch_session(screen, next),
        cli::Line::Acp { agent, mode, model } => {
            if screen.agent.is_none() {
                screen.say("", "先用 /agent 选一个人".into());
                return false;
            }
            screen.pending = Some(Outbound::Acp { agent, mode, model });
        }
        cli::Line::Device(target) => {
            if target.is_some() && screen.agent.is_none() {
                screen.say("", "先用 /agent 选一个人".into());
                return false;
            }
            screen.pending = Some(Outbound::Device(target));
        }
        cli::Line::Mode { target, url } => match target.as_deref() {
            None => {
                screen.say(
                    "",
                    format!(
                        "当前模式：{}（{}）；用法：/mode local | /mode server [URL]",
                        screen.mode.label(),
                        screen.base
                    ),
                );
            }
            Some("local") => {
                let next_base = url.unwrap_or_else(cli::default_local_base);
                let _ = cli::save_mode(cli::ConnectionMode::Local);
                screen.switch_mode = Some((cli::ConnectionMode::Local, next_base));
            }
            Some("server") => {
                let next_base = url.unwrap_or_else(cli::default_server_base);
                let _ = cli::save_mode(cli::ConnectionMode::Server);
                let _ = cli::save_server_base(&next_base);
                screen.switch_mode = Some((cli::ConnectionMode::Server, next_base));
            }
            Some(other) => {
                screen.say(
                    "",
                    format!("未知模式 {other}；用法：/mode local | /mode server [URL]"),
                );
            }
        },
        cli::Line::Web(action) => {
            screen.pending = Some(Outbound::Web(action));
        }
        cli::Line::Pair => {
            screen.pending = Some(Outbound::Pair);
        }
        cli::Line::Host(target) => match target.as_deref() {
            None | Some("ls" | "list" | "discover") => {
                screen.pending = Some(Outbound::Host(target));
            }
            Some(chosen) => {
                screen.switch_host = Some(chosen.to_owned());
            }
        },
        cli::Line::Clear => clear_notes(screen),
        cli::Line::Reload => {
            if screen.agent.is_some() {
                screen.pending = Some(Outbound::Timeline);
            } else {
                screen.say("", "先用 /agent 选一个人".into());
            }
        }
        cli::Line::Expand => toggle_expand_all(screen),
        cli::Line::Sidebar => screen.show_sidebar = !screen.show_sidebar,
        cli::Line::Copy { code_only } => copy_last(screen, code_only),
        cli::Line::Mouse => toggle_mouse(screen),
        cli::Line::Palette => screen.palette = Some(Palette::new()),
        cli::Line::Stop => screen.pending = Some(Outbound::Stop),
        cli::Line::Say(text) => {
            if screen.agent.is_none() {
                screen.say("", "先用 /agent 选一个人".into());
                return false;
            }
            if screen.busy {
                screen.say("", "上一轮还没结束".into());
                return false;
            }
            let mut note = Note::plain("你", text.clone());
            note.at = Some(now_hhmm());
            screen.notes.push(note);
            if screen.follow {
                screen.scroll = u16::MAX;
            }
            screen.history.remember(&raw);
            screen.pending = Some(Outbound::Say(text));
        }
    }
    false
}

async fn send_action(
    socket: &mut cli::Socket,
    screen: &mut Screen,
    action: Outbound,
) -> Result<(), String> {
    match action {
        Outbound::Agents => request_agents(socket, screen).await,
        Outbound::Timeline => {
            let Some(agent) = screen.agent.clone() else {
                return Ok(());
            };
            screen.turn += 1;
            let mut request = serde_json::json!({
                "type": "fetch_agent_timeline_request",
                "requestId": format!("timeline-{}", screen.turn),
                "agentId": agent,
            });
            if let Some(session) = &screen.session {
                request["session"] = serde_json::Value::String(session.clone());
            }
            cli::send_frame(socket, request).await
        }
        Outbound::Stop => {
            let Some(agent) = screen.agent.clone() else {
                return Ok(());
            };
            screen.turn += 1;
            cli::send_frame(
                socket,
                serde_json::json!({
                    "type": "cancel_agent_request",
                    "requestId": format!("stop-{}", screen.turn),
                    "agentId": agent,
                    "session": screen.session,
                }),
            )
            .await?;
            screen.say("", "已要求停下".into());
            Ok(())
        }
        Outbound::Acp { agent, mode, model } => {
            let Some(target) = screen.agent.clone() else {
                return Ok(());
            };
            screen.turn += 1;
            let mut request = serde_json::json!({
                "type": "set_window_acp_request",
                "requestId": format!("acp-{}", screen.turn),
                "agentId": target,
            });
            if let Some(session) = &screen.session {
                request["session"] = serde_json::Value::String(session.clone());
            }
            if let Some(agent) = agent {
                request["acpAgent"] = serde_json::Value::String(agent);
            }
            if let Some(mode) = mode {
                request["mode"] = serde_json::Value::String(mode);
            }
            if let Some(model) = model {
                request["model"] = serde_json::Value::String(model);
            }
            cli::send_frame(socket, request).await
        }
        Outbound::Device(target) => {
            screen.turn += 1;
            match target {
                None => {
                    cli::send_frame(
                        socket,
                        serde_json::json!({
                            "type": "fetch_devices_request",
                            "requestId": format!("devices-{}", screen.turn),
                        }),
                    )
                    .await
                }
                Some(dev) => {
                    let Some(agent) = screen.agent.clone() else {
                        return Ok(());
                    };
                    let mut request = serde_json::json!({
                        "type": "set_session_target_request",
                        "requestId": format!("target-{}", screen.turn),
                        "agentId": agent,
                        "targetDevice": dev,
                    });
                    if let Some(session) = &screen.session {
                        request["session"] = serde_json::Value::String(session.clone());
                    }
                    cli::send_frame(socket, request).await
                }
            }
        }
        Outbound::Web(action) => {
            match cli::execute_web_action(&screen.base, &action).await {
                Ok(msg) => screen.say("", msg),
                Err(err) => screen.say("", err),
            }
            Ok(())
        }
        Outbound::Pair => {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build();
            match client {
                Ok(c) => {
                    let clean = screen.base.trim().trim_end_matches('/');
                    match c.post(format!("{clean}/api/pair/create")).send().await {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(ticket) = resp.json::<astmora_server::daemon::PairingTicketView>().await {
                                screen.say(
                                    "",
                                    format!(
                                        "配对码：{}（{} 秒内有效）\n配对串：{}\n其它设备可执行：`astmora host add \"{}\"`\n{}",
                                        ticket.code,
                                        ticket.ttl_secs,
                                        ticket.pair_uri,
                                        ticket.pair_uri,
                                        ticket.qr_ascii
                                    ),
                                );
                            } else {
                                screen.say("", "解析配对票据失败".into());
                            }
                        }
                        Ok(resp) => {
                            let status = resp.status();
                            let body = resp.text().await.unwrap_or_default();
                            screen.say("", format!("生成配对码失败（HTTP {status}）：{body}"));
                        }
                        Err(e) => screen.say("", format!("生成配对码失败：{e}")),
                    }
                }
                Err(e) => screen.say("", format!("初始化客户端失败：{e}")),
            }
            Ok(())
        }
        Outbound::Host(arg) => {
            let home = crate::daemon_ctl::resolve_home(None);
            if arg.as_deref() == Some("discover") {
                let mut sections: Vec<String> = Vec::new();
                if let Ok(mesh_nodes) = crate::mesh_ctl::fetch_mesh_nodes(&screen.base).await {
                    if !mesh_nodes.is_empty() {
                        let lines: Vec<String> = mesh_nodes
                            .into_iter()
                            .map(|n| {
                                let mark = if n.online { "●" } else { "○" };
                                format!(
                                    "{mark} {} ({})",
                                    n.name,
                                    crate::mesh_ctl::short_node_id(&n.node_id)
                                )
                            })
                            .collect();
                        sections.push(format!("Astmora Mesh 节点：\n{}", lines.join("\n")));
                    }
                }
                if let Ok(list) = crate::hosts::discover_moralink_daemons(&screen.base).await {
                    if !list.is_empty() {
                        let lines: Vec<String> = list
                            .into_iter()
                            .map(|d| format!("- {} ({}) {}", d.name, d.daemon_id, d.url))
                            .collect();
                        sections.push(format!("MoraLink Daemon：\n{}", lines.join("\n")));
                    }
                }
                if sections.is_empty() {
                    screen.say(
                        "",
                        "未发现可连接的 Mesh 节点或 MoraLink Daemon。".into(),
                    );
                } else {
                    screen.say("", sections.join("\n\n"));
                }
            } else {
                let store = crate::hosts::load_host_store(&home);
                if store.hosts.is_empty() {
                    screen.say(
                        "",
                        "尚未保存远端主机。运行 `astmora host add \"astmora://mesh-pair?...\"`、`astmora mesh nodes` 或 `/host discover` 发现主机。".into(),
                    );
                } else {
                    let lines: Vec<String> = store
                        .hosts
                        .iter()
                        .map(|h| {
                            let mark = if store.active_host.as_deref() == Some(h.id.as_str()) {
                                "*"
                            } else {
                                " "
                            };
                            let target = if h.is_mesh() {
                                format!(
                                    "[Astmora Mesh] {}",
                                    crate::mesh_ctl::short_node_id(
                                        h.node_id.as_deref().unwrap_or(&h.daemon_id)
                                    )
                                )
                            } else {
                                h.last_working_url
                                    .as_deref()
                                    .or_else(|| h.endpoints.first().map(|e| e.url.as_str()))
                                    .unwrap_or("-")
                                    .to_owned()
                            };
                            format!("{mark} {} ({}) → {target}", h.id, h.daemon_id)
                        })
                        .collect();
                    screen.say(
                        "",
                        format!("已保存主机（用法 `/host <名称>` 切换）：\n{}", lines.join("\n")),
                    );
                }
            }
            Ok(())
        }
        Outbound::Say(text) => {
            let Some(agent) = screen.agent.clone() else {
                return Ok(());
            };
            screen.turn += 1;
            let mut request = serde_json::json!({
                "type": "send_agent_message_request",
                "requestId": format!("chat-{}", screen.turn),
                "agentId": agent,
                "text": text,
            });
            if let Some(session) = &screen.session {
                request["session"] = serde_json::Value::String(session.clone());
            }
            cli::send_frame(socket, request).await?;
            screen.busy = true;
            screen.turn_started_at = Some(Instant::now());
            screen.watch = Some(ReplyWatch {
                agent,
                accepted: false,
                started: false,
            });
            Ok(())
        }
    }
}

fn draw(frame: &mut Frame, screen: &mut Screen) {
    let area = frame.area();
    frame.render_widget(Block::default().style(ink()), area);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(editor_height(screen, area.width)),
        Constraint::Length(1),
    ])
    .split(area);
    let show_side = screen.show_sidebar && rows[1].width >= 100;
    frame.render_widget(
        Paragraph::new(header_line(screen, rows[0].width, show_side)).style(ink()),
        rows[0],
    );
    let (chat, side) = if show_side {
        let cols = Layout::horizontal([Constraint::Min(20), Constraint::Length(32)]).split(rows[1]);
        (cols[0], Some(cols[1]))
    } else {
        (rows[1], None)
    };
    screen.chat_area = chat;
    draw_transcript(frame, screen, chat);
    if let Some(side) = side {
        draw_sidebar(frame, screen, side);
    }
    draw_editor(frame, screen, rows[2]);
    let slash_matches = slash_matches_if_open(screen);
    if !slash_matches.is_empty() {
        draw_slash_popup(frame, rows[2], &slash_matches, screen.slash_selected);
    }
    if let Some(picker) = &screen.picking {
        draw_picker(frame, area, picker);
    }
    if let Some(palette) = &screen.palette {
        draw_palette(frame, area, palette);
    }
    frame.render_widget(
        Paragraph::new(footer_line(screen, rows[3].width)).style(ink()),
        rows[3],
    );
}

fn header_line(screen: &Screen, width: u16, sidebar: bool) -> Line<'static> {
    let width = width as usize;
    if width == 0 {
        return Line::raw("");
    }
    let who = screen.agent.as_deref().unwrap_or("还没选人");
    let mut left = gradient_spans(" ◆ ASTMORA ", (244, 114, 182), (168, 130, 255), None, true);
    left.push(Span::styled("╱ ", Style::default().fg(SUBTLE)));
    left.push(Span::styled(
        who.to_owned(),
        Style::default().fg(FG).add_modifier(Modifier::BOLD),
    ));
    if let Some(session) = screen.session.as_deref() {
        let default_name = screen
            .agent
            .as_deref()
            .map(|id| format!("user:{id}"))
            .unwrap_or_default();
        if session != default_name {
            left.push(Span::styled(
                format!(" · {}", short_session(session)),
                Style::default().fg(SUBTLE),
            ));
        }
    }

    let (status_text, status_color) = connection_status(screen);
    let status_span = if screen.busy {
        let frame_sym = THINK_FRAMES[(screen.tick / 3) as usize % THINK_FRAMES.len()];
        let elapsed = screen
            .turn_started_at
            .map(|started| format!(" {:.1}s", started.elapsed().as_secs_f32()))
            .unwrap_or_default();
        vec![
            Span::styled(
                format!("{frame_sym} {status_text}"),
                Style::default().fg(status_color),
            ),
            Span::styled(format!("{elapsed} "), Style::default().fg(MUTED)),
        ]
    } else {
        let dot = if screen.agent.is_none() && !screen.loading_agents {
            "○"
        } else {
            "●"
        };
        vec![Span::styled(
            format!("{dot} {status_text} "),
            Style::default().fg(status_color),
        )]
    };

    let mut options: Vec<Vec<Span<'static>>> = Vec::new();
    if !sidebar {
        let mut with_device = vec![
            Span::styled(screen.device.clone(), Style::default().fg(MUTED)),
            Span::raw("  "),
        ];
        with_device.extend(status_span.clone());
        options.push(with_device);
    }
    options.push(status_span);

    let left_w = line_width(&left);
    let chosen = options
        .into_iter()
        .find(|option| left_w + line_width(option) <= width)
        .unwrap_or_default();
    let right_w = line_width(&chosen);
    let mut spans = left;
    if left_w + right_w < width {
        let gap = width - left_w - right_w;
        if gap >= 6 {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                "╱".repeat(gap - 2),
                Style::default().fg(BORDER),
            ));
            spans.push(Span::raw(" "));
        } else {
            spans.push(Span::raw(" ".repeat(gap)));
        }
    }
    spans.extend(chosen);
    Line::from(spans)
}

fn short_session(session: &str) -> &str {
    session
        .strip_prefix("user:")
        .or_else(|| session.strip_prefix("auto:"))
        .unwrap_or(session)
}

fn line_width(spans: &[Span<'_>]) -> usize {
    Line::from(spans.to_vec()).width()
}

fn connection_status(screen: &Screen) -> (&'static str, Color) {
    if screen.busy {
        ("正在回复", GOLD)
    } else if screen.loading_agents {
        ("正在读取", GOLD)
    } else if screen.agent.is_none() {
        ("还没选人", MUTED)
    } else {
        ("已连接", PROMPT)
    }
}

fn draw_transcript(frame: &mut Frame, screen: &mut Screen, area: Rect) {
    screen.view_rows = area.height.max(1);
    screen.jump_pill = None;
    if screen.notes.is_empty() {
        screen.note_ranges.clear();
        screen.scroll = 0;
        screen.follow = true;
        draw_welcome(
            frame,
            area,
            screen.agent.as_deref(),
            screen.session.as_deref(),
            screen.workspace.as_deref(),
            &screen.device,
            &screen.base,
        );
        return;
    }

    let content_area = if area.width > 2 {
        Rect::new(area.x, area.y, area.width - 1, area.height)
    } else {
        area
    };
    let width = (content_area.width as usize)
        .saturating_sub(1)
        .min(TEXT_WIDTH);
    let (lines, ranges) =
        build_transcript_lines(&screen.notes, width, screen.expand_steps, screen.tick);
    screen.note_ranges = ranges;
    let total_lines = lines.len();
    let max_scroll = u16::try_from(total_lines)
        .unwrap_or(u16::MAX)
        .saturating_sub(screen.view_rows);
    if screen.follow || screen.scroll >= max_scroll {
        screen.follow = true;
        screen.scroll = max_scroll;
    }
    frame.render_widget(
        Paragraph::new(lines)
            .style(ink())
            .scroll((screen.scroll, 0)),
        content_area,
    );

    if total_lines > screen.view_rows as usize && area.width > 2 {
        let bar_area = Rect::new(area.x + area.width - 1, area.y, 1, area.height);
        let mut bar_state =
            ScrollbarState::new(max_scroll as usize + 1).position(screen.scroll as usize);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(Style::default().fg(BORDER))
                .thumb_symbol("▐")
                .thumb_style(Style::default().fg(BORDER_FOCUS)),
            bar_area,
            &mut bar_state,
        );
    }

    if !screen.follow && screen.scroll < max_scroll && area.width >= 18 && area.height >= 2 {
        let label = " ↓ 回到底部 ";
        let pill_w = UnicodeWidthStr::width(label) as u16;
        let pill = Rect::new(
            content_area.x + content_area.width.saturating_sub(pill_w + 1),
            content_area.y + content_area.height.saturating_sub(1),
            pill_w,
            1,
        );
        screen.jump_pill = Some(pill);
        frame.render_widget(
            Paragraph::new(Span::styled(
                label,
                Style::default()
                    .fg(FG)
                    .bg(SELECT_BG)
                    .add_modifier(Modifier::BOLD),
            )),
            pill,
        );
    }
}

fn draw_sidebar(frame: &mut Frame, screen: &Screen, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER).bg(SURFACE))
        .title(" ◆ 工作台 ")
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = area.width.saturating_sub(4) as usize;
    frame.render_widget(
        Paragraph::new(sidebar_lines(screen, inner.max(1)))
            .block(block)
            .style(Style::default().bg(SURFACE).fg(FG)),
        area,
    );
}

fn sidebar_lines(screen: &Screen, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let (status, status_color) = connection_status(screen);

    lines.push(Line::styled(
        "会话",
        Style::default().fg(SUBTLE).bg(SURFACE),
    ));
    let agent_line = match screen.agent.as_deref() {
        Some(id) => Line::from(vec![
            Span::styled("◆ ", Style::default().fg(ACCENT).bg(SURFACE)),
            Span::styled(
                truncate_width(id, width.saturating_sub(2)),
                Style::default()
                    .fg(ACCENT)
                    .bg(SURFACE)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        None => Line::styled("○ 还没选人", Style::default().fg(GOLD).bg(SURFACE)),
    };
    lines.push(agent_line);
    if let Some(session) = screen.session.as_deref() {
        lines.push(Line::styled(
            truncate_width(&format!("窗口 {}", short_session(session)), width),
            Style::default().fg(MUTED).bg(SURFACE),
        ));
    }
    let turn_suffix = if screen.turn > 0 {
        format!(" · {} 轮", screen.turn)
    } else {
        String::new()
    };
    lines.push(Line::from(vec![
        Span::styled("● ", Style::default().fg(status_color).bg(SURFACE)),
        Span::styled(
            truncate_width(&format!("{status}{turn_suffix}"), width.saturating_sub(2)),
            Style::default().fg(status_color).bg(SURFACE),
        ),
    ]));

    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "环境",
        Style::default().fg(SUBTLE).bg(SURFACE),
    ));
    let mode_color = match screen.mode {
        cli::ConnectionMode::Local => GOLD,
        cli::ConnectionMode::Server => ACCENT,
    };
    lines.push(Line::from(vec![
        Span::styled("◈ ", Style::default().fg(mode_color).bg(SURFACE)),
        Span::styled(
            truncate_width(screen.mode.label(), width.saturating_sub(2)),
            Style::default()
                .fg(mode_color)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    let target_label = match screen.target_device.as_deref() {
        Some(id) => format!("目标: {id}"),
        None => "目标: 服务器".to_owned(),
    };
    lines.push(Line::from(vec![
        Span::styled("⌖ ", Style::default().fg(TOOL).bg(SURFACE)),
        Span::styled(
            truncate_width(&target_label, width.saturating_sub(2)),
            Style::default().fg(FG).bg(SURFACE),
        ),
    ]));
    if !screen.local_acp_names.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("⚡ ", Style::default().fg(PROMPT).bg(SURFACE)),
            Span::styled(
                truncate_width(
                    &format!("本机ACP: {}", screen.local_acp_names.join(",")),
                    width.saturating_sub(2),
                ),
                Style::default().fg(MUTED).bg(SURFACE),
            ),
        ]));
    }
    let ws_label = screen
        .workspace
        .as_deref()
        .map(shorten_home)
        .unwrap_or_else(|| "未挂载".to_owned());
    lines.push(Line::from(vec![
        Span::styled("▸ ", Style::default().fg(PROMPT).bg(SURFACE)),
        Span::styled(
            truncate_width(&ws_label, width.saturating_sub(2)),
            Style::default()
                .fg(if screen.workspace.is_some() {
                    FG
                } else {
                    SUBTLE
                })
                .bg(SURFACE),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("▪ ", Style::default().fg(TOOL).bg(SURFACE)),
        Span::styled(
            truncate_width(&screen.device, width.saturating_sub(2)),
            Style::default().fg(FG).bg(SURFACE),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("· ", Style::default().fg(MUTED).bg(SURFACE)),
        Span::styled(
            truncate_width(&screen.base, width.saturating_sub(2)),
            Style::default().fg(MUTED).bg(SURFACE),
        ),
    ]));

    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "改动文件",
        Style::default().fg(SUBTLE).bg(SURFACE),
    ));
    let files = changed_files(&screen.notes);
    if files.is_empty() {
        lines.push(Line::styled(
            "暂无改动",
            Style::default().fg(SUBTLE).bg(SURFACE),
        ));
    } else {
        for (path, additions, deletions) in files.into_iter().take(6) {
            let stats = format!(" +{additions} -{deletions}");
            let stats_w = UnicodeWidthStr::width(stats.as_str());
            let path_room = width.saturating_sub(stats_w).max(1);
            let shown_path = truncate_width(&path, path_room);
            let path_w = UnicodeWidthStr::width(shown_path.as_str());
            let gap = width.saturating_sub(path_w + stats_w);
            lines.push(Line::from(vec![
                Span::styled(shown_path, Style::default().fg(FG).bg(SURFACE)),
                Span::styled(" ".repeat(gap), Style::default().bg(SURFACE)),
                Span::styled(
                    format!(" +{additions}"),
                    Style::default().fg(ADD).bg(SURFACE),
                ),
                Span::styled(
                    format!(" -{deletions}"),
                    Style::default().fg(DELETE).bg(SURFACE),
                ),
            ]));
        }
    }

    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "工具动态",
        Style::default().fg(SUBTLE).bg(SURFACE),
    ));
    let recent_tools: Vec<&Note> = screen
        .notes
        .iter()
        .rev()
        .filter(|note| {
            note.trace
                .as_ref()
                .is_some_and(|trace| !trace.key.starts_with("thinking-"))
        })
        .take(5)
        .collect();
    if recent_tools.is_empty() {
        lines.push(Line::styled(
            "暂无工具调用",
            Style::default().fg(SUBTLE).bg(SURFACE),
        ));
    } else {
        for note in recent_tools.into_iter().rev() {
            let state = note
                .trace
                .as_ref()
                .map(|t| t.state)
                .unwrap_or(cli::StepState::Done);
            let (mark, color) = step_badge(state, screen.tick);
            let label = match compact_text(&note.summary) {
                Some(sum) => format!("{} {}", note.text, sum),
                None => note.text.clone(),
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{mark} "), Style::default().fg(color).bg(SURFACE)),
                Span::styled(
                    truncate_width(&label, width.saturating_sub(2)),
                    Style::default().fg(MUTED).bg(SURFACE),
                ),
            ]));
        }
    }
    lines
}

fn changed_files(notes: &[Note]) -> Vec<(String, usize, usize)> {
    let mut files: Vec<(String, usize, usize)> = Vec::new();
    for note in notes {
        let Some(diff) = &note.diff else {
            continue;
        };
        if let Some(entry) = files.iter_mut().find(|(path, _, _)| path == &diff.path) {
            entry.1 += diff.additions;
            entry.2 += diff.deletions;
        } else {
            files.push((diff.path.clone(), diff.additions, diff.deletions));
        }
    }
    files
}

fn draw_editor(frame: &mut Frame, screen: &Screen, area: Rect) {
    let prompt = if screen.busy { "… " } else { "❯ " };
    let prompt_color = if screen.busy { GOLD } else { PROMPT };
    let border = if screen.busy {
        GOLD
    } else if screen.picking.is_none() && screen.palette.is_none() {
        BORDER_FOCUS
    } else {
        BORDER
    };
    let prompt_width = Line::from(prompt).width();
    let room = area
        .width
        .saturating_sub(2)
        .saturating_sub(prompt_width as u16)
        .max(1) as usize;
    let max_rows = area.height.saturating_sub(2).max(1) as usize;
    let view = editor::view(&screen.draft.text, screen.draft.cursor, room, max_rows);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, row) in view.rows.iter().enumerate() {
        let head = if index == 0 {
            Span::styled(
                prompt,
                Style::default()
                    .fg(prompt_color)
                    .bg(SURFACE)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(" ".repeat(prompt_width), Style::default().bg(SURFACE))
        };
        let body = if index == 0 && screen.draft.text.is_empty() {
            Span::styled(editor_hint(screen), Style::default().fg(SUBTLE).bg(SURFACE))
        } else {
            Span::styled(row.clone(), Style::default().fg(FG).bg(SURFACE))
        };
        lines.push(Line::from(vec![head, body]));
    }
    let left_title = format!(" ◆ {} ", screen.agent.as_deref().unwrap_or("astmora"));
    let right_title = if screen.draft.text.contains('\n') {
        format!(" {} 行 ", screen.draft.text.lines().count().max(1))
    } else {
        " Shift+⏎ 换行 ".to_owned()
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border).bg(SURFACE))
        .title(Span::styled(
            left_title,
            Style::default()
                .fg(if screen.agent.is_some() { ACCENT } else { GOLD })
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(SURFACE).fg(FG));
    if area.width >= 36 {
        block = block.title_top(
            Line::from(Span::styled(
                right_title,
                Style::default().fg(SUBTLE).bg(SURFACE),
            ))
            .right_aligned(),
        );
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
    if screen.picking.is_some() || screen.palette.is_some() || area.height < 3 {
        return;
    }
    let column = (prompt_width + view.cursor_col) as u16;
    let x = area.x.saturating_add(1).saturating_add(column);
    let y = area
        .y
        .saturating_add(1)
        .saturating_add(view.cursor_row as u16);
    if x + 1 < area.x.saturating_add(area.width) {
        frame.set_cursor_position((x, y));
    }
}

/// The gray line that tells what to type.
fn editor_hint(screen: &Screen) -> String {
    if screen.picking.is_some() {
        "先选一个智能体".to_owned()
    } else if screen.busy {
        "这一轮还在走，Esc 或 /stop 可以停下".to_owned()
    } else if let Some(agent) = &screen.agent {
        format!("跟 {agent} 说点什么  (/ 命令 · Ctrl+K 面板)")
    } else {
        "先用 /agent 选一个人".to_owned()
    }
}

/// How many rows the input box takes for what is typed now.
fn editor_height(screen: &Screen, width: u16) -> u16 {
    let room = width.saturating_sub(2).saturating_sub(PROMPT_WIDTH).max(1) as usize;
    let rows = editor::rows_needed(&screen.draft.text, room) as u16;
    rows.clamp(1, MAX_EDITOR_ROWS) + 2
}

fn footer_line(screen: &Screen, width: u16) -> Line<'static> {
    if screen.picking.is_some() {
        return Line::from(vec![
            Span::styled("回车", Style::default().fg(MUTED)),
            Span::styled(" 选择", Style::default().fg(SUBTLE)),
            Span::raw("  ·  "),
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动", Style::default().fg(SUBTLE)),
            Span::raw("  ·  "),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 返回", Style::default().fg(SUBTLE)),
        ]);
    }
    if screen.palette.is_some() {
        return Line::from(vec![
            Span::styled("回车", Style::default().fg(MUTED)),
            Span::styled(" 执行", Style::default().fg(SUBTLE)),
            Span::raw("  ·  "),
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动", Style::default().fg(SUBTLE)),
            Span::raw("  ·  "),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 关闭", Style::default().fg(SUBTLE)),
        ]);
    }

    let mut base = vec![
        Span::styled("/", Style::default().fg(TOOL)),
        Span::styled(" 命令", Style::default().fg(SUBTLE)),
        Span::raw("  ·  "),
        Span::styled("Ctrl+K", Style::default().fg(MUTED)),
        Span::styled(" 面板", Style::default().fg(SUBTLE)),
        Span::raw("  ·  "),
        Span::styled("Ctrl+O", Style::default().fg(MUTED)),
        Span::styled(
            if screen.expand_steps {
                " 收起"
            } else {
                " 展开"
            },
            Style::default().fg(SUBTLE),
        ),
        Span::raw("  ·  "),
        Span::styled("Ctrl+B", Style::default().fg(MUTED)),
        Span::styled(" 侧栏", Style::default().fg(SUBTLE)),
        Span::raw("  ·  "),
    ];
    if screen.busy {
        base.push(Span::styled("Esc", Style::default().fg(GOLD)));
        base.push(Span::styled(" 停下", Style::default().fg(SUBTLE)));
    } else {
        base.push(Span::styled("Ctrl+Y", Style::default().fg(MUTED)));
        base.push(Span::styled(" 复制", Style::default().fg(SUBTLE)));
    }
    if !screen.mouse_capture {
        base.push(Span::raw("  ·  "));
        base.push(Span::styled("[划词模式]", Style::default().fg(GOLD)));
    }

    let mut full = base.clone();
    full.push(Span::raw("  ·  "));
    full.push(Span::styled("Alt+Enter", Style::default().fg(MUTED)));
    full.push(Span::styled(" 换行", Style::default().fg(SUBTLE)));
    full.push(Span::raw("  ·  "));
    full.push(Span::styled("/agent", Style::default().fg(MUTED)));
    full.push(Span::styled(" 换人", Style::default().fg(SUBTLE)));

    if line_width(&full) <= width as usize {
        return Line::from(full);
    }
    if line_width(&base) <= width as usize {
        return Line::from(base);
    }
    Line::from(vec![
        Span::styled("/ 命令  ·  Ctrl+K 面板  ·  ", Style::default().fg(SUBTLE)),
        Span::styled(
            if screen.busy {
                "Esc 停下"
            } else {
                "/agent  /quit"
            },
            Style::default().fg(if screen.busy { GOLD } else { SUBTLE }),
        ),
    ])
}

impl Screen {
    fn say(&mut self, who: &str, text: String) {
        self.notes.push(Note::plain(who, text));
        if self.follow {
            self.scroll = u16::MAX;
        }
    }

    fn apply_step(&mut self, step: cli::TurnStep) {
        match step {
            cli::TurnStep::Thinking { round, text } => {
                let key = format!("thinking-{round}");
                if let Some(note) = self.trace_mut(&key) {
                    note.text.push_str(&text);
                } else {
                    self.notes.push(Note::step(
                        text,
                        Trace {
                            key,
                            state: cli::StepState::Running,
                        },
                    ));
                }
            }
            cli::TurnStep::Tool {
                id,
                label,
                summary,
                state,
                arguments,
                diff,
                output,
            } => {
                self.finish_thinking();
                if let Some(note) = self.trace_mut(&id) {
                    note.text = label;
                    note.summary = summary.or(note.summary.take());
                    note.arguments = arguments.or(note.arguments.take());
                    note.diff = diff.or(note.diff.take());
                    note.output = output.or(note.output.take());
                    if let Some(trace) = note.trace.as_mut() {
                        trace.state = state;
                    }
                } else {
                    self.notes.push(Note::step(
                        label,
                        Trace {
                            key: id.clone(),
                            state,
                        },
                    ));
                    if let Some(note) = self.trace_mut(&id) {
                        note.summary = summary;
                        note.arguments = arguments;
                        note.diff = diff;
                        note.output = output;
                    }
                }
            }
            cli::TurnStep::Compaction { text } => {
                self.notes.push(Note::compacted(text));
            }
            cli::TurnStep::Notification { message } => {
                if !message.trim().is_empty() {
                    self.notes.push(Note::plain("", message));
                }
            }
        }
        if self.follow {
            self.scroll = u16::MAX;
        }
    }

    fn append_answer(&mut self, who: &str, round: u64, text: String) {
        if text.is_empty() {
            return;
        }
        let key = format!("answer-{round}");
        if let Some(note) = self
            .notes
            .iter_mut()
            .rev()
            .find(|note| note.stream.as_deref() == Some(key.as_str()))
        {
            note.who = who.to_owned();
        } else {
            self.notes
                .push(Note::answer(who, key.clone(), String::new()));
        }
        self.typewriter.push((key, text));
        if self.follow {
            self.scroll = u16::MAX;
        }
    }

    fn settle_answer(&mut self, who: &str, text: String) {
        self.finish_thinking();
        self.flush_typewriter();
        let stream = self
            .notes
            .iter_mut()
            .rev()
            .find(|note| note.stream.is_some());
        if let Some(note) = stream {
            note.who = who.to_owned();
            note.text = text;
            note.stream = None;
            if note.at.is_none() {
                note.at = Some(now_hhmm());
            }
        } else {
            let mut note = Note::plain(who, text);
            note.at = Some(now_hhmm());
            self.notes.push(note);
        }
        if self.follow {
            self.scroll = u16::MAX;
        }
    }

    fn finish_thinking(&mut self) {
        self.settle_thinking(cli::StepState::Done);
    }

    fn fail_thinking(&mut self) {
        self.settle_thinking(cli::StepState::Failed);
    }

    fn advance_typewriter(&mut self, count: usize) {
        if count == 0 || self.typewriter.is_empty() {
            return;
        }
        let mut moved = 0;
        while moved < count && !self.typewriter.is_empty() {
            let (key, remaining) = self.typewriter.first_mut().unwrap();
            let take = remaining
                .char_indices()
                .nth(count - moved)
                .map(|(index, _)| index)
                .unwrap_or(remaining.len());
            let shown = String::from(&remaining[..take]);
            let remainder = String::from(&remaining[take..]);
            if let Some(note) = self
                .notes
                .iter_mut()
                .rev()
                .find(|note| note.stream.as_deref() == Some(key.as_str()))
            {
                note.text.push_str(&shown);
            }
            moved += shown.chars().count();
            if remainder.is_empty() {
                self.typewriter.remove(0);
            } else {
                *remaining = remainder;
            }
        }
        if moved > 0 && self.follow {
            self.scroll = u16::MAX;
        }
    }

    fn flush_typewriter(&mut self) {
        for (key, remaining) in self.typewriter.drain(..) {
            if let Some(note) = self
                .notes
                .iter_mut()
                .rev()
                .find(|note| note.stream.as_deref() == Some(key.as_str()))
            {
                note.text.push_str(&remaining);
            }
        }
    }

    fn settle_thinking(&mut self, state: cli::StepState) {
        for note in &mut self.notes {
            let Some(trace) = note.trace.as_mut() else {
                continue;
            };
            if trace.key.starts_with("thinking-") && trace.state == cli::StepState::Running {
                trace.state = state;
            }
        }
    }

    fn trace_mut(&mut self, key: &str) -> Option<&mut Note> {
        self.notes
            .iter_mut()
            .rev()
            .find(|note| note.trace.as_ref().is_some_and(|trace| trace.key == key))
    }
}

enum Tone {
    User,
    Agent,
    Tool,
    Step,
    Compaction,
    Meta,
}

fn tone(note: &Note) -> Tone {
    if note.trace.is_some() {
        Tone::Step
    } else if note.compaction {
        Tone::Compaction
    } else if note.who == "你" {
        Tone::User
    } else if !note.who.is_empty() {
        Tone::Agent
    } else if note.text.starts_with("\u{00b7} ") {
        Tone::Tool
    } else {
        Tone::Meta
    }
}

fn is_trace(tone: &Tone) -> bool {
    matches!(tone, Tone::Tool | Tone::Step)
}

#[cfg(test)]
fn wrapped_notes(notes: &[Note], width: usize) -> Vec<Line<'static>> {
    build_transcript_lines(notes, width, false, 0).0
}

fn build_transcript_lines(
    notes: &[Note],
    width: usize,
    expand_all: bool,
    tick: u64,
) -> (Vec<Line<'static>>, Vec<(usize, usize, usize)>) {
    let mut lines = vec![Line::raw("")];
    let mut ranges = Vec::with_capacity(notes.len());
    for (index, note) in notes.iter().enumerate() {
        if index > 0 && !(is_trace(&tone(&notes[index - 1])) && is_trace(&tone(note))) {
            lines.push(Line::raw(""));
        }
        let start = lines.len();
        push_note(&mut lines, note, width, expand_all, tick);
        let end = lines.len();
        ranges.push((index, start, end));
    }
    (lines, ranges)
}

fn push_note(
    lines: &mut Vec<Line<'static>>,
    note: &Note,
    width: usize,
    expand_all: bool,
    tick: u64,
) {
    if width == 0 {
        lines.push(Line::from(note.text.clone()));
        return;
    }
    match tone(note) {
        Tone::User => push_user(lines, note, width),
        Tone::Agent => push_agent(lines, note, width),
        Tone::Tool => push_tool(lines, note, width),
        Tone::Step => push_step(lines, note, width, expand_all, tick),
        Tone::Compaction => push_compaction(lines, note, width, expand_all),
        Tone::Meta => push_meta(lines, note, width),
    }
}

fn push_user(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    let card_w = width.max(4);
    let mut head = vec![
        Span::styled(
            "┃ ",
            Style::default()
                .fg(PROMPT)
                .bg(USER_BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "你",
            Style::default()
                .fg(PROMPT)
                .bg(USER_BG)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(device) = &note.device {
        head.push(Span::styled(
            format!(" · 来自 {device}"),
            Style::default().fg(SUBTLE).bg(USER_BG),
        ));
    }
    if let Some(at) = &note.at {
        let used: usize = head
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let at_w = UnicodeWidthStr::width(at.as_str());
        if card_w > used + at_w + 1 {
            head.push(Span::styled(
                " ".repeat(card_w - used - at_w - 1),
                Style::default().bg(USER_BG),
            ));
        } else {
            head.push(Span::styled("  ", Style::default().bg(USER_BG)));
        }
        head.push(Span::styled(
            at.clone(),
            Style::default().fg(SUBTLE).bg(USER_BG),
        ));
    }
    lines.push(Line::from(pad_spans(head, card_w, USER_BG)));

    let body_w = card_w.saturating_sub(2).max(1);
    for row in wrap_text(&note.text, body_w) {
        let spans = vec![
            Span::styled(
                "┃ ",
                Style::default()
                    .fg(PROMPT)
                    .bg(USER_BG)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(row, Style::default().fg(FG).bg(USER_BG)),
        ];
        lines.push(Line::from(pad_spans(spans, card_w, USER_BG)));
    }
}

fn push_agent(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    let mut head = vec![
        Span::styled(
            "┃ ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("◆ {}", note.who),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(at) = &note.at {
        head.push(Span::styled(format!("  {at}"), Style::default().fg(SUBTLE)));
    }
    if note.stream.is_some() {
        head.push(Span::styled(
            " ▍",
            Style::default().fg(PINK).add_modifier(Modifier::BOLD),
        ));
    }
    lines.push(Line::from(head));

    let mut md_lines = Vec::new();
    render_body(&mut md_lines, &note.text, width.max(6));
    let rail = Span::styled("┃ ", Style::default().fg(BORDER_FOCUS));
    for mut md_line in md_lines {
        if md_line.spans.is_empty() || md_line.spans.iter().all(|span| span.content.is_empty()) {
            lines.push(Line::from(vec![Span::styled(
                "┃",
                Style::default().fg(BORDER_FOCUS),
            )]));
            continue;
        }
        strip_leading_two_spaces(&mut md_line.spans);
        md_line.spans.insert(0, rail.clone());
        lines.push(md_line);
    }
}

fn strip_leading_two_spaces(spans: &mut Vec<Span<'static>>) {
    let Some(first) = spans.first_mut() else {
        return;
    };
    if first.content == "  " {
        spans.remove(0);
    } else if let Some(rest) = first.content.strip_prefix("  ") {
        first.content = rest.to_owned().into();
    }
}

fn push_tool(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    let name = note.text.trim_start_matches('\u{00b7}').trim();
    let rows = wrap_text(name, width.saturating_sub(4).max(1));
    for (index, row) in rows.into_iter().enumerate() {
        if index == 0 {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("\u{00b7} ", Style::default().fg(TOOL)),
                Span::styled(row, Style::default().fg(TOOL)),
            ]));
        } else {
            lines.push(Line::styled(
                format!("    {row}"),
                Style::default().fg(TOOL),
            ));
        }
    }
}

fn step_badge(state: cli::StepState, tick: u64) -> (&'static str, Color) {
    match state {
        cli::StepState::Running => (
            SPINNER_FRAMES[(tick / 2) as usize % SPINNER_FRAMES.len()],
            GOLD,
        ),
        cli::StepState::Done => ("✓", ADD),
        cli::StepState::Failed => ("✗", ROSE),
    }
}

fn push_step(
    lines: &mut Vec<Line<'static>>,
    note: &Note,
    width: usize,
    expand_all: bool,
    tick: u64,
) {
    let state = note
        .trace
        .as_ref()
        .map(|trace| trace.state)
        .unwrap_or(cli::StepState::Running);
    let thinking = note
        .trace
        .as_ref()
        .is_some_and(|trace| trace.key.starts_with("thinking-"));
    let expanded = note.expanded.unwrap_or(expand_all);

    if thinking {
        let mark = match state {
            cli::StepState::Running => THINK_FRAMES[(tick / 3) as usize % THINK_FRAMES.len()],
            cli::StepState::Done => "✦",
            cli::StepState::Failed => "✗",
        };
        let color = match state {
            cli::StepState::Running => GOLD,
            cli::StepState::Done => MUTED,
            cli::StepState::Failed => ROSE,
        };
        let mut head = vec![
            Span::raw("  "),
            Span::styled(format!("{mark} "), Style::default().fg(color)),
            Span::styled("Thinking", Style::default().fg(color)),
        ];
        let body_rows = wrap_text(&note.text, width.saturating_sub(6).max(1));
        let has_text = !note.text.trim().is_empty();
        if state != cli::StepState::Running && has_text {
            let line_count = note.text.lines().count().max(1);
            head.push(Span::styled(
                format!(" · {line_count} 行"),
                Style::default().fg(SUBTLE),
            ));
            head.push(Span::styled(
                if expanded { "  [收起]" } else { "  [展开]" },
                Style::default().fg(SUBTLE),
            ));
        }
        lines.push(Line::from(head));

        if has_text && (state == cli::StepState::Running || expanded) {
            let preview = if expanded {
                body_rows
            } else {
                preview_rows(&note.text, width.saturating_sub(6).max(1), 6)
            };
            for row in preview {
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("┆ ", Style::default().fg(BORDER)),
                    Span::styled(
                        row,
                        Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }
        }
        return;
    }

    let (mark, color) = step_badge(state, tick);
    let label_color = match state {
        cli::StepState::Running => GOLD,
        cli::StepState::Done => FG,
        cli::StepState::Failed => ROSE,
    };
    let rows = wrap_text(&note.text, width.saturating_sub(4).max(1));
    let single_row_label = rows.len() == 1;
    let inline_summary = if note.diff.is_none() {
        compact_text(&note.summary)
    } else {
        None
    };

    let terminal = is_terminal_step(note);
    let output_limit = if expanded {
        usize::MAX
    } else if terminal {
        8
    } else {
        4
    };
    let diff_limit = if expanded { usize::MAX } else { 16 };
    let has_foldable_diff = note.diff.as_ref().is_some_and(|d| d.rows.len() > 16);
    let has_foldable_output = note.output.as_deref().is_some_and(|out| {
        let cap = if terminal { 8 } else { 4 };
        wrap_text(
            out,
            width.saturating_sub(if terminal { 4 } else { 6 }).max(1),
        )
        .len()
            > cap
    });
    let foldable = has_foldable_diff || has_foldable_output;

    for (index, row) in rows.into_iter().enumerate() {
        if index == 0 {
            let mut spans = vec![
                Span::raw("  "),
                Span::styled(format!("{mark} "), Style::default().fg(color)),
                Span::styled(row.clone(), Style::default().fg(label_color)),
            ];
            if single_row_label {
                let used = 4 + UnicodeWidthStr::width(row.as_str());
                if let Some(diff) = &note.diff {
                    let stat = format!(" +{}", diff.additions);
                    let del_stat = format!(" -{}", diff.deletions);
                    let badge_w = 2
                        + UnicodeWidthStr::width(stat.as_str())
                        + UnicodeWidthStr::width(del_stat.as_str());
                    let path_room = width.saturating_sub(used + badge_w + 10).max(4);
                    let path = truncate_width(&diff.path, path_room);
                    spans.push(Span::styled(format!("  {path}"), Style::default().fg(TOOL)));
                    spans.push(Span::styled(stat, Style::default().fg(ADD)));
                    spans.push(Span::styled(del_stat, Style::default().fg(DELETE)));
                } else if let Some(sum) = &inline_summary {
                    let room = width.saturating_sub(used + 10).max(4);
                    let shown = truncate_width(sum, room);
                    spans.push(Span::styled(
                        format!("  {shown}"),
                        Style::default().fg(TOOL),
                    ));
                }
                if foldable {
                    spans.push(Span::styled(
                        if expanded { "  [收起]" } else { "  [展开]" },
                        Style::default().fg(SUBTLE),
                    ));
                }
            }
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::styled(
                format!("    {row}"),
                Style::default().fg(label_color),
            ));
        }
    }

    if let Some(diff) = &note.diff {
        let card_w = width.saturating_sub(4).max(12);
        let row_w = card_w.saturating_sub(2).max(1);
        for diff_row in diff.rows.iter().take(diff_limit) {
            let (symbol, text, fg, bg) = match diff_row {
                cli::DiffRow::Delete(text) => ("- ", text, DELETE, Some(DIFF_DEL_BG)),
                cli::DiffRow::Add(text) => ("+ ", text, ADD, Some(DIFF_ADD_BG)),
                cli::DiffRow::Context(text) => ("  ", text, MUTED, None),
                cli::DiffRow::Hidden(text) => ("  ", text, SUBTLE, None),
            };
            let shown = truncate_width(text, row_w);
            let mut spans = vec![Span::raw("    ")];
            if let Some(bg) = bg {
                let inner = vec![
                    Span::styled(symbol, Style::default().fg(fg).bg(bg)),
                    Span::styled(shown, Style::default().fg(fg).bg(bg)),
                ];
                spans.extend(pad_spans(inner, card_w, bg));
            } else {
                spans.push(Span::styled(symbol, Style::default().fg(fg)));
                spans.push(Span::styled(shown, Style::default().fg(fg)));
            }
            lines.push(Line::from(spans));
        }
        if !expanded && diff.rows.len() > diff_limit {
            lines.push(Line::from(vec![
                Span::raw("      "),
                Span::styled(
                    format!(
                        "… {} more lines (Ctrl+O 展开)",
                        diff.rows.len() - diff_limit
                    ),
                    Style::default().fg(SUBTLE),
                ),
            ]));
        }
    }

    if note.diff.is_none() && note.summary.is_none() && !terminal {
        if let Some(arguments) = compact_text(&note.arguments) {
            let arg_rows = wrap_text(&arguments, width.saturating_sub(6).max(1));
            let arg_cap = if expanded { usize::MAX } else { 3 };
            for row in arg_rows.into_iter().take(arg_cap) {
                lines.push(Line::from(vec![
                    Span::raw("      "),
                    Span::styled(row, Style::default().fg(MUTED)),
                ]));
            }
        }
    }

    if let Some(output) = &note.output {
        let indent = if terminal { 4 } else { 6 };
        let rows = output_rows(output, width.saturating_sub(indent).max(1), output_limit);
        for (index, row) in rows.into_iter().enumerate() {
            let (prefix, row_color) = if terminal {
                if index == 0 {
                    (
                        "  └ ",
                        if state == cli::StepState::Failed {
                            ROSE
                        } else {
                            SUBTLE
                        },
                    )
                } else {
                    ("    ", SUBTLE)
                }
            } else {
                ("      ", SUBTLE)
            };
            lines.push(Line::from(vec![
                Span::raw(prefix),
                Span::styled(row, Style::default().fg(row_color)),
            ]));
        }
    } else if terminal {
        match state {
            cli::StepState::Running => lines.push(Line::from(vec![
                Span::raw("  └ "),
                Span::styled("running…", Style::default().fg(GOLD)),
            ])),
            cli::StepState::Failed => lines.push(Line::from(vec![
                Span::raw("  └ "),
                Span::styled("failed", Style::default().fg(ROSE)),
            ])),
            cli::StepState::Done => {}
        }
    }
}

fn push_compaction(lines: &mut Vec<Line<'static>>, note: &Note, width: usize, expand_all: bool) {
    let label = " ✦ 上下文已压缩 ";
    let label_w = UnicodeWidthStr::width(label);
    let side = width.saturating_sub(label_w + 4) / 2;
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled("─".repeat(side.max(2)), Style::default().fg(BORDER)),
        Span::styled(label, Style::default().fg(ACCENT)),
        Span::styled("─".repeat(side.max(2)), Style::default().fg(BORDER)),
    ]));
    if note.expanded.unwrap_or(expand_all) && !note.text.trim().is_empty() {
        for row in wrap_text(&note.text, width.saturating_sub(4).max(1)) {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(row, Style::default().fg(SUBTLE)),
            ]));
        }
    }
}

fn is_terminal_step(note: &Note) -> bool {
    note.text == "Shell"
        || note.text == "Run"
        || note.text.starts_with("Shell ")
        || note.text.starts_with("Run ")
}

fn preview_rows(text: &str, width: usize, max: usize) -> Vec<String> {
    let rows = wrap_text(text, width);
    if rows.first().is_some_and(|row| row.trim().is_empty()) {
        return Vec::new();
    }
    if rows.len() <= max {
        rows
    } else {
        let hidden = rows.len().saturating_sub(max);
        let mut rows = rows.into_iter().take(max).collect::<Vec<_>>();
        rows.push(format!("… {hidden} more lines"));
        rows
    }
}

fn output_rows(text: &str, width: usize, max: usize) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let rows = wrap_text(text, width);
    if rows.len() <= max {
        rows
    } else {
        let hidden = rows.len().saturating_sub(max.saturating_sub(1));
        let mut rows = rows
            .into_iter()
            .take(max.saturating_sub(1))
            .collect::<Vec<_>>();
        rows.push(format!("… {hidden} more lines (Ctrl+O 展开)"));
        rows
    }
}

fn compact_text(value: &Option<String>) -> Option<String> {
    let text = value.as_ref()?;
    let compact = text
        .lines()
        .map(str::trim)
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if compact.is_empty() {
        None
    } else {
        Some(compact)
    }
}

fn push_meta(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    for (idx, row) in wrap_text(&note.text, width.saturating_sub(4).max(1))
        .into_iter()
        .enumerate()
    {
        if idx == 0 {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("ℹ ", Style::default().fg(SUBTLE)),
                Span::styled(row, Style::default().fg(MUTED)),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(row, Style::default().fg(MUTED)),
            ]));
        }
    }
}

#[cfg(windows)]
#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[cfg(windows)]
extern "system" {
    fn GetLocalTime(lp_system_time: *mut WinSystemTime);
    fn GetSystemTime(lp_system_time: *mut WinSystemTime);
}

#[cfg(windows)]
fn windows_utc_offset_mins() -> i64 {
    unsafe {
        let mut local = std::mem::zeroed::<WinSystemTime>();
        let mut utc = std::mem::zeroed::<WinSystemTime>();
        GetLocalTime(&mut local);
        GetSystemTime(&mut utc);
        let local_mins = (local.hour as i64) * 60 + (local.minute as i64);
        let utc_mins = (utc.hour as i64) * 60 + (utc.minute as i64);
        let mut diff = local_mins - utc_mins;
        if diff < -720 {
            diff += 1440;
        } else if diff > 840 {
            diff -= 1440;
        }
        diff
    }
}

fn now_hhmm() -> String {
    #[cfg(unix)]
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&now, &mut tm).is_null() {
            return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
        }
    }
    #[cfg(windows)]
    unsafe {
        let mut local = std::mem::zeroed::<WinSystemTime>();
        GetLocalTime(&mut local);
        return format!("{:02}:{:02}", local.hour, local.minute);
    }
    #[allow(unreachable_code)]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mins = (secs / 60) % (24 * 60);
        format!("{:02}:{:02}", mins / 60, mins % 60)
    }
}

fn format_iso_hhmm(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    let sep = raw.find(['T', ' '])?;
    let time = &raw[sep + 1..];
    let bytes = time.as_bytes();
    if bytes.len() < 5
        || !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || bytes[2] != b':'
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return None;
    }
    let hh: i64 = time[0..2].parse().ok()?;
    let mm: i64 = time[3..5].parse().ok()?;
    if hh >= 24 || mm >= 60 {
        return None;
    }
    if time.ends_with('Z') || time.ends_with('z') {
        #[cfg(unix)]
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&now, &mut tm).is_null() {
                let local_secs = (hh * 3600 + mm * 60 + tm.tm_gmtoff).rem_euclid(86_400);
                return Some(format!(
                    "{:02}:{:02}",
                    local_secs / 3600,
                    (local_secs % 3600) / 60
                ));
            }
        }
        #[cfg(windows)]
        {
            let local_mins = (hh * 60 + mm + windows_utc_offset_mins()).rem_euclid(1440);
            return Some(format!("{:02}:{:02}", local_mins / 60, local_mins % 60));
        }
    }
    Some(format!("{hh:02}:{mm:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backspace_removes_one_character() {
        let mut draft = Draft {
            text: "你好".into(),
            cursor: "你好".len(),
        };
        draft.backspace();
        assert_eq!(draft.text, "你");
        draft.left();
        draft.delete();
        assert_eq!(draft.text, "");
    }

    #[test]
    fn the_draft_view_keeps_the_cursor_on_screen() {
        let view = editor::view("你好世界", "你好世界".len(), 4, 4);
        assert_eq!(view.rows, vec!["你好".to_owned(), "世界".to_owned()]);
        assert_eq!(view.cursor_row, 1);
        assert_eq!(view.cursor_col, 4);
        let view = editor::view("ab", 1, 10, 4);
        assert_eq!(view.rows, vec!["ab".to_owned()]);
        assert_eq!(view.cursor_col, 1);
    }

    #[test]
    fn a_tool_step_updates_in_place_and_keeps_arguments_and_output() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.apply_step(cli::TurnStep::Thinking {
            round: 1,
            text: String::new(),
        });
        screen.apply_step(cli::TurnStep::Thinking {
            round: 1,
            text: "先看文件".into(),
        });
        screen.apply_step(cli::TurnStep::Tool {
            id: "c1".into(),
            label: "Read".into(),
            summary: None,
            state: cli::StepState::Running,
            arguments: Some("{\"path\":\"a.txt\"}".into()),
            diff: None,
            output: None,
        });
        screen.apply_step(cli::TurnStep::Tool {
            id: "c1".into(),
            label: "Read".into(),
            summary: None,
            state: cli::StepState::Done,
            arguments: None,
            diff: None,
            output: Some("文件内容".into()),
        });
        let text: Vec<String> = wrapped_notes(&screen.notes, 40)
            .iter()
            .skip(1)
            .map(|line| line.to_string())
            .collect();
        assert_eq!(
            text,
            vec![
                "  ✦ Thinking · 1 行  [展开]".to_owned(),
                "  ✓ Read".to_owned(),
                "      {\"path\":\"a.txt\"}".to_owned(),
                "      文件内容".to_owned(),
            ]
        );
    }

    #[test]
    fn thinking_shows_six_lines_and_hides_the_rest() {
        let text = (1..=10)
            .map(|number| format!("line {number}"))
            .collect::<Vec<_>>()
            .join("\n");
        let rows = preview_rows(&text, 100, 6);
        assert_eq!(
            rows,
            (1..=6)
                .map(|number| format!("line {number}"))
                .chain(["… 4 more lines".to_owned()])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_agent_reply_renders_markdown_and_code() {
        let text = [
            "# 计划",
            "- 先看代码",
            "1. 改配置",
            "运行 `cargo test`。",
            "```rust",
            "fn main() {}",
            "```",
        ]
        .join("\n");
        let notes = vec![Note::plain("hub", text)];
        let text: Vec<String> = wrapped_notes(&notes, 60)
            .iter()
            .skip(1)
            .map(|line| line.to_string())
            .collect();
        assert_eq!(text[0], "┃ ◆ hub");
        assert_eq!(text[1], "┃ ◆ 计划");
        assert_eq!(text[2], "┃ • 先看代码");
        assert_eq!(text[3], "┃ 1. 改配置");
        assert_eq!(text[4], "┃ 运行 cargo test。");
        assert!(text[5].starts_with("┃ ╭─ rust ─"), "{text:?}");
        assert_eq!(text[6].trim_end(), "┃ │ fn main() {}");
        assert!(text[7].starts_with("┃ ╰─"), "{text:?}");
    }

    #[test]
    fn answer_deltas_settle_into_one_reply() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.append_answer("hub", 2, "流式".into());
        screen.append_answer("hub", 2, "输出正常。".into());
        assert_eq!(screen.notes.len(), 1);
        assert_eq!(screen.notes[0].who, "hub");
        assert_eq!(screen.notes[0].text, "");

        screen.settle_answer("hub", "流式输出正常。".into());
        assert_eq!(screen.notes.len(), 1);
        assert_eq!(screen.notes[0].who, "hub");
        assert_eq!(screen.notes[0].text, "流式输出正常。");

        screen.settle_answer("hub", "最终回复".into());
        assert_eq!(screen.notes.len(), 2);
        assert_eq!(screen.notes[1].text, "最终回复");
    }

    #[test]
    fn buffered_deltas_reveal_one_character_at_a_time() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.append_answer("hub", 1, "流式输出正常。".into());
        screen.append_answer("hub", 1, "很好。".into());

        screen.advance_typewriter(2);
        assert_eq!(screen.notes[0].text, "流式");
        assert_eq!(screen.typewriter[0].1, "输出正常。");
        assert!(screen.typewriter[1].1.starts_with("很好。"));

        screen.advance_typewriter(100);
        assert_eq!(screen.notes[0].text, "流式输出正常。很好。");
        assert!(screen.typewriter.is_empty());

        screen.settle_answer("hub", "最终回复".into());
        assert_eq!(screen.notes.len(), 1);
        assert_eq!(screen.notes[0].text, "最终回复");
        assert!(screen.notes[0].stream.is_none());
        assert!(screen.typewriter.is_empty());
    }

    #[test]
    fn a_shell_renders_as_a_compact_terminal_block() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.apply_step(cli::TurnStep::Tool {
            id: "sh-1".into(),
            label: "Shell cargo test".into(),
            summary: None,
            state: cli::StepState::Running,
            arguments: Some(r#"{"command":"cargo test"}"#.into()),
            diff: None,
            output: None,
        });
        screen.apply_step(cli::TurnStep::Tool {
            id: "sh-1".into(),
            label: "Shell cargo test".into(),
            summary: None,
            state: cli::StepState::Done,
            arguments: None,
            diff: None,
            output: Some("test result: ok\n1 passed".into()),
        });
        let lines = wrapped_notes(&screen.notes, 60);
        let text: Vec<String> = lines.iter().skip(1).map(|line| line.to_string()).collect();
        assert_eq!(
            text,
            vec![
                "  ✓ Shell cargo test".to_owned(),
                "  └ test result: ok".to_owned(),
                "    1 passed".to_owned(),
            ]
        );
        assert_eq!(lines[1].spans[1].style.fg, Some(ADD));
        assert_eq!(lines[2].spans[0].content, "  └ ");
        assert_eq!(lines[2].spans[1].style.fg, Some(SUBTLE));
        assert_eq!(lines[3].spans[0].content, "    ");
    }

    #[test]
    fn a_running_shell_shows_a_live_footer_and_a_long_output_is_counted() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.apply_step(cli::TurnStep::Tool {
            id: "sh-run".into(),
            label: "Run false".into(),
            summary: None,
            state: cli::StepState::Running,
            arguments: None,
            diff: None,
            output: None,
        });
        let text: Vec<String> = wrapped_notes(&screen.notes, 60)
            .iter()
            .skip(1)
            .map(|line| line.to_string())
            .collect();
        assert_eq!(
            text,
            vec!["  ⠋ Run false".to_owned(), "  └ running…".to_owned()]
        );

        screen.apply_step(cli::TurnStep::Tool {
            id: "sh-run".into(),
            label: "Run false".into(),
            summary: None,
            state: cli::StepState::Failed,
            arguments: None,
            diff: None,
            output: Some(
                (1..=12)
                    .map(|i| format!("line {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        });
        let lines = wrapped_notes(&screen.notes, 60);
        let text: Vec<String> = lines.iter().skip(1).map(|line| line.to_string()).collect();
        assert_eq!(
            text.last().map(String::as_str),
            Some("    … 5 more lines (Ctrl+O 展开)")
        );
        assert_eq!(lines[2].spans[0].content, "  └ ");
    }

    #[test]
    fn an_edit_renders_a_colored_diff_instead_of_raw_arguments() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.apply_step(cli::TurnStep::Tool {
            id: "edit-1".into(),
            label: "Edit".into(),
            summary: Some("docs/a.md".into()),
            state: cli::StepState::Done,
            arguments: Some(r#"{"path":"docs/a.md"}"#.into()),
            diff: Some(cli::DiffBlock {
                path: "docs/a.md".into(),
                additions: 1,
                deletions: 1,
                rows: vec![
                    cli::DiffRow::Delete("old line".into()),
                    cli::DiffRow::Add("new line".into()),
                ],
            }),
            output: None,
        });
        let lines = wrapped_notes(&screen.notes, 60);
        let text: Vec<String> = lines
            .iter()
            .skip(1)
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        assert_eq!(
            text,
            vec![
                "  ✓ Edit  docs/a.md +1 -1".to_owned(),
                "    - old line".to_owned(),
                "    + new line".to_owned(),
            ]
        );
        assert_eq!(lines[2].spans[1].style.fg, Some(DELETE));
        assert_eq!(lines[2].spans[1].style.bg, Some(DIFF_DEL_BG));
        assert_eq!(lines[3].spans[1].style.fg, Some(ADD));
        assert_eq!(lines[3].spans[1].style.bg, Some(DIFF_ADD_BG));
    }

    #[test]
    fn long_reply_wraps_onto_several_rows() {
        let notes = vec![Note::plain("你", "你好世界".into())];
        let lines = wrapped_notes(&notes, 8);
        let text: Vec<String> = lines
            .iter()
            .skip(1)
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        assert_eq!(
            text,
            vec!["┃ 你".to_owned(), "┃ 你好世".to_owned(), "┃ 界".to_owned()]
        );
    }

    #[test]
    fn a_message_with_several_lines_shows_a_bar_on_each_line() {
        let notes = vec![Note::plain("你", "第一行\n第二行".into())];
        let lines = wrapped_notes(&notes, 20);
        let text: Vec<String> = lines
            .iter()
            .skip(1)
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        assert_eq!(
            text,
            vec![
                "┃ 你".to_owned(),
                "┃ 第一行".to_owned(),
                "┃ 第二行".to_owned()
            ]
        );
    }

    #[test]
    fn a_turn_shows_the_user_bar_the_tool_and_the_name() {
        let notes = vec![
            Note::plain("你", "你好".into()),
            Note::plain("", "· read".into()),
            Note::plain("", "· write".into()),
            Note::plain("hub", "好".into()),
            Note::plain("", "已连上".into()),
        ];
        let lines = wrapped_notes(&notes, 24);
        let text: Vec<String> = lines
            .iter()
            .skip(1)
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        assert_eq!(
            text,
            vec![
                "┃ 你".to_owned(),
                "┃ 你好".to_owned(),
                String::new(),
                "  · read".to_owned(),
                "  · write".to_owned(),
                String::new(),
                "┃ ◆ hub".to_owned(),
                "┃ 好".to_owned(),
                String::new(),
                "  ℹ 已连上".to_owned(),
            ]
        );
    }

    #[test]
    fn the_screen_is_an_open_transcript_with_a_rounded_prompt() {
        let (buffer, cursor) = painted(&mut sample(false), 80, 16);
        let text = buffer_text(&buffer);
        assert!(text.contains("ASTMORA"), "{text}");
        assert!(text.contains("personal-assistant"), "{text}");
        assert!(text.contains("┃ 你"), "{text}");
        assert!(text.contains("┃ 你好"), "{text}");
        assert!(text.contains("┃ 在的"), "{text}");
        assert!(text.contains('╭'), "{text}");
        assert!(text.contains('❯'), "{text}");
        assert!(text.contains("Ctrl+K"), "{text}");
        assert!(!text.contains("工作台"), "{text}");
        assert_eq!(fg_of(&buffer, "❯"), Some(PROMPT));
        assert_eq!(buffer[(0, 1)].style().bg, Some(BG));
        assert_eq!(buffer[(0, 2)].style().bg, Some(USER_BG));
        assert_eq!(cursor.x, 3);
        assert_eq!(cursor.y, 13);
    }

    #[test]
    fn picking_an_agent_opens_a_dialog() {
        let text = buffer_text(&painted(&mut sample(true), 80, 16).0);
        assert!(text.contains("选择智能体"), "{text}");
        assert!(text.contains("助理"), "{text}");
        assert!(text.contains("回车"), "{text}");
    }

    #[test]
    fn a_wide_screen_keeps_the_session_on_the_side() {
        let text = buffer_text(&painted(&mut sample(false), 120, 20).0);
        assert!(text.contains("工作台"), "{text}");
        assert!(text.contains("DESKTOP"), "{text}");
        assert!(text.contains("http://10.0.0.1:8000"), "{text}");
        assert!(text.contains("已连接"), "{text}");
    }

    #[test]
    fn empty_transcript_renders_welcome_card() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.workspace = Some(PathBuf::from("/tmp/astmora-demo"));
        let text = buffer_text(&painted(&mut screen, 90, 20).0);
        assert!(text.contains("ASTMORA"), "{text}");
        assert!(text.contains("Unified AI Workbench"), "{text}");
        assert!(text.contains("/tmp/astmora-demo"), "{text}");
        assert!(text.contains("Ctrl+K"), "{text}");
    }

    #[test]
    fn user_and_agent_cards_show_device_and_timestamp() {
        let mut user = Note::plain("你", "查一下状态".into());
        user.device = Some("MacBook".into());
        user.at = Some("09:15".into());
        let mut reply = Note::plain("hub", "已检查完毕".into());
        reply.at = Some("09:16".into());
        let text: Vec<String> = wrapped_notes(&[user, reply], 50)
            .iter()
            .skip(1)
            .map(|l| l.to_string().trim_end().to_owned())
            .collect();
        assert!(text[0].contains("你 · 来自 MacBook"), "{text:?}");
        assert!(text[0].contains("09:15"), "{text:?}");
        assert!(text[3].contains("◆ hub  09:16"), "{text:?}");
    }

    #[test]
    fn ctrl_o_and_click_toggle_step_expansion() {
        let mut screen = sample(false);
        screen.notes.clear();
        screen.apply_step(cli::TurnStep::Thinking {
            round: 1,
            text: "第一行思考\n第二行思考".into(),
        });
        screen.apply_step(cli::TurnStep::Tool {
            id: "sh-1".into(),
            label: "Shell ls".into(),
            summary: None,
            state: cli::StepState::Done,
            arguments: None,
            diff: None,
            output: Some(
                (1..=12)
                    .map(|i| format!("out {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        });

        let collapsed = buffer_text(&painted(&mut screen, 80, 24).0);
        assert!(!collapsed.contains("第一行思考"), "{collapsed}");
        assert!(
            collapsed.contains("more lines (Ctrl+O 展开)"),
            "{collapsed}"
        );

        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        );
        assert!(screen.expand_steps);
        let expanded = buffer_text(&painted(&mut screen, 80, 32).0);
        assert!(expanded.contains("第一行思考"), "{expanded}");
        assert!(expanded.contains("out 12"), "{expanded}");

        // Clicking the first step row toggles only that step back to collapsed
        let step_start = screen.note_ranges[0].1 as u16;
        let click_row = screen.chat_area.y + step_start;
        let click_col = screen.chat_area.x + 2;
        on_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: click_col,
                row: click_row,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(screen.notes[0].expanded, Some(false));
    }

    #[test]
    fn sidebar_aggregates_changed_files_and_toggles_with_ctrl_b() {
        let mut screen = sample(false);
        screen.apply_step(cli::TurnStep::Tool {
            id: "e1".into(),
            label: "Edit".into(),
            summary: Some("src/main.rs".into()),
            state: cli::StepState::Done,
            arguments: None,
            diff: Some(cli::DiffBlock {
                path: "src/main.rs".into(),
                additions: 3,
                deletions: 1,
                rows: vec![cli::DiffRow::Add("new".into())],
            }),
            output: None,
        });
        screen.apply_step(cli::TurnStep::Tool {
            id: "e2".into(),
            label: "Edit".into(),
            summary: Some("src/main.rs".into()),
            state: cli::StepState::Done,
            arguments: None,
            diff: Some(cli::DiffBlock {
                path: "src/main.rs".into(),
                additions: 2,
                deletions: 4,
                rows: vec![cli::DiffRow::Delete("old".into())],
            }),
            output: None,
        });
        let wide = buffer_text(&painted(&mut screen, 120, 24).0);
        assert!(wide.contains("工作台"), "{wide}");
        assert!(wide.contains("src/main.rs"), "{wide}");
        assert!(wide.contains("+5 -5"), "{wide}");

        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
        );
        assert!(!screen.show_sidebar);
        let hidden = buffer_text(&painted(&mut screen, 120, 24).0);
        assert!(!hidden.contains("工作台"), "{hidden}");
    }

    #[test]
    fn slash_autocomplete_popup_filters_completes_and_navigates() {
        let mut screen = sample(false);
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        );
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        );
        let rendered = buffer_text(&painted(&mut screen, 80, 20).0);
        assert!(rendered.contains("/copy"), "{rendered}");
        assert!(rendered.contains("/clear"), "{rendered}");

        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        assert_eq!(screen.slash_selected, 1);
        on_key(&mut screen, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(screen.draft.text, "/copy code");
    }

    #[test]
    fn command_palette_opens_filters_and_executes_action() {
        let mut screen = sample(false);
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
        );
        assert!(screen.palette.is_some());
        let rendered = buffer_text(&painted(&mut screen, 80, 20).0);
        assert!(rendered.contains("命令面板"), "{rendered}");

        for ch in "sidebar".chars() {
            on_key(
                &mut screen,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            );
        }
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(screen.palette.is_none());
        assert!(!screen.show_sidebar);
    }

    #[test]
    fn picker_filters_agents_and_selects_filtered_match() {
        let mut screen = sample(true);
        if let Some(picker) = screen.picking.as_mut() {
            picker
                .agents
                .push(("coder".into(), "研发助手".into(), "ready".into()));
        }
        for ch in "coder".chars() {
            on_key(
                &mut screen,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            );
        }
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(screen.picking.is_none());
        assert_eq!(screen.agent.as_deref(), Some("coder"));
    }

    #[test]
    fn copy_queues_osc52_effect_without_writing_to_stdout() {
        let mut screen = sample(false);
        screen.notes = vec![Note::plain(
            "hub",
            "看这段代码：\n```rust\nlet x = 42;\n```".into(),
        )];
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        );
        assert_eq!(
            screen.effects,
            vec![UiEffect::CopyOsc52(
                "看这段代码：\n```rust\nlet x = 42;\n```".into()
            )]
        );
        screen.effects.clear();
        screen.draft.set_text("/copy code");
        submit(&mut screen);
        assert_eq!(
            screen.effects,
            vec![UiEffect::CopyOsc52("let x = 42;".into())]
        );
    }

    fn sample(picking: bool) -> Screen {
        Screen {
            base: "http://10.0.0.1:8000".into(),
            mode: cli::ConnectionMode::Server,
            device: "DESKTOP".into(),
            workspace: None,
            target_device: None,
            local_acp_names: vec![],
            agent: Some("personal-assistant".into()),
            session: None,
            notes: vec![
                Note::plain("你", "你好".into()),
                Note::plain("personal-assistant", "在的".into()),
            ],
            draft: Draft::default(),
            scroll: 0,
            follow: true,
            busy: false,
            watch: None,
            turn: 0,
            picking: picking.then(|| Picker {
                agents: vec![("personal-assistant".into(), "助理".into(), "stopped".into())],
                filter: String::new(),
                selected: 0,
                current: Some("personal-assistant".into()),
            }),
            palette: None,
            loading_agents: false,
            view_rows: 1,
            chat_area: Rect::default(),
            jump_pill: None,
            note_ranges: Vec::new(),
            show_sidebar: true,
            expand_steps: false,
            mouse_capture: true,
            slash_selected: 0,
            slash_dismissed: false,
            tick: 0,
            turn_started_at: None,
            pending: None,
            switch_mode: None,
            switch_host: None,
            typewriter: Vec::new(),
            history: History::empty(),
            quit_hint: None,
            quit: false,
            effects: Vec::new(),
        }
    }

    fn painted(
        screen: &mut Screen,
        width: u16,
        height: u16,
    ) -> (ratatui::buffer::Buffer, ratatui::layout::Position) {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal.draw(|frame| draw(frame, screen)).expect("draw");
        let cursor = terminal.backend().cursor_position();
        (terminal.backend().buffer().clone(), cursor)
    }

    fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
        let mut lines = Vec::new();
        for y in 0..buffer.area.height {
            let mut row = String::new();
            let mut x = 0;
            while x < buffer.area.width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += Line::from(symbol).width().max(1) as u16;
            }
            lines.push(row.trim_end().to_owned());
        }
        lines.join("\n")
    }

    fn fg_of(buffer: &ratatui::buffer::Buffer, symbol: &str) -> Option<Color> {
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                if cell.symbol() == symbol {
                    return cell.style().fg;
                }
            }
        }
        None
    }

    #[test]
    fn the_footer_shows_the_keys_that_fit() {
        let mut screen = sample(false);
        let (buffer, _) = painted(&mut screen, 120, 16);
        let text = buffer_text(&buffer);
        assert!(text.contains("Alt+Enter 换行"), "{text}");
        assert!(text.contains("Ctrl+K 面板"), "{text}");
        let (buffer, _) = painted(&mut sample(false), 50, 16);
        let text = buffer_text(&buffer);
        assert!(text.contains("/agent  /quit"), "{text}");
        assert!(!text.contains("Alt+Enter"), "{text}");
    }

    #[test]
    fn the_footer_shows_escape_while_the_agent_is_working() {
        let mut screen = sample(false);
        screen.busy = true;
        let (buffer, _) = painted(&mut screen, 120, 16);
        let text = buffer_text(&buffer);
        assert!(text.contains("Esc 停下"), "{text}");
    }

    #[test]
    fn ctrl_c_asks_before_it_closes() {
        let mut screen = sample(false);
        assert!(!on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        ));
        assert!(!screen.quit);
        assert!(screen.quit_hint.is_some());
        assert!(!on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        ));
        assert!(screen.quit);
    }

    #[test]
    fn escape_asks_the_agent_to_stop_while_it_is_working() {
        let mut screen = sample(false);
        screen.busy = true;
        on_key(&mut screen, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(screen.pending, Some(Outbound::Stop)));
    }

    #[test]
    fn the_up_key_walks_the_lines_that_were_sent() {
        let mut screen = sample(false);
        screen.history.lines = vec!["第一条".into(), "第二条".into()];
        on_key(&mut screen, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(screen.draft.text, "第二条");
        on_key(&mut screen, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(screen.draft.text, "第一条");
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        assert_eq!(screen.draft.text, "第二条");
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        assert_eq!(screen.draft.text, "");
    }

    #[test]
    fn the_up_key_walks_the_lines_inside_a_draft_with_lines() {
        let mut screen = sample(false);
        screen.draft.set_text("第一行\n第二行");
        screen.draft.cursor = screen.draft.text.len();
        on_key(&mut screen, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(screen.draft.cursor, "第一行".len());
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        assert_eq!(screen.draft.cursor, screen.draft.text.len());
    }

    #[test]
    fn a_pasted_line_lands_in_the_box() {
        let mut screen = sample(false);
        on_input(
            &mut screen,
            Some(Ok(Event::Paste("第一行\r\n第二行".to_owned()))),
        );
        assert_eq!(screen.draft.text, "第一行\n第二行");
    }

    #[test]
    fn the_control_keys_edit_the_line() {
        let mut screen = sample(false);
        screen.draft.set_text("hello world");
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        );
        assert_eq!(screen.draft.text, "hello ");
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert_eq!(screen.draft.text, "");
        screen.draft.set_text("hello");
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        );
        assert_eq!(screen.draft.cursor, 0);
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        );
        assert_eq!(screen.draft.text, "ello");
        on_key(
            &mut screen,
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
        );
        assert_eq!(screen.draft.cursor, 4);
    }

    #[test]
    fn a_sent_line_is_remembered() {
        let mut screen = sample(false);
        screen.draft.set_text("你好");
        submit(&mut screen);
        assert_eq!(screen.history.lines, vec!["你好".to_owned()]);
    }

    #[test]
    fn the_input_box_grows_with_the_draft() {
        let mut screen = sample(false);
        assert_eq!(editor_height(&screen, 80), 3);
        screen.draft.set_text("第一行\n第二行\n第三行");
        assert_eq!(editor_height(&screen, 80), 5);
        let (buffer, _) = painted(&mut screen, 80, 16);
        let text = buffer_text(&buffer);
        assert!(text.contains("第一行"), "{text}");
        assert!(text.contains("第二行"), "{text}");
        assert!(text.contains("第三行"), "{text}");
    }

    #[test]
    fn an_agent_reply_carries_emphasis_and_keeps_one_list_marker() {
        let text = "**粗体**和*斜体*，还有 `代码`。\n\n- 第一条很长的列表项内容需要换行";
        let notes = vec![Note::plain("hub", text.into())];
        let lines = wrapped_notes(&notes, 30);
        let text: Vec<String> = lines
            .iter()
            .skip(1)
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        assert_eq!(
            text,
            vec![
                "┃ ◆ hub".to_owned(),
                "┃ 粗体和斜体，还有 代码。".to_owned(),
                "┃".to_owned(),
                "┃ • 第一条很长的列表项内容需要".to_owned(),
                "┃   换行".to_owned(),
            ]
        );
        assert!(
            lines[2]
                .spans
                .iter()
                .any(|span| span.content == "粗体"
                    && span.style.add_modifier.contains(Modifier::BOLD))
        );
        assert!(lines[2].spans.iter().any(
            |span| span.content == "斜体" && span.style.add_modifier.contains(Modifier::ITALIC)
        ));
        assert!(lines[2]
            .spans
            .iter()
            .any(|span| span.content == "代码" && span.style.fg == Some(TOOL)));
    }
}
