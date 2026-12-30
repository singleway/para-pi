# ParaPi desktop design guide

**English** · [简体中文](desktop-design.zh-CN.md)

This guide describes the GPUI desktop layout, components, states and motion. Dimensions are logical pixels. Reuse the rendering entry point for the closest existing control. See [Theme design](theme-design.md) for the file format, validation and compatibility rules.

## Workbench layout

| Area | Dimensions | When space is limited |
| --- | --- | --- |
| Rail and navigation | Rail 42, navigation 275 by default, minimum 220 | Initial layout uses a drawer at widths up to 700, collapses below 1200 and expands from 1200. Respect manual toggles and resizing. |
| Conversation | Reading widths of 560, 720 (default), 960 or full | Fit both text and composer to the available space. In immersive mode, text can fill the pane while the composer retains its reading width. |
| Inspector | Default 340, minimum 320 | Leave at least 600 for a docked conversation. Switch to a drawer when both panes cannot fit. |
| Spacing | Common gaps are 4 between icons and labels, 8 between controls, 12 or 16 around groups | Truncate long labels on one line and make the full content available. Allow metrics and choices to wrap without overlapping buttons. |

[Layout](../../apps/work-desktop/src/layout/mod.rs) owns the breakpoints. Preserve menu names, groups, order, reading position and interaction paths during visual changes. Use host navigation and panel slots for plugin entry points.

## Color and interaction states

Use the semantic colors in [Palette](../../apps/work-desktop/src/theme.rs). The values below are reference samples for Codex. Resolve all themes through the same palette.

| Role | Light | Dark | Usage |
| --- | --- | --- | --- |
| `bg` / `side` | `#FFFFFF` / `#FAFAFA` | `#212121` / `#1B1B1B` | Canvas and floating surfaces, then sidebar. |
| `text` / `muted` | `#1F1F1F` / `#666666` | `#ECECEC` / `#B0B0B0` | Primary and secondary text. Keep primary text contrast at least 4.5 to 1 against its surface. |
| `subtle` / `line` | `#F2F2F2` / `#E3E3E3` | `#2C2C2C` / `#373737` | Secondary surfaces and borders. Use `divider` for quieter rules and `tool_surface` for tool headers. |
| `focus` | `#202020` | `#F0F0F0` | Use the accent with a text-color fallback for contrast. Codex selection and focus stay monochrome. |

- **Hover** uses `hover` or the lighter emphasis of `subtle`. Keep the selected item identifiable under the pointer.
- **Selection** uses `selected_bg` and a readable foreground. Add a 2 px mark for the active conversation and settings destination. Highlight only the icon on a second copy of the conversation. Icon grids, filter choices and file rows share [selectable_button](../../apps/work-desktop/src/shell.rs). Built-in and plugin settings share [setting_navigation_item](../../apps/work-desktop/src/settings.rs).
- **Keyboard focus** remains independent of selection. Reserve a transparent 1 px border on selectable buttons. Change its color on focus. Tab navigation must leave the selection and icon positions intact. Disabled actions remain unavailable to both mouse and keyboard.
- **Status** has separate semantics. Links and progress may use `info`. Keep distinct colors for success, warnings, errors, diff lines and file types. Reinforce running, unread and failed states with icons or text.

## Typography and components

