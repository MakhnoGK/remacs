//! The text cursor blinking while the window has the keys; it shows again at once at each
//! key, and wherever point moves.

use std::time::{Duration, Instant};

use gpui::{Context, Task};
use remacs_core::WindowId;

use super::EditorView;

pub(super) struct CursorBlink {
    /// Of each of its shown and hidden turns; none, it stays.
    period: Option<Duration>,
    since: Instant,
    point: Option<(WindowId, usize)>,
    /// Whether it is drawn this frame.
    pub(super) shown: bool,
    /// When it next turns, and the timer that draws it then.
    timer: Option<(Instant, Task<()>)>,
}

impl CursorBlink {
    pub(super) fn new(period: Option<Duration>) -> Self {
        Self { period, since: Instant::now(), point: None, shown: true, timer: None }
    }

    pub(super) fn set_period(&mut self, period: Option<Duration>) {
        self.period = period;
        self.restart();
    }

    pub(super) fn restart(&mut self) {
        self.since = Instant::now();
    }
}

impl EditorView {
    /// Turns the cursor for this frame, and draws the next when it turns again.
    pub(super) fn blink_cursor(&mut self, active: bool, cx: &mut Context<Self>) {
        let point = (self.editor.selected_window(), self.editor.window_buffer().point());
        let blink = &mut self.cursor_blink;
        if blink.point.replace(point) != Some(point) {
            blink.restart();
        }
        let Some(period) = blink.period.filter(|_| active) else {
            blink.shown = true;
            blink.timer = None;
            return;
        };
        let turns = (blink.since.elapsed().as_nanos() / period.as_nanos()) as u32;
        blink.shown = turns.is_multiple_of(2);
        let due = blink.since + period * (turns + 1);
        if blink.timer.as_ref().is_some_and(|&(timed, _)| timed == due) {
            return;
        }
        let timer = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(due.saturating_duration_since(Instant::now())).await;
            let _ = view.update(cx, |_, cx| cx.notify());
        });
        blink.timer = Some((due, timer));
    }
}
