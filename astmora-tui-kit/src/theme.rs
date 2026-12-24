//! The colours and styling helpers the terminal client paints with.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

pub const BG: Color = Color::Rgb(19, 19, 26);
pub const SURFACE: Color = Color::Rgb(27, 27, 38);
pub const CODE_BG: Color = Color::Rgb(24, 24, 34);
pub const USER_BG: Color = Color::Rgb(29, 28, 43);
pub const SELECT_BG: Color = Color::Rgb(54, 41, 84);
pub const DIFF_ADD_BG: Color = Color::Rgb(20, 44, 34);
pub const DIFF_ADD_EMPH_BG: Color = Color::Rgb(30, 82, 56);
pub const DIFF_DEL_BG: Color = Color::Rgb(50, 22, 32);
pub const DIFF_DEL_EMPH_BG: Color = Color::Rgb(96, 34, 52);
pub const ERROR_CARD_BG: Color = Color::Rgb(56, 20, 30);
pub const ERROR_CARD_FG: Color = Color::Rgb(255, 146, 158);

pub const FG: Color = Color::Rgb(236, 236, 244);
pub const MUTED: Color = Color::Rgb(152, 154, 174);
pub const SUBTLE: Color = Color::Rgb(98, 100, 120);

pub const ACCENT: Color = Color::Rgb(168, 130, 255);
pub const PINK: Color = Color::Rgb(244, 114, 182);
pub const LAVENDER: Color = Color::Rgb(196, 181, 253);
pub const GOLD: Color = Color::Rgb(251, 191, 36);
pub const PROMPT: Color = Color::Rgb(82, 229, 168);
pub const TOOL: Color = Color::Rgb(96, 186, 255);
pub const ADD: Color = Color::Rgb(74, 222, 128);
pub const ROSE: Color = Color::Rgb(251, 113, 133);
pub const DELETE: Color = ROSE;

pub const BORDER: Color = Color::Rgb(54, 56, 74);
pub const BORDER_FOCUS: Color = Color::Rgb(139, 92, 246);

pub const SYN_STRING: Color = Color::Rgb(134, 239, 172);
pub const SYN_COMMENT: Color = Color::Rgb(108, 112, 134);

/// The base style every region starts from.
pub fn ink() -> Style {
    Style::default().bg(BG).fg(FG)
}

/// Interpolate a smooth RGB gradient across characters of `text`.
pub fn gradient_spans(
    text: &str,
    from: (u8, u8, u8),
    to: (u8, u8, u8),
    bg: Option<Color>,
    bold: bool,
) -> Vec<Span<'static>> {
    let count = text.chars().count();
    if count == 0 {
        return Vec::new();
    }
    let denom = (count.saturating_sub(1)).max(1) as f32;
    text.chars()
        .enumerate()
        .map(|(index, ch)| {
            let t = if count == 1 {
                0.0
            } else {
                index as f32 / denom
            };
            let lerp = |a: u8, b: u8| -> u8 {
                (a as f32 + (b as f32 - a as f32) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            let color = Color::Rgb(lerp(from.0, to.0), lerp(from.1, to.1), lerp(from.2, to.2));
            let mut style = Style::default().fg(color);
            if let Some(bg) = bg {
                style = style.bg(bg);
            }
            if bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            Span::styled(ch.to_string(), style)
        })
        .collect()
}

/// Fill `spans` with a uniform background color out to `target_width` columns.
pub fn pad_spans(
    mut spans: Vec<Span<'static>>,
    target_width: usize,
    bg: Color,
) -> Vec<Span<'static>> {
    let mut used = 0usize;
    for span in &mut spans {
        used += UnicodeWidthStr::width(span.content.as_ref());
        if span.style.bg.is_none() {
            span.style = span.style.bg(bg);
        }
    }
    if target_width > used {
        spans.push(Span::styled(
            " ".repeat(target_width - used),
            Style::default().bg(bg),
        ));
    }
    spans
}
