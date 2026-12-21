# 0098 — A window's title bar, as in Notes

Status: accepted, 2026-12-21. Replaces ADR 0097's capsules over the window's top, and
ADR 0073's strip of `header-height`; the capsules over the bottom stay.

## Decision

- **Every window has a bar of glass over its top**, as wide as it, wherever it is: a
  window under another has it on its own top edge. Text and terminals scrolled past go on
  under it and show through blurred, with no fade at the top. `ui.toml` `[title-bar]`
  sets its height (52), the opacity of its tint, the theme's background (0.6), and how
  much it blurs what is under it (10 px); `windows.toml` `header-height` goes.
- **macOS's window buttons sit in the frame's top left bar** as in a window with a
  toolbar: centered on its height, as far from its left as from its top. They move to a
  new height once Remacs starts again. Only bars at the frame's top drag the window; a
  double click zooms it.
- **The title** names the window's buffer, with a dot while it is modified, and
  "— Remacs" in the frame's top left corner. With windows split, the selected window's
  name is bright and bold, the others' dim.
- **What stands for the name goes in its place**: a terminal's chips in a sunken well,
  the selected one raised, with `+` after it; a listing's path as flat buttons. After it
  go a listing's sort in a well and what its rows are being edited for. The git status's
  tabs (Changes, History, the branch) are a well over the column at the right
  (ADR 0090); the title ends before them.
- **Each view keeps its toolbar**, at the bar's right: git's Pull and Push, a run's Stop
  and Rerun, a terminal's Restore. No toolbar is shared by the frame (user, 2026-12-21).
  Buttons are flat, showing their icon and a count; the label shows as a tooltip.
- **Buttons answer the pointer at once**: a tint over them while hovered, a deeper one
  while pressed, the selected one raised; a disabled one does neither. gpui has no
  transitions, so only the thumb under a set of choices moves, gliding to the one chosen
  over `transitions.segment-duration` (`ui.toml`, 240 ms).
- **Colours stay the theme's**: the bar, wells and controls use the glass and colour
  tokens there are; the design's own values were not taken.

## Later

- Outlines and tables still start under the bar, without rows scrolled past under it.
