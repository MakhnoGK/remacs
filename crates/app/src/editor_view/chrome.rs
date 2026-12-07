use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, Context, Div, MouseButton, Pixels, Point, SharedString, Size, Window, div,
    prelude::*, px, rgba,
};
use remacs_core::{
    Action, Code, Editor, Pane, PaneBody, Popup, Preview, StatusItem, StatusSegment, WindowId,
    describe_sequence,
};
use remacs_echo::VIEW_MESSAGES;
use remacs_frame::TEXT_CONFIGURED;
use remacs_theme::{color, font, glass};

use super::{
    CLOSE_KEY, COPY_MESSAGE_KEY, EditorView, Metrics, OpenMessage, PromptSurface, ROW_MARGIN,
};
use crate::bottom_row::{
    CardKeys, FittedHints, Hints, PrefixKeys, echo_room, fit_hints, render_hints,
    render_hints_list, render_message_card, render_message_echo, render_prefix_echo,
    render_prefix_keys, render_row,
};
use crate::highlights::{Highlights, face_style};
use crate::minibuffer_view::{is_problem_list, render_minibuffer, render_scrim};
use crate::outline_view::{
    COMMIT_HEIGHT, OutlineScrolled, beside_height, fits_history, fitting_commits, fitting_rows,
    fitting_rows_in, render_outline, render_toolbar, row_height,
};
use crate::pane_view::{PANE_GAP, PaneChrome, pane_margin, render_pane, screen_bounds};
use crate::popup_view::{Placement, PopupView, Taken, placement_order, render_popup};
use crate::preview_view::render_preview;
use crate::settings::SpinnersSettings;
use crate::spinner::{ring, shown_segments};
use crate::transition::{Look, Retained, Side};
use crate::widgets::{
    PressExt, Scrolled, StyleExt, icon, modified_dot, over, pill, pill_item, pill_separator,
    tone_color,
};

/// Per mode; one popup shows a handful.
const MAX_HIGHLIGHTED_SNIPPETS: usize = 64;
/// Between capsules side by side.
const CAPSULE_GAP: f32 = 8.0;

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

impl EditorView {
    /// Popups next to the text they belong to, e.g. completions under the word or the
    /// documentation of a symbol; placed in the whole `frame_size`, as one may reach over
    /// other windows.
    pub(super) fn render_popups(
        &mut self,
        metrics: Metrics,
        gutter_width: Pixels,
        frame_size: Size<Pixels>,
    ) -> Vec<AnyElement> {
        let origin = self.window_state.frame.origin;
        let window_bottom = self.window_state.clip.bottom();
        let line_height = px(self.text_font().line_height);
        let transition = self.transitions.popup();
        let slots: Vec<Option<Popup>> = self.editor.popup_slots().collect();
        self.documentation_scroll.update(slots.iter().flatten());
        let popups = &mut self.surfaces.popups;
        popups.resize_with(slots.len(), Retained::default);
        let now = Instant::now();
        for (retained, popup) in popups.iter_mut().zip(slots) {
            retained.update(popup, now, transition.duration);
        }
        let code_faces = |code: &Code| self.faces_of(code);
        let view = PopupView {
            code_faces: &code_faces,
            scroll: &self.documentation_scroll.handle,
            mono_width: metrics.mono_width,
            small_mono_width: metrics.small_mono_width,
            ui_char_width: metrics.ui_char_width,
            max_width: px(self.documentation.max_width),
            max_height: px(self.documentation.max_height),
            notes_max_width: px(self.problems.max_width),
            notes_max_height: px(self.problems.max_height),
            completion_swatches: self.swatches.completion,
        };
        let mut shown: Vec<_> =
            self.surfaces.popups.iter().filter_map(|retained| retained.shown(transition)).collect();
        shown.sort_by_key(|shown| placement_order(shown.content));
        let mut taken: HashMap<usize, Taken> = HashMap::new();
        shown
            .into_iter()
            .filter_map(|shown| {
                let popup = shown.content;
                let buffer = self.editor.window_buffer();
                let line = buffer.text().line_of(popup.anchor);
                let row =
                    buffer.shown_lines().row_of(line) as f32 - self.window_state.vertical.shown();
                if row < 0.0 {
                    return None;
                }
                let line_top = origin.y + self.text_inset() + line_height * row;
                if line_top >= window_bottom {
                    return None;
                }
                let (display_line, visible) = self.display_line(line);
                let offset = popup.anchor.clamp(visible.start, visible.end) - visible.start;
                let byte = display_line.display_range(offset..offset).start;
                let column =
                    display_line.first_column() + display_line.text[..byte].chars().count();
                let column = column as f32 - self.window_state.sideways.shown();
                let anchor_left = origin.x + self.window_state.text_left + px(ROW_MARGIN);
                let anchor_left = anchor_left + gutter_width + metrics.char_width * column.max(0.0);
                let mut placement = Placement {
                    anchor_left,
                    line_top,
                    line_bottom: line_top + line_height,
                    area_top: self.text_inset(),
                    window_width: frame_size.width,
                    window_height: frame_size.height,
                    taken: taken.get(&line).copied().unwrap_or_default(),
                };
                let element = render_popup(popup, &mut placement, &view);
                taken.insert(line, placement.taken);
                Some(shown.look.apply(element))
            })
            .collect()
    }

