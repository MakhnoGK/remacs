//! A window's title bar (ADR 0098): a bar of glass over its top with its title after macOS's
//! window buttons, or what stands in for it; what goes beside it and over a column; its
//! toolbar.

use std::time::Instant;

use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, MouseButton, Pixels, Point, Window, div,
    prelude::*, px,
};
use remacs_core::Button;
use remacs_theme::{color, font};

use super::EditorView;
use crate::assets::CHEVRON_ICON;
use crate::smooth_scroll::Glide;
use crate::table_view::clickable;
use crate::widgets::{
    PILL_ITEM_HEIGHT, StyleExt, TOOL_HEIGHT, TOOL_RADIUS, WELL_INSET, WELL_ITEM_RADIUS, control,
    modified_dot, segmented, svg_icon, text_width, title_bar,
};

/// From the bar's left end, or from macOS's window buttons, to its first item; from its
/// last to its right end.
const BAR_START: f32 = 18.0;
const BAR_END: f32 = 10.0;
/// Between the bar's items.
const BAR_GAP: f32 = 6.0;
/// From the left of the column at the right to its choices.
const COLUMN_START: f32 = 14.0;
/// On each side of a choice's label, and of a crumb's.
const CHOICE_PADDING: f32 = 12.0;
const CRUMB_PADDING: f32 = 4.0;
/// Between choices in their well.
const CHOICE_GAP: f32 = 2.0;
/// From the end of a listing's path to what follows it.
const PATH_END: f32 = 16.0;

/// What a window shows in its title bar besides its title.
#[derive(Default)]
pub(super) struct HeaderParts {
    /// In place of its name: chips, or a listing's path.
    pub(super) lead: Option<AnyElement>,
    /// The lead starts with a flat button, its label in from its edge: a path's.
    pub(super) lead_padded: bool,
    /// After the title, e.g. a listing's sort.
    pub(super) beside: Vec<AnyElement>,
    /// Over the column at the right, from its left edge in the window: e.g. the git
    /// status's tabs.
    pub(super) column: Option<(Pixels, AnyElement)>,
    /// At the bar's right.
    pub(super) toolbar: Option<AnyElement>,
}

impl HeaderParts {
    pub(super) fn is_empty(&self) -> bool {
        self.lead.is_none()
            && self.beside.is_empty()
            && self.column.is_none()
            && self.toolbar.is_none()
    }
}

/// Drags the frame by `element`, as a title bar would; a double click zooms it.
fn drags_window(element: Div) -> Div {
    element.on_mouse_down(MouseButton::Left, |event, window, cx| {
        cx.stop_propagation();
        match event.click_count {
            2 => window.titlebar_double_click(),
            _ => window.start_window_move(),
        }
    })
}

/// Where the thumb under a well's selected choice is drawn, and how wide: gliding to the one
/// selected.
pub(super) type Thumb = (Glide, Glide);

impl EditorView {
    /// A window's title bar, dragging the frame at its top where no chip or button takes the
    /// click: at its left its title, or the lead in place of it, after macOS's window buttons
    /// in the frame's top left corner. None where it would show nothing.
    pub(super) fn render_header(&self, parts: HeaderParts, split: bool) -> Option<Div> {
        // Elsewhere than on macOS the desktop's title bar names a window alone.
        let named = split || cfg!(target_os = "macos");
        if !named && parts.is_empty() {
            return None;
        }
        let lead = match parts.lead {
            Some(lead) => Some(div().flex().min_w_0().child(lead)),
            None => named.then(|| self.render_title(split)),
        };
        // A padded lead's first label where a title's would be.
        let start = self.lead_start() - if parts.lead_padded { CRUMB_PADDING } else { 0.0 };
        let beside = parts.beside.into_iter().map(|item| div().flex_none().child(item));
        // A long lead gives way to what is beside it, and ends where the column's choices
        // start.
        let left = div().flex().items_center().gap(px(BAR_GAP)).min_w_0().overflow_hidden();
        let left = left.children(lead).children(beside);
        let (left, column) = match parts.column {
            Some((column_left, choices)) => {
                let choices_left = column_left + px(COLUMN_START);
                let left = left.max_w(choices_left - px(start + BAR_GAP));
                let column = div().absolute().top_0().bottom_0().left(choices_left);
                (left, Some(column.flex().items_center().child(choices)))
            }
            None => (left, None),
        };
        let toolbar = parts.toolbar.map(|bar| div().flex_none().child(bar));
        let bar = title_bar(self.title_bar.height, self.title_bar.opacity, self.title_bar.blur)
            .gap(px(BAR_GAP))
            .pl(px(start))
            .pr(px(BAR_END))
            .ui()
            .text_size(px(font::ui_size()))
            .child(left)
            .child(div().flex_1())
            .children(toolbar)
            .children(column);
        // Under another window, the bar only keeps clicks from the text under it.
        let at_top = self.window_state.clip.origin.y == px(0.0);
        Some(match at_top {
            true => drags_window(bar),
            false => bar.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        })
    }

