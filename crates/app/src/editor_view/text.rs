use std::collections::HashMap;
use std::ops::Range;
use std::time::Instant;

use gpui::{
    AnyElement, Bounds, Context, Div, HighlightStyle, Hsla, Pixels, Point, StyledText, Window, div,
    font, point, prelude::*, px, rgb, rgba, size, svg,
};
use remacs_core::{
    BreakpointIcon, ChangedLines, Face, GutterIcon, GutterMark, Icon, LineChange, LineExtra,
    ShownLines, Span, TextLabel,
};
use remacs_theme::font::CodeFont;
use remacs_theme::{color, cursor, font, glass};

use super::selection::{region_columns, region_shape};
use super::{EditorView, MeasuredFonts, Metrics, ROW_MARGIN, ROW_RADIUS, placed};
use crate::assets::{CHEVRON_DOWN_ICON, CHEVRON_ICON, EXECUTION_POINT_ICON, LOGPOINT_ICON};
use crate::display_line::{DisplayLine, display_width, slice_line};
use crate::highlights::{Highlights, combine, face_style, swatch_style};
use crate::settings::{FoldToggles, SwatchesSettings};
use crate::widgets::{
    Edge, PressExt, SCROLL_FADE_SIZE, StyleExt, block_cursor, cursor_height, cursor_text_style,
    edge_fade, hollow_cursor, hsla, icon, over, text_run, tone_color,
};

/// Minified files can hold megabytes on one line; lay out only what can be on screen.
const MAX_RENDERED_LINE_BYTES: usize = 2048;
/// Columns point keeps from a side with text scrolled past it, clear of the side fades;
/// Zed keeps 5, Vim users often set `sidescrolloff` to 5–8.
const SIDE_MARGIN_COLUMNS: usize = 7;
const MIN_GUTTER_DIGITS: usize = 3;
/// The column of marks left of the line numbers, e.g. where a program can be run from.
const MARKS_WIDTH: f32 = 24.0;
// The gutter right of the line numbers, in their digit widths so that it grows with them
// as the text is zoomed: a gap, the fold toggles, the changed lines' marks, a gap.
const NUMBER_GAP: f32 = 0.2;
const FOLD_COLUMN: f32 = 1.4;
const CHANGE_COLUMN: f32 = 1.0;
const TEXT_GAP: f32 = 0.4;
const CHANGE_BAR_WIDTH: f32 = 0.4;
const CHANGE_TICK_HEIGHT: f32 = 0.4;
/// Pixels between a bar and the rows above and below it.
const CHANGE_BAR_GAP: f32 = 2.0;
/// Shows or hides a block, run by a click on its toggle or its count of hidden lines.
const HS_TOGGLE_HIDING: &str = "hs-toggle-hiding";
/// The gutter, over which the toggles of shown blocks appear.
const GUTTER_GROUP: &str = "gutter";

fn gutter_padding(digit_width: Pixels) -> Pixels {
    digit_width * (NUMBER_GAP + FOLD_COLUMN + CHANGE_COLUMN + TEXT_GAP)
}

impl EditorView {
    /// The font of the window buffer's text: the code font at the zoomed size.
    pub(super) fn text_font(&self) -> CodeFont {
        self.text_zoom.font(font::code())
    }

    /// Of the window buffer's text.
    pub(super) fn metrics(&mut self, window: &Window) -> Metrics {
        let text_font = self.text_font();
        cached_metrics(&mut self.metrics, text_font, window)
    }

    pub(super) fn gutter_width(&self, metrics: Metrics) -> Pixels {
        let digits = self.editor.window_buffer().text().line_count().to_string().len();
        let digits = digits.max(self.window_state.number_width.unwrap_or(0));
        // Some plugin may mark lines of the window buffer, so the gutter makes room for it.
        let marks = self.editor.gutter_marks(0..0).map_or(px(0.0), |_| px(MARKS_WIDTH));
        marks
            + metrics.digit_width * digits.max(MIN_GUTTER_DIGITS) as f32
            + gutter_padding(metrics.digit_width)
    }

