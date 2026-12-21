//! Chips for buffers of one kind, like terminals: their state, what happened in them
//! unseen, a `+N` for those that do not fit and a `+` for another.

use std::rc::Rc;

use gpui::{
    Context, Div, FontWeight, ParentElement, Stateful, Styled, div, prelude::*, px, rgb, rgba,
};
use remacs_core::{Editor, Tab, TabState, Tabs};
use remacs_theme::{color, font, glass};

use crate::assets::{CHEVRON_DOWN_ICON, PLUS_ICON};
use crate::editor_view::EditorView;
use crate::table_view::clickable;
use crate::widgets::{
    PILL_BUTTON_WIDTH, PILL_ITEM_HEIGHT, PILL_ITEM_RADIUS, StyleExt, TOOL_HEIGHT, TOOL_RADIUS,
    WELL_INSET, WELL_ITEM_RADIUS, control, segmented, svg_icon, tooltip,
};

/// Of chips and of toolbar buttons, which sit in pills.
pub const CHIP_HEIGHT: f32 = PILL_ITEM_HEIGHT;
const CHIP_PADDING: f32 = 10.0;
/// Of a chip's padding and dots, beside its label's characters.
const CHIP_CHROME: f32 = 40.0;
/// Of a character's advance, in ems, the widest the interface font's average gets.
const CHAR_ADVANCE: f32 = 0.61;
const OVERFLOW_WIDTH: f32 = 52.0;

/// How chips sit: side by side in a pill, or in a well of the title bar with the `+` a flat
/// button after it.
struct ChipLook {
    gap: f32,
    radius: f32,
    /// From the chips' end to the `+`.
    add_gap: f32,
    add_height: f32,
    add_radius: f32,
}

const IN_PILL: ChipLook = ChipLook {
    gap: 4.0,
    radius: PILL_ITEM_RADIUS,
    add_gap: 4.0,
    add_height: CHIP_HEIGHT,
    add_radius: PILL_ITEM_RADIUS,
};
const IN_WELL: ChipLook = ChipLook {
    gap: 2.0,
    radius: WELL_ITEM_RADIUS,
    add_gap: 6.0,
    add_height: TOOL_HEIGHT,
    add_radius: TOOL_RADIUS,
};

/// As many chips as fit in `width`, the selected one always; the rest behind `+N`. `in_well`,
/// in the title bar, they sit in a well.
pub fn render_tabs(tabs: Tabs, width: f32, in_well: bool, cx: &mut Context<EditorView>) -> Div {
    let look = if in_well { &IN_WELL } else { &IN_PILL };
    let Tabs { tabs, list, add } = tabs;
    let widths: Vec<f32> = tabs.iter().map(chip_width).collect();
    let selected = tabs.iter().position(|tab| tab.selected);
    let well_sides = if in_well { 2.0 * (WELL_INSET.0 + 1.0) } else { 0.0 };
    let room = width - PILL_BUTTON_WIDTH - look.add_gap - well_sides;
    let gap = look.gap;
    let mut shown = vec![false; tabs.len()];
    let mut used = selected.map_or(0.0, |index| {
        shown[index] = true;
        widths[index] + gap
    });
    for (index, chip) in widths.iter().enumerate() {
        if shown[index] {
            continue;
        }
        let hidden_after = shown.iter().filter(|shown| !**shown).count() > 1;
        let reserve = if hidden_after { OVERFLOW_WIDTH } else { 0.0 };
        if used + chip + gap + reserve > room {
            break;
        }
        used += chip + gap;
        shown[index] = true;
    }
    let hidden = shown.iter().filter(|shown| !**shown).count();
    let chips: Vec<_> = (tabs.into_iter().zip(shown).enumerate())
        .filter_map(|(index, (tab, shown))| shown.then(|| render_tab(index, tab, look, cx)))
        .collect();
    let add_button = div()
        .row(0.0)
        .flex_none()
        .justify_center()
        .h(px(look.add_height))
        .min_w(px(PILL_BUTTON_WIDTH))
        .rounded(px(look.add_radius))
        .child(svg_icon(PLUS_ICON, 14.0, color::fg_body()));
    let add_button = control("add-chip", add_button, false).tooltip(tooltip("New"));
    let chips = div()
        .row(gap)
        .flex_none()
        .children(chips)
        .when(hidden > 0, |row| row.child(render_overflow(hidden, list, look, cx)));
    let chips = if in_well { segmented().child(chips) } else { chips };
    div().row(look.add_gap).flex_none().child(chips).child(clickable(
        add_button,
        command_action(add),
        cx,
    ))
}

