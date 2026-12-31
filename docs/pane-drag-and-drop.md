# Dragging desktop panes

**Status** — Both milestones are implemented. The [desktop guide](desktop.md#rearranging-panes)
describes the gestures and [ADR 0035](adr/0035-desktop-pane-drag.md) explains
the design. Dragging is limited to visible panes in one tab.

## Interaction

When a tab shows at least two panes, reveal a small six-dot grip in the
upper-right corner of the pane under the pointer. Include inactive panes.
Use a 24 × 24 logical point hit area inset 6 points from the edges, with a
subtle background and the tooltip “Drag to move pane”. Keep the grid size
fixed. Leave the divider hit area clear and place the scroll-to-bottom
button to the left of the grip. Give the button priority if both cannot fit.

1. Show an open hand (`Grab`) over the grip. A left press reserves the
   gesture. After 4 logical points of movement, show a closed hand
   (`Grabbing`) and outline the source. A click alone changes nothing.
2. Highlight the destination with a translucent fill, an accent outline and
   a short label such as “Swap” or “Move below”. Preview the final bounds
   of the dragged pane, including any space freed by its departure.
3. On release over a valid destination, apply the preview once and focus
   the moved terminal. Cancel if the user presses Escape, the window loses
   focus or the user releases the button over the source, on a divider or
   outside the pane area. Keep the original pane focused on cancellation.

For example, drag A onto B in a tab with three panes.

```text
Before             Center of B        Bottom edge of B
┌──────┬──────┐    ┌──────┬──────┐    ┌─────────────┐
│ A  ⠿ │ B    │    │ B    │ A    │    │ B           │
│      │      │    │      │      │    ├─────────────┤
│      │      │    │      │      │    │ A           │
│      ├──────┤    │      ├──────┤    ├─────────────┤
│      │ C    │    │      │ C    │    │ C           │
└──────┴──────┘    └──────┴──────┘    └─────────────┘
```

The diagram shows ordering. For an edge drop, C keeps its original share
of the height and A and B divide the remaining height equally.

## Implementation

### 1. Swap two views

- In [layout.rs](../crates/teatime/src/gui/layout.rs), expose a checked
  operation on `Pane` that reuses `swap_sessions` from keyboard movement.
  Keep the split tree, axes and ratios intact. Identify each view by its
  full `Session` (host and name), including in widget IDs.
- In [panes.rs](../crates/teatime/src/gui/panes.rs), share the existing
  rounded split geometry between drawing and hit testing.
  [Drag handling](../crates/teatime/src/gui/panes/drag.rs) uses the center
  of the target pane for “Swap”.
- In [window.rs](../crates/teatime/src/gui/window.rs), keep transient drag
  state per native window. Record the source, press position and original
  tab layout. Cancel on tab switch, zoom, layout change, disappearing
  source or target, or a blocking overlay. Disable grips during Find,
  pane numbering, menus and modal dialogs.
- Resolve grip presses before processing terminal input. In
  [terminal/view.rs](../crates/teatime/src/gui/terminal/view.rs) and
  [terminal/input.rs](../crates/teatime/src/gui/terminal/input.rs), guard
  both widget responses and raw pointer events across all panes through
  release, even after Escape. Consume the cancelling Escape before terminal
  key handling. A selection or divider drag started elsewhere keeps the
  gesture when crossing a grip. Shift bypasses the grip so covered cells
  remain selectable.
- Apply the operation after drawing the tree. Call `focus_pane` and request
  a repaint on success. Use existing layout persistence when restoration
  is enabled. Keep the preview out of saved state.

### 2. Add edge placement

- Use the outer quarter of the target on each side for insertion. In a
  corner choose the closest edge by proportional distance, with left or
  right winning a tie. Use the center for swapping. Hit-test against the
  original layout throughout the drag so the target stays stable.
- On a copy of the layout tree, remove the source and collapse its parent.
  Locate the target again by session, then replace it with a 50/50 split.
  Left and right use `Axis::Horizontal`, above and below use
  `Axis::Vertical`. Put the source first for left or above. Preserve all
  other surviving split ratios.
- Recompute the candidate when the target or edge changes. Reject missing
  or duplicate views, unchanged layouts and splits that cannot fit a cell
  plus padding in each new pane. Preview and commit the same validated tree.
  Never remove a live view while hovering.

Both milestones operate on desktop views. Keep existing terminal objects
and attachments alive, including SSH connections. Only an actual grid size
change after release should trigger the usual resize path. No new daemon
operation, protocol message or saved layout format is needed.

## Acceptance tests

| Area | Expected result |
| --- | --- |
| Layout | Two panes, nested splits, unequal ratios and same-name sessions on different hosts retain each session exactly once. Test all four edges, sibling moves, corners and invalid targets. |
| Input | Simulate press, movement and release across frames. No selection, link opening, paste, stray Escape or mouse reports reach either terminal during a pane drag. Verify ordinary selection, resizing and file drops separately. |
| Cancellation | A click, Escape, focus loss or invalid drop leaves the tree and focus intact. A tab change or shell exit during a drag cannot restore stale panes. |
| Desktop | Check both hands, preview and the scroll-to-bottom button at normal and fractional scaling on X11 and Wayland. Verify one pane and zoom hide the grip. Check keyboard movement and saved layout restoration. |
| Sessions | With a foreground daemon in a private temporary directory, compare pane IDs, shell PIDs and attachment counts before and after a drop. Check for zero drag-induced resizes during preview and correct final `stty size` after release. |

The [frame tests](../crates/teatime/src/gui/terminal/view/tests/drag.rs)
exercise the gestures, cancellation and pointer coordinates after a move.
Run the [workspace checks](../PROJECT.md#testing-and-quality-assurance)
and repeat the desktop and session checks after changing drag handling.