    /// The part of `line` in the drawn columns, and the bytes of the buffer it shows.
    pub(super) fn display_line(&self, line: usize) -> (DisplayLine, Range<usize>) {
        let text = self.editor.window_buffer().text();
        let range = text.line_range(line).unwrap_or_default();
        let first_column = self.first_drawn_column();
        // One more for the column partly scrolled in.
        let columns = first_column..first_column + self.editor.viewport.width + 1;
        let part = slice_line(text.chunks(range.clone()).flatten().copied(), columns.clone());
        let start = range.start + part.bytes.start;
        let end = range.start + part.bytes.end;
        let visible = start..end.min(start + MAX_RENDERED_LINE_BYTES);
        let continues = part.continues || visible.end < end;
        let source = text.bytes_in(visible.clone());
        let source = String::from_utf8_lossy(&source);
        let mut display_line = DisplayLine::part(&source, part.start, continues);
        let hints = self.editor.inlay_hints(visible.clone());
        let hints = hints.iter().map(|hint| (hint.offset - visible.start, &*hint.text));
        display_line.insert_hints(hints);
        // Lines are cut to the columns before hints widen them, which may push one past.
        if !display_line.hints.is_empty() {
            display_line.continues |= display_line.end_column() > columns.end;
        }
        (display_line, visible)
    }

    /// The display column at the left edge, partly scrolled past.
    fn first_drawn_column(&self) -> usize {
        self.window_state.sideways.shown() as usize
    }

    /// The display column of the window buffer's point, past the hints before it.
    fn point_display_column(&self) -> usize {
        let buffer = self.editor.window_buffer();
        let text = buffer.text();
        let before = text.line_range(buffer.point_line()).unwrap_or_default().start..buffer.point();
        let hints = self.editor.inlay_hints(before.clone()).into_iter();
        display_width(text.chunks(before).flatten().copied())
            + hints.map(|hint| hint.text.chars().count()).sum::<usize>()
    }

    /// Each decorator's `decorations` of the `visible` bytes, mapped onto their display text.
    fn face_layers(
        visible: &Range<usize>,
        decorations: Vec<Vec<Span>>,
        display_line: &DisplayLine,
        swatches: SwatchesSettings,
    ) -> Vec<Highlights> {
        let to_line = |offset: usize| offset.clamp(visible.start, visible.end) - visible.start;
        let styled = |span: Span| {
            let style = match span.face {
                Face::Swatch(_) if !swatches.inline => return None,
                Face::Swatch(color) => swatch_style(color, swatches.thickness),
                face => face_style(face),
            };
            let range = to_line(span.range.start)..to_line(span.range.end);
            Some((display_line.display_range(range), style))
        };
        decorations
            .into_iter()
            .map(|spans| spans.into_iter().filter_map(&styled).collect())
            .collect()
    }

    /// Characters of `line` inside the active region; past the end means the newline too.
    pub(super) fn region_columns(&self, line: usize) -> Option<Range<usize>> {
        let buffer = self.editor.window_buffer();
        region_columns(buffer, buffer.region()?, line)
    }

