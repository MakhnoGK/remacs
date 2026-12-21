use std::collections::HashMap;
use std::iter;
use std::mem;

use gpui::{
    Along, AnyElement, Bounds, Context, Div, Pixels, Point, Window, div, point, prelude::*, px,
    rgba, size,
};
use remacs_core::{Axis, Layout, ToolbarButton, WindowId};
use remacs_theme::{color, font, glass};

use super::header::HeaderParts;
use super::screen::full_screen_bounds;
use super::{Divider, EditorView, ROW_MARGIN, placed};
use crate::bottom_row::Hints;
use crate::changes_view::render_changes;
use crate::outline_view::{
    beside_left, fits_beside, max_outline_lines, render_text_side, render_toolbar, text_side_end,
};
use crate::table_view::{
    LIST_BOTTOM, ROW_PITCH, ROWS_TOP, TableCursor, down_to_the_row, fits_preview, render_notice,
    render_table,
};
use crate::widgets::{PressExt, Scrolled, StyleExt};

/// What a window is drawn as, and what of it goes elsewhere: its title bar, its keys for
/// the bottom row, its popups.
pub(super) struct WindowParts {
    pub(super) body: AnyElement,
    pub(super) header: HeaderParts,
    pub(super) hints: Hints,
    pub(super) popups: Vec<AnyElement>,
    /// Drawn as text, whose popups they are.
    pub(super) text_shown: bool,
}

impl EditorView {
    /// Makes the editor display `window`, and `window_state` its, until
    /// [`EditorView::leave_window`]; the selected window needs neither.
    pub(super) fn enter_window(&mut self, window: WindowId) {
        self.editor.display_window(window);
        self.switch_state(window);
    }

    pub(super) fn leave_window(&mut self) {
        self.editor.end_display();
        self.follow_selection();
    }

    /// Runs `act` with the window drawn at `position` entered, if there is one.
    pub(super) fn in_window_at<R>(
        &mut self,
        position: Point<Pixels>,
        act: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let under = iter::once((&self.state_window, &self.window_state))
            .chain(&self.other_states)
            .find(|(_, state)| state.area.contains(&position))
            .map(|(window, _)| *window);
        if let Some(window) = under {
            self.enter_window(window);
        }
        let result = act(self);
        self.leave_window();
        result
    }

    /// Makes `window_state` the selected window's again, after a command or a click
    /// selected another.
    pub(super) fn follow_selection(&mut self) {
        self.switch_state(self.editor.selected_window());
    }

    fn switch_state(&mut self, window: WindowId) {
        if window == self.state_window {
            return;
        }
        let state = self.other_states.remove(&window).unwrap_or_default();
        let left = mem::replace(&mut self.window_state, state);
        let left_window = mem::replace(&mut self.state_window, window);
        self.other_states.insert(left_window, left);
    }

    /// Whether the window being drawn or handled is the selected one.
    pub(super) fn drawing_selected(&self) -> bool {
        self.editor.displayed_window() == self.editor.selected_window()
    }

    /// A click on a window not selected selects it, before what was clicked takes it; a
    /// click on any window takes the keys back from the pane.
    pub(super) fn select_clicked(&mut self, window: WindowId, cx: &mut Context<Self>) {
        let other = window != self.editor.selected_window();
        if other || self.editor.pane_focused() {
            if other {
                self.editor.select_window(window);
            }
            self.editor.focus_pane(false);
            self.follow_selection();
            cx.notify();
        }
    }

    /// For each screen windows show, the window that sizes it: the selected one if it
    /// shows it, else the first in order on screen (ADR 0073).
    pub(super) fn screen_owners(&mut self, windows: &[WindowId]) -> HashMap<String, WindowId> {
        let selected = self.editor.selected_window();
        let mut owners = HashMap::new();
        for &window in windows {
            self.editor.display_window(window);
            let name = self.editor.window_buffer().name();
            if self.editor.is_screen(name) && (window == selected || !owners.contains_key(name)) {
                owners.insert(name.to_owned(), window);
            }
            self.editor.end_display();
        }
        owners
    }

