use std::time::Instant;

use gpui::{
    AnyElement, Bounds, Context, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    ScrollWheelEvent, SharedString, Size, Window, div, point, prelude::*, px, size,
};
use remacs_core::{PaneButton, ScreenButton, ScreenMouse, ScreenPointer, ScreenSize, Tabs};
use remacs_theme::font;

use super::EditorView;
use super::text::cached_metrics;
use crate::key_input::to_modifiers;
use crate::pane_view::render_button;
use crate::screen_view::{Cell as ScreenCell, cell_at, render_screen, screen_size};
use crate::tabs_view::render_tabs;
use crate::text_zoom::TextZoom;
use crate::widgets::StyleExt;

/// Around the window buffer's screen: its sides, and under it, more than the text keeps
/// clear of the capsules.
const SCREEN_SIDE: f32 = 24.0;
const SCREEN_BOTTOM_GAP: f32 = 8.0;
/// Kept clear of chips on the header's right, for the terminal's one button.
const HEADER_BUTTONS_WIDTH: f32 = 200.0;

/// Where a screen's cells are drawn, to map the mouse to them.
#[derive(Clone)]
pub(super) struct ScreenArea {
    pub(super) buffer: String,
    origin: Point<Pixels>,
    cell: ScreenCell,
    size: ScreenSize,
}

impl ScreenArea {
    /// The mouse at `position`, over the cell under it or the nearest one.
    pub(super) fn pointer(
        &self,
        position: Point<Pixels>,
        modifiers: &gpui::Modifiers,
        mouse: ScreenMouse,
    ) -> ScreenPointer {
        let (row, column) = cell_at(
            (position.x - self.origin.x).max(px(0.0)),
            (position.y - self.origin.y).max(px(0.0)),
            self.cell,
        );
        ScreenPointer {
            row: row.min(self.size.rows.saturating_sub(1)),
            column: column.min(self.size.columns.saturating_sub(1)),
            modifiers: to_modifiers(modifiers),
            mouse,
        }
    }
}

pub(super) fn screen_button(button: MouseButton) -> ScreenButton {
    match button {
        MouseButton::Right => ScreenButton::Right,
        MouseButton::Middle => ScreenButton::Middle,
        _ => ScreenButton::Left,
    }
}

/// Where the window buffer's screen is drawn in a window laid out in `frame`, the capsules'
/// `text_inset` clear of its top, of the pane `reserved` under it and of the bottom row
/// riding on the pane. One that `fills` the window goes down to the margin its sides have:
/// the bottom row then shows over it only for a while.
pub(super) fn full_screen_bounds(
    frame: Size<Pixels>,
    reserved: Pixels,
    text_inset: f32,
    fills: bool,
) -> Bounds<Pixels> {
    let origin = point(px(SCREEN_SIDE), px(text_inset));
    let bottom = if fills { SCREEN_SIDE } else { text_inset + SCREEN_BOTTOM_GAP };
    let height = frame.height - origin.y - px(bottom) - reserved;
    Bounds::new(origin, size(frame.width - px(2.0 * SCREEN_SIDE), height))
}