    /// The row of `line`, shown as `display_line` with the decorators' faces on its
    /// `visible` bytes, its gutter mark in `mark_slot` when the gutter has a column for
    /// marks, the count of lines `folded` when it starts a hidden block, `labels` over its
    /// text and the `region` shape under it, and whether the line goes on past its right edge.
    #[allow(clippy::too_many_arguments)]
    fn render_line(
        &self,
        line: usize,
        (mut display_line, visible): (DisplayLine, Range<usize>),
        decorations: Vec<Vec<Span>>,
        metrics: Metrics,
        gutter_width: Pixels,
        (mark_slot, folded): (Option<Div>, Option<Div>),
        extra: Option<LineExtra>,
        labels: Vec<TextLabel>,
        region: Option<AnyElement>,
    ) -> (AnyElement, bool) {
        let LineExtra { band, fill, number, note, .. } = extra.unwrap_or_default();
        let fill_alpha = u32::from(self.diff.band_opacity) * 0xff / 100;
        let fill = fill.map(|tone| (tone_color(tone, color::fg_main()) << 8) | fill_alpha);
        let code_font = self.text_font();
        let row_height = px(code_font.line_height);
        let buffer = self.editor.window_buffer();
        // Another window shows only where its point is, as Emacs does: a hollow cursor, no
        // current line, no region, no other cursors.
        let selected = self.drawing_selected();
        let on_point = line == buffer.point_line();
        let is_current = on_point && selected;
        let mut layers = Self::face_layers(&visible, decorations, &display_line, self.swatches);
        let hint_style =
            HighlightStyle { color: Some(hsla(color::fg_faint())), ..Default::default() };
        layers.push(display_line.hints.iter().map(|hint| (hint.clone(), hint_style)).collect());
        let line_range = buffer.text().line_range(line).unwrap_or_default();
        let cursors = if selected { buffer.cursors() } else { &[] };
        let on_line = cursors.partition_point(|cursor| cursor.point < line_range.start)
            ..cursors.partition_point(|cursor| cursor.point <= line_range.end);
        let points = cursors[on_line].iter().map(|cursor| cursor.point);
        let points = points.chain(on_point.then(|| buffer.point()));
        let height = cursor_height(row_height, metrics.glyph_height);
        let mut cursor_cells = Vec::new();
        // Point takes typed text here unless a prompt does.
        let takes_text = is_current && self.editor.minibuffer().is_none();
        let mut marked_at = None;
        let cursor: Vec<_> = points
            .map(|point| {
                let cell = display_line.cursor_cell(buffer.text().char_column(point));
                let column = display_line.text[..cell.start].chars().count();
                let left = metrics.char_width * column as f32;
                // Hollow too while the pane has the keys, as the terminal's is while it has not.
                let block = if selected && !self.editor.pane_focused() {
                    if !self.cursor_blink.shown {
                        // Still placed: an input method's candidates follow it.
                        div()
                    } else {
                        cursor_cells.push((cell.clone(), cursor_text_style()));
                        block_cursor()
                    }
                } else {
                    hollow_cursor()
                };
                let block = block.absolute().left(left).top((row_height - height) / 2.0);
                let block = block.w(metrics.char_width).h(height);
                if !(takes_text && point == buffer.point()) {
                    return block;
                }
                marked_at = Some((left, display_line.text[cell].to_owned()));
                block.child(self.composition.track_caret())
            })
            .collect();
        layers.push(cursor_cells);
        // Over the characters they stand on, as avy draws them; found from the bytes drawn,
        // as the faces are, not counted from the start of a line that may be megabytes.
        let label_elements: Vec<_> = labels
            .into_iter()
            // At the end too: a blank line's label is on its newline.
            .filter(|label| visible.start <= label.offset && label.offset <= visible.end)
            .map(|label| {
                let at = label.offset - visible.start;
                let shown = display_line.display_range(at..at + 1).start;
                let left = metrics.char_width * display_line.text[..shown].chars().count() as f32;
                let label_box = div().absolute().top_0().left(left).h(row_height);
                label_box.bg(rgb(color::accent())).fg(color::bg_main()).child(label.text)
            })
            .collect();
        let marks_width = mark_slot.as_ref().map_or(px(0.0), |_| px(MARKS_WIDTH));
        let scrolled_past = self.window_state.sideways.shown() - display_line.first_column() as f32;
        let (hidden_start, continues) = (display_line.has_hidden_start(), display_line.continues);
        let content = StyledText::new(display_line.text).with_highlights(combine(&layers));
        // The text fades into what the row is drawn on.
        let (number_color, under) = match is_current {
            true => (color::fg_main(), over(glass::line_highlight(), glass::window_tint())),
            false => (color::fg_line_number(), rgba(glass::window_tint()).into()),
        };
        // Over the text after point, which it does not move, with the cursor after it.
        let marked = marked_at.and_then(|(left, covered)| {
            let text = self.composition.render_marked()?;
            let cursor = block_cursor().w(metrics.char_width).h(height);
            let marked = div().absolute().left(left).h(row_height).bg(under);
            Some(marked.row(0.0).child(text).child(cursor.child(covered)))
        });

        let note = note.map(|note| div().status_text(color::fg_faint()).child(note));
        let text = div().flex().child(content).children(folded);
        let text = text.children(note.map(|note| note.ml(metrics.char_width * 4.0)));
        // Before the text, so that it is drawn under it.
        let shifted = div().relative().text_size(px(code_font.size)).children(region);
        let shifted = shifted.children(cursor).child(text);
        let shifted = shifted.left(-metrics.char_width * scrolled_past.max(0.0));
        let shifted = shifted.children(label_elements).children(marked);
        let fade = |edge| edge_fade(edge, SCROLL_FADE_SIZE, under);
        // Clear of the row's rounded end, which a fade would fill.
        let clip = div().relative().flex_1().min_w_0().mr(px(ROW_RADIUS)).overflow_hidden();
        let clip = clip.child(shifted).when(hidden_start, |clip| clip.child(fade(Edge::Left)));
        let clip = clip.when(continues, |clip| clip.child(fade(Edge::Right)));
        let number = (div().flex_none().w(gutter_width - marks_width).text_right())
            .pr(gutter_padding(metrics.digit_width))
            .text(code_font.line_number_size(), number_color)
            .child(number.unwrap_or_else(|| (line + 1).to_string()));
        let highlight = glass::line_highlight();
        let current_bg = fill.map_or(rgba(highlight).into(), |fill| over(highlight, fill));
        let row = div().flex().flex_none().h(row_height).mx(px(ROW_MARGIN)).line_height(row_height);
        let row = row
            // Filled rows run together, like a diff's added lines.
            .when(fill.is_none(), |row| row.rounded(px(ROW_RADIUS)))
            .when_some(fill, |row, fill| row.bg(rgba(fill)))
            .when(is_current, |row| row.bg(current_bg))
            .when_some(band, |row, tone| {
                let band = tone_color(tone, color::fg_main());
                row.bg(rgba((band << 8) | 0x26)).bordered((band << 8) | 0x4d)
            })
            .whitespace_nowrap()
            .children(mark_slot.map(|slot| {
                let slot = slot.flex_none().w(px(MARKS_WIDTH)).h(row_height);
                slot.flex().items_center().justify_center()
            }));
        (row.child(number).child(clip).into_any_element(), continues)
    }