| Element | Current specification | Implementation and checks |
| --- | --- | --- |
| Messages, reasoning and tool output | Default 16, larger adds 2. Default line height multiplier 1.65, compact 1.55 | `Preferences::font_size` and `line_height`. Version 2 uses theme message size, scale and line height. |
| Tool names, reasoning and tool summaries | Message size minus 3, minimum 13 | `activity_label_size`. Keep the full content, timing, errors and copy actions accessible when expanded. |
| Code blocks | Default message size minus 3, monospace | `code_size`. Version 2 uses code size and scale. Use a secondary fill without a second nested border. |
| Navigation and metrics | Conversation titles 13, section titles and common secondary text 12, metric icons 13 | Metric height 24, icon gap 4. Use an 8 px group gap below a composer width of 720 and 12 otherwise. |
| Buttons and tool cards | Basic button height 28, radius 6. Tool card radius 8 | Keep hit areas separate. Expanded progress uses a 4 px bar and collapsed progress can use a compact ring. Respect plugin display choices. |
| Composer | Radius 19, border 1 | Emphasize the outline and add a light shadow on focus. Restore the idle style on blur. Preserve send button position and the reversed monochrome colors in Codex. |
| Settings and segments | Navigation row 32, choice 34, both 44 in compact windows. Switch track 34 × 20, knob 14 | Group exclusive choices on a track. Measure the actual buttons to position the selected surface. Keep labels, hit targets and focus rings stationary. Show switch state in text as well. |
| Menus and anchored panels | Radius 10, 1 px `line`, `bg`, medium shadow | Use `Palette::menu_surface` for session, project, icon, filter, model, browser container and host plugin menus. Callers own anchoring, dismissal, keyboard handling and scrolling. |
| Modal dialogs | Radius 14, 1 px `line`, `bg`, large shadow | Use `Palette::dialog_surface` for project, session, question, startup, provider, sharing, search and review dialogs. Keep actions reachable as content grows. |

Tooltips, history preview cards, transient notices, round avatars, status dots, media canvases, native menus and content drawn by plugins use their own shapes. In an empty inspector show the next available action. Ask the user to connect first, then select a project, then open a file as appropriate. Keep open editors and actual error messages visible.

## Motion

**Settings → Appearance → Interface animations** controls the device preference `animations`, which defaults to on. Turning it off or enabling system reduced motion makes selection and disclosure changes immediate. Running indicators remain static while timing, progress and messages continue to update. The desktop checks the system preference again on activation.

| Duration | Codex default | Uses |
| --- | --- | --- |
| `motion.pressMs` | 100 ms | Settings switch knob |
| `motion.fastMs` | 140 ms | Sidebar selection, project actions, history rail, segments, composer focus and menu entry |
| `motion.normalMs` | 200 ms | Tool and reasoning disclosure and nearby node results |

[Motion](../../apps/work-desktop/src/motion.rs) reads the theme durations. A zero duration makes its transition immediate. Reverse an interrupted slide from its current position. Lay out content and hit areas first and animate only the local appearance. Ongoing status indicators share a clock. Network polling, operational timeouts and caret blinking have separate lifecycles.

## Audit and verification

| Finding | Change | Check |
| --- | --- | --- |
| Menus specified their own radii and shadows. Dialog radii varied and some lacked a border. | Apply the two shared styles at 10 menu or anchored panel sites and 14 modal dialog sites. | Check light and dark properties for all five presets. Open the project menu, change options and press Escape. |
| Plugin settings differed in height and selection. The icon picker lacked a visible keyboard border. | Share settings destinations and selectable buttons with reserved border space. | Compare entries with and without icons. Tab across them and check that selection remains visible. |
| Conversation, browser and preview tabs used hover fills for the active tab. | Use the file tab selection fill and keep the close action independently hoverable. | Switch tabs and move the pointer and keyboard focus over the current tab and close action. |
| Sidebar trigger tooltips could cover open menus. | Hide the corresponding tooltip while the menu is open. | Leave the pointer on the trigger and move focus with the arrow keys. Check that the marked choice stays selected and Escape dismisses the menu. |
| Project actions, history navigation and nearby results used fixed durations. | Read theme timing and keep the history target at zero duration. | Test rapid hover reversals, shorter durations and disabled motion. Check scroll position and status clock behavior. |

Run the [desktop tests](../../tests/README.md), then check both modes, narrow windows, keyboard navigation and custom themes with `task desktop -- --sample`. Test real node actions, permissions and file writes separately when relevant. See [Visual checks](ui-style-review.md) for historical references, brand assets and other platforms.
