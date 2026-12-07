use gpui::{AnyElement, Div, Pixels, prelude::*, px};

use super::{POPUP_GAP, WINDOW_MARGIN};

/// Where a popup goes: `anchor_left` is where the anchor is drawn, `top`/`bottom` the
/// line's; nothing goes above `area_top`, e.g. the title bar. Popups already placed on the
/// line took `taken`, and the next one goes past them.
pub struct Placement {
    pub anchor_left: Pixels,
    pub line_top: Pixels,
    pub line_bottom: Pixels,
    pub area_top: Pixels,
    pub window_width: Pixels,
    pub window_height: Pixels,
    pub taken: Taken,
}

/// How far popups on a line reach above and below it.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Taken {
    pub above: Pixels,
    pub below: Pixels,
}

impl Placement {
    /// The popup's left edge, `inset` before the anchor and inside the window.
    pub(super) fn left(&self, inset: f32, width: f32) -> Pixels {
        (self.anchor_left - px(inset))
            .min(self.window_width - px(width + WINDOW_MARGIN))
            .max(px(WINDOW_MARGIN))
    }

    /// The room below the line and the popups there, or above them.
    pub(super) fn room(&self, below: bool) -> Pixels {
        let (top, bottom) = if below {
            (self.line_bottom + self.taken.below, self.window_height)
        } else {
            (self.area_top, self.line_top - self.taken.above)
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
            panels.top(self.line_bottom + self.taken.below + px(POPUP_GAP)).items_start()
        } else {
            let bottom = self.window_height - self.line_top + self.taken.above + px(POPUP_GAP);
            panels.bottom(bottom).items_end()
        }
        .into_any_element()
    }

    /// Keeps the next popup on the line clear of one `height` tall placed below or above.
    pub(super) fn reserve(&mut self, below: bool, height: Pixels) {
        let side = if below { &mut self.taken.below } else { &mut self.taken.above };
        *side += height + px(POPUP_GAP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_reserved_on_one_side_leaves_less_room_there_only() {
        let mut placement = Placement {
            anchor_left: px(100.0),
            line_top: px(200.0),
            line_bottom: px(220.0),
            area_top: px(40.0),
            window_width: px(800.0),
            window_height: px(600.0),
            taken: Taken::default(),
        };
        let gaps = POPUP_GAP + WINDOW_MARGIN;
        placement.reserve(true, px(100.0));
        placement.reserve(true, px(50.0));
        assert_eq!(placement.taken, Taken { above: px(0.0), below: px(150.0 + 2.0 * POPUP_GAP) });
        assert_eq!(placement.room(true), px(600.0 - 220.0 - 150.0 - 2.0 * POPUP_GAP - gaps));
        assert_eq!(placement.room(false), px(200.0 - 40.0 - gaps));
    }
}