    /// The gutter's mark slots for `lines`, mapped by line, when some plugin may mark the
    /// window buffer; a click on a mark runs its command.
    fn render_mark_slots(
        &self,
        lines: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Option<HashMap<usize, Div>> {
        let marks = self.editor.gutter_marks(lines.clone())?;
        let mut by_line: HashMap<usize, Vec<GutterMark>> = HashMap::new();
        for mark in marks {
            by_line.entry(mark.line).or_default().push(mark);
        }
        let empty_click = self.editor.gutter_click();
        let slots = lines
            .map(|line| {
                let mut marks = by_line.remove(&line).unwrap_or_default();
                marks.sort_by_key(|mark| mark.icon);
                // A run mark gives way to a breakpoint; the execution point goes over both.
                let execution =
                    marks.iter().position(|mark| mark.icon == GutterIcon::ExecutionPoint);
                let execution = execution.map(|index| marks.remove(index));
                let shown = marks.pop();
                let command = shown.as_ref().map(|mark| mark.command).or(empty_click);
                let command = command.or(execution.as_ref().map(|mark| mark.command));
                let execution = execution.map(|_| {
                    let arrow = div().absolute().left(px(4.0)).top(px(5.0));
                    arrow.child(gutter_glyph(GutterIcon::ExecutionPoint))
                });
                let slot = div().relative().children(shown.map(|mark| gutter_glyph(mark.icon)));
                let slot = slot.children(execution).when_some(command, |slot, command| {
                    slot.cursor_pointer()
                        .on_press(cx, move |view, cx| view.click_line(line, Some(command), cx))
                });
                (line, slot)
            })
            .collect();
        Some(slots)
    }

    /// The controls of the blocks that start on the `drawn` lines, over a gutter that
    /// ends at `text_left`; a click on one shows or hides its block, as `hs-toggle-hiding`
    /// on its line does. The toggles go over the gutter; the counts of lines hidden blocks
    /// hide go after the text of the line each starts on.
    fn render_fold_controls(
        &self,
        drawn: &[usize],
        shown_lines: &ShownLines,
        (metrics, text_left): (Metrics, Pixels),
        cx: &mut Context<Self>,
    ) -> (AnyElement, HashMap<usize, Div>) {
        let row_height = px(self.text_font().line_height);
        let gutter_size = size(text_left, row_height * drawn.len() as f32);
        let gutter = placed(Bounds::new(Point::default(), gutter_size)).group(GUTTER_GROUP);
        let buffer = self.editor.window_buffer();
        let starts: Vec<usize> = (drawn.first().zip(drawn.last()))
            .and_then(|(&first, &last)| self.editor.blocks(buffer, first..last + 1))
            .unwrap_or_default()
            .into_iter()
            .filter(|block| !block.hidden.is_empty())
            .map(|block| block.lines.start)
            .collect();
        let point_line = self.drawing_selected().then(|| buffer.point_line());
        let digit_width = metrics.digit_width;
        let mut toggles = Vec::new();
        let mut counts = HashMap::new();
        for (row, &line) in drawn.iter().enumerate() {
            let hidden = shown_lines.hidden_after(line);
            if hidden.is_none() && !starts.contains(&line) {
                continue;
            }
            let clickable = |element: Div, cx: &mut Context<Self>| {
                (element.cursor_pointer())
                    .on_press(cx, move |view, cx| view.click_line(line, Some(HS_TOGGLE_HIDING), cx))
            };
            let always = hidden.is_some()
                || self.folds.toggles == FoldToggles::Always
                || point_line == Some(line);
            let chevron = if hidden.is_some() { CHEVRON_ICON } else { CHEVRON_DOWN_ICON };
            let origin = point(
                text_left - digit_width * (TEXT_GAP + CHANGE_COLUMN + FOLD_COLUMN),
                row_height * row as f32,
            );
            let bounds = Bounds::new(origin, size(digit_width * FOLD_COLUMN, row_height));
            let chevron = svg().path(chevron).size(digit_width * FOLD_COLUMN);
            let toggle = placed(bounds).flex().items_center().justify_center();
            let toggle =
                toggle.child(chevron.fg(color::fg_line_number())).when(!always, |toggle| {
                    toggle.opacity(0.0).group_hover(GUTTER_GROUP, |style| style.opacity(1.0))
                });
            toggles.push(clickable(toggle, cx));
            if let Some(hidden) = hidden {
                let folded = div().ml(metrics.char_width * 2.0).px(metrics.char_width * 0.5);
                let folded = folded.rounded_fill(ROW_RADIUS, glass::line_highlight());
                let folded = folded.fg(color::fg_faint()).child(format!("⋯ {hidden} lines"));
                counts.insert(line, clickable(folded, cx));
            }
        }
        (gutter.children(toggles).into_any_element(), counts)
    }

    /// The window buffer's lines from the viewport on, with the popups placed over them;
    /// lines scrolled past go on, fading, through the window's fade room above them.
    pub(super) fn render_text(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Vec<AnyElement>) {
        let metrics = self.metrics(window);
        let (frame, reserved) = (self.window_state.frame.size, self.window_state.reserved);
        // Point stays above the footer fade; lines under it are drawn but not counted.
        let line_height = px(self.text_font().line_height);
        let (top_inset, bottom_inset) = (self.top_inset(), self.bottom_inset());
        let text_height = frame.height - top_inset - reserved;
        let clear_rows = ((text_height - bottom_inset) / line_height).floor().max(1.0) as usize;
        let drawn_rows = (text_height / line_height).ceil() as usize;
        self.editor.viewport.set_height(clear_rows);
        // Without room above, the top fade is over the first line, which point keeps off.
        let fade_room = self.window_state.fade_room;
        let faded_above = fade_room > px(0.0);
        self.editor.viewport.margins = (usize::from(!faded_above), 0);
        let gutter_width = self.gutter_width(metrics);
        let text_width =
            frame.width - self.window_state.text_left - px(2.0 * ROW_MARGIN + ROW_RADIUS);
        let text_width = text_width - gutter_width;
        self.editor.viewport.width = (text_width / metrics.char_width).floor().max(1.0) as usize;
        self.editor.viewport.column_margin = SIDE_MARGIN_COLUMNS;
        if !self.window_state.scrolled_sideways {
            let point_column = self.point_display_column();
            self.editor.viewport.ensure_column_visible(point_column);
        }

        let top = self.advance_scroll(clear_rows, window);
        let shown_lines = self.editor.window_buffer().shown_lines();
        let first_row = top as usize;
        let first_drawn = first_row.saturating_sub((fade_room / line_height).ceil() as usize);
        // One more for the line partly scrolled in at the bottom.
        let drawn: Vec<usize> = (first_drawn..(first_row + drawn_rows + 1).min(shown_lines.rows()))
            .map(|row| shown_lines.line_at(row))
            .collect();
        // With the lines folds hide between them.
        let first_line = drawn.first().copied().unwrap_or(0);
        let last_line = drawn.last().map_or(0, |last| last + 1);
        // Popups belong to the selected window.
        let popups = if self.drawing_selected() {
            self.render_popups(metrics, gutter_width, window.viewport_size())
        } else {
            Vec::new()
        };
        let mut mark_slots = self.render_mark_slots(first_line..last_line, cx);
        let text_left = px(ROW_MARGIN) + gutter_width;
        let (toggles, mut folded) =
            self.render_fold_controls(&drawn, &shown_lines, (metrics, text_left), cx);
        let extras = self.editor.line_extras(first_line..last_line).into_iter();
        let mut extras: HashMap<_, _> = extras.map(|extra| (extra.line, extra)).collect();
        let mut labels: HashMap<usize, Vec<TextLabel>> = HashMap::new();
        let text = self.editor.window_buffer().text();
        for label in self.editor.text_labels(first_line..last_line) {
            labels.entry(text.line_of(label.offset)).or_default().push(label);
        }
        let mut shown: Vec<_> = drawn.iter().map(|&line| self.display_line(line)).collect();
        let visible: Vec<_> = shown.iter().map(|(_, visible)| visible.clone()).collect();
        let decorations = self.editor.decorations_by_line(&visible);
        // Once a frame: finding the columns reads the lines of point and mark.
        let buffer = self.editor.window_buffer();
        let rectangle = buffer.is_rectangle().then(|| buffer.rectangle()).flatten();
        let spans: Vec<_> = (drawn.iter().zip(&mut shown))
            .map(|(&line, (display_line, _))| {
                self.region_spans(line, display_line, rectangle.as_ref())
            })
            .collect();
        let spans_at =
            |row: Option<usize>| row.and_then(|row| spans.get(row)).map_or(&[][..], Vec::as_slice);
        let (lines, continued): (Vec<_>, Vec<_>) = (drawn.iter().copied())
            .zip(shown)
            .zip(decorations)
            .enumerate()
            .map(|(row, ((line, shown), decorations))| {
                let slot = mark_slots.as_mut().and_then(|slots| slots.remove(&line));
                let extra = extras.remove(&line);
                let labels = labels.remove(&line).unwrap_or_default();
                let rows = [row.checked_sub(1), Some(row), Some(row + 1)].map(spans_at);
                let (first_column, radius) = (shown.0.first_column(), self.selection.radius);
                let region =
                    region_shape(rows, first_column, metrics.char_width, line_height, radius);
                self.render_line(
                    line,
                    shown,
                    decorations,
                    metrics,
                    gutter_width,
                    (slot, folded.remove(&line)),
                    extra,
                    labels,
                    region,
                )
            })
            .unzip();
        self.window_state.more_on_right = continued.contains(&true);
        let changes =
            self.editor.line_changes(first_line..last_line).into_iter().filter_map(|changed| {
                let shown = (first_line..last_line, &shown_lines, first_drawn);
                render_line_change(changed, shown, (text_left, metrics.digit_width), line_height)
            });
        let glass = rgba(glass::window_tint()).into();
        let rows_top = fade_room - line_height * (top - first_drawn as f32);
        let rows = div().relative().top(rows_top).column().children(lines);
        let rows = rows.children(changes).child(toggles);
        // Lines scrolled past go on under the title bar, which blurs them; unblurred they fade
        // over the room above, and with none, over the top margin's line.
        let top_fade_height = if faded_above { fade_room } else { line_height };
        let top_fade = (top > 0.0 && !(faded_above && glass::blurs()))
            .then(|| edge_fade(Edge::Top, top_fade_height.into(), glass));
        let bottom_fade = (first_row + clear_rows < shown_lines.rows())
            .then(|| edge_fade(Edge::Bottom, bottom_inset.into(), glass));
        let body = div().absolute().top(top_inset - fade_room);
        let body = body.left(self.window_state.text_left).right_0();
        let body = body.bottom(reserved).overflow_hidden().child(rows);
        let body = body.children(top_fade).children(bottom_fade).into_any_element();
        (body, popups)
    }

    /// Moves where the content is drawn toward the viewport, `screen_rows` tall, and
    /// returns where it is drawn from; another buffer is shown at once. Asks for frames
    /// while it glides.
    pub(super) fn advance_scroll(&mut self, screen_rows: usize, window: &Window) -> f32 {
        let viewport = self.editor.viewport;
        let buffer = self.editor.window_buffer();
        let shown = buffer.shown_lines();
        let (name, first_row) = (buffer.name(), shown.row_of(viewport.first_line));
        let hidden = buffer.text().line_count() - shown.rows();
        let state = &mut self.window_state;
        if state.scrolled_hidden != hidden {
            state.scrolled_hidden = hidden;
            state.vertical.jump(first_row);
        }
        if state.scrolled_buffer != name {
            state.scrolled_buffer = name.to_owned();
            state.vertical.jump(first_row);
            state.sideways.jump(viewport.first_column);
            state.history.place(0.0);
            state.history_target = 0.0;
        }
        let now = Instant::now();
        let duration = self.scroll.animation_duration();
        let top = state.vertical.advance(first_row, now, duration, screen_rows as f32);
        state.sideways.advance(viewport.first_column, now, duration, viewport.width as f32);
        if state.vertical.is_animating() || state.sideways.is_animating() {
            window.request_animation_frame();
        }
        top
    }
}

/// The metrics of `code_font` and the UI font, measured again only once either changes.
pub(super) fn cached_metrics(
    cache: &mut Option<(MeasuredFonts, Metrics)>,
    code_font: CodeFont,
    window: &Window,
) -> Metrics {
    let fonts = (code_font, font::ui(), font::ui_size());
    if let Some((measured, metrics)) = cache
        && *measured == fonts
    {
        return *metrics;
    }
    let code_font = &fonts.0;
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&font(code_font.family.clone()));
    let advance = |size: f32, character| {
        text_system
            .advance(font_id, px(size), character)
            .map_or(px(size * 0.6), |advance| advance.width)
    };
    let size = px(code_font.size);
    let glyph_height = text_system.ascent(font_id, size) + text_system.descent(font_id, size).abs();
    // Prompts size their cursor by it, in the code font at their own sizes.
    // shortcut: measured from the code font only; measure per font if a prompt cursor uses the UI font.
    cursor::set_glyph_ratio(glyph_height / size);
    let char_width = advance(code_font.size, 'm');
    // Monaco Nerd Font joins fi into one column's glyph, which the column grid cannot place.
    let ligatures_fit = ["ff", "fi", "fl"].into_iter().all(|pair| {
        let run = text_run(pair.len(), font(code_font.family.clone()), Hsla::default());
        text_system.shape_line(pair.into(), size, &[run], None).width + px(0.5) >= char_width * 2.0
    });
    let metrics = Metrics {
        char_width,
        // The font's descent is negative here, unlike a laid-out line's.
        glyph_height,
        digit_width: advance(code_font.line_number_size(), '0'),
        mono_width: advance(font::mono_size(), 'm'),
        small_mono_width: advance(font::status_size(), 'm'),
        // 'n' is about as wide as a letter of text on average, spaces counted.
        ui_char_width: text_system
            .advance(text_system.resolve_font(&font(fonts.1.clone())), px(fonts.2), 'n')
            .map_or(px(fonts.2 * 0.55), |advance| advance.width),
        ligatures_fit,
    };
    *cache = Some((fonts, metrics));
    metrics
}

