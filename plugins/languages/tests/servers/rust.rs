//! rust-analyzer's own requests, its hints and its checks with clippy.

use remacs_xref::{FIND_MANIFEST, FIND_PARENT_MODULE};

use super::*;

fn cargo_project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let manifest = ("Cargo.toml", "[package]\nname = \"demo\"\nedition = \"2024\"\n");
    project(name, &[&[manifest], files].concat())
}

#[test]
#[ignore]
fn rust_files_are_formatted_after_each_save_when_turned_on() {
    let root = cargo_project("save-rust", &[("src/main.rs", "fn main(){}\n")]);
    save_formatted(&root.join("src/main.rs"), "fn main() {}\n");
}

#[test]
#[ignore]
fn rust_analyzer_hints_types_and_parameter_names() {
    let main = "fn area(width: u32, height: u32) -> u32 {\n    width * height\n}\n\nfn main() {\n    let size = area(2, 3);\n    let _ = size;\n}\n";
    let root = cargo_project("rust-hints", &[("src/main.rs", main)]);
    let mut editor = Editor::new(PLUGINS);
    // No window lays it out here; hints are asked for the lines in view.
    editor.viewport.height = 20;
    editor.visit_file(&root.join("src/main.rs")).unwrap();
    let hints = |editor: &Editor| {
        let hints = editor.inlay_hints(0..main.len()).into_iter();
        hints.map(|hint| (hint.offset, hint.text)).collect::<Vec<_>>()
    };
    refresh_until(&mut editor, "the hints", |editor| hints(editor).len() >= 3);
    let after = |text: &str| main.find(text).unwrap() + text.len();
    assert_eq!(
        hints(&editor),
        [
            (after("let size"), ": u32".to_owned()),
            (after("= area("), "width: ".to_owned()),
            (after("area(2, "), "height: ".to_owned()),
        ]
    );
}

#[test]
#[ignore]
fn rust_analyzer_expands_the_macro_call_at_point() {
    let main = "fn main() {\n    let v = vec![1u8];\n    let _ = v;\n}\n";
    let root = cargo_project("rust-expand", &[("src/main.rs", main)]);
    let (name, mode, read_only, text) =
        ask_at(&root.join("src/main.rs"), "vec!", "expand-macro", |editor| {
            let buffer = editor.window_buffer();
            let shown = (buffer.name().to_owned(), buffer.mode().to_owned(), buffer.is_read_only());
            let text = buffer.contents(0..buffer.text().len());
            buffer.name().ends_with("expanded*").then_some((shown.0, shown.1, shown.2, text))
        });
    eprintln!("{text}");
    assert_eq!((name.as_str(), mode.as_str(), read_only), ("*vec! expanded*", "Rust", true));
    assert!(text.contains("into_vec") && text.contains("1u8"), "{text}");
}

#[test]
#[ignore]
fn rust_analyzer_goes_to_the_parent_module_and_the_manifest() {
    let root = cargo_project(
        "rust-parent",
        &[
            ("src/main.rs", "mod util;\n\nfn main() {\n    util::helper();\n}\n"),
            ("src/util.rs", "pub fn helper() {}\n"),
        ],
    );
    let util = root.join("src/util.rs");
    let landed = |command| {
        let (path, line) = landing(&util, "helper", command);
        (path.file_name().unwrap().to_str().unwrap().to_owned(), line)
    };
    assert_eq!(landed(FIND_PARENT_MODULE), ("main.rs".to_owned(), "mod util;".to_owned()));
    assert_eq!(landed(FIND_MANIFEST), ("Cargo.toml".to_owned(), "[package]".to_owned()));
}

#[test]
#[ignore]
fn rust_analyzer_checks_with_clippy() {
    let main = "fn main() {\n    let pi = 3.14;\n    let _ = pi;\n}\n";
    let root = cargo_project("rust-clippy", &[("src/main.rs", main)]);
    let mut editor = Editor::new(PLUGINS);
    editor.visit_file(&root.join("src/main.rs")).unwrap();
    let problems = wait_until(&mut editor, |problems| !problems.is_empty());
    eprintln!("{problems:?}");
    assert!(
        problems.iter().any(|(icon, label)| *icon == Icon::Error && label.contains("consts::PI")),
        "{problems:?}"
    );
}
