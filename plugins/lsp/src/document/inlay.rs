//! Inlay hints (ADR 0095): the types and parameter names servers show between the
//! characters of the lines in view, drawn dim and not part of the text.

use std::cell::Cell;
use std::ops::Range;

use lsp_types::{InlayHintKind, InlayHintLabel};
use remacs_core::{CommandResult, Editor, InlayHint};
use remacs_text::{Edit, Snapshot};
use serde::Deserialize;

use super::{Document, Documents};
use crate::client::Outgoing;
use crate::position::{Encoding, from_lsp};

pub(crate) const TOGGLE: &str = "lsp-toggle-inlay-hints";

/// A server's hint: before `offset` of the text it was found in, and its label with the
/// spaces the server pads it with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hint {
    pub offset: usize,
    pub kind: Option<InlayHintKind>,
    pub label: String,
}

/// `lsp.toml`'s `[inlay-hint-kinds]`: the kinds of hints shown, as servers tell them apart.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct HintKinds {
    /// Of bindings, chained calls and closures' returns.
    types: bool,
    /// Parameter names at call sites.
    parameters: bool,
    /// The rest, like rust-analyzer's elided lifetimes and closing braces' names.
    other: bool,
}

impl Default for HintKinds {
    fn default() -> Self {
        Self { types: true, parameters: true, other: true }
    }
}

impl HintKinds {
    fn shows(&self, kind: Option<InlayHintKind>) -> bool {
        match kind {
            Some(InlayHintKind::TYPE) => self.types,
            Some(InlayHintKind::PARAMETER) => self.parameters,
            _ => self.other,
        }
    }
}

/// Whether hints show, as `lsp.toml` says unless toggled, and of which kinds; `changes`
/// counts how many times that changed, for every file to ask again.
#[derive(Clone, Copy, Default)]
pub(crate) struct Hinting {
    enabled: bool,
    toggled: bool,
    kinds: HintKinds,
    changes: u64,
}

impl Hinting {
    fn shown(&self) -> bool {
        self.enabled != self.toggled
    }
}

/// Takes `lsp.toml`'s `inlay-hints` and kinds.
pub(crate) fn configure(editor: &mut Editor, enabled: bool, kinds: HintKinds) {
    let hinting = editor.plugin_state::<Hinting>();
    if (hinting.enabled, hinting.kinds) != (enabled, kinds) {
        *hinting = Hinting { enabled, kinds, changes: hinting.changes + 1, ..*hinting };
    }
}

/// Hides the hints if they show, else shows them, until remacs quits.
pub(crate) fn toggle(editor: &mut Editor) -> CommandResult {
    let hinting = editor.plugin_state::<Hinting>();
    hinting.toggled = !hinting.toggled;
    hinting.changes += 1;
    let shown = hinting.shown();
    editor.set_message(if shown { "Inlay hints shown" } else { "Inlay hints hidden" });
    Ok(())
}

/// The menu item's title, by what the toggle would do.
pub(crate) fn toggle_title(editor: &Editor) -> &'static str {
    match editor.find_plugin_state::<Hinting>().is_some_and(Hinting::shown) {
        true => "Hide Inlay Hints",
        false => "Show Inlay Hints",
    }
}

pub(crate) fn hinting(editor: &mut Editor) -> Hinting {
    *editor.plugin_state::<Hinting>()
}

/// The hints `found` in `text`, as its bytes, in order; a label's parts joined.
pub(crate) fn decode(
    found: Vec<lsp_types::InlayHint>,
    text: &Snapshot,
    encoding: Encoding,
) -> Vec<Hint> {
    let mut hints: Vec<_> = found
        .into_iter()
        .map(|hint| {
            let label = match hint.label {
                InlayHintLabel::String(label) => label,
                InlayHintLabel::LabelParts(parts) => {
                    parts.into_iter().map(|part| part.value).collect()
                }
            };
            let pad = |padded: Option<bool>| if padded == Some(true) { " " } else { "" };
            // Drawn within one row.
            let label = label.replace(char::is_control, " ");
            Hint {
                offset: from_lsp(text, hint.position, encoding),
                kind: hint.kind,
                label: format!("{}{label}{}", pad(hint.padding_left), pad(hint.padding_right)),
            }
        })
        .collect();
    hints.sort_by_key(|hint| hint.offset);
    hints
}