/// A gutter mark as drawn: run triangles and execution arrows are icons, breakpoints dots.
fn gutter_glyph(mark: GutterIcon) -> AnyElement {
    let dot = || div().flex_none().size(px(12.0)).rounded_full();
    let ring = |ring_color| dot().border(px(1.5)).border_color(rgb(ring_color));
    match mark {
        GutterIcon::Run => icon(Icon::Run, color::vc_added()).into_any_element(),
        GutterIcon::ExecutionPoint => {
            let arrow = svg().path(EXECUTION_POINT_ICON).w(px(15.0)).h(px(12.0));
            arrow.fg(color::warning()).into_any_element()
        }
        GutterIcon::Breakpoint(BreakpointIcon::Plain) => {
            dot().bg(rgb(color::error())).into_any_element()
        }
        GutterIcon::Breakpoint(BreakpointIcon::Conditional) => {
            let dot = dot().bg(rgb(color::error())).flex().items_center().justify_center();
            let dot = dot.mono().text(9.0, color::fg_main()).font_weight(gpui::FontWeight::BOLD);
            dot.child("?").into_any_element()
        }
        GutterIcon::Breakpoint(BreakpointIcon::Log) => {
            svg().path(LOGPOINT_ICON).size(px(12.0)).fg(color::error()).into_any_element()
        }
        GutterIcon::Breakpoint(BreakpointIcon::Disabled) => {
            ring(color::fg_dim()).into_any_element()
        }
        GutterIcon::Breakpoint(BreakpointIcon::Unverified) => {
            ring(color::error()).border_dashed().opacity(0.85).into_any_element()
        }
    }
}

