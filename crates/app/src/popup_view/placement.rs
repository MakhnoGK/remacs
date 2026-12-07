use gpui::{AnyElement, Div, Pixels, prelude::*, px};

use super::{POPUP_GAP, WINDOW_MARGIN};

/// Where a popup goes: `anchor_left` is where the anchor is drawn, `top`/`bottom` the
/// line's, widened past the popups placed before it and their lines; nothing goes above
/// `area_top`, e.g. the title bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub anchor_left: Pixels,
    pub line_top: Pixels,
    pub line_bottom: Pixels,
    pub area_top: Pixels,
    pub window_width: Pixels,
    pub window_height: Pixels,
}

impl Placement {
    /// Also past `taken`, from the top to the bottom of the lines and popups placed before.
    pub fn past(self, taken: Option<(Pixels, Pixels)>) -> Self {
        let Some((top, bottom)) = taken else { return self };
        Self { line_top: self.line_top.min(top), line_bottom: self.line_bottom.max(bottom), ..self }
    }

    /// The popup's left edge, `inset` before the anchor and inside the window.
    pub(super) fn left(&self, inset: f32, width: f32) -> Pixels {
        (self.anchor_left - px(inset))
            .min(self.window_width - px(width + WINDOW_MARGIN))
            .max(px(WINDOW_MARGIN))
    }

    /// The room below the line, or above it.
    pub(super) fn room(&self, below: bool) -> Pixels {
        let (top, bottom) = if below {
            (self.line_bottom, self.window_height)
        } else {
            (self.area_top, self.line_top)
        };
        bottom - top - px(POPUP_GAP + WINDOW_MARGIN)
    }

    /// At most `max_width`, and no wider than the window.
    pub(super) fn max_width(&self, max_width: Pixels) -> Pixels {
        max_width.min(self.window_width - px(2.0 * WINDOW_MARGIN))
    }

    /// `panels` with their left edge at `left`, below the line or above it.
    pub(super) fn place(&self, left: Pixels, below: bool, panels: Div) -> AnyElement {
        let panels = panels.absolute().left(left).flex();
        if below {
            panels.top(self.line_bottom + px(POPUP_GAP)).items_start()
        } else {
            let bottom = self.window_height - self.line_top + px(POPUP_GAP);
            panels.bottom(bottom).items_end()
        }
        .into_any_element()
    }

    /// Keeps the next popup clear of one `height` tall placed below the line or above it.
    pub(super) fn reserve(&mut self, below: bool, height: Pixels) {
        let gap = height + px(POPUP_GAP);
        if below { self.line_bottom += gap } else { self.line_top -= gap }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAPS: f32 = POPUP_GAP + WINDOW_MARGIN;

    fn on_line(line: usize) -> Placement {
        let line_top = px(200.0 + 20.0 * line as f32);
        Placement {
            anchor_left: px(100.0),
            line_top,
            line_bottom: line_top + px(20.0),
            area_top: px(40.0),
            window_width: px(800.0),
            window_height: px(600.0),
        }
    }

    fn taken(placement: &Placement) -> Option<(Pixels, Pixels)> {
        Some((placement.line_top, placement.line_bottom))
    }

    #[test]
    fn a_list_on_the_next_line_goes_past_a_signature_below_its_line() {
        let mut signature = on_line(0);
        signature.reserve(true, px(68.0));
        let list = on_line(1).past(taken(&signature));
        let line_bottom = px(220.0 + 68.0 + POPUP_GAP);
        assert_eq!(list, Placement { line_top: px(200.0), line_bottom, ..on_line(1) });
        assert_eq!(list.room(true), px(600.0) - line_bottom - px(GAPS));
    }

    #[test]
    fn notes_on_the_line_before_go_past_a_signature_above_its_line() {
        let mut signature = on_line(1);
        signature.reserve(false, px(68.0));
        let notes = on_line(0).past(taken(&signature));
        let line_top = px(220.0 - 68.0 - POPUP_GAP);
        assert_eq!(notes, Placement { line_top, line_bottom: px(240.0), ..on_line(0) });
        assert_eq!(notes.room(false), line_top - px(40.0 + GAPS));
    }

    #[test]
    fn a_popup_alone_keeps_its_line() {
        assert_eq!(on_line(3).past(None), on_line(3));
    }
}
