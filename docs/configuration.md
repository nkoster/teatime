# Configuration

Run `teatime config paths` to locate `config.json` and `init.lua`. On Linux
they live under `$XDG_CONFIG_HOME/teatime`, with `~/.config/teatime` as the
fallback. Teatime starts with built-in defaults, overlays the JSON file, then
applies Lua declarations in order. Settings and `teatime config set` edit
JSON. `teatime config show` shows the effective configuration.

The first launch opens a terminal with the built-in defaults. Existing
configuration files remain compatible. Teatime ignores the former
`onboarding_complete` and `appearance.icon` fields and drops them on the
next JSON save. It also ignores `appearance.icon` in `init.lua`.

The interface defaults to the dark color scheme. Use **Settings → General →
Color scheme** to choose Light or Automatic. The terminal uses its own
`appearance.terminal_scheme` setting.

Menus, tab titles and dialogs use the bundled Cantarell font. Light
hinting aligns horizontal strokes to pixel rows while preserving the
spacing between letters. This applies automatically at each display
scale, independently of the selected terminal font and renderer.

## Terminal font

Open **Settings → Typography & Cursor** to choose an installed monospace
family or the built-in font. The selection applies to open panes and saves to
`config.json`. To load a font from an absolute path, expand **Custom font file**.
Font settings in `init.lua` take precedence.

Choose a regular file of at most 16 MiB. Teatime accepts a face marked
as monospaced or one with an unset flag and the same positive advance
for all 95 printable ASCII characters, including space. For a font
collection, a custom path selects the first face. Use the installed family
picker to select the preferred face by family. If the configured font
cannot be loaded, the GUI reports the problem and uses the built-in font.
For bold text, Teatime tries the weight axis, then a heavier face of the
same family, style and width. It can synthesize bold when neither is available.

For glyphs missing from the
selected font and bundled fonts, Teatime loads installed system fonts on
demand. The selected monospace font determines the terminal grid. If no font
provides a Braille pattern, Teatime draws it within the cell.

### Experimental Linux terminal renderer

The default renderer is egui. To try the Linux renderer with system
preferences, start a fresh GUI process with
`TEATIME_TEXT_RENDERER=freetype-auto target/release/teatime`.

| Value | Terminal coverage |
| --- | --- |
| `freetype-auto` | Read Fontconfig and Xft preferences and check the current X11 output |
| `freetype` | Always use grayscale |
| `freetype-rgb` | Request horizontal RGB |
| `freetype-bgr` | Request horizontal BGR |

Use an explicit order only for a known panel. All modes use grayscale for
translucency, fractional scaling, transformed outputs, conflicting panel
orders, windows spanning displays and unknown geometry, including Wayland.
A direct 200% X11 framebuffer can use LCD. The renderer reads system
hinting and subpixel preferences at startup. Close existing GUI windows
before switching settings. Server sessions persist.

Set `TEATIME_TEXT_GAMMA` from `0.5` to `2.0` to adjust FreeType coverage
independently of the interface. The default `1.0` preserves coverage.
Smaller values make thin strokes heavier.

The [prototype](adr/0026-linux-display-and-shaping.md) requires desktop
OpenGL 3.3. It uses FreeType for regular ASCII and HarfBuzz for styled
and complex outline text within the assigned cells. Color emoji, variable
bold and unsupported clusters use egui. The integer grid may change the
number of columns or rows. See the [reference test](../crates/teatime/tests/fixtures/fonts/README.md)
for exact font size and spacing.

## Terminal cursor

The cursor follows the active terminal theme's default text color. Open
**Settings → Typography & Cursor → Cursor color** to choose **Custom** and
pick a color for all panes, or choose **Theme color** to use the cursor color
saved in each theme. Changes apply immediately. Select **Text color** to
restore the default. In JSON and Lua, set `terminal.cursor_color` to
`"foreground"`, `"theme"`, or a `"#RRGGBB"` color.

## Terminal selection

Selected terminal cells swap their foreground and background colors by default.
Set `terminal.reverse_selection_colors` to `false` in JSON or Lua to use the
theme's selection color.

## init.lua

```lua
teatime.config {
  appearance = {
    toolbar = "left",
    padding = 4,
    auto_hide_tab_bar = false,
    dark_theme = "Teatime",
    light_theme = "Paper",
  },
  terminal = { font_family = "DejaVu Sans Mono", font_size = 16 },
  keybindings = { prefix = "Ctrl+A" },
}

teatime.bind {
  keys = "Prefix V",
  action = "pane.split",
  args = { direction = "right" },
}

teatime.bind { keys = "F11", action = "client.window.fullscreen", enabled = false }
teatime.remote { label = "Dev", host = "niels@dev.example.com" }
```

- `teatime.config` accepts partial `appearance`, `window`, `terminal`,
  `server` and `keybindings` tables. Settings use the names and types shown
  by `config show`. Set the prefix before declaring bindings. Theme selection
  can refer to themes already defined in JSON or earlier in Lua.
- `teatime.bind` accepts the same `keys`, `action`, `args` and optional
  `enabled` properties as JSON. It replaces a binding with the same normalized
  sequence, including built-ins. An entry with `enabled = false` disables the
  sequence. Use `teatime config list-bindings --json` to see the action, its
  arguments and the Lua call site.
- `teatime.theme` accepts a theme table with `name`, `foreground`,
  `background`, `cursor`, `selection` and `palette`. Colors use `#RRGGBB`
  and `palette` is a Lua array with 16 entries. Names match case-sensitively
  and replace custom themes with the same name.
- `teatime.remote` accepts a `label` and SSH `host`. The destination is the
  merge key for entries from JSON and Lua.