/// A bar in the gutter beside added or modified lines, or a tick between the lines where
/// some were removed; `shown` are the drawn lines, which folds may hide some of, and the
/// row of the first, `text_left` where their text starts and `digit_width` that of the
/// line numbers.
fn render_line_change(
    changed: ChangedLines,
    (shown, shown_lines, first_row): (Range<usize>, &ShownLines, usize),
    (text_left, digit_width): (Pixels, Pixels),
    line_height: Pixels,
) -> Option<AnyElement> {
    let row = |line: usize| shown_lines.row_of(line) - first_row;
    let top = |line: usize| line_height * row(line) as f32;
    let column_left = text_left - digit_width * (TEXT_GAP + CHANGE_COLUMN);
    let mark = if changed.lines.is_empty() {
        let tick = div().top(top(changed.lines.start) - digit_width * (CHANGE_TICK_HEIGHT / 2.0));
        tick.left(column_left).w(digit_width * CHANGE_COLUMN).h(digit_width * CHANGE_TICK_HEIGHT)
    } else {
        let lines = changed.lines.start.max(shown.start)..changed.lines.end.min(shown.end);
        if lines.is_empty() {
            return None;
        }
        let rows = row(lines.end - 1) + 1 - row(lines.start);
        let bar =
            div().top(top(lines.start) + px(CHANGE_BAR_GAP)).w(digit_width * CHANGE_BAR_WIDTH);
        let bar = bar.left(column_left + digit_width * ((CHANGE_COLUMN - CHANGE_BAR_WIDTH) / 2.0));
        bar.h(line_height * rows as f32 - px(2.0 * CHANGE_BAR_GAP))
    };
    let color = match changed.change {
        LineChange::Added => glass::vc_added_mark(),
        LineChange::Modified => glass::vc_modified_mark(),
        LineChange::Removed => glass::vc_removed_mark(),
    };
    Some(mark.absolute().rounded(px(2.0)).bg(rgba(color)).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn face_layers_map_spans_onto_the_visible_bytes_and_drop_swatches_unless_inline() {
        let line = DisplayLine::new("cdef");
        let decorations = || {
            vec![vec![
                Span { range: 0..3, face: Face::Keyword },
                Span { range: 4..9, face: Face::Swatch(0xff0000) },
            ]]
        };
        let ranges = |inline| -> Vec<Vec<Range<usize>>> {
            let swatches = SwatchesSettings { inline, ..Default::default() };
            EditorView::face_layers(&(2..6), decorations(), &line, swatches)
                .into_iter()
                .map(|layer| layer.into_iter().map(|(range, _)| range).collect())
                .collect()
        };
        assert_eq!(ranges(false), [vec![0..1]]);
        assert_eq!(ranges(true), [vec![0..1, 2..4]]);
    }
}