    /// The window the editor displays, laid out in `window_state.frame`.
    pub(super) fn render_window(
        &mut self,
        screen_owners: &HashMap<String, WindowId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> WindowParts {
        let window_name = self.editor.window_buffer().name().to_owned();
        let showing_screen = self.editor.is_screen(&window_name);
        self.window_state.showing_screen = showing_screen;
        let (frame_size, reserved) = (self.window_state.frame.size, self.window_state.reserved);
        // Tables and outlines are laid out in the window from where text starts down to the
        // pane, leaving under them room for the bottom row, which rides on the pane.
        let rows_top = self.top_inset();
        let rows_area_height = frame_size.height - reserved - rows_top;
        let rows_area =
            Bounds::new(point(px(0.0), rows_top), size(frame_size.width, rows_area_height));
        let first_line = self.editor.viewport.first_line;
        let table_height = rows_area_height - px(ROWS_TOP) - px(LIST_BOTTOM);
        let table_rows = (table_height / px(ROW_PITCH)).floor().max(1.0) as usize;
        // One row more than fits is partly scrolled in; another tells whether there are
        // rows below.
        let table = (!showing_screen)
            .then(|| self.editor.table(first_line..first_line + table_rows + 2))
            .flatten();
        let outline = if table.is_some() || showing_screen {
            None
        } else {
            let lines = max_outline_lines(rows_area_height);
            self.render_outline(lines, rows_area_height, window, cx)
        };
        self.window_state.showing_rows = table.is_some() || outline.is_some();
        let (mut header, mut text_shown) = (HeaderParts::default(), false);
        // Kept only while a well of choices is drawn.
        let thumb = self.window_state.thumb.take();
        self.window_state.text_left = px(0.0);
        self.window_state.number_width = None;
        let (body, hints, popups) = match (table, outline) {
            _ if showing_screen => {
                let controls = self.editor.text_controls().unwrap_or_default();
                header.lead = controls.tabs.map(|tabs| self.render_header_tabs(tabs, cx));
                header.toolbar = toolbar(controls.toolbar, cx);
                let insets = (f32::from(self.top_inset()), f32::from(self.bottom_inset()));
                let bounds = full_screen_bounds(frame_size, reserved, insets, self.screen_fills);
                let body = match screen_owners.get(&window_name) {
                    Some(&owner) if owner != self.editor.displayed_window() => {
                        Some(placed(bounds).child(render_shown_elsewhere(owner, cx)))
                    }
                    _ => {
                        let (offset, band) =
                            (self.window_state.frame.origin, self.window_state.fade_room);
                        let under = rgba(glass::window_tint()).into();
                        let top_left = bounds.origin - point(px(0.0), band);
                        let drawn = Bounds::from_corners(top_left, bounds.bottom_right());
                        self.render_screen_in(&window_name, bounds, band, offset, under, window, cx)
                            .map(|screen| placed(drawn).child(screen))
                    }
                };
                (body.unwrap_or_else(div).into_any_element(), controls.hints, Vec::new())
            }
            (None, Some((body, hints, outline_toolbar, tabs))) => {
                header.toolbar = outline_toolbar;
                if !tabs.is_empty() {
                    let tabs = self.render_choices(tabs, thumb, window, cx);
                    header.column = Some((beside_left(), tabs));
                }
                (placed(rows_area).child(body).into_any_element(), hints, Vec::new())
            }
            (Some(mut table), _) => {
                self.editor.viewport.set_height(table_rows);
                self.editor.viewport.margins = (1, 1);
                let top = self.advance_scroll(table_rows, window);
                let first_line = top as usize;
                if first_line != self.editor.viewport.first_line
                    && let Some(shown) = self.editor.table(first_line..first_line + table_rows + 2)
                {
                    table = shown;
                }
                let scrolled = Scrolled {
                    above: top > 0.0,
                    below: table.rows.len() > table_rows + usize::from(top.fract() > 0.0),
                };
                table.rows.truncate(table_rows + 1);
                let hints = table.hints;
                let crumbs = mem::take(&mut table.crumbs);
                header.lead = (!crumbs.is_empty()).then(|| self.render_path(crumbs, cx));
                header.lead_padded = header.lead.is_some();
                let sort = mem::take(&mut table.sort);
                if !sort.is_empty() {
                    header.beside.push(self.render_choices(sort, thumb, window, cx));
                }
                header.beside.extend(
                    table.notice.take().map(|notice| render_notice(notice).into_any_element()),
                );
                let side = match (table.changes.take(), table.preview.take()) {
                    _ if !fits_preview(frame_size.width) => None,
                    (Some(changes), _) => Some(render_changes(changes, cx)),
                    (None, preview) => preview.map(|preview| self.render_preview(preview)),
                };
                // The bottom row keeps clear of a side in the window at the bottom right, which
                // then goes down as far as the row, rising and falling with the pane as it comes
                // and goes, while the rows above it take their room at once.
                let viewport = window.viewport_size();
                let clip = self.window_state.clip;
                let cornered = clip.right() == viewport.width && clip.bottom() == viewport.height;
                if cornered {
                    self.side_beside = side.is_some();
                }
                let row_lift = self.row_lift();
                self.side_row_lift = Some(row_lift);
                let side = side.map(|side| match cornered {
                    true => down_to_the_row(side, row_lift - reserved),
                    false => side,
                });
                let buffer = self.editor.window_buffer();
                let cursor = TableCursor {
                    line: buffer.point_line(),
                    column: buffer.point_column(),
                    regions: (first_line..first_line + table.rows.len())
                        .map(|line| self.region_columns(line))
                        .collect(),
                    composition: (self.drawing_selected() && self.editor.minibuffer().is_none())
                        .then_some(&self.composition),
                };
                let body = render_table(table, first_line, scrolled, top.fract(), cursor, side, cx);
                (placed(rows_area).child(body).into_any_element(), hints, Vec::new())
            }
            (None, None) => {
                let mut controls = self.editor.text_controls().unwrap_or_default();
                let side_width = self.diff.side_width;
                let side =
                    (controls.side.take()).filter(|_| fits_beside(frame_size.width, side_width));
                if side.is_some() {
                    self.window_state.text_left = text_side_end(side_width) - px(ROW_MARGIN);
                }
                self.window_state.number_width = controls.number_width;
                let (body, popups) = self.render_text(window, cx);
                let side = side.map(|side| {
                    placed(rows_area).child(render_text_side(
                        side,
                        side_width,
                        rows_area_height,
                        cx,
                    ))
                });
                let body = div().absolute().inset_0().child(body).children(side);
                header.toolbar = toolbar(controls.toolbar, cx);
                text_shown = true;
                (body.into_any_element(), controls.hints, popups)
            }
        };
        WindowParts { body, header, hints, popups, text_shown }
    }
}

/// `buttons` at the right of the window's title bar, unless there are none.
fn toolbar(buttons: Vec<ToolbarButton>, cx: &mut Context<EditorView>) -> Option<AnyElement> {
    (!buttons.is_empty()).then(|| render_toolbar(buttons, cx).into_any_element())
}

/// The direction a split's windows follow each other in.
pub(super) fn along(axis: Axis) -> gpui::Axis {
    match axis {
        Axis::Rows => gpui::Axis::Vertical,
        Axis::Columns => gpui::Axis::Horizontal,
    }
}

/// Lays `layout` out in `bounds`, each window's share rounded to whole pixels, splits'
/// dividers depth first.
pub(super) fn lay_out(
    layout: &Layout,
    bounds: Bounds<Pixels>,
    areas: &mut Vec<(WindowId, Bounds<Pixels>)>,
    dividers: &mut Vec<Divider>,
) {
    match layout {
        Layout::Window(window) => areas.push((*window, bounds)),
        Layout::Split { axis, ratio, first, second } => {
            let (Bounds { origin, size }, direction) = (bounds, along(*axis));
            let length = (size.along(direction) * *ratio).round();
            let first_bounds = Bounds::new(origin, size.apply_along(direction, |_| length));
            let second_bounds = Bounds::new(
                origin.apply_along(direction, |start| start + length),
                size.apply_along(direction, |whole| whole - length),
            );
            dividers.push(Divider {
                split: dividers.len(),
                axis: *axis,
                bounds,
                at: second_bounds.origin.along(direction),
                min: px(0.0),
            });
            lay_out(first, first_bounds, areas, dividers);
            lay_out(second, second_bounds, areas, dividers);
        }
    }
}

/// A 1px line centered in a strip `grab` wide that dragging moves, over the title bars it
/// crosses; and apart from them, to go under the bottom row, where a line between windows
/// side by side goes on past the windows' area down to where their text ends,
/// `text_bottom`, taking no mouse: the key hints are often over it.
pub(super) fn render_dividers(
    dividers: &[Divider],
    grab: Pixels,
    (area_bottom, text_bottom): (Pixels, Pixels),
    cx: &mut Context<EditorView>,
) -> (Vec<Div>, Vec<Div>) {
    let line = |element: Div| element.bg(rgba(glass::ink(0x14)));
    let (strips, below): (Vec<_>, Vec<_>) = dividers
        .iter()
        .map(|&divider| {
            let Bounds { origin, size } = divider.bounds;
            let reaches_text = divider.bounds.bottom() == area_bottom && text_bottom > area_bottom;
            let below = (divider.axis == Axis::Columns && reaches_text).then(|| {
                let top_left = point(divider.at - px(0.5), area_bottom);
                let bottom_right = point(divider.at + px(0.5), text_bottom);
                line(placed(Bounds::from_corners(top_left, bottom_right)))
            });
            let direction = along(divider.axis);
            let strip = placed(Bounds::new(
                origin.apply_along(direction, |_| divider.at - grab / 2.0),
                size.apply_along(direction, |_| grab),
            ));
            let strip = match divider.axis {
                Axis::Rows => strip.cursor_row_resize().child(line(div().w_full().h(px(1.0)))),
                Axis::Columns => strip.cursor_col_resize().child(line(div().h_full().w(px(1.0)))),
            };
            let strip = strip.flex().items_center().justify_center().occlude();
            let strip = strip.on_press(cx, move |view, cx| {
                view.divider_drag = Some(divider);
                cx.notify();
            });
            (strip, below)
        })
        .unzip();
    (strips, below.into_iter().flatten().collect())
}

/// In place of a screen another window sizes; a click selects that window.
fn render_shown_elsewhere(owner: WindowId, cx: &mut Context<EditorView>) -> AnyElement {
    let notice = div().size_full().flex().items_center().justify_center().ui();
    let notice = notice.text(font::ui_size(), color::fg_dim()).child("Shown in another window");
    notice.on_press(cx, move |view, cx| view.select_clicked(owner, cx)).into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::size;
    use remacs_core::Editor;

    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn lays_out_splits_depth_first_in_whole_pixels() {
        let mut editor = Editor::new(&[]);
        editor.split_window(Axis::Columns);
        editor.split_window(Axis::Rows);
        let (mut areas, mut dividers) = (Vec::new(), Vec::new());
        lay_out(editor.layout(), bounds(0.0, 0.0, 101.0, 50.0), &mut areas, &mut dividers);
        assert_eq!(areas[0].0, editor.selected_window());
        let areas: Vec<_> = areas.into_iter().map(|(_, area)| area).collect();
        assert_eq!(
            areas,
            [
                bounds(0.0, 0.0, 51.0, 25.0),
                bounds(0.0, 25.0, 51.0, 25.0),
                bounds(51.0, 0.0, 50.0, 50.0),
            ]
        );
        let lines: Vec<_> = dividers
            .iter()
            .map(|divider| (divider.split, divider.axis, divider.at, divider.bounds))
            .collect();
        assert_eq!(
            lines,
            [
                (0, Axis::Columns, px(51.0), bounds(0.0, 0.0, 101.0, 50.0)),
                (1, Axis::Rows, px(25.0), bounds(0.0, 0.0, 51.0, 50.0)),
            ]
        );
    }
}