impl EditorView {
    /// The buffer named `name` drawn as a screen in `bounds` over `under`, taking the mouse
    /// over it; `bounds` are within what is drawn at `offset` in the frame. Rows scrolled
    /// past go on through `band` over its top, which the element reaches up over too.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_screen_in(
        &mut self,
        name: &str,
        bounds: Bounds<Pixels>,
        band: Pixels,
        offset: Point<Pixels>,
        under: Hsla,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let code_font = self.screen_zoom.font(font::code());
        let metrics = cached_metrics(&mut self.screen_metrics, code_font.clone(), window);
        let cell = ScreenCell {
            font_size: px(code_font.size),
            width: metrics.char_width,
            height: px(code_font.line_height),
            glyph: metrics.glyph_height,
        };
        let padding = self.editor.screen_padding(name);
        let inset = point(px(padding.horizontal), px(padding.vertical));
        let room = |length: Pixels, inset: Pixels| (length - inset * 2.0).max(px(0.0));
        let (width, height) = (room(bounds.size.width, inset.x), room(bounds.size.height, inset.y));
        let above = match band > px(0.0) {
            true => ((band + inset.y) / cell.height).ceil() as usize,
            false => 0,
        };
        let size = ScreenSize { above, ..screen_size(width, height, cell) };
        let screen = self.editor.screen(name, size)?;
        self.screen_drawn = true;
        let transition = self.transitions.popup();
        let tip = &mut self.surfaces.mark_tip;
        tip.update(self.hovered_mark, Instant::now(), transition.duration);
        let tip = tip.shown(transition).map(|shown| (*shown.content, shown.look));
        let origin = offset + bounds.origin + inset;
        let area = ScreenArea { buffer: name.to_owned(), origin, cell, size };
        let id = SharedString::from(format!("screen {name}"));
        let screen = render_screen(screen, cell, inset, band, under, tip, cx);
        let mut element = div().id(id).size_full().child(screen);
        // Rows scrolled past over the top only show.
        let top = origin.y - inset.y;
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            let area = area.clone();
            let press = cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if event.position.y < top {
                    return;
                }
                window.focus(&view.focus_handle);
                view.press_screen(area.clone(), event, cx);
            });
            element = element.on_mouse_down(button, press);
        }
        let (moved, left, scrolled) = (area.clone(), area.clone(), area);
        let element = element
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button.is_none() {
                    view.point_at_screen(&moved, event.position, &event.modifiers, cx);
                }
            }))
            .on_hover(cx.listener(move |view, hovered: &bool, window, cx| {
                if !hovered {
                    let modifiers = window.modifiers();
                    let pointer = left.pointer(left.origin, &modifiers, ScreenMouse::Leave);
                    if view.editor.screen_mouse(&left.buffer, pointer) {
                        cx.notify();
                    }
                }
            }))
            .on_scroll_wheel(cx.listener(move |view, event: &ScrollWheelEvent, _, cx| {
                cx.stop_propagation();
                view.scroll_screen(&scrolled, event, cx);
            }));
        Some(element.into_any_element())
    }

    fn press_screen(&mut self, area: ScreenArea, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let mouse =
            ScreenMouse::Press { button: screen_button(event.button), clicks: event.click_count };
        let pointer = area.pointer(event.position, &event.modifiers, mouse);
        self.editor.screen_mouse(&area.buffer, pointer);
        self.screen_press = Some((area, event.button));
        self.after_input(cx);
    }

    /// The mouse moved over a screen with no button held.
    fn point_at_screen(
        &mut self,
        area: &ScreenArea,
        position: Point<Pixels>,
        modifiers: &gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let pointer = area.pointer(position, modifiers, ScreenMouse::Move);
        if self.editor.screen_mouse(&area.buffer, pointer) {
            cx.notify();
        }
    }

    fn scroll_screen(
        &mut self,
        area: &ScreenArea,
        event: &ScrollWheelEvent,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.platform {
            if self.screen_zoom.scroll(event.delta, font::code().size, self.zoom) {
                cx.notify();
            }
            return;
        }
        let row_height = area.cell.height;
        let delta = event.delta.pixel_delta(row_height);
        // macOS turns a mouse's wheel sideways while shift is held.
        let delta = if event.modifiers.shift && delta.y == px(0.0) { delta.x } else { delta.y };
        let rows = self.screen_scroll - delta / row_height;
        let whole = rows.trunc();
        self.screen_scroll = rows - whole;
        if whole != 0.0 {
            let mouse = ScreenMouse::Wheel { rows: whole as isize };
            let pointer = area.pointer(event.position, &event.modifiers, mouse);
            self.editor.screen_mouse(&area.buffer, pointer);
        }
        cx.notify();
    }

    /// The zoom ⌘= and ⌘- change: the screens' while one has the keys, else the text's.
    pub(super) fn zoom_with_keys(&mut self) -> &mut TextZoom {
        if self.editor.screen_has_keys() { &mut self.screen_zoom } else { &mut self.text_zoom }
    }

    pub fn hover_command_mark(&mut self, mark: Option<(usize, bool)>, cx: &mut Context<Self>) {
        if mark.is_some() || self.hovered_mark.is_some() {
            self.hovered_mark = mark;
            cx.notify();
        }
    }

    /// Chips for the left of a screen's header and buttons for its right.
    pub(super) fn render_header_controls(
        &self,
        tabs: Option<Tabs>,
        buttons: Vec<PaneButton>,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Option<AnyElement>) {
        let width = f32::from(self.window_state.clip.size.width);
        let room = width - self.header_left() - HEADER_BUTTONS_WIDTH;
        let tabs = tabs.map(|tabs| render_tabs(tabs, room, cx).into_any_element());
        let buttons = (!buttons.is_empty()).then(|| {
            let buttons = buttons.into_iter().map(|button| render_button(button, cx));
            let row = div().flex().gap(px(6.0)).ui().text_size(px(font::status_size()));
            row.children(buttons).into_any_element()
        });
        (tabs, buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn full_screen_clears_the_capsules_the_pane_and_the_row_over_it() {
        let (frame, top) = (size(px(800.0), px(600.0)), 58.0);
        let bottom = top + SCREEN_BOTTOM_GAP;
        assert_eq!(
            full_screen_bounds(frame, px(0.0), top, false),
            bounds(SCREEN_SIDE, top, 752.0, 600.0 - top - bottom)
        );
        assert_eq!(
            full_screen_bounds(frame, px(100.0), top, false).size.height,
            px(600.0 - top - 100.0 - bottom)
        );
        assert_eq!(
            full_screen_bounds(frame, px(0.0), top, true).size.height,
            px(600.0 - top - SCREEN_SIDE),
            "filling the window, under the bottom row"
        );
    }

    #[test]
    fn screen_pointer_takes_the_nearest_cell() {
        let area = ScreenArea {
            buffer: "screen".into(),
            origin: point(px(10.0), px(20.0)),
            cell: ScreenCell {
                font_size: px(13.0),
                width: px(8.0),
                height: px(16.0),
                glyph: px(12.0),
            },
            size: ScreenSize { columns: 10, rows: 5, above: 0 },
        };
        let mouse = ScreenMouse::Press { button: screen_button(MouseButton::Left), clicks: 1 };
        let cell = |x: f32, y: f32| {
            let pointer = area.pointer(point(px(x), px(y)), &gpui::Modifiers::default(), mouse);
            (pointer.row, pointer.column)
        };
        assert_eq!(cell(0.0, 0.0), (0, 0));
        assert_eq!(cell(10.0 + 8.0 * 3.0 + 1.0, 20.0 + 16.0 * 2.0 + 1.0), (2, 3));
        assert_eq!(cell(1000.0, 1000.0), (4, 9));
    }
}