/// Hints a server found in `range` of `text`.
pub(crate) struct FoundHints {
    pub text: Snapshot,
    pub range: Range<usize>,
    pub hints: Vec<Hint>,
}

/// A document's hints and what was asked for them.
#[derive(Default)]
pub(super) struct Hints {
    /// As of the buffer's text, of the kinds shown, in order.
    shown: Vec<Hint>,
    /// The version, the server's refreshes and the hintings `asked` is of.
    asked_as: (i32, u64, u64),
    /// The bytes of the lines asked for, around those each window shows.
    asked: Vec<Range<usize>>,
    /// Lines drawn outside those asked woke the editor, to ask for them.
    woken: Cell<bool>,
}

fn holds(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

impl Hints {
    /// Keeps the hints on their text through `edit`: those at it are dropped until the
    /// server looks again, those after it move with it.
    pub(super) fn shift(&mut self, edit: Edit) {
        shift(&mut self.shown, edit);
    }
}

fn shift(hints: &mut Vec<Hint>, edit: Edit) {
    hints.retain_mut(|hint| match hint.offset {
        offset if offset < edit.start => true,
        offset if offset <= edit.old_end => false,
        offset => {
            hint.offset = edit.moved(offset);
            true
        }
    });
}

/// The bytes of `text` from the start of the first of `lines` to that of the line after.
fn line_bytes(text: &Snapshot, lines: Range<usize>) -> Range<usize> {
    let start = |line| text.line_range(line).map_or(text.len(), |range| range.start);
    start(lines.start)..start(lines.end)
}

impl Document {
    /// Asks for the hints of the lines each of the `views` of the buffer shows, with as
    /// many more on each side, unless they were asked of this version, refresh and hinting;
    /// takes those found, of the kinds shown, moved onto the text since. Keeps only the
    /// hints around the lines some window shows.
    pub(super) fn update_hints(&mut self, hinting: Hinting, views: &[Range<usize>]) {
        if !hinting.shown() {
            self.hints = Hints::default();
            self.client.take_inlay_hints(&self.path);
            return;
        }
        let text = self.sent_text();
        let asked_as = (self.version, self.client.inlay_hint_refreshes(), hinting.changes);
        if self.hints.asked_as != asked_as {
            self.hints.asked_as = asked_as;
            self.hints.asked.clear();
        }
        let in_view: Vec<_> = views.iter().map(|lines| line_bytes(&text, lines.clone())).collect();
        for (lines, in_view) in views.iter().zip(&in_view) {
            if self.hints.asked.iter().any(|asked| holds(asked, in_view)) {
                continue;
            }
            let margin = lines.len();
            let range = line_bytes(&text, lines.start.saturating_sub(margin)..lines.end + margin);
            let (uri, path) = (self.uri.clone(), self.path.clone());
            let text = text.clone();
            self.client.send(Outgoing::InlayHints { uri, path, text, range: range.clone() });
            self.hints.asked.push(range);
            self.hints.woken.set(false);
        }
        if !views.is_empty() {
            // Ends included, as a window may show only an empty last line, at the end.
            let shown = |asked: &Range<usize>| {
                in_view.iter().any(|bytes| asked.start <= bytes.end && bytes.start <= asked.end)
            };
            self.hints.asked.retain(shown);
        }
        let answers = self.client.take_inlay_hints(&self.path);
        let answered = !answers.is_empty();
        for FoundHints { text: found_in, range, hints } in answers {
            let mut found: Vec<_> =
                hints.into_iter().filter(|hint| hinting.kinds.shows(hint.kind)).collect();
            let edit = text.edit_from(&found_in);
            let moved = |offset| edit.map_or(offset, |edit| edit.moved(offset));
            if let Some(edit) = edit {
                shift(&mut found, edit);
            }
            let range = moved(range.start)..moved(range.end);
            // Servers may answer with hints at the range's end too: those at the end of the
            // text are the range's alone; at a line after it, another range may own them.
            let replaced = |hint: &Hint| {
                range.contains(&hint.offset)
                    || hint.offset == range.end && (range.end == text.len() || found.contains(hint))
            };
            self.hints.shown.retain(|hint| !replaced(hint));
            self.hints.shown.extend(found);
        }
        let asked = &self.hints.asked;
        if !asked.is_empty() {
            let kept = |hint: &Hint| {
                asked.iter().any(|bytes| (bytes.start..=bytes.end).contains(&hint.offset))
            };
            self.hints.shown.retain(kept);
        }
        if answered {
            self.hints.shown.sort_by_key(|hint| hint.offset);
        }
    }
}

/// The hints the window buffer's servers found before offsets in `bytes`, its end too.
/// Lines drawn that were not asked for, as after scrolling with the mouse, which runs no
/// command, wake the editor once to ask for them.
pub(crate) fn inlay_hints(editor: &Editor, bytes: Range<usize>) -> Vec<InlayHint> {
    let Some(documents) = editor.window_buffer().local::<Documents>() else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    for Hints { shown, asked, woken, .. } in documents.list.iter().map(|document| &document.hints) {
        let unasked = !asked.is_empty() && !asked.iter().any(|asked| holds(asked, &bytes));
        if unasked && !woken.replace(true) {
            editor.notifier()();
        }
        let first = shown.partition_point(|hint| hint.offset < bytes.start);
        let within = shown[first..].iter().take_while(|hint| hint.offset <= bytes.end);
        hints
            .extend(within.map(|hint| InlayHint { offset: hint.offset, text: hint.label.clone() }));
    }
    hints
}

#[cfg(test)]
mod tests {
    use remacs_text::Text;
    use serde_json::json;

    use super::*;

    fn hint(offset: usize, kind: Option<InlayHintKind>, label: &str) -> Hint {
        Hint { offset, kind, label: label.into() }
    }

    #[test]
    fn hints_are_read_in_order_padded_and_follow_edits() {
        // `é` is two bytes and one UTF-16 unit.
        let text = Text::from("let é = f(1);\n").snapshot();
        let found = json!([
            { "position": { "line": 0, "character": 10 }, "kind": 2,
              "label": [{ "value": "n" }, { "value": ":" }], "paddingRight": true },
            { "position": { "line": 0, "character": 5 }, "kind": 1, "label": ": i32" },
            { "position": { "line": 0, "character": 13 }, "label": "a\nb", "paddingLeft": true },
        ]);
        let mut hints = decode(serde_json::from_value(found).unwrap(), &text, Encoding::Utf16);
        let (types, parameters) = (Some(InlayHintKind::TYPE), Some(InlayHintKind::PARAMETER));
        assert_eq!(
            hints,
            [hint(6, types, ": i32"), hint(11, parameters, "n: "), hint(14, None, " a b")]
        );

        // Typing at the parameter's hint drops it; the hint after moves.
        shift(&mut hints, Edit { start: 11, old_end: 11, new_end: 12 });
        assert_eq!(hints, [hint(6, types, ": i32"), hint(15, None, " a b")]);
        // Deleting what ends at a hint drops it too.
        shift(&mut hints, Edit { start: 5, old_end: 6, new_end: 5 });
        assert_eq!(hints, [hint(14, None, " a b")]);
    }

    #[test]
    fn kinds_left_out_are_not_shown() {
        let kinds = HintKinds { parameters: false, ..HintKinds::default() };
        assert!(kinds.shows(Some(InlayHintKind::TYPE)) && kinds.shows(None));
        assert!(!kinds.shows(Some(InlayHintKind::PARAMETER)));
    }

    #[test]
    fn the_toggle_flips_what_lsp_toml_says_and_asks_again() {
        let mut editor = Editor::new(&[]);
        configure(&mut editor, true, HintKinds::default());
        let first = hinting(&mut editor);
        assert!(first.shown());
        toggle(&mut editor).unwrap();
        let toggled = hinting(&mut editor);
        assert!(!toggled.shown() && toggled.changes > first.changes);
        assert_eq!(toggle_title(&editor), "Show Inlay Hints");
        // Turned off in lsp.toml, they show while toggled.
        configure(&mut editor, false, HintKinds::default());
        assert!(hinting(&mut editor).shown());
        assert_eq!(toggle_title(&editor), "Hide Inlay Hints");
    }

    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use remacs_core::Buffer;

    /// An editor with `text` in a plain text buffer, whose server offers hints and sends
    /// each of `replies` once it was asked for hints as many times as it says; and the
    /// directory with `input`, all the server was sent.
    fn hinting_editor(test: &str, text: &str, replies: &[(usize, &str)]) -> (Editor, PathBuf) {
        let root = std::env::temp_dir().join(format!("remacs-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let input = root.join("input");
        let message =
            |json: &str| format!("printf 'Content-Length: {}\\r\\n\\r\\n%s' '{json}'", json.len());
        let initialized =
            r#"{"jsonrpc":"2.0","id":0,"result":{"capabilities":{"inlayHintProvider":true}}}"#;
        let replies = replies.iter().map(|(count, reply)| {
            format!(
                "until [ \"$(grep -o textDocument/inlayHint {} | wc -l)\" -ge {count} ]; do sleep 0.02; done; {}",
                input.display(),
                message(reply)
            )
        });
        let script = format!(
            "{}; exec 3<&0; cat <&3 > {} & {}; wait",
            message(initialized),
            input.display(),
            replies.collect::<Vec<_>>().join("; "),
        );
        let catalog = format!(
            "[[servers]]\nname = \"hinting\"\ncommand = \"sh\"\nargs = [\"-c\", {script:?}]\n\
             languages = {{ Fundamental = \"plaintext\" }}\n"
        );
        let plugin: &'static crate::LspPlugin =
            Box::leak(Box::new(crate::LspPlugin::new(catalog.leak())));
        let mut editor = Editor::new(&[plugin]);
        let buffer = Buffer::new("a.txt", Text::from(text), "Fundamental");
        editor.add_buffer(buffer.with_file(root.join("a.txt")));
        (editor, root)
    }

    /// Refreshes until the window buffer has hints in `bytes`, for at most 5 seconds.
    fn hints_in(editor: &mut Editor, bytes: Range<usize>) -> Vec<InlayHint> {
        let started = Instant::now();
        loop {
            editor.refresh();
            let shown = editor.inlay_hints(bytes.clone());
            if !shown.is_empty() || started.elapsed() > Duration::from_secs(5) {
                return shown;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The ranges the server was asked for hints of.
    fn ranges_asked(root: &std::path::Path) -> Vec<serde_json::Value> {
        let input = std::fs::read_to_string(root.join("input")).unwrap();
        let asked = input.split("Content-Length").filter(|message| message.contains("/inlayHint"));
        asked
            .filter_map(|message| serde_json::from_str(&message[message.find('{')?..]).ok())
            .map(|mut asked: serde_json::Value| asked["params"]["range"].take())
            .collect()
    }

    fn lines(start: u32, end: u32) -> serde_json::Value {
        json!({ "start": { "line": start, "character": 0 }, "end": { "line": end, "character": 0 } })
    }

    #[test]
    fn the_lines_in_view_are_asked_for_and_their_hints_shown() {
        // The first requests the server is sent, as it offers nothing else: the first is
        // dropped as the project changed meanwhile, which asks again.
        let modified =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32801,"message":"content modified"}}"#;
        let hints = r#"{"jsonrpc":"2.0","id":2,"result":[{"position":{"line":0,"character":5},"label":": i32","kind":1}]}"#;
        let text = format!("let x = 1;\n{}", "y\n".repeat(9));
        let (mut editor, root) = hinting_editor("inlay", &text, &[(1, modified), (2, hints)]);
        assert_eq!(hints_in(&mut editor, 0..10), [InlayHint { offset: 5, text: ": i32".into() }]);
        // The line in view, before the window's first layout, and a line more.
        assert_eq!(ranges_asked(&root), [lines(0, 2), lines(0, 2)]);

        // Drawing a line not asked for wakes the editor once, to ask for it.
        let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&woken);
        editor.set_notifier(std::sync::Arc::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }));
        let eighth_line = editor.window_buffer().text().line_range(8).unwrap();
        for _ in 0..2 {
            assert!(editor.inlay_hints(eighth_line.clone()).is_empty());
        }
        assert_eq!(woken.load(std::sync::atomic::Ordering::Relaxed), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn each_window_on_a_buffer_is_asked_for_and_shows_its_hints() {
        let top = r#"{"jsonrpc":"2.0","id":1,"result":[{"position":{"line":0,"character":1},"label":"top"}]}"#;
        let below = r#"{"jsonrpc":"2.0","id":2,"result":[{"position":{"line":40,"character":1},"label":"below"}]}"#;
        let (mut editor, root) =
            hinting_editor("inlay-windows", &"ab\n".repeat(60), &[(2, top), (2, below)]);
        editor.viewport.height = 5;
        editor.split_window(remacs_core::Axis::Rows);
        let other = editor.layout().windows()[1];
        editor.display_window(other);
        editor.viewport.first_line = 40;
        editor.end_display();
        let line = |editor: &Editor, line| editor.window_buffer().text().line_range(line).unwrap();

        // Both windows show one buffer, so its hints are the same whichever is displayed;
        // each is waited for, as the two answers may be read apart.
        let (selected, below) = (line(&editor, 0), line(&editor, 40));
        assert_eq!(hints_in(&mut editor, selected), [InlayHint { offset: 1, text: "top".into() }]);
        assert_eq!(hints_in(&mut editor, below), [InlayHint { offset: 121, text: "below".into() }]);
        // Asked once each, around the lines each window shows; no window asks again.
        settle(&mut editor);
        assert_eq!(ranges_asked(&root), [lines(0, 10), lines(35, 50)]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Refreshes for a while, for what a loop of requests would send to be written.
    fn settle(editor: &mut Editor) {
        for _ in 0..10 {
            editor.refresh();
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn a_window_showing_no_text_asks_once() {
        let none = r#"{"jsonrpc":"2.0","id":1,"result":[]}"#;
        let (mut editor, root) = hinting_editor("inlay-empty", "", &[(1, none), (1, none)]);
        settle(&mut editor);
        assert_eq!(ranges_asked(&root), [lines(0, 0)]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_hint_at_the_end_of_the_text_is_replaced_not_repeated() {
        let first = r#"{"jsonrpc":"2.0","id":1,"result":[{"position":{"line":0,"character":2},"label":"old"}]}"#;
        let second = r#"{"jsonrpc":"2.0","id":2,"result":[{"position":{"line":0,"character":3},"label":"new"}]}"#;
        let (mut editor, root) = hinting_editor("inlay-end", "ab", &[(1, first), (2, second)]);
        assert_eq!(hints_in(&mut editor, 0..2), [InlayHint { offset: 2, text: "old".into() }]);
        editor.window_buffer_mut().insert("c");
        let started = Instant::now();
        while !editor.inlay_hints(0..3).iter().any(|hint| hint.text == "new") {
            assert!(started.elapsed() < Duration::from_secs(5), "never answered again");
            editor.refresh();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(editor.inlay_hints(0..3), [InlayHint { offset: 3, text: "new".into() }]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lines_are_asked_for_by_their_bytes() {
        let text = Text::from("a\nbc\nd").snapshot();
        assert_eq!(line_bytes(&text, 1..2), 2..5);
        assert_eq!(line_bytes(&text, 0..9), 0..6);
    }
}