fn chip_width(tab: &Tab) -> f32 {
    CHIP_CHROME + tab.label.chars().count() as f32 * font::status_size() * CHAR_ADVANCE
}

/// A chip `gap` apart from its children.
fn chip(gap: f32, look: &ChipLook) -> Div {
    let chip = div().row(gap).flex_none().bar(CHIP_HEIGHT, CHIP_PADDING);
    chip.rounded(px(look.radius)).ui().font_weight(FontWeight::MEDIUM)
}

/// Raised while selected; a failed program's in the error color, an ended one's faint.
fn render_tab(
    index: usize,
    tab: Tab,
    look: &ChipLook,
    cx: &mut Context<EditorView>,
) -> Stateful<Div> {
    let Tab { label, selected, state, activity, bell, editing, action } = tab;
    let text = match state {
        _ if selected => color::fg_main(),
        TabState::Exited(code) if code != 0 => color::fg_flagged(),
        TabState::Exited(_) => color::fg_faint(),
        _ => color::fg_dim(),
    };
    let dot = if bell { color::warning() } else { color::accent() };
    let chip = chip(6.0, look)
        .relative()
        .whitespace_nowrap()
        .status_text(text)
        .when(state == TabState::Running, |chip| chip.child(running_dot()))
        .child(editing.unwrap_or(label))
        .map(|chip| match state {
            TabState::Exited(code) => chip.child(exit_badge(code)),
            _ => chip,
        })
        .when(activity || bell, |chip| chip.child(corner_dot(dot)));
    clickable(control(("chip", index), chip, selected), action, cx)
}

/// A dot `size` pixels across in `fill`, ringed by `ring`, with alpha.
fn dot(size: f32, fill: u32, ring: u32) -> Div {
    div().size(px(size)).rounded_full().bg(rgb(fill)).border_2().border_color(rgba(ring))
}

fn running_dot() -> Div {
    dot(7.0, color::vc_added(), color::vc_added() << 8 | 0x2e).flex_none()
}

fn exit_badge(code: i32) -> Div {
    let (background, text) = if code == 0 {
        (glass::ink(0x14), color::fg_dim())
    } else {
        (color::error() << 8 | 0x38, color::fg_flagged())
    };
    let badge = div().row(0.0).bar(16.0, 4.0).rounded_fill(4.0, background);
    badge.text(10.0, text).child(code.to_string())
}

/// New output, or the bell, since the chip's buffer was last shown.
fn corner_dot(tone: u32) -> Div {
    dot(8.0, tone, color::bg_main() << 8 | 0xf2).absolute().top(px(-3.0)).right(px(-3.0))
}

fn render_overflow(
    hidden: usize,
    list: &'static str,
    look: &ChipLook,
    cx: &mut Context<EditorView>,
) -> Stateful<Div> {
    let chip = chip(5.0, look)
        .status_text(color::fg_dim())
        .child(format!("+{hidden}"))
        .child(svg_icon(CHEVRON_DOWN_ICON, 9.0, color::fg_dim()));
    clickable(control("overflow-chip", chip, false), command_action(list), cx)
}

fn command_action(command: &'static str) -> remacs_core::Action {
    Rc::new(move |editor: &mut Editor| {
        let run = editor.commands().get(command).ok_or("No such command")?.run;
        run(editor)
    })
}