    /// The pane under the text as it comes, is, or goes; `current` is the one shown now.
    pub(super) fn render_pane(
        &mut self,
        current: Option<(Pane, PaneChrome)>,
        screen_owners: &HashMap<String, WindowId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let transition = self.transitions.pane();
        self.surfaces.pane.update(current, Instant::now(), transition.duration);
        let (pane, _) = self.surfaces.pane.shown(transition)?.content;
        // A screen is sized to one place a frame: a window's, if one shows it too.
        let screen = match &pane.body {
            PaneBody::Screen(name) if !screen_owners.contains_key(name) => {
                let name = name.clone();
                let bounds = screen_bounds(window.viewport_size(), pane.height);
                let under = over(glass::pane(), glass::window_tint());
                self.render_screen_in(&name, bounds, px(0.0), Point::default(), under, window, cx)
            }
            _ => None,
        };
        let shown = self.surfaces.pane.shown(transition)?;
        let (pane, chrome) = shown.content;
        let element = render_pane(pane, chrome, screen, cx)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(shown.look.apply(element))
    }

    /// The prompt and the scrim behind it as they come, are, or go.
    pub(super) fn render_prompt(
        &mut self,
        mono_width: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<PromptSurface> {
        let transition = self.transitions.prompt();
        let closed = self.editor.take_closed_minibuffer();
        let open = self.editor.minibuffer().is_some();
        let retained = &mut self.surfaces.prompt;
        retained.update_owned(open, closed, Instant::now(), transition.duration);
        let minibuffer = self.editor.minibuffer().or(retained.leaving())?;
        let problem_list = is_problem_list(minibuffer);
        let side = if problem_list { Side::Below } else { Side::Above };
        let look = retained.look(transition.coming_from(side))?;
        let scrim = look.in_place().apply(render_scrim(minibuffer.dialog().is_some()));
        // A prompt on its way out takes no more text.
        let composition = open.then_some(&self.composition);
        let surface = render_minibuffer(
            minibuffer,
            &self.input_scroll,
            composition,
            self.prompts,
            mono_width,
            cx,
        );
        Some(PromptSurface { surface: look.apply(surface), scrim, problem_list })
    }

    /// Parses `code` the first time it is asked for; documentation's code is parsed as it
    /// was wrapped to fit, which only the drawing knows.
    fn faces_of(&self, code: &Code) -> Highlights {
        let Some(mode) = code.mode else {
            return Highlights::default();
        };
        let mut code_faces = self.code_faces.borrow_mut();
        let known = code_faces.entry(mode).or_default();
        if let Some(faces) = known.get(&code.text) {
            return faces.clone();
        }
        if known.len() >= MAX_HIGHLIGHTED_SNIPPETS {
            known.clear();
        }
        let spans = self.editor.highlight_code(mode, &code.text).into_iter();
        let faces: Highlights = spans.map(|span| (span.range, face_style(span.face))).collect();
        known.insert(code.text.clone(), faces.clone());
        faces
    }

    pub(super) fn render_preview(&mut self, preview: Preview) -> Div {
        render_preview(preview, &|code| self.faces_of(code))
    }

    /// A window's header: `tabs` on its left, else its title in the middle, `toolbar` on its
    /// right; `capsuled` at the frame's top, each in a pill as the status is at its bottom,
    /// which drags the frame where no chip or button takes the click.
    pub(super) fn render_header(
        &self,
        tabs: Option<AnyElement>,
        toolbar: Option<AnyElement>,
        split: bool,
        capsuled: bool,
    ) -> Div {
        let in_pill = |inner: Div| match capsuled {
            true => drags_window(pill().flex_none().child(inner)),
            false => inner,
        };
        let chips = |chips: AnyElement| in_pill(div().flex().child(chips));
        let side = || div().absolute().top_0().bottom_0().flex().items_center();
        let name = (tabs.is_none()).then(|| self.render_title(split)).flatten().map(|name| {
            div().absolute().inset_0().flex().items_center().justify_center().child(in_pill(name))
        });
        let margin = px(self.capsules.margin);
        div()
            .absolute()
            .inset_0()
            .ui()
            .text_size(px(font::ui_size()))
            .children(name)
            .children(tabs.map(|tabs| side().left(px(self.header_left())).child(chips(tabs))))
            .children(toolbar.map(|bar| side().right(margin).child(chips(bar))))
    }

    /// The window buffer's name; with other windows, its own name, bright only in the
    /// selected one. Named as buffers are listed: a terminal by the title its program sets.
    fn render_title(&self, split: bool) -> Option<Div> {
        // Elsewhere than on macOS the desktop's title bar already says it.
        if !split && cfg!(not(target_os = "macos")) {
            return None;
        }
        let name = self.editor.shown_name(self.editor.window_buffer());
        let title = pill_item(6.0).ui().text(font::ui_size(), color::fg_main());
        if split {
            let name = div().fg(color::fg_dim()).child(name);
            return Some(title.child(name.when(self.drawing_selected(), |name| {
                name.font_weight(gpui::FontWeight::MEDIUM).fg(color::fg_main())
            })));
        }
        let suffix = div().fg(color::fg_dim()).child("— Remacs");
        Some(title.child(div().font_weight(gpui::FontWeight::MEDIUM).child(name)).child(suffix))
    }

    /// Where a window's header starts its chips: past macOS's window buttons in the frame's
    /// top left corner.
    pub(super) fn header_left(&self) -> f32 {
        let capsules = self.capsules;
        let cornered = self.frame_buttons && self.window_state.clip.origin == Point::default();
        capsules.margin + if cornered { capsules.buttons_width() + CAPSULE_GAP } else { 0.0 }
    }

    /// The pill macOS's window buttons sit in, dragging the frame around them.
    pub(super) fn render_window_buttons(&self) -> Option<Div> {
        let capsules = self.capsules;
        let margin = px(capsules.margin);
        let buttons = pill().absolute().left(margin).top(margin).w(px(capsules.buttons_width()));
        self.frame_buttons.then(|| drags_window(buttons))
    }

    /// The window buffer's outline in the rows that fit `height`, the viewport set to them.
    pub(super) fn render_outline(
        &mut self,
        outline_lines: usize,
        height: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Hints, Option<AnyElement>)> {
        let history_shown = self.advance_history(window, cx);
        // Without room beside the pane, the rows stay in it and the side is left out.
        let narrow = !fits_history(self.window_state.frame.size.width);
        // The outline from `first_line`, and how many of its rows fit.
        let fitted = |editor: &Editor, first_line: usize| {
            let mut outline = editor.outline(first_line..first_line + outline_lines)?;
            if narrow {
                outline.history = None;
                outline.conflict = None;
                outline.side = None;
            }
            let has_banner = outline.banner.is_some();
            let fitting = match outline.side {
                Some(_) => fitting_rows_in(&outline.rows, beside_height(height, has_banner)),
                None => fitting_rows(&outline.rows, outline.facts.len(), has_banner, height),
            };
            Some((outline, fitting))
        };
        let shown_from = self.editor.viewport.first_line;
        let (mut outline, mut fitting) = fitted(&self.editor, shown_from)?;
        self.window_state.history_scroll =
            (outline.history.as_ref()).map(|history| history.scroll.clone());
        let point_line = self.editor.window_buffer().point_line();
        self.editor.viewport.set_height(fitting);
        self.editor.viewport.margins = (1, 1);
        self.editor.show_point();
        if self.editor.viewport.first_line != shown_from {
            (outline, fitting) = fitted(&self.editor, self.editor.viewport.first_line)?;
        }
        self.editor.viewport.set_height(fitting);
        let top = self.advance_scroll(fitting, window);
        let first_line = top as usize;
        if first_line != self.editor.viewport.first_line {
            (outline, fitting) = fitted(&self.editor, first_line)?;
        }
        let mut scrolled = OutlineScrolled {
            rows: Scrolled { above: top > 0.0, below: outline.rows.len() > fitting },
            rows_shift: row_height(&outline.rows, 0) * top.fract(),
            history: Scrolled::default(),
            history_shift: 0.0,
        };
        // One more for the row partly scrolled in at the bottom.
        outline.rows.truncate(fitting + 1);
        let has_banner = outline.banner.is_some();
        if let Some(history) = &mut outline.history {
            let fitting = fitting_commits(height, has_banner);
            self.window_state.history_scrolled =
                Scrolled { above: history.scrolled, below: history.commits.len() > fitting };
            // With the oldest commit in view, part of one scrolled past glides back.
            if !self.window_state.history_scrolled.below {
                self.window_state.history_target = self.window_state.history_target.min(0.0);
            }
            scrolled.history = Scrolled {
                above: history.scrolled || history_shown > 0.0,
                ..self.window_state.history_scrolled
            };
            scrolled.history_shift = COMMIT_HEIGHT * history_shown;
            history.commits.truncate(fitting + 1);
            // The selected commit is scrolled into sight for the next frame.
            if let Some(selected) =
                history.selected.filter(|&selected| fitting > 0 && selected >= fitting)
            {
                let (scroll, rows) = (history.scroll.clone(), (selected + 1 - fitting) as isize);
                let action: Action = Rc::new(move |editor| scroll(editor, rows));
                self.run_action(&action, cx);
            }
        }
        let hints = outline.hints;
        let toolbar = std::mem::take(&mut outline.toolbar);
        let toolbar = (!toolbar.is_empty()).then(|| render_toolbar(toolbar, cx).into_any_element());
        let faces = |code: &Code| self.faces_of(code);
        let body = render_outline(outline, first_line, point_line, scrolled, height, &faces, cx)
            .into_any_element();
        Some((body, hints, toolbar))
    }

    /// A plugin's group of the status pill, e.g. problem counts; a click runs its command.
    /// One without a command is a plain label, like the mode.
    fn render_segment(
        segment: StatusSegment,
        spinners: SpinnersSettings,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> Div {
        let text_color = match (segment.active, segment.command, segment.code) {
            (true, ..) => color::fg_main(),
            (false, Some(_), _) | (false, None, true) => color::fg_kbd(),
            (false, None, false) => color::fg_faint(),
        };
        let items = segment.items.into_iter().map(|item| {
            let item_color = tone_color(item.tone, text_color);
            let item_icon = item.icon.map(|item_icon| icon(item_icon, item_color));
            let item_ring = item.spinner.map(|spinner| ring(spinner, spinners, now));
            div().row(5.0).fg(item_color).children(item_ring).children(item_icon).child(item.text)
        });
        let family = if segment.code { font::mono() } else { font::ui() };
        (div().row(10.0).bar(24.0, 8.0).rounded(px(6.0)).font_family(family).fg(text_color))
            .when(segment.active, |button| button.bg(rgba(glass::selection())))
            .when_some(segment.command, |button, command| {
                button.on_press(cx, move |view, cx| view.run_command(command, cx))
            })
            .children(items)
    }

    /// The bottom row as drawn. Over a screen that fills the window it shows only for a
    /// while, rising and fading: with a message, keys typed after a prefix, what it opened
    /// (the message whole, the keys, the problem list while `listing`), or the mouse at the
    /// window's bottom. The screen keeps its size all the while.
    pub(super) fn reveal_row(
        &mut self,
        row: AnyElement,
        listing: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.screen_fills {
            self.surfaces.row = Retained::default();
            self.row_hovered = false;
            return row;
        }
        let shown = self.row_hovered
            || listing
            || self.message_open
            || self.hints_open
            || self.editor.message().is_some()
            || !self.editor.pending_keys().is_empty();
        let transition = self.transitions.popup().coming_from(Side::Below);
        let zone_height = self.text_inset();
        let reveal = &mut self.surfaces.row;
        reveal.update(shown.then_some(()), Instant::now(), transition.duration);
        // Takes no click from the screen under it, only whether the mouse is there.
        let zone = div().id("bottom-row-zone").across().bottom_0().h(zone_height);
        let zone = zone.on_hover(cx.listener(|view, hovered: &bool, _, cx| {
            view.row_hovered = *hovered;
            cx.notify();
        }));
        let row = reveal.look(transition).map(|look| look.apply(row));
        div().absolute().inset_0().child(zone).children(row).into_any_element()
    }

    /// The row along the bottom, and what opens from it over the view: the message whole,
    /// the keys that do not fit, the keys after a prefix.
    pub(super) fn render_bottom_row(
        &mut self,
        hints: Hints,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Vec<AnyElement>) {
        let settings = self.bottom;
        let fitted = fit_hints(hints, settings.hints.show, settings.hints.side_room, window);
        let sequences = self.editor.keymap().sequences_for(VIEW_MESSAGES);
        let whole_key = sequences.min_by_key(|keys| keys.len()).map(describe_sequence);
        self.track_message(cx);
        let transition = self.transitions.popup().coming_from(Side::Below);
        let message = self.editor.message().cloned();
        let echo_pill = &mut self.surfaces.echo;
        echo_pill.update(message, Instant::now(), transition.duration);
        let pending = self.editor.pending_keys();
        // Keys typed show at once, in place of the message.
        let echo = if !pending.is_empty() {
            Some(render_prefix_echo(pending).into_any_element())
        } else {
            echo_pill.shown(transition).map(|shown| {
                let (room, key) = (echo_room(&fitted, window), whole_key.as_deref());
                let pill =
                    render_message_echo(shown.content, room, self.message_open, key, window, cx);
                shown.look.apply_in_flow(pill)
            })
        };
        let listed = self.hints_open || self.editor.key_hints_listed();
        let hints_pill = render_hints(&fitted, listed, cx);
        let (status, redraw_status) = self.render_status(cx);
        let row = render_row(echo, hints_pill, status.into_any_element());

        let message = self.editor.message().filter(|_| self.message_open).cloned();
        let message = message.map(|message| OpenMessage { message, all_messages: whole_key });
        let keys = (listed && !fitted.listed().is_empty()).then(|| {
            let title = match self.editor.shown_pane() {
                Some(pane) if self.pane_keys_listed() => pane,
                _ => self.editor.window_buffer().mode(),
            };
            (fitted, title)
        });
        let prefix_keys = (self.prefix_keys_due() && !pending.is_empty())
            .then(|| PrefixKeys::new(pending, self.editor.prefix_continuations()));
        self.redraw_status(redraw_status, cx);
        (row.into_any_element(), self.render_cards(message, keys, prefix_keys, window))
    }

    /// Where the windows end over the window's bottom once the pane is all there, where the
    /// bottom row stands, and how the pane is drawn as it comes, is, or goes; none once it
    /// is gone.
    pub(super) fn pane_lift(&self) -> Option<(Pixels, Look)> {
        let shown = self.surfaces.pane.shown(self.transitions.pane())?;
        let lift = px(shown.content.0.height + pane_margin() + PANE_GAP);
        Some((lift, shown.look))
    }

    /// Where the bottom row stands over the window's bottom as the pane comes, is, or goes.
    pub(super) fn row_lift(&self) -> Pixels {
        self.pane_lift().map_or(px(0.0), |(lift, look)| lift * look.opacity)
    }

    /// Whether the keys listed are a shown pane's: always under text, under rows or a
    /// screen only while it has them, since theirs are what those are for.
    pub(super) fn pane_keys_listed(&self) -> bool {
        let state = &self.window_state;
        self.editor.pane_focused() || (!state.showing_screen && !state.showing_rows)
    }

    /// Over the bottom row, rising from it, as they come, are, or go.
    fn render_cards(
        &mut self,
        message: Option<OpenMessage>,
        keys: Option<(FittedHints, &'static str)>,
        prefix_keys: Option<PrefixKeys>,
        window: &Window,
    ) -> Vec<AnyElement> {
        let transition = self.transitions.popup().coming_from(Side::Below);
        let (now, duration) = (Instant::now(), transition.duration);
        let surfaces = &mut self.surfaces;
        surfaces.message.update(message, now, duration);
        surfaces.keys.update(keys, now, duration);
        surfaces.prefix_keys.update(prefix_keys, now, duration);
        let settings = self.bottom;
        let message = surfaces.message.shown(transition).map(|shown| {
            let card = shown.content;
            let all_messages = card.all_messages.as_deref();
            let keys = CardKeys { all_messages, copy: COPY_MESSAGE_KEY, close: CLOSE_KEY };
            shown.look.apply(render_message_card(&card.message, settings.echo.lines, keys, window))
        });
        let keys = surfaces.keys.shown(transition).and_then(|shown| {
            let (fitted, title) = shown.content;
            render_hints_list(fitted, title).map(|list| shown.look.apply(list))
        });
        let prefix_keys = surfaces.prefix_keys.shown(transition).map(|shown| {
            let columns = settings.prefix_keys.columns;
            let card = render_prefix_keys(shown.content, columns, CLOSE_KEY, window);
            shown.look.apply(card)
        });
        message.into_iter().chain(keys).chain(prefix_keys).collect()
    }

    /// The status pill, and when it must be drawn again for its work, if it must.
    fn render_status(&self, cx: &mut Context<Self>) -> (Div, Option<Instant>) {
        let buffer = self.editor.window_buffer();
        let position = format!("{}:{}", buffer.point_line() + 1, buffer.point_column() + 1);
        // The zoom the keys change: the screens' while one has them, else the text's, which
        // rows and a screen in the window do not show. A click gives the configured size back.
        let state = &self.window_state;
        let zoom = if self.editor.screen_has_keys() {
            Some(&self.screen_zoom)
        } else {
            (!state.showing_rows && !state.showing_screen).then_some(&self.text_zoom)
        };
        let zoom =
            zoom.and_then(|zoom| zoom.percent(font::code().size)).map(|percent| StatusSegment {
                items: vec![StatusItem::new(None, format!("{percent}%"))],
                command: Some(TEXT_CONFIGURED),
                active: false,
                code: true,
            });
        let (spinners, now) = (self.bottom.spinners, Instant::now());
        let (segments, redraw) = shown_segments(self.editor.status_segments(), spinners, now);
        let redraw = redraw.map(|after| now + after);
        let mut segments: Vec<_> = (segments.into_iter().chain(zoom))
            .flat_map(|segment| {
                [Self::render_segment(segment, spinners, now, cx), pill_separator()]
            })
            .collect();
        if state.showing_screen {
            // A screen shows neither position nor mode after the segments.
            segments.pop();
            return (pill().flex_none().children(segments), redraw);
        }
        // The selected row is the position; a screen has none.
        if !state.showing_rows {
            let modified = buffer.is_modified().then(modified_dot);
            let position = div().row(6.0).px(px(8.0)).mono().children(modified).child(position);
            segments.extend([position, pill_separator()]);
        }
        let language = self.editor.language_at(buffer, buffer.point());
        let mode = div().pl(px(8.0)).pr(px(10.0)).ui().child(mode_label(buffer.mode(), language));
        (pill().flex_none().children(segments).child(mode), redraw)
    }

    /// Draws the status again at `due`, unless it already will be by then.
    fn redraw_status(&mut self, due: Option<Instant>, cx: &mut Context<Self>) {
        let Some(due) = due else {
            self.spinner_timer = None;
            return;
        };
        if self.spinner_timer.as_ref().is_some_and(|&(timed, _)| timed <= due) {
            return;
        }
        let timer = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(due.saturating_duration_since(Instant::now())).await;
            let _ = view.update(cx, |view, cx| {
                view.spinner_timer = None;
                cx.notify();
            });
        });
        self.spinner_timer = Some((due, timer));
    }
}

/// The buffer's mode, and the language at point when it is another, like `HTML › CSS`.
fn mode_label(mode: &'static str, language: &'static str) -> SharedString {
    if language == mode { mode.into() } else { format!("{mode} › {language}").into() }
}