Only the Teatime API is available globally. Use local variables and functions
for reuse. The desktop checks both files in the background every 500 ms,
including replacement and removal. Automatic reload waits while Settings
has unsaved edits. `client.config.reload` (`Ctrl+Shift+R` by default) reloads
immediately.
If a reload fails, the GUI reports the source location and continues using its
last accepted preferences and live terminal attachments. Server scrollback
limits are applied when the daemon starts. Open attachments keep their
existing connection when the configured socket changes.

## Default keybindings

Teatime ships with GNOME Terminator-compatible single-chord defaults for
split-screen, pane, tab, and window management alongside two-chord `Prefix`
(`Ctrl+B` by default) bindings. Run `teatime config bindings` to inspect every
active binding and its source.

| Shortcut | Action | Behavior |
| --- | --- | --- |
| `Ctrl+Shift+O` | `pane.split` (`down`) | Split horizontally (top/bottom) |
| `Ctrl+Shift+E` | `pane.split` (`right`) | Split vertically (left/right) |
| `Ctrl+Shift+A` | `pane.split` (`auto`) | Split along the longer pane side |
| `Alt+Left/Right/Up/Down` | `pane.focus` | Move focus to adjacent pane |
| `Ctrl+Tab` / `Ctrl+Shift+N` | `pane.focus_next` | Focus next pane |
| `Ctrl+Shift+Tab` / `Ctrl+Shift+P` | `pane.focus_previous` | Focus previous pane |
| `Ctrl+Shift+Left/Right/Up/Down` | `pane.resize` | Move enclosing split divider |
| `Ctrl+Shift+X` | `pane.zoom` | Toggle pane zoom/maximize |
| `Ctrl+Shift+W` | `pane.close` | Detach active pane |
| `Ctrl+Shift+T` | `client.tab.new` | Open new tab |
| `Ctrl+PageDown` / `Ctrl+PageUp` | `client.tab.next` / `previous` | Switch tabs |
| `Ctrl+Shift+PageDown` / `PageUp` | `client.tab.move` | Reorder active tab |
| `Ctrl+Alt+A` | `client.tab.rename` | Rename active tab |
| `Ctrl+Shift+I` / `Ctrl+Shift+Q` | `client.window.new` / `close` | Open or close window |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | `clipboard.copy` / `paste` | Copy or paste |
| `Ctrl+Shift+F` | `client.find.open` | Open search overlay |
| `Ctrl+Shift+B` / `Ctrl+,` / `F11` | Sidebar / Settings / Fullscreen | Desktop controls |

The GUI also includes tmux-style shortcuts. Press `Ctrl+B` and release it
before pressing the next key. A custom `keybindings.prefix` replaces `Ctrl+B`.

| Shortcut | Behavior |
| --- | --- |
| `Prefix %` / `Prefix "` | Split into left/right or top/bottom panes |
| `Prefix Arrow` | Focus the adjacent pane |
| `Prefix Ctrl+Arrow` | Move the enclosing split divider by the same step as the direct resize shortcut |
| `Prefix z` | Toggle pane zoom |
| `Prefix c` / `Prefix n` / `Prefix p` | Open a tab or cycle to the next or previous tab |
| `Prefix l` | Return to the last active tab in this window |
| `Prefix x` | Detach the pane and leave its terminal process running |
| `Prefix Prefix` | Send the prefix key to the terminal |

Tab history starts when the GUI window opens. Press `Prefix l` again to
switch back. The action is available as `client.tab.last` for custom bindings.

## Import settings

```sh
teatime config migrate tmux --file ~/.tmux.conf --dry-run
teatime config migrate ghostty --dry-run --json
teatime config migrate herd --file ~/.config/herdr/config.toml
```

Without `--file`, import checks the usual config files for the source program.
A dry run prints the same per-directive report and JSON candidate that would
be applied. JSON output also shows the effective configuration after Lua.
Import changes the compatible JSON fields and leaves unrelated settings in
place. Source files are read as data. Includes, shell commands and plugin
directives are reported as skipped.

| Source | Supported |
| --- | --- |
| tmux | Global prefix, history limit, mouse reporting preference, simple `bind-key` and `unbind-key` entries for the root and prefix tables, and compatible split, pane and window actions. |
| Ghostty | Monospace font family and size, supported opacity, foreground/background/cursor/selection colors, ANSI palette indexes 0–15, simple bindings, and single local named themes. The importer looks for theme files under the source directory's `themes/`, the Ghostty user directories, `$GHOSTTY_RESOURCES_DIR/themes` and standard shared-data locations. Inline colors take precedence over a named theme. |
| Herdr (`herd`) | A single prefix, compatible pane and tab bindings (including arrays of shortcuts), mouse capture and copy on selection. Herdr's byte-based history limit has no direct conversion to Teatime's line limit. |

Teatime maps imported mouse preferences to graphical terminal mouse reporting.
Font families resolve against the installed fonts visible to the graphical
client. Teatime uses its bundled monospace font if the requested face is absent
or unusable.

Teatime uses the Classic icon for its windows and desktop launcher.
**Settings → Advanced** can add a CLI symlink in `~/.local/bin` and install
a Linux launcher under `$XDG_DATA_HOME`. Existing files at those destinations
are preserved.

Source formats are documented in the [tmux manual](https://www.man7.org/linux/man-pages/man1/tmux.1.html),
[Ghostty configuration reference](https://ghostty.org/docs/config/reference),
[Ghostty action reference](https://ghostty.org/docs/config/keybind/reference)
and [Herdr config reference](https://herdr.dev/tui/docs/config-reference/).
