# UI Architecture Decisions
Part of the [Imposter agent manual](../../AGENTS.md). Decisions governing egui/eframe, layouts, response viewer, theme/palette/fonts, forms, and dialogs.
## Table of Contents
- [Architecture & Thread Model](#architecture-thread-model)
- [Design System, Typography & Themes](#design-system-typography-themes)
- [Layout, Panes & Global Navigation](#layout-panes-global-navigation)
- [Request Bar & Editors](#request-bar-editors)
- [Response Viewer](#response-viewer)
- [State, Saving & Dialogs](#state-saving-dialogs)
- [Screens (Variables, Settings, Mocks, Load, Run, History)](#screens-variables-settings-mocks-load-run-history)

## Decisions

### Architecture & Thread Model

- **GUI: egui + eframe (glow backend); Iced not needed.** Why: the most mature tables, trees and
  panels, custom text layout for `{{var}}` highlighting, and a UI test harness (`egui_kittest`,
  headless, no GPU). Slint was rejected for limited text-editing control and license
  conditions; gpui for an unstable API. Accepted trade-off: custom dark and light themes (accent
  `#ff6c37`), not a native look. Confirmed in stage 0: release binary 5.6 MiB (LTO, stripped,
  macOS arm64); first frame about 225 ms after process start (24 ms after app creation).

- **UI architecture: widgets emit actions, background work returns messages.** Widgets edit the
  editor's form state in place and push `Action`s; the app applies them after the frame and runs
  database and network work through the bridge; results come back as `Message`s drained at the
  start of the next frame. Every navigation bumps a generation and results carry the generation
  they started under, so a late result never lands on another request. Why: immediate-mode
  drawing stays free of IO, and the workflow (guard, saves, close) is testable as state.

- **The UI thread never blocks.** `imposter-ui/clippy.toml` disallows blocking database calls,
  file IO, sleeps, `block_on` and synchronous file dialogs. Only test and example crates allow
  them, at their top, and `window_state`, which runs before the window exists. Why: a frozen
  window is the most visible failure a desktop app has.

- **The layout lint gates every screen** (`imposter-ui/tests/layout.rs`).
  - **Coverage:** at the minimum and a wide window, in both themes and both densities, it
    walks the screens, each Variables tab and scope type, every Settings category, the
    request Settings and Scripts tabs and JSON body folding in both pane orientations,
    response tools and filters, the collapsed and filtered request tree, long environment names, Cancel and Stop,
    blocked sends and capture warnings, each Mocks response tab, mock script and server
    states, Load metrics, Run progress and results, the unified History tabs, and the dialogs.
    It compares each request setting caption's bounds with its full text width.
  - **Widths:** visible controls and outlined frames stay inside the window. The lint
    checks frames in the painted shapes and checks controls against the accessible bounds of
    the flat request and response panes. The window bounds alone missed the Auth tab's eye
    clipping at 720 points (Phase 6 review Q27).
  - **Overlap:** no two buttons may overlap, and no text label may run into a button
    (a long "500 Internal Server Error" into the Runs menu). This is checked only without a dialog open,
    since a dialog is a layer above.
  - **Clipping:** the Variables, Settings, script editor and mock route form scroll regions
    report their visible bounds to AccessKit. The lint uses those bounds for vertical clipping and keeps the full
    control widths for overflow checks. For other regions, controls crossing the
    header's bottom or the status bar's top count as scrolled out, as does anything below
    the status bar's top other than its own controls.
  - **Upkeep:** new screens and states are added to its walk.

  Why: horizontal overflow and crowded rows only show at some sizes; the lint found
  History's toolbar overlapping at 720 points in Comfortable, and Settings groups 56
  points past the window (`set_max_width` widens a narrower `Ui`).

- **UI tests drive the real app through AccessKit** (`egui_kittest`): every widget a test or a
  screen reader needs has an accessible name, set with `widgets::name` when no visible label
  exists. Only characters present in egui's bundled fonts are used; kittest fails on a missing
  glyph, which would otherwise render as a box. `cargo run -p imposter-ui --example screenshot --
  <dir>` renders the app offscreen (wgpu) for looking at layouts; `--example tour` renders
  every primary task step by step and the states a design review needs (first start,
  loading, errors, dialogs) at the minimum and a wide size. Design reviews follow the
  `design-ux` procedure: a reviewer that did not build the screens scores the tour.


### Design System, Typography & Themes

- **Two themes from one set of named roles** (`theme::Palette`: background, surface, input,
  field_border, selected_bar, text, tones, syntax…, as `DARK` and `LIGHT`).
  - **Setting:** Settings → Appearance → Dark / Light / System; it applies at once and is
    stored in UI state (`appearance`), not in the application settings, which govern sends.
    The frame that applies a new theme restyles its own root `Ui` and asks for one more
    frame: the root had copied the old style before the change, so panes drawn in it kept
    the old fills for a frame and the switch showed in two steps. Checked by
    `imposter-ui/tests/appearance.rs` (no dark fill in the first light frame).
  - **Reading colors:** widgets read colors through `theme::palette()`, a thread-local that
    `theme::begin_frame` sets from the frame's theme. egui draws a frame on one thread, and a
    context-free lookup keeps helpers like `tone_text` simple.
  - **Contrast, checked by `theme.rs` tests for both palettes:**
    - text, tones, accent, syntax and method colors are ≥4.5:1 on every background they
      appear on;
    - control edges (`field_border`, used for fields and buttons) and the selection marker
      are ≥3:1, per WCAG 1.4.11;
    - tinted fills (status pills at 12%, the red tint of unknown variables and failed
      checks at 12%) keep their text ≥4.5:1, even with the blend rounded a level either
      way as rendering does; 18% red fell to 4.08:1 in light, and the light red is
      #bf2424 because #c62828 measured 4.47:1 on its tint;
    - every syntax color stays clearly apart from the accent (RGB distance ≥80), because
      `{{variables}}` inside a body are marked in the accent; light strings are green.
  - **Light accent:** the light theme's accent is a darker orange (#b83b0a), because
    #ff6c37 on white is below 3:1.
  - **Light selection and backdrop:** the filled scope and category rows keep readable
    labels and icons on the selected fill. The accent bar also contrasts with both the
    selected fill and the surrounding pane. A stronger light modal scrim gives the dialog
    a visible boundary against the bright window behind it. The theme tests check the
    selected row and the composited scrim with the same tokens the controls use.

- **Bundled fonts: Inter (Regular, SemiBold) for the interface, JetBrains Mono for data,
  Phosphor Regular for icons.**
  - **Files:** in `crates/imposter-ui/assets/fonts`, with their SIL OFL licenses (Inter and
    JetBrains Mono) and MIT license (Phosphor), shipped in every package as resources,
    and pinned hashes. Phosphor is the only font in the dedicated `icons` family;
    proportional text uses Inter followed by egui's fallbacks. Inter maps some of the
    same Private Use Area codepoints (including Settings' U+E272), so putting Phosphor
    after Inter rendered icons as letters. Inline icons use separate `RichText` or
    layout sections in the icon family.
  - **Type scale:** `theme::page_title` is 18 pt SemiBold, `theme::section` is 14 pt
    SemiBold, `theme::body` is 13 pt and `theme::meta` is 12 pt. Dialog titles and Settings
    section headings use these helpers. `theme::semibold` remains available for selected labels.
    Single-line variable fields (URL, headers, paths, values) are monospace. Why: a small,
    explicit scale gives headings hierarchy without competing sizes across screens.
  - **Size:** Inter and JetBrains Mono add about 1.1 MiB to the release binary; Inter
    Medium was left out for that reason. Phosphor's TTF is 488,636 bytes.
    Replacing the painted toolbar icons added 495,360 bytes (483.75 KiB) on macOS arm64:
    25,359,920 → 25,855,280 bytes, measured before and after with
    `CARGO_TARGET_DIR=target cargo build --release -p imposter` (2026-11-20, LTO, stripped).
  - **Coverage:** `theme.rs` tests check that the fonts cover every non-ASCII character in
    the UI, domain and service string literals, that all icon glyphs resolve through the
    dedicated family and that every `Icon` codepoint exists in Phosphor's cmap.
    `tests/icons.rs` checks the laid-out family for every icon in both labels and buttons,
    including the Settings codepoint that both Inter weights also map: glyph existence
    alone cannot prove which font draws it.
    CPU atlas tests compare the pixels, advances and offsets of every icon against a
    Phosphor-only reference after warming both Inter weights' overlapping glyphs, and
    check the real app's Settings, More, Save, Filter and Copy glyphs. An Inter-first
    negative control reproduces the wrong letters (Copy has no Inter mapping), so the
    comparison detects the original bug. These tests need no GPU; a family-name check
    alone does not verify rasterized output.

  Why: stock egui fonts gave every text the same look and size, and lacked glyphs such as
  "●". Phosphor is vendored from `@phosphor-icons/web` 2.1.2, with codepoints from its
  regular CSS: `egui-phosphor` 0.14 requires egui ^0.36, incompatible with our egui 0.37.

- **Density is a setting: Compact (default) or Comfortable** (Settings → Appearance, stored
  with the theme).
  - **Tokens:** `theme::Spacing` keeps list rows at 26 / 32 pt and controls at 24 / 28 pt.
    Named gaps share a 4/8 pt grid: xs=4, sm=8, md=12, lg=16, xl=24; stacked gaps are 4 / 8
    and density padding is 8 / 12. Why: shared increments keep new controls aligned while
    preserving the tested row and control heights.
  - **Users:** the tree, History, tabs, icon buttons and the request bar read
    `theme::spacing()` instead of fixed sizes.
  - **Target size:** pointer targets never go below 24×24 points (WCAG 2.5.8), which is
    what Compact uses.
  - **Checked by** `imposter-ui/tests/appearance.rs`: the row pitch in both densities, and
    at least 10 tree rows at the minimum window in Compact (7 before).

- **Orange means primary, selected or focused; nothing else.**
  - **Hover and press** outline framed controls in the muted text color. A hovered icon
    turns the text color.
  - **Selection** (`selection.stroke`) defaults to the accent for selected items' text, a
    focused field's 1.5-point ring, and a 2-point bar on the left of selected rail items
    and selected rows in the tree, History and palette (`widgets::selection_bar`). Selected
    rows and menu options use a fill (`widgets::option`), since egui's selected button
    outline read as a hover left on.
  - **Icon toggles** use an accent glyph and a short underline without accent fill.
    The underline marks selection even when focus also colors a glyph. The filled
    treatment made a chosen layout resemble a primary action. The theme and icon
    tests check the contrast and the paint in both themes.
  - **Tabs** are frameless: muted text, or semibold accent text with an underline. Hover
    previews the underline in the muted color rather than drawing a button frame. They
    keep the button padding (a transparent frame; `frame(false)` drops the padding and ran
    the labels together, 1.3 points apart).

  Why: an orange outline on every hover diluted the accent until it meant nothing (the
  review's #60). Checked in `theme.rs` tests.

- **One controls kit defines action hierarchy** (`widgets::button`, `Variant`): Primary
  uses accent fill and `on_accent` text. Secondary uses input fill and a `field_border`
  edge. Ghost has no fill or edge at rest. Warning badges use neutral input fill and
  warning-colored text and glyphs. Danger uses a neutral input fill with error-colored
  text and a resting edge. DangerPrimary
  uses the error fill and `on_accent` text for a dialog's main destructive action. Disabled
  actions are neutral and readable. Buttons use the density's control height, 6 pt radius, 10 pt horizontal
  padding and an optional 16 pt Phosphor icon with a 6 pt gap. Labels are sentence case
  and are also their accessible names. Hover outlines are muted. The focus ring uses
  the accent on neutral fills and `on_accent` on accent and error fills.
  Why: the owner's review found mixed button treatments unfinished. Screen migrations
  adopt the kit incrementally rather than changing their hierarchy in the foundation step.

- **Dropdowns, checkboxes and collapsing controls use drawn Phosphor marks.** Every
  picker uses `widgets::combo`, with a muted 14 pt caret at the right. `widgets::checkbox`
  draws a 14 pt square with 4 pt corners and a control-edge border; checked uses accent
  fill and an `on_accent` check glyph. Its target remains at least 24 pt, with checkbox
  role and toggled state. The sidebar's folder toggles and other collapsing headers share
  `widgets::collapsing_icon`, switching between right and down carets. The folder toggle
  also reports whether the folder is expanded. Icons are always
  laid out through the isolated icon family. Global stock controls have 6 pt corners,
  input fill at rest and neutral hover/press colors. Why: stock triangles and checks made
  the app look dated in the owner's review; common marks make controls feel related.

- **Short choices share one segmented-control design.** A rounded input track uses a
  control-edge border, accent SemiBold text on the selected fill and muted regular
  text elsewhere. Segments use the control height and are equal width by default.
  Body type uses label-sized segments to fit more choices on one row. Each segment
  is a named button with selected state, operable by keyboard and screen readers.
  A shared track keeps short alternatives visible together.

- **Application on/off settings use a switch** (`widgets::toggle`). A pill track and a
  moving knob show the state, with an accent fill when on and a neutral outlined track
  when off. Disabled switches stay neutral. The full-height target shows focus, responds
  to Space, and has a checkbox role with the setting's name and toggled state. The theme
  tests check the contrast of the track edge and knob in both states. Switches make
  on/off preferences read as settings, where checkboxes and dropdowns read as form inputs.

- **Contextual help uses a tooltip** (`widgets::help`, `label_with_help`): a frameless,
  muted 13 pt info glyph in a 24 pt focusable target, named "Help", with the explanation
  as its accessible description. The tooltip opens on hover or keyboard focus. A caption
  can expose the same explanation on hover.
  Existing persistent help migrates with its screen; errors and empty states stay visible.
  Why: the owner's review found persistent explanations noisy; hover and accessible
  descriptions retain guidance without another line in every form.

- **Interface copy uses the single-character ellipsis (`…`).** Labels, menu items,
  placeholders, progress text and truncation use the same mark. Mixing three periods and
  an ellipsis made adjacent controls look inconsistent. Code samples and protocol text
  keep their own syntax.

  The controls kit's paint geometry, state, glyph families and help semantics are checked
  by `tests/widgets.rs`, which also rejects stock picker and checkbox constructors at
  screen call sites; `theme.rs` pins tokens and contrast in both palettes.

- **Highlighting: small hand-written tokenizers, not syntect.** Why: JSON highlighting of
  256 KiB takes about 2 ms by hand and about 100 ms with syntect, which is also a large
  dependency.

- **Common actions in a toolbar or row are icons; menus are words.** Copy, Copy as curl,
  Refresh, Newer and Older (chevrons), the find bar's Next and Previous, Close (×),
  Browse (a folder) and Save are Phosphor Regular icon buttons (`icons.rs`),
  each named for screen readers and tests and with its words in the hover text. Menu items
  stay text, including Add check in the JSON viewer. Actions such as Restore as draft
  and Retry keep their labels, whose words say more than a glyph could.
  Why: the same action was an icon in one place and a word in another ("Copy as curl" in the request bar and in
  History, the inspector's "Copy value"; the user's note), and text buttons crowded the
  toolbars. The hand-painted set did not scale; gaps forced text buttons. Phosphor provides
  a consistent set of glyphs centred at 16 pt in the existing square targets, keeping the
  muted, hover, selected/focused, ready and disabled colors. `glyph_text` also supports
  icons beside labels. Checked by `support::assert_icon_button` in the History, find and
  inspector tests, the icon interaction tests and the font coverage tests.


### Layout, Panes & Global Navigation

- **Every screen has a home in the left icon rail.** The 48-point rail runs from the header
  to the status bar. Requests, Variables and History come first, then a gap before Mocks,
  Load and Run. Settings sits at the bottom. The frameless buttons are 32-point squares in
  Compact and 36 in Comfortable. A selected item shows an accent glyph and a 2-point bar
  at the rail's left edge. Inactive glyphs are muted
  and take the text color on hover. The screen name is the accessible name and the tooltip
  includes its shortcut when one exists. The design review found that the old Tools menu
  lighting up like a tab confused navigation.
  - The search icon immediately above Settings opens the command palette. Its tooltip
    shows both the full palette shortcut and the requests-only shortcut. Why: shortcuts
    alone gave new users no visible way to find the palette. Enforced by
    `the_rail_opens_the_command_palette_and_displays_both_shortcuts`.
  - Variables, Mocks and Settings mark unsaved edits with an amber corner dot
    (`widgets::corner_dot`). Mocks, Load and Run mark active work with a green dot or a
    muted dot while stopping. Mocks can show both dots together. Accessible descriptions
    and tooltips name those states. The marks leave each button's position fixed and
    distinguish changes from activity.
  - The header pairs the window and Dock icon with the full wordmark. At narrow widths the
    icon stands on its own and keeps the full accessible brand name. The environment picker stays at
    the right and truncates long names with the full name on hover.
  - Running tools are clickable in the status bar, including while starting or stopping.
    They reserve room before the latest result, which truncates with its full text on hover.
    Load and Run also open from their context menus and palette actions so they can start
    with the chosen request, collection or folder.

  Checked by `imposter-ui/tests/header.rs`, the load, run and mock UI tests, and the layout lint.

- **Every screen has one toolbar above its content** (`widgets::toolbar_row`), at
  the density's control height, with a 1-point control-edge divider underneath. Toolbars
  hold controls. The selected rail item names the screen. Screen controls start at the
  left, and the primary action sits rightmost. Variables uses the tab height for its
  tab underline. On screens with a side list, the toolbar starts to its right. Requests
  shows the open request's breadcrumb, with Copy as curl and Save before a separated
  group of view controls. Run keeps its target picker in the toolbar and the environment and
  failure policy with its configuration. Mocks puts the port and server state on the
  left, and Start or Stop on the right with the save actions. The restart notice stays
  in the content. Fixed rows keep actions in the same place as content scrolls or
  changes, and reclaim vertical space at 720×480. Why: the selected rail item already
  names the screen, and repeating a title on some toolbars made their layout inconsistent.
  Enforced by `the_selected_rail_item_identifies_each_screen_without_a_visible_page_title`,
  `every_screen_has_one_toolbar_above_its_content_and_the_status_bar_is_status_only`, and
  the layout lint.

- **The request layout adapts until the user chooses one.** A profile without a chosen layout
  starts stacked below 960 logical points and side by side at wider sizes. Either toolbar
  button or the command palette pins the choice across resizes and restarts. Saved layouts
  from earlier versions are explicit choices. Why: the narrow side-by-side layout hid
  common request tabs, and an automatic switch after a manual choice made the control seem
  broken. Checked by `imposter-ui/tests/editing.rs`.

- **Request, response and Variables content share the window background.** The request
  and response panes use 8-point inner padding and share a 1-point control-edge divider
  with a split grip. The response viewer uses the same surface as its pane, while
  editable controls keep their own edges. Rounded cards and nested fills competed
  with the controls and spent space needed at the minimum window width. The first-start
  message and empty response are centred in their available area. The layout and fit
  tests check the flat pane bounds, and the workflow and fit tests check the empty states.

- **Side lists run from the header to the status bar beside the rail.** Requests,
  Variables, Settings and Mocks share the window background, with a 1-point divider and
  split grip at the list edge. Each toolbar spans its content column. Keyboard traversal
  reaches the toolbar before the list. Why: the raised
  fill made the Requests sidebar look separate, and the shorter lists gave the other
  screens a different layout. Enforced by
  `requests_and_variables_side_lists_share_the_background_in_both_themes` and
  `side_lists_span_the_screen_body_and_the_toolbar_starts_to_their_right`, and
  `tab_traversal_visits_the_toolbar_before_the_full_height_list`.

- **Split panes keep a minimum in points** (`layout::split`): request and response 220 wide
  or 160 tall, the History list 110 and its details 160; when both minimums do not fit,
  they share in proportion. Short stacked layouts give the Scripts tab more height for
  its two editors. A drag starts from the size as drawn, not the stored ratio, so
  dragging back from a held minimum responds at once. Each split has a grip in the
  control-edge color (`widgets::split_grip`, ≥3:1), History's included. Why: a ratio alone left a pane with
  only its tab row at 720×480 (the review's #10, #14). At narrow widths the sidebar
  gives up width down to 184 points so both horizontal pane minimums fit beside the rail.
  Its preferred width returns when space allows.
  Checked by `imposter-ui/tests/fit.rs`.

- **Find routes to the focused pane first.** A focused editor, viewer or collection filter
  gets Cmd/Ctrl+F when the pointer is elsewhere. Otherwise the hovered pane gets it, followed
  by the last visible searchable pane. Modal dialogs keep workspace Find inactive. Why:
  typing in one pane should not open Find in another. Enforced by `imposter-ui/tests/shortcuts.rs`.

- **Rows of tabs, tools and status stay one row high; what does not fit goes into a menu.**
  - **Request tabs** (`widgets::tab_strip`) start with Body, Auth, Query and Headers.
    Cookies, Settings, Docs, Tests, Captures and Scripts live under "More". The button uses
    a named chevron if its caption would crowd out the selected tab. The selected
    menu tab joins the strip after the primaries until another tab is selected. Narrow
    panes can move primary tabs into More to keep the selected tab visible. The ten tabs
    used to jump between the strip and the menu as the width changed. The four primaries
    cover what most requests use, and badges make hidden content discoverable.
    Response tabs still show as many as fit beside the tools, with the selected tab
    always visible.
  - **Badges** say what a tab holds without opening it (`Editor::badge`): Query, Headers,
    Cookies, Tests and Captures count rows in use (enabled and named); Auth, Body and Docs show a
    small green dot raised to the top of the line when set (a muted "•" at mid-height read
    as a separator, Q2). The request's badges describe the request, never its last
    response; the response's Headers are counted, and its Tests show "✗1" in red when
    checks failed, else their count (a red total read as that many failures, Q5). Screen readers hear the count as the
    tab's description, so its name stays the label. "More" shows how many tabs it hides
    ("+2", so it does not read as the tools' "⋯" beside it; dropped only when even the
    selected tab leaves no room) and has a dot when a hidden tab holds something.
    Menu items keep their badges, and the More tooltip and accessible description name
    the tabs with content, for example "More tabs: Tests: 2 checks".
  - **Outer scripts are visible where they apply.** A folder that has scripts shows a muted
    script glyph at the end of its row, and the collection picker shows it before the
    collection's name; their hover and accessible description say what runs ("Runs a
    script before sending"). A request's Scripts tab has a muted dot when only its
    collection or folders run scripts ("Folder \"Users\" scripts also run"). Why: scripts
    set in a dialog left no trace, so they were easy to forget while they changed every
    send. Checked by `imposter-ui/tests/scripts.rs`.
  - **Viewer tools:** Find and Copy stay on the tab row when they fit, with Save body…
    alongside them when there is room. "More tools" (⋯) holds Collapse all, Expand all,
    Wrap and Filter with JSONPath, plus any of the three main actions that need to
    overflow. Wrap and the filter are check items. A permanent home for view options
    keeps the toolbar steady as the content and width change. The command palette
    exposes the applicable response tools, and Cmd/Ctrl+F still finds in the viewer
    under the pointer.
  - **The response's status** is one line whose parts show in order of importance while
    they fit what the row has left (measured as drawn: fitting them all up front
    overestimated and dropped the checks with room to spare): the
    status as a pill ("200 OK"), the checks as "✓3 ✗1 ?1" (a click opens their results;
    screen readers hear "Checks: 3 passed, 1 failed"), "12 ms", "103 B", the content type.
    The pill's hover text has them all; earlier runs are under a "Runs" menu at its end.
    Its list scrolls after 12 rows (or 60% of the window): the last 50 runs in one column
    ran past the bottom of the window.
    A transport failure has no pill, only its time. The error message below names it, and a pill
    made "Couldn't connect" appear three times with the status bar (Q8). A warning badge
    reserves room beside Runs when a capture or script write is blocked by unsaved variable
    edits. It says "1 not set" (or the count), gives the affected names and reason on
    hover, and opens the Variables scope through its existing guard. The summary keeps
    the warning visible without adding a row or displacing a large body's preview notice.

  Why: at 720×480 the request tabs took three rows and the response header four before the
  body began (the review's #12, #13). Checked by `imposter-ui/tests/fit.rs`.

- **The status bar shows the latest result at the left and running tools at the right.**
  The result stays while it applies (`app::StatusLine`).
  - **Request messages:** a message about the open request (a send's result, "Not sent", a
    restored draft) lasts while that request and screen stay shown.
  - **Other messages** fade after `STATUS_SECONDS`.
  - **Wording:** results read plainly ("200 OK · 12 ms", "Couldn't connect · 3 ms", "Send
    cancelled", `viewer::outcome_summary`), never internal type names.
  - **During a send** the response pane shows "Sending… n s" with a spinner, and the bar
    does only while that pane is out of sight (another screen): both at once said it twice.
    The pane never invites a send while one runs. Over a previous response the counter
    takes the response's status line ("Sending… 2 s · showing the previous run"), never
    a row of its own: a notice line above the body pushed it down and pulled it back up
    when the send ended. Checked by `imposter-ui/tests/status.rs`.
  - **Merging:** a failed check makes the result read "· n checks failed", and a capture
    written right after a send is added to that result (" · set token") rather than
    replacing it.
  - **The right end** links to active Mocks, Load and Run. Mocks shows the port on other
    screens while it serves. Its own toolbar shows the running address and copy control,
    so the status bar omits that link on Mocks. The header picker shows the active environment.

  Why: the review found it reporting an earlier request's failure after a blocked send, and
  "Ready" during a send. A status that outlives its context misleads more than no status.

- **Each pane says what to do once, as buttons.** With no request open, one pane over the
  whole work area (no request bar, no response pane: empty, they read as a failed render,
  Q7) offers the next step: New Collection, Import Collection… and Paste curl… on first run;
  New Request in an empty collection; otherwise "Select a request". The buttons are
  centred under the text, the first filled as the next step (left-aligned equal outlines
  looked unfinished, Q6). The empty pane owns this guidance because repeating it in the
  sidebar and toolbar made it appear two or three times (the review's #16, #17).
  Disabled menu items include a reason below them ("Create a collection first"). The
  curl entry is "Paste curl…" everywhere. The import review says what it creates
  ("Creates Pet Store: 8 requests in 2 folders",
  counted at every depth).

- **Shortcuts are one table, `shortcuts::ALL`, handled in one place before widgets draw**
  (`shortcuts::handle`) and doing nothing while a dialog is open. The same table drives the
  shortcut sheet (Cmd/Ctrl+Shift+/: grouped as Navigate, Send, Edit and View, keys drawn as
  caps with "or" between alternatives, which side by side read as a chord), and a test
  checks that the README table equals it. Keys are one cap each, written as keyboards
  print them (`shortcuts::keys`: "Ctrl", "/", "Esc"; "⇧", "⌘" on a Mac), and the palette
  draws the same caps: egui's "Ctrl+Shift+Slash" in one cap had to be translated (Q12).
  The sheet's keys column fits its widest row, so every description starts in line.
  Cmd/Ctrl+R sends too ("Run" in many tools); F2 renames, with Ctrl+Shift+R because F2 needs Fn
  on Mac keyboards (Yaak's choice). egui ignores extra Shift/Alt when matching, so the
  handler consumes the most specific combinations first. Find, Alt+Enter and Esc are listed
  but stay with the widget they act on (Find with the viewer under the pointer). Why: one
  handler means a body editor cannot swallow Send and a dialog cannot be bypassed; one table
  means the help and the README cannot drift from the keys.

- **The command palette (Cmd/Ctrl+Shift+P) searches actions, the requests of every
  collection and environments** (`palette.rs`, from Yaak). Requests come from `collections::request_index`,
  read when the palette opens through the generated columns (no template is decoded); actions
  and environments are captured at open. Matching is an in-order fuzzy subsequence that
  rewards word starts, the very start and runs, over the best of all placements
  (`palette::fuzzy_match`; taking the first letters found ranked "Keyboard Shortcuts" above
  "Order" for "ord"). Of equal placements the last wins, so the request's name is marked
  rather than a folder before it, and a match averaging under 2 points a letter
  (scattered letters, no word start or run) is dropped as noise (Q13). Environment rows
  are named alone under their heading. Matched letters are semibold, and rows fill the palette's width
  with their shortcut at the right; while typing, the group with the best match comes first so a
  strong request match is not buried under a weak action match. Choosing returns an ordinary
  `Action`, so the unsaved-changes guard applies; request rows put the method in its color in
  a column of one width (OPTIONS) with a gap before the name, so DELETE never runs into it; a request in another collection opens
  through `Navigation::OpenIn` (switch collection, then `restore`). The palette is pinned to
  the top: centred, it moved as its list shrank while typing, and clicks landed on the
  backdrop. Cmd/Ctrl+Shift+P, not Cmd/Ctrl+K, because editors already teach Cmd/Ctrl+P
  for files (here requests) and Cmd/Ctrl+Shift+P for commands; Cmd/Ctrl+K was dropped,
  not kept as an alias, after the user asked why two keys opened nearly the same search.

- **Recent requests: the last 20 opened saved requests, newest first, in `ui_state`
  (`recent_requests`)**, pruned when the request index shows one was deleted; an unreadable
  list starts empty instead of failing startup. Cmd/Ctrl+P finds requests only, recent first.
  The palette comes before it in `shortcuts::ALL`, so Cmd/Ctrl+Shift+P is consumed first:
  egui's matching ignores an extra Shift and would also take it for Cmd/Ctrl+P.
  Ctrl+Tab (the real Ctrl key on every platform) is hold-and-release, as in
  editors: Tab steps while Ctrl is held, releasing Ctrl opens the selection, so a quick
  Ctrl+Tab goes back to the previous request; Shift starts from the oldest; Esc cancels. A
  release that comes before the index loads opens as soon as it arrives. Why: the
  back-and-forth between two requests is the most common jump.

- **The sidebar filter is a small query language** (`imposter_app::filter`, after Yaak's): words combine
  with AND, plus OR, NOT/`-word`, `"phrases"`, parentheses, and `method:` (whole method),
  `url:` and `name:`. Plain words match the request's folder path, name and URL, so typing a
  folder name shows its requests and a negation never brings a whole folder back; folders
  left without matches are hidden. Text that does not parse is searched as typed. Filtered
  folders are drawn open under their own collapse ids, so clearing the filter restores the
  folders the user closed. The tree's names, methods and URLs come from memory. Cmd/Ctrl+F
  over the sidebar focuses the filter,
  as Find elsewhere applies to what is under the pointer. The clear button sits inside the
  field's right padding, so typing never changes the field's or the sidebar's width (the
  review's #52), and "5 of 9 requests" shows under it while filtering. The placeholder is
  "Filter". The syntax is in the field's tooltip and accessible description because an
  inline list of operators crowded the narrow sidebar.

- **The request tree keeps one method gutter at every depth.** Closed and open folder
  glyphs start in the same gutter as request methods. Folder carets have a separate target
  to the left for expand and collapse. Only names are indented, so the hierarchy stays
  visible without shifting GET, POST or DELETE as folders nest. Long custom methods
  truncate in the gutter and keep the full method in hover text and the accessible name.

- **The tree is refreshed after a save that changed a request's method or name**, so it never
  shows a stale name.

- **The tree is reordered by dragging, by Move up and Move down, or by Alt+↑/↓.**
  - **Drop zones** (`workspace::drop_zone`): on a folder, the top and bottom quarters drop
    before and after it and the middle into it (last); under an open folder's header the
    drop goes first inside it. A request row has halves. A 2-point accent line between rows
    shows before and after, and an outline shows into.
  - **Store:** one command (`collections::place`) moves the node and numbers its new
    siblings 0, 1, 2… in the order the tree shows, folders and requests mixed, so no two
    share a position. Move… and a drop on the collection root put it last. The unused
    `reorder`, which numbered folders before requests, is gone.
  - **While filtering** only drops into folders work, and Move up and down are off:
    hidden siblings make "before X" ambiguous, and a step past a hidden one looked like
    nothing happened.
  - **Keyboard:** Alt+↑/↓ move the selected node, except while a text field has focus,
    where they move the cursor (a field is recognised by its stored edit state, since
    egui reports any focused widget as wanting the keyboard).
  - **Long trees** scroll while a node is held within a row of the tree's top or bottom.

  Why: drags only went into folders, so the order inside one could not be changed, and
  dragging cannot be done from a keyboard or screen reader. Checked by
  `imposter-ui/tests/editing.rs` and the store's `placing_*` tests.

- **Request names stay on one line with ellipsis and full text on hover; breadcrumbs reveal their full path on hover.** Why: long names must not expand a sidebar row or hide their identity. Accessible names remain complete. Enforced by `imposter-ui/tests/editing.rs`. `{{variables}}` in a name are drawn in the accent, as in the editor, and the sidebar's edge has a grip like the splits', since it can be dragged wider (184–400 points, limited by the space the panes need) and nothing said so (the review's #59).
  The Variables and Settings navigation columns and the Mocks route list use the same grip.


### Request Bar & Editors

- **The request bar is one control:** method, URL and Send share one edge
  (`field_border`) on the input fill, with a divider after the method and Send filling the
  right end. The fields inside draw no frame of their own (`workspace::frameless`), and the
  focus ring goes around the whole bar. Their selection stroke has zero width (no ring of
  their own) but the text color: egui paints selected glyphs in the stroke's color, and a
  transparent stroke made a selected URL invisible (user's note; checked by
  `imposter-ui/tests/shortcuts.rs` in both themes). Single-line variable fields centre their text vertically. A custom method being
  typed takes the method picker's place, so the URL keeps its room at 720 points. Save's
  icon is in the text color while there is something to save (`icons::ready_button`),
  muted at rest and faded when disabled. Why: the bar was a frame in a frame in a card,
  its URL text sat 6 points above centre, and enabled and disabled Save looked alike
  (the review's #22–#24). Checked by
  `imposter-ui/tests/request_bar.rs` and the layout lint's custom-method state.
  - Send, Cancel and Stop share one slot with centred labels. Its width is measured from
    "Send", "Cancel" and "Stop", with a 96-point minimum, so the button and URL field
    hold their positions as a request starts, streams or finishes.
  - Cancel and Stop use Danger. The neutral fill and red label and edge distinguish them
    from Send. A solid warning fill made cancelling look like the main action.

- **The desktop confirms individual production sends by default.** The saved setting
  **Confirm before sending to production** in General applies to Send and Retry through
  every entry point. The dialog names the request and production environment before any
  scripts or network work. Approval is for one attempt. A changed request or environment
  requires a fresh Send. The store checks the active environment and prepares execution
  inputs in the same transaction so the send uses the environment that passed the check.
  Dismissing the dialog preserves the response and History. Loopback UI tests cover these
  guarantees.

- **Requests open on Body** because body editing is the primary workflow. The Docs tab
  edits the plain-text description through the normal save guard and includes it in exports.
  Tests edits the request's checks. Captures edits the variables it sets from a response
  and opens from "Set variable" on a JSON row. Tests and Captures count their own rows
  because captures were hard to find when both shared a tab. The response keeps one Tests
  tab for check results and capture writes from the run. Checked by
  `imposter-ui/tests/editing.rs`.

- **Editable key/value tables end with an empty composer.** Its muted name and value
  hints line up with the existing fields. Typing in either field creates one row and
  keeps focus and the cursor in that field, with a fresh composer below. Variables start
  with the name and reveal their value chips and composer when the row is created.
  A secret can start with its value and requires a name before Save.
  The trailing row is never data. It cannot make the form dirty, be counted, or reach a
  save, send, export or curl command. Real rows remain until removed, even if edited
  back to empty. Where a table supports Clear all, its trash icon sits over the remove
  column and opens the inline confirmation. Multipart adds text fields through its
  composer and files through a paperclip in the header. In a narrow pane the real row's
  type, content type and filename move to a second line to keep the main fields and
  header actions in view.
- **Tables of typed rows use one Plus icon at the right of the section header.**
  Checks, captures, mock routes and host client certificates use the action name for
  accessibility and hover. Existing empty-state messages stay visible.
  The old left-aligned buttons beneath tables varied in width and made screens look
  scattered and unfinished. Typing where the next row goes follows the way Postman,
  Yaak and spreadsheets handle entry.

- **The Body tab has a single header**. The named Body type group uses None, JSON, Text,
  Form, Multipart and File as segment labels so the choices fit a typical split pane.
  Each segment gives its full name on hover and in its accessible description. Narrower
  panes use the Body type combo with full names. JSON status, Format body, Find and More
  body tools are aligned at the right, with Find in the menu when space is tight.
  Parse errors retain their error color and line
  number, and their hover text gives the full error when the label truncates. Moving the tools into the header
  puts them next to the type they act on and leaves the editor all the space below it,
  never shorter than about four lines (a fixed ten rows left most of a large pane empty,
  the review's #20). The editor scrolls its own text within that space. Sizing against the pane's clip
  rectangle while scrolling used to grow the editor by every point scrolled, so a long
  body never reached its end (checked by `scrolling_a_long_body_reaches_its_end`). A
  `{{placeholder}}` outside a string stands for a value, so `{"n": {{n}}}` is valid
  (`viewer::check_json_template`). Format (the button, Cmd/Ctrl+Shift+F or the palette)
  re-indents with two spaces, keeping every token and placeholder as typed
  (`viewer::format_json_body`), and a JSON document pasted into an empty body is formatted
  at once. Typing is never reformatted, since re-indenting under the cursor fights it, but
  it is helped locally as code editors do (`json_typing`, JSON bodies up to 64 KiB):
  `{`, `[` and `"` close themselves where there is room and outside strings (so `{{`
  becomes `{{}}` and the name suggestions still open), wrap a selection, and a typed
  closer steps over the one there; Backspace removes an empty pair; Enter keeps the
  indent, one level more after an opener, with the closer on its own line; a closer on a
  line of indent goes one level out. Typing aids apply to individual keys. Paste, IME
  and accepted suggestions keep their own input handling, and undo treats an inserted
  pair as one edit. A pasted
  minified body used to stay on one line, templated bodies were reported as invalid,
  and JSON typed by hand needed every closer and indent typed too.

- **Script editors give each phase one header.** The title and an info tooltip sit at
  the left. The example menu and compile status sit at the right. Success shows a
  check glyph and "Compiles". An error shows its location and full text on hover when
  clipped. Script reference sits in the request tab row with an info glyph. The request
  and collection or folder dialog editors share the remaining height evenly, with their
  own scrolling. The height budget includes the header controls, spacing and inherited
  script chips. Short request panes can place the two editors side by side. The mock
  response script uses the same header and fills its tab, with a minimum height for
  editing in short windows. Why: an editor viewport could extend below the padded
  request pane and hide the last line. Enforced by
  `script_editors_fit_and_reveal_the_last_line_in_every_layout` and
  `a_folders_scripts_are_edited_in_a_dialog_and_run_around_its_requests`.

- **Body editors highlight `{{var}}` and JSON up to 64 KiB.** Above that limit the tooltip
  explains that highlighting is off. Large unfolded bodies still incur layout work for
  their full visible text.

- **JSON request bodies fold inside the editor.** Gutter carets fold multiline objects
  and arrays, including in templates with bare placeholders. Format body lays out compact
  JSON for folding. More body tools offers Collapse all (leaving the root open) and
  Expand all. Find searches the source and opens folds hiding the active match. A short
  stacked split gives the editor enough height for text below Find. Copy path
  and Copy value are in the editor's context menu.
  A request keeps its folds for the session across ordinary valid edits. Invalid JSON
  expands everything so the user can see and repair it. The widget maps the displayed
  characters to UTF-8 offsets in the source. This lets caret movement use the visible
  text while undo, selection edits, clipboard operations, saving, and sending all use
  the original text. A deletion with an empty selection opens a fold it would enter.
  The Body tab tests exercise folding alongside editing and verify the saved and sent bytes.

- **Variables in the editor:** fields mark `{{name}}` tokens with the highlight pattern
  `\{\{([^{}\n]+)\}\}` (stricter than the resolution pattern, so half-typed text is not marked): defined names and
  generated values in the accent color, unknown ones in the error color on a red tint
  (the two colors are equally bright, so hue alone failed colour-blind users). Typing `{{` suggests names with their scope and
  source, never values; the list opens only from typing in an unfinished token (clicking into
  a token only inspects it) and can be chosen by keyboard or pointer. Values appear only in the inspector, opened explicitly (click on a token
  or Alt+Enter); from a password field they stay masked until "Reveal". The inspector and
  execution share `executor::inputs`, so it explains exactly what a send would use.
  It opens under the token, with a pointer up to it (frame and pointer edged in the
  control-edge color, ≥3:1, Q21), and says where each value comes from
  in words ("Defined in the Dev environment (overrides Global)", then "Overridden in
  Global"; `vars::describe`). It closes with × at its top right or Esc, and "Copy value"
  copies what a send would use, masked or not, since copying is explicit. Why: opened at
  the field's edge it pointed at nothing, and "Effective · Environment · Dev" read as
  internal labels (the review's #36). In a multi-line editor (Body, scripts) the inspector
  and the suggestions open under the token's own line, kept inside the visible part of
  the editor; under the editor's rect they opened at the bottom of a tall body.
  - **Its one action fits the name:** "Open definition" for a defined variable; "Define in
    Dev" (the active environment, else Global) for an unknown one, which opens Variables
    with a new row of that name; nothing for a generated value (`{{$uuid}}`), which has no
    definition to open. Checked by `imposter-ui/tests/variables.rs`.

- **The Auth tab is a two-column grid** (`widgets::auth_form`): one label column, fields to
  the pane's edge (sized from the pane, since a grid cell sees only itself), and an eye
  button after each secret (password, token, key value) that shows or hides it for the session; the
  choice is never stored. Why: labels were indented differently, the field had a fixed width,
  and a typed secret could not be checked (the review's #25).

- **The request's Settings tab shares the application Settings rows and section titles.**
  Each setting has a caption and an info tooltip, with the field in the shared control
  column. When the pane is narrow the control goes below the caption. Text fields show
  their inherited value as a placeholder ("Default: 30 seconds"). Typing overrides it,
  and the reset icon restores inheritance. On/off overrides keep Default, On and Off
  visible as segments, with the current application value in Default's tooltip and a
  field-qualified accessible name on each segment. Response limit puts KiB beside the
  field and explains 0 in its tooltip so the caption fits at the minimum width. Each
  setting used to take several lines and hid the inherited value in a small hint. Shared
  rows and visible choices make settings easier to scan across the two screens.

- **A curl command pasted over the whole URL field replaces the open request** (after Yaak):
  method, URL, headers, cookies, auth, body and options come from the command; identity,
  name, description and place stay; the result is an ordinary unsaved edit (autosave or Save
  applies) and ignored options are listed afterwards. Only a paste that would replace the
  whole field (empty, or all of it selected, as after Cmd/Ctrl+L) and that parses as curl
  is taken (`widgets::take_whole_paste`, before the field draws); any other paste is text.
  Why: updating a request from a browser's "Copy as cURL" is one paste, while pasting into
  part of a URL can never replace a request by surprise. + → Paste curl… still opens a draft.

- **The Tests and Captures tabs edit checks and captures in a fixed grid** (`checks.rs`):
  every row has
  the same cells, and a source without a path (status, body, duration, size) or an
  operator without a value leaves its cell empty, so the columns stay put. By the pane's
  width a row takes one line, two (what to read, then the comparison), or one line per
  part, as at 720 points with the sidebar shown. The last field of a line takes what the
  line has left when drawn, since a picker grows past its width for a long label ("does not
  contain"), and the check box is as wide as a control in the density. Each capture shows
  the scope it writes to ("→ Dev"), computed as the
  executor does: the defining scope, else the active environment, else Global. Why:
  operators jumped between rows, a narrow pane stacked five lines per check with fields cut
  at its edge, and nothing said where a capture would write (the review's #31, #32).

- **Duplicate creates a fresh saved sibling, including current editor content when open, through the navigation guard.** Name allocation and insertion are one transaction; history stays with the original. Why: copying must neither lose edits nor overwrite an existing request. Enforced by app operation tests and `imposter-ui/tests/editing.rs`.


### Response Viewer

- **Response viewer: virtualized rows, never one big text widget.** Only visible rows are laid
  out (`ScrollArea::show_rows`, monospace, wrap by column count). Why: a 5 MiB read-only
  `TextEdit` costs about 730 ms per frame; virtualized rows cost about 0.1 ms, highlighted or
  not. Measured by `cargo run --release -p imposter-ui --example text_perf` (M-series Mac).
  A row wrapped from a longer line takes its colors from the whole line, tokenized once
  per frame (`highlight::slice`): tokenizing each row alone lost a string's color on its
  continuation rows. Checked by `imposter-ui/tests/response.rs`.

- **The preview limit is a setting: 256 KiB (default), 1 MiB or 4 MiB; the whole body is
  one click away.** Settings → Appearance → Response preview, stored with the theme in UI
  state and applied at once to the responses shown in Requests, History and Run. Fixed
  choices, not a number: rows are recomputed from the whole preview every frame, so past a
  few MiB scrolling slows (see the editor costs above). When the preview is
  shorter than the body, the pane says so precisely ("Preview shows 256 KB of 584 KB", or
  "Body cut at … when captured") and offers Save body… (written atomically on the bridge,
  `transfer::write_file`) and Copy full body, in Requests and History. Why: the limit keeps
  the viewer fast; the old "truncated or preview limited" left no way to the rest. The
  notice is one line, cut if need be, with the two actions as icons at its end: wrapped
  words and buttons took three rows from the body at 720 points (Q14). A cut JSON body is
  still re-indented as far as it goes (`viewer::pretty_json_start`, when the parser only
  ran out of input), without folding, which needs the whole document: one minified line
  wrapped mid-token (#26).
  Every response body can be saved as received. Save body… appears among the Body tab's
  tools or beside the notice when the preview is cut. The file is named for its content type
  (`viewer::body_file_name`: `.png`, `.pdf`, `.bin` for unknown bytes). A binary body
  (`viewer::is_binary`: an image, audio, video, font, PDF, archive or
  `application/octet-stream` type, or a NUL byte in the first 8 KiB without a type that
  says text) is described ("Binary body", its size and type) instead of shown as Latin-1
  noise, with no Find, Wrap or Copy, since bytes copied as text are damaged. Text that is
  not UTF-8 is still text. Why: small binary bodies could not be saved at all, and showed
  as garbage (the user's note). Not done: showing images.

- **The response's Tests tab starts each result with a Phosphor status glyph.** Passed
  and Failed stay accessible by name, and failures still come first with a faint red
  tint. Unchecked results keep their reason, and a Variables glyph marks capture rows.
  The repeated status words made the list heavy and harder to scan.

- **Response headers are a table by default** (`widgets::headers_table`): names muted,
  values selectable and wrapping at words, a copy button on the row under the pointer.
  Where values would get under 160 points, each goes under its name: narrow columns broke
  "content-length" and "application/json" mid-word (Q9).
  "Raw" switches to the text viewer with Find and Wrap. Why: a raw block broke values
  mid-word in a narrow pane (the review's #13, #27). Raw is a framed toggle at the right
  end of the tab row, and the tabs leave room for it: drawn after the tabs in their style
  it read as a fourth tab, and without room the copy icon covered it (Q1, Q15).

- **JSON navigation keeps the virtualized rows.** Folding hides row ranges computed from an
  outline of the formatted text (`viewer::Outline`: path, depth and closing line for every
  line), so nothing is laid out that is not visible. A row with a fold marker is exactly as
  tall as a plain row, because the scroll area places rows by a fixed height. Paths are
  RFC 9535 JSONPath, written one way everywhere (`select::member`: `.name` when the shorthand
  allows it, `['name']` otherwise), so a copied path works in a filter, and later in checks
  and extraction. JSONPath comes from `serde_json_path` (pure Rust); a hand-written subset
  would differ from what users read in the RFC.

- **JSON rows offer their actions without a right-click.** The line under the pointer is
  highlighted with a "⋯" at the viewer's right that opens the row menu (Add check, Set
  variable, Copy path, Copy value), headed by the row's path, under the line so it stays
  in view; both stay while the menu is open. Right-click opens the same menu. Wrapped
  lines stop short of the "⋯", which sits on the row's fill where a line still reaches
  it (Q10, #30). Why: the actions were found only by accident (the
  review's #30).

- **The response filter runs over the whole captured body in the background**, parsed once
  per response and kept for later queries; one run is in flight at a time and the newest query
  follows. A late result for a replaced response is dropped. Results are re-serialized, so
  numbers keep their value but not their spelling (`1.50` becomes `1.5`); the formatted body,
  "Copy value" and the preview keep tokens exactly as received. A truncated body is refused
  rather than reported as invalid JSON.

- **Every problem in the response pane says what happened and what to do next.**
  - **Transport failure:** a plain headline per error kind and a hint (`viewer::failure_title`,
    `failure_hint`); the raw library text sits under a collapsed Details; Retry appears in the
    open request's pane, not in History.
  - **A send that never went out** (`app::NotSent`): the reason replaces any earlier response,
    which would read as this send's. Undefined variables come as names
    (`ExecuteError::Unresolved`), so the pane offers "Define in <active environment or
    Global>" as the primary action under the headline that names `{{x}}`. Its
    accessible name is the whole "Define {{x}} in …", since a long name cut the
    destination off. It opens the Variables or Secrets tab for the target scope and
    focuses the new unsaved row. The secondary "Open Variables" button opens the
    screen without adding a row. The headline's tooltip explains the options without
    another line of help. The new row follows the Variables save rules.

  Why: the review found raw `os error 61` text clipped at the pane edge, and an empty-state
  invitation shown right under "Request failed".


### State, Saving & Dialogs

- **The saver is plain UI-side state** (`imposter_app::saver`): one write in flight at a time,
  the newest snapshot per request, failures kept for retry or explicit discard. The UI runs
  the writes through the bridge.

- **Every navigation that replaces the editor goes through one guard.** A clean editor
  proceeds. With autosave on, a saved request, Variables scope or Mocks configuration saves
  before navigation or closing. Invalid edits and failed saves open the editor's guard.
  With autosave off, the guard asks Save/Discard/Cancel on transitions that replace edits
  or close the window. An unsaved request draft always asks "Keep this draft?" and names
  the collection Save adds it to (Save as new request / Discard / Stay), because "Save
  changes to …" read as overwriting the request the draft came from. Closing drains
  background work before the guards, then writes UI state (layout, last selection, window)
  and closes. A failure keeps the window open.

- **Every screen saves the same way.** A disk icon at the top right shows a word when the
  icon alone cannot communicate its state (`widgets::save_controls`). Variables and Mocks
  also offer Revert. Settings → General has one **Automatically save changes** option for
  requests, variables and mocks. Autosave waits half a second after an edit or after a
  focused text field loses focus, including when the window loses focus. Moving straight
  to another text field keeps the save pending. Each editor validates its changes before
  writing. Why: a pause while typing could commit a partial variable value, or save a
  variable with an empty value while its composer was focused. Enforced by
  `autosave_leaves_a_focused_variable_value_in_the_composer_until_blur`,
  `moving_from_a_new_variable_name_to_its_value_does_not_save_an_empty_value`,
  `route_edits_autosave_after_the_field_loses_focus`, and
  `new_requests_open_in_the_editor_and_autosave_after_window_focus_leaves`.

- **Save states are one word** (`widgets::SaveWord`: "Saving…", "Save failed", "Invalid
  fields", "Loading…", "Not loaded") beside the Save icon, colored by tone, in the request
  bar, Variables, Settings and Mocks. Saved, Unsaved and Draft are not written: the icon is
  in the text color while there is something to save, and a draft has its banner. Every
  state is the icon's accessible description, with the explanation in its hover text. A
  longer reason (a duplicate name, a failed write) goes to the status bar, never into the
  word. In the request bar Copy as curl sits between the icon and the word
  (`widgets::save_controls_with`), so a word that comes and goes, as "Saving…" does on every
  autosave, never moves it (the user's note). Save is an icon button named by its action. Section headings and explanatory
  subtitles are left out where tabs and controls already say it. Why: user review found the
  longer texts noisy, and later that "Unsaved" beside a highlighted Save said it twice.

- **Every action that removes saved data asks first, in a dialog that names what goes**
  (`Dialog::delete_collection`, `delete_node`, `delete_environment`, `clear_history`,
  `clear_variables`, `revert_variables`): "Delete \"API\" with 8 requests in 2 folders",
  "Delete 312 executions from history?", and the red button says what it does ("Delete
  collection", "Discard changes"). Menu items that open one end with "…". Revert on
  Variables asks too (Mocks' goes through its unsaved-changes guard). Edits inside a form
  (a row's ×, a table's "Clear all") keep their two-click or inline question, since Save
  has not written them yet. Why: a misclick must never lose data (user's rule); a
  question that does not say how much goes is answered without reading. Checked by
  `imposter-ui/tests/destructive.rs`.

- **Removing a row takes two clicks** (`widgets::remove_button`): the first arms the × (red,
  "Click again to remove …"), the second removes; it disarms after a few seconds or when the
  pointer goes elsewhere. Why: one stray click must not lose a header or variable; this works
  from the keyboard and screen readers, unlike a double-click.

- **File dialogs go through one seam** (`ImposterApp::pick`); tests answer them with
  `script_file_dialogs`, since native dialogs cannot be driven headless.

- **Every in-app modal shares one frame.** It uses the surface fill, a 1-point
  control-edge border, 8-point corners and 16-point inner padding. The stronger backdrop
  keeps the dialog distinct, especially in light mode. The title and a Close icon button
  with the tooltip "Close (Esc)" stay above a body with 12-point gaps. Long bodies scroll
  inside the window cap, with room for the scrollbar. The cap is recalculated before the
  body lays out so an expanded list can grow beyond the dialog's previous frame size.
  The shortcut and script reference sheets close from the title row.
  - A 1-point divider separates the footer. The buttons sit at the right in reading and
    Tab order, with the main action rightmost. Cramped modals with buttons at the bottom
    left looked unfinished in design review and put the main action far from the reading
    end. Each dialog sets its width first, capped to the window. The footer measures the
    buttons and adds the free width before laying them out left to right. A right-to-left
    row in an auto-sized modal put its buttons outside the modal, where clicks missed.
  - Cancel and secondary choices use Secondary. The main action uses Primary or, for a
    destructive action, DangerPrimary. The guard's Discard uses Danger with a neutral fill
    and red label and edge because filled red beside filled orange differ only in hue (1.02:1).
    Disabled buttons stay neutral.
  - Enter presses the main action by default. Focused buttons and other clickable controls
    handle Enter themselves. Curl and script editors use Enter for newlines. The dialog
    reads Enter before drawing single-line fields, which consume it. Escape, a click
    outside and the Close button cancel. Captions have no trailing colons.
  - Import review leads with what will be created. Warning glyphs mark a compact list
    under the note count, expanded by default for up to three notes. Longer lists start
    collapsed so the summary and consent controls are easy to find.

  Checked by `imposter-ui/tests/dialogs.rs`, the layout lint and the theme contrast tests.

- **Each dialog kind has its own modal id.** Why: a dialog replacing another (the import review
  followed by the unsaved-changes guard) inherited the old one's area, so a click on its buttons
  counted as a click outside and cancelled it.


### Screens (Variables, Settings, Mocks, Load, Run, History)

- **Variables and Settings share a flat, resizable navigation column** with its own
  scroll and a 1-point divider with a grip. The default adapts from 144 to 192
  points until the user resizes it; either screen then sets the shared width (144–320
  points, `WorkspaceLayout::list_width`), restored at startup. Rows have a left-aligned
  icon slot and caption, full-width hover and selected fills, and an accent bar on the
  selected row. Trailing markers leave the caption's left edge fixed. Truncated names
  show in full on hover. The owner's tour review found the centered Settings labels
  and inset panel inconsistent with the Variables list; the user could resize the
  Requests sidebar but not these lists. `imposter-ui/tests/variables.rs` checks the
  shared placement, caption alignment, resizing and restoration.

- **The Variables screen edits one scope at a time** (Global, an environment, a collection),
  independently of the active execution environment. The icon slot holds a Globe,
  Folder or environment color dot. Uncolored environments keep the slot empty, and a
  check marks the active environment. The Environments heading has a Plus button.
  A row's hover menu, right-click or Shift+F10 opens "Edit environment…" and
  "Delete environment…". The Variables guard covers scope changes, reloads, environment
  management, "Open definition" and closing. With autosave on, leaving the screen or
  switching scope saves pending edits before continuing. Invalid rows and failed writes
  keep their edits and use the existing guard. If the scope changed on disk, autosave waits
  while the user decides whether to reload or keep their edits. Closing resolves the
  request guard, then Variables, Settings and Mocks before writing UI state.
  - The toolbar shows **Variables**, **Secrets** and **Cookies** for Global and environments.
    Collections show only Variables. Save and Revert stay at the right with the scope-wide
    menu. "Share values" is Global only. The menu keeps "Clear all variables…" apart from
    the row remove controls. Clearing asks first with the count.
  - Scope usage and precedence are in the toolbar's info tooltip. An inactive environment
    keeps a short visible note because its values affect requests only while it is active.
    The Secrets and Cookies tables put their explanations in header tooltips, and an empty
    cookie jar still says "No cookies yet."
  - The name column takes 35% of the field space up to 480 points. The value column fills
    the remaining space, reserving room for the reveal button where present and placing
    the remove control at the pane's right edge. The previous cap left about a third of a
    wide window empty in the user's report. The right edge gives remove controls a
    predictable position, and horizontal alignment and standard spacing tie each control
    to its value field. Checked at 1600 points wide by `imposter-ui/tests/variables.rs`.
    Cookies use icon buttons to remove a row or clear the jar. Both ask in a dialog before
    writing the change.
  - "Define in" and "Open definition" select the matching tab and focus the row's name field.
  - An empty value uses the muted, italic, proportional placeholder `empty` in value chips
    and both inspector lists. Its accessible label ends in `(empty)`. Why: a placeholder
    presented as a value can be confused with the same text typed by the user. Enforced by
    `empty_values_have_distinct_labels_and_placeholder_styling`.
  The owner's review found that the stacked page mixed variables, secrets and cookies and
  hid scope choices in the "Editing" picker (Q4). Tooltips keep the precedence and usage
  guidance nearby while leaving the tables easier to scan (Q6).

- **Settings shows one category at a time.** The navigation column lists Appearance,
  Collections, General, Network, TLS, History and
  Command line. The selection lasts for the session. Each group has a section title and
  aligned rows, capped at 640 points, with space between rows. Info icons carry the help
  in tooltips. Errors and History usage stay visible beside the relevant settings. The
  single long form with a help paragraph under almost every field was the heaviest text
  on any screen in the owner's review.
  - Application defaults save together from the toolbar. The corner dot marks each
    category that differs from the saved baseline, so undoing an edit clears the
    marker. Hidden settings are kept. Closing asks about unsaved settings after the
    request and Variables guards. Saving applies history retention immediately so
    History shows the current limits. Theme and density apply immediately from their
    segments. Collections changes immediately through the navigation guard.
  - TLS path fields have Browse… (through `ImposterApp::pick`) and say "File not found"
    for missing files. The bridge checks them when TLS is shown and rechecks on reopening
    Settings. This surfaces bad paths before a send and lets the user pick files. TLS uses
    "Verify TLS certificates" and keeps host client certificates in compact bordered
    blocks, with a Plus in the section header and a two-click remove icon in each block
    header so removal stays beside the certificate it applies to.
  - A host certificate's heading uses its optional display name, then its host and port,
    then its numbered caption. The name labels the block and leaves TLS matching by host
    and port. Why: numbered headings gave users no way to identify saved certificates.
    Enforced by `host_certificate_headings_use_names_or_addresses_and_names_survive_restart`
    and `host_identity_names_are_optional_in_settings_and_do_not_affect_matching`.

- **Mocks shows the server state in its toolbar.** The port reads `auto` at zero.
  Start is the primary action with Play, and Stop uses the danger style with Stop. The
  address has a green dot and a copy icon when running. Starting, stopping and stopped
  appear in the toolbar. The server notice below it shows errors and clears on a clean
  stop. Validation errors and the restart notice remain visible. Why: the single state
  gives the address room beside the port, removes the repeated state from the status bar,
  and a "Stopped" notice under the toolbar's "Stopped" said the same thing twice.
  Enforced by `the_server_state_reads_in_words_and_its_controls_stay_put` and
  `occupied_ports_report_an_error_and_mock_controls_fit_the_minimum_window`.
  - Save and Revert are available when the configuration has loaded, has unsaved edits,
    and no save or reload is in progress. Why: Revert has nothing to discard on a clean
    screen. Enforced by `revert_is_available_only_with_unsaved_mock_edits`.
  - Drag the route list's divider grip to resize it from 200 to 480 points. The list
    defaults to 260 points and keeps its preferred width across restarts. The window can
    constrain the list so the route editor always has at least 372 points, the space it
    had at 720×480 before the list could be resized. The grip lets users widen the list
    to read more of the route paths.
  - The editor puts the two-click Delete route trash icon beside the route title.
    Method and path share one row, then Enabled and Status share another. This keeps the
    route's structure visible without putting another text button above the fields.
  - Body, Headers and Script use the request editor's tab strip below the route fields.
    Body opens by default, and Mocks keeps the selected tab across routes for the session.
    Each tab fills the remaining height. The body and script editors keep their own
    scrolling and a useful minimum height in short windows. Long header tables scroll
    below the tabs. Adding or removing response headers used to push down and shrink both
    editors in the stacked form.
  - Headers counts enabled rows with a nonblank name, and Script shows a dot when set.
    Like the failure badges elsewhere in the request workspace, a response tab with a
    problem shows its badge in the error color. Its accessible description gives the first
    problem, and the tab still shows the details beside the field or in the script's compile
    status. This keeps validation visible while the affected tab is hidden.
  - JSON bodies use the request body's lexer and 64 KiB highlighting limit, selected by the
    Content-Type header or an opening object or array. The script editor shares the request
    script header pattern with its compile status, example menu and help tooltip.

- **Load puts configuration and results in adjacent panes from 900 points of content
  width.** The configuration is 320 points wide beside the results and stacks above them
  at smaller sizes. Its two columns keep the captions and fields aligned. Seconds are
  field suffixes, optional values use a `none` placeholder, and help lives in tooltips.
  The toolbar's request picker shows the chosen method and name, and Play and Stop mark
  the run actions. This groups the controls without repeating the choice or turning each
  parameter into a sentence.
  - The result shows requests per second, throughput, error rate and p50/p95/p99 latency in
    equal-width outlined tiles with tabular numbers. Errors use the error tone when present.
    Status and error counts remain as badges. The latency and Served within tables use equal
    columns sized from the widest cell and the pane width, with 12 points between them.
    Numeric headers and values share a right edge, and latency row labels align left.
    This keeps adjacent values distinct and makes each value easy to match to its heading.
    Histogram labels use the meta size and stagger when crowded.
    The six separate captions make the metrics easier to compare than the previous summary
    sentence. Run progress, stop reasons and script errors stay visible.

- **The Run screen runs a collection or a folder in the app** (`run_screen.rs`, Run in the
  left rail, "Run…" in the collection's ⋯ menu and a folder's context menu, and the palette's
  "Run Collection" and "Go to Run"), through the same runner as `imposter run`. Its target
  is chosen by id (`profile::select_under`), so a renamed folder cannot make it run
  another. Opened with nothing chosen it takes the open collection.
  - The What to run button opens a searchable palette with every collection and folder
    in sidebar order, including empty ones. Why: the toolbar picker only showed the
    collection open on Requests, so users could not find their other collections.
    Enforced by `picker_lists_all_collections_and_folders_and_runs_the_selected_folder`
    and `the_run_target_index_includes_empty_collections_and_folders_in_tree_order`.
  - **Configuration:** Run shares Load's adjacent panes at wide sizes and stacks the
    environment and "Keep going after a failure" above results at narrow sizes. The active
    environment is the default, and the user can choose another. The toolbar's Run action
    asks first with a production environment ("Run against Prod?"), as Load does. The person at
    the screen decides whether to proceed.
  - **Captured values stay in the run**, never written back (user's choice), as on the
    command line. Each request sent is recorded in History as the app's (`Via::App`).
  - **The open request's unsaved edits are not sent**: the run reads every request as
    stored when it starts, and one line says so when the open request is inside the
    target. Sending the editor's copy for one request of a run would make the run depend
    on what happens to be open.
  - **Progress:** the runner's `on_step` pushes each step into a shared list the screen
    reads every frame, as Load reads its counters; the summary uses `run_report::outcome`.
    The status bar shows "Run running" ("Run stopping…" after Stop), and Stop cancels the
    request in flight and skips the rest.
  - **Results:** step rows use the same pass, fail and warning icons and tones as the
    response's check results. Each row has its outcome and full path in its accessible
    name and hover text. Selecting one opens its response, checks and request as sent
    in the response viewer with its JSONPath filter (`PaneKind::Run`). The last ten
    runs stay in memory. The list and details use fixed rectangles so the response
    tools measure the space left after the step list. The icons and the configuration
    column give the results their own space without making the progress and outcome
    harder to find.
  Pinned by `imposter-ui/tests/run.rs` and the layout lint's Run states.

- **History has one detail header and one tab row.** The header puts the method, URL
  with full hover text, status badge, time, size and check counts beside Restore as draft
  and the Copy redacted cURL icon. The Body, Headers, Tests, Request body and Request headers
  tabs share one row with the active viewer's tools. Event streams keep their Events tab,
  and tabs that need more room move into the row's overflow menu. This combines the two
  levels of summaries and navigation that made it hard to see which detail was active.
  - The filter keeps a Current request only chip beside the text field. The placeholder is
    "Filter" and History's query syntax lives in the tooltip and accessible description,
    leaving room for the chip as the window narrows. The footer shows
    the retained execution count and size beside the paging chevrons. Page ranges and
    retention limits move to its tooltip, and errors and empty states remain visible.

- **History opens a headless result or report** through “Open result file…” or the
  palette. It shows the command, target, environment, run ID, revision and outcome.
  Reports choose a step to view the same request, response and verdicts; a skipped
  step shows its reason. The file is read on the bridge with the import size limit.
  Restore and Copy as curl stay unavailable because the file holds redacted evidence.
  Why: someone can explain a failure without reconstructing a run or reading logs.
  The History result tests open files written by the real CLI.