    /// The window buffer's name, bright in the selected window, with whether it is
    /// modified. Named as buffers are listed: a terminal by the title its program sets.
    fn render_title(&self, split: bool) -> Div {
        let buffer = self.editor.window_buffer();
        let name = div().min_w_0().truncate().child(self.editor.shown_name(buffer));
        let name = match !split || self.drawing_selected() {
            true => name.font_weight(FontWeight::SEMIBOLD).fg(color::fg_main()),
            false => name.font_weight(FontWeight::MEDIUM),
        };
        let modified = buffer.is_modified().then(modified_dot);
        let title = div().row(BAR_GAP).min_w_0().ui().text(font::ui_size(), color::fg_dim());
        title.child(name).children(modified).children(self.app_suffix())
    }

    /// "— Remacs", after what names the window in the frame's top left corner.
    fn app_suffix(&self) -> Option<Div> {
        self.top_left().then(|| div().flex_none().child("— Remacs"))
    }

    /// The window being drawn is in the frame's top left corner, under macOS's buttons.
    fn top_left(&self) -> bool {
        self.window_state.clip.origin == Point::default()
    }

    /// From the bar's left end to the last of macOS's window buttons' right edge; none
    /// where they do not show.
    fn buttons_end(&self) -> Option<f32> {
        (self.frame_buttons && self.top_left()).then(|| self.title_bar.buttons_end())
    }

    /// Where a window's title, or the lead in its place, starts in its bar.
    pub(super) fn lead_start(&self) -> f32 {
        self.buttons_end().unwrap_or(0.0) + BAR_START
    }

    /// A listing's path, its directories each a flat button, the first one's label where
    /// a title's would be; on a long path the outer ones give way first.
    pub(super) fn render_path(&self, crumbs: Vec<Button>, cx: &mut Context<Self>) -> AnyElement {
        let chevron = || svg_icon(CHEVRON_ICON, 10.0, color::fg_muted()).flex_none();
        let crumbs = crumbs.into_iter().enumerate().flat_map(|(index, crumb)| {
            let label = div().min_w_0().truncate().child(crumb.label);
            let button = div().row(0.0).bar(TOOL_HEIGHT, CRUMB_PADDING).rounded(px(TOOL_RADIUS));
            let button = match crumb.selected {
                true => (button.flex_none().font_weight(FontWeight::SEMIBOLD))
                    .text(font::ui_size(), color::fg_main()),
                false => {
                    button.min_w_0().font_weight(FontWeight::MEDIUM).status_text(color::fg_dim())
                }
            };
            let button =
                clickable(control(("crumb", index), button.child(label), false), crumb.action, cx);
            let chevron = (index > 0).then(|| chevron().into_any_element());
            chevron.into_iter().chain([button.into_any_element()])
        });
        let suffix = self.app_suffix().map(|suffix| suffix.ml(px(4.0)).mr(px(PATH_END - BAR_GAP)));
        let path = div().row(2.0).min_w_0();
        path.children(crumbs).children(suffix).into_any_element()
    }

    /// `choices` side by side in a well, the selected one raised on a thumb that slides to it
    /// from where `thumb`, the window's last, was.
    pub(super) fn render_choices(
        &mut self,
        choices: Vec<Button>,
        thumb: Option<Thumb>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label_width = |label: &str| text_width(label, font::ui(), font::status_size(), window);
        let widths: Vec<f32> = (choices.iter())
            .map(|choice| f32::from(label_width(&choice.label)) + 2.0 * CHOICE_PADDING)
            .collect();
        let lefts: Vec<f32> = (widths.iter())
            .scan(0.0, |left, width| {
                let at = *left;
                *left += width + CHOICE_GAP;
                Some(at)
            })
            .collect();
        let thumb = choices.iter().position(|choice| choice.selected).map(|selected| {
            let (to_left, to_width) = (lefts[selected], widths[selected]);
            let (mut left, mut width) = thumb.unwrap_or_else(|| {
                let (mut left, mut width) = Thumb::default();
                left.place(to_left);
                width.place(to_width);
                (left, width)
            });
            let (now, duration) = (Instant::now(), self.transitions.segment());
            let (shown_left, shown_width) = (
                left.advance(to_left, now, duration, f32::MAX),
                width.advance(to_width, now, duration, f32::MAX),
            );
            if left.is_animating() || width.is_animating() {
                window.request_animation_frame();
            }
            self.window_state.thumb = Some((left, width));
            // Placed from inside the well's border, as its items are.
            let (side, top) = WELL_INSET;
            let thumb = div().absolute().top(px(top)).left(px(side + shown_left));
            thumb.w(px(shown_width)).h(px(PILL_ITEM_HEIGHT)).rounded(px(WELL_ITEM_RADIUS)).raised()
        });
        let choices =
            choices.into_iter().zip(widths).enumerate().map(|(index, (choice, width))| {
                let text = if choice.selected { color::fg_main() } else { color::fg_dim() };
                let label = div().row(0.0).justify_center().w(px(width)).h(px(PILL_ITEM_HEIGHT));
                let label = label.font_weight(FontWeight::MEDIUM);
                let label =
                    label.rounded(px(WELL_ITEM_RADIUS)).status_text(text).child(choice.label);
                let id = ElementId::from(("choice", index));
                let label = match choice.selected {
                    true => label.id(id),
                    false => control(id, label, false),
                };
                clickable(label, choice.action, cx)
            });
        let well = segmented().relative().gap(px(CHOICE_GAP)).children(thumb).children(choices);
        well.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).into_any_element()
    }
}
