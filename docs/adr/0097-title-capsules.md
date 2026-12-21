# 0097 — Capsules in place of the title bar

Status: accepted, 2026-12-01; the capsules over the top replaced by ADR 0098

## Decision

- **No title bar.** What it held floats over the window's top in capsules, glass pills
  as round as they are tall, like the status pill at the bottom: macOS's window buttons,
  the window's title (the buffer's name and "— Remacs"), a terminal's chips on the left
  and a toolbar on the right. With windows side by side each at the frame's top has its
  own; a window under another keeps its strip naming it (`header-height`).
- **Sized from macOS's buttons.** Its buttons, 14 across and 23 apart, sit in the middle
  of their capsule, as far from its ends as from its top and bottom: `capsules.height`
  (`ui.toml`, 34) less 14, halved, on every side. In full screen the buttons' capsule
  goes and the chips take its place.
- **One pill, top and bottom.** The bottom row's pills (the echo area, the keys, the
  status) are the same capsules: as tall, as round, their items (24 tall, as chips and
  toolbar buttons are) as far from their ends as from their top and bottom, and
  `capsules.margin` (14) from the window's edges, as the pane under the text is. Text
  ends `capsules.text-gap` (10) over the bottom row as it starts that far under the
  title, while nothing is scrolled past.
- **Text goes on under the capsules.** Lines scrolled past are drawn up to the window's
  edge, faded over that room (ADR 0038), and point needs no top margin: the first line
  clear of the capsules is where text starts. A click on a line there puts point on it,
  which scrolls it clear. A terminal's rows scrolled past show there too, read from the
  scrollback (`ScreenSize::above`), without being part of its screen: programs keep
  their size and a full-screen program has none. Clicks there do nothing.
- **The title drags the window**, and so does the buttons' capsule around them; a
  double click zooms it as the system's setting says. Nothing else does: the view tells
  macOS a click in the title bar's room cannot move the window, and the vendored gpui
  starts the drag (`start_window_move`, `performWindowDragWithEvent:`).
- **The buttons take clicks all over.** Placed lower than the system's 32-point title
  bar, their lower part would not; gpui grows the title bar's views down to them each
  time it places them, after AppKit lays them out again. A click elsewhere in that room
  still reaches the text.
- **⌘K leaves nothing scrolled past.** It clears the scrollback and, while the shell
  waits, sends it `^L`, as before. The shell clears the screen to draw its prompt again,
  and alacritty scrolls what it clears into the scrollback, which would then show under
  the capsules; so for `clear-wait` (`terminal.toml`, 500 ms) the reading thread clears
  the scrollback after each read. Moving the prompt up in place of `^L` was tried and
  dropped: programs in the shell's process group, like fzf from a key binding, a scroll
  region or a saved cursor left behind, and a pending wrap all broke.

## Later

- Chat, outlines and tables keep starting under the capsules, without lines scrolled past
  over them.
