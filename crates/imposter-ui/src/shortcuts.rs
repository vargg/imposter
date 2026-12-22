//! Application keyboard shortcuts. [`ALL`] is the one list: [`handle`] runs the ones the app
//! owns before any widget draws, the shortcut sheet shows every entry, and a test keeps the
//! README table equal to it. `COMMAND` is Cmd on macOS and Ctrl elsewhere. Find, the
//! inspector and Esc stay with the widgets they act on.

use egui::{Key, KeyboardShortcut, Modifiers};

use crate::app::{Action, Screen, State};
use crate::dialogs::{Dialog, NamePurpose};
use crate::palette::{Mode, Palette, Step};
use crate::tree::NodeId;

const fn key(modifiers: Modifiers, key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(modifiers, key)
}

const COMMAND_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);
const CTRL_SHIFT: Modifiers = Modifiers::CTRL.plus(Modifiers::SHIFT);

pub const SEND: KeyboardShortcut = key(Modifiers::COMMAND, Key::Enter);
/// Send as "Run", where many tools put it.
pub const SEND_ALT: KeyboardShortcut = key(Modifiers::COMMAND, Key::R);
pub const SAVE: KeyboardShortcut = key(Modifiers::COMMAND, Key::S);
pub const NEW: KeyboardShortcut = key(Modifiers::COMMAND, Key::N);
pub const FIND: KeyboardShortcut = key(Modifiers::COMMAND, Key::F);
pub const INSPECT: KeyboardShortcut = key(Modifiers::ALT, Key::Enter);
pub const ESCAPE: KeyboardShortcut = key(Modifiers::NONE, Key::Escape);
pub const FOCUS_URL: KeyboardShortcut = key(Modifiers::COMMAND, Key::L);
pub const FORMAT_BODY: KeyboardShortcut = key(COMMAND_SHIFT, Key::F);
pub const DUPLICATE: KeyboardShortcut = key(Modifiers::COMMAND, Key::D);
pub const RENAME: KeyboardShortcut = key(Modifiers::NONE, Key::F2);
/// F2 needs Fn on most Mac keyboards; Yaak's alternative.
pub const RENAME_ALT: KeyboardShortcut = key(CTRL_SHIFT, Key::R);
pub const SETTINGS: KeyboardShortcut = key(Modifiers::COMMAND, Key::Comma);
pub const SIDEBAR: KeyboardShortcut = key(Modifiers::COMMAND, Key::B);
pub const SHORTCUTS: KeyboardShortcut = key(COMMAND_SHIFT, Key::Slash);
pub const PALETTE: KeyboardShortcut = key(COMMAND_SHIFT, Key::P);
pub const RECENT: KeyboardShortcut = key(Modifiers::COMMAND, Key::P);
/// The real Ctrl key on every platform, as in editors and browsers.
pub const SWITCH_BACK: KeyboardShortcut = key(Modifiers::CTRL, Key::Tab);
pub const SWITCH_FORWARD: KeyboardShortcut = key(CTRL_SHIFT, Key::Tab);
/// As in editors' "move line"; ignored while a text field has focus, where Alt+arrows move
/// the cursor.
pub const MOVE_UP: KeyboardShortcut = key(Modifiers::ALT, Key::ArrowUp);
pub const MOVE_DOWN: KeyboardShortcut = key(Modifiers::ALT, Key::ArrowDown);

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Send,
    Save,
    New,
    FocusUrl,
    FormatBody,
    Duplicate,
    Rename,
    Settings,
    ToggleSidebar,
    Shortcuts,
    Palette,
    Recent,
    SwitchBack,
    SwitchForward,
    MoveUp,
    MoveDown,
    /// Handled by the viewer under the pointer.
    Find,
    /// Handled by the focused variable field.
    Inspect,
    /// Handled by the inspector, find bar or suggestion list that is open.
    Close,
}

impl Command {
    /// Whether [`handle`] runs it; the others belong to widgets.
    pub const fn is_global(self) -> bool {
        !matches!(self, Self::Find | Self::Inspect | Self::Close)
    }
}

/// Where a shortcut is listed on the shortcut sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Navigate,
    Send,
    Edit,
    View,
}

impl Group {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Navigate, "Navigate"),
        (Self::Send, "Send"),
        (Self::Edit, "Edit"),
        (Self::View, "View"),
    ];
}

#[derive(Debug, Clone, Copy)]
pub struct Shortcut {
    pub keys: &'static [KeyboardShortcut],
    pub command: Command,
    pub description: &'static str,
    pub group: Group,
}

pub const ALL: &[Shortcut] = &[
    Shortcut {
        keys: &[PALETTE],
        command: Command::Palette,
        description: "Command palette: actions, requests and environments",
        group: Group::Navigate,
    },
    Shortcut {
        keys: &[RECENT],
        command: Command::Recent,
        description: "Find a request, recent ones first",
        group: Group::Navigate,
    },
    Shortcut {
        keys: &[SWITCH_BACK],
        command: Command::SwitchBack,
        description: "Back to the previous request; hold Ctrl and press Tab to go further",
        group: Group::Navigate,
    },
    Shortcut {
        keys: &[SWITCH_FORWARD],
        command: Command::SwitchForward,
        description: "Step through recent requests from the oldest",
        group: Group::Navigate,
    },
    Shortcut {
        keys: &[SEND, SEND_ALT],
        command: Command::Send,
        description: "Send (or cancel the running request)",
        group: Group::Send,
    },
    Shortcut {
        keys: &[SAVE],
        command: Command::Save,
        description: "Save the current screen (request, variables, mocks or settings)",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[NEW],
        command: Command::New,
        description: "New request (a new collection when there is none)",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[DUPLICATE],
        command: Command::Duplicate,
        description: "Duplicate the open request",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[RENAME, RENAME_ALT],
        command: Command::Rename,
        description: "Rename the open request",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[MOVE_UP],
        command: Command::MoveUp,
        description: "Move the selected request or folder up among its siblings",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[MOVE_DOWN],
        command: Command::MoveDown,
        description: "Move the selected request or folder down among its siblings",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[FOCUS_URL],
        command: Command::FocusUrl,
        description: "Select the request URL",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[FORMAT_BODY],
        command: Command::FormatBody,
        description: "Format the JSON body",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[SIDEBAR],
        command: Command::ToggleSidebar,
        description: "Show or hide the collections sidebar",
        group: Group::View,
    },
    Shortcut {
        keys: &[SETTINGS],
        command: Command::Settings,
        description: "Open Settings",
        group: Group::Navigate,
    },
    Shortcut {
        keys: &[SHORTCUTS],
        command: Command::Shortcuts,
        description: "Show keyboard shortcuts",
        group: Group::View,
    },
    Shortcut {
        keys: &[FIND],
        command: Command::Find,
        description: "Find in the focused pane or the pane under the pointer",
        group: Group::View,
    },
    Shortcut {
        keys: &[INSPECT],
        command: Command::Inspect,
        description: "Inspect the variable at the cursor",
        group: Group::Edit,
    },
    Shortcut {
        keys: &[ESCAPE],
        command: Command::Close,
        description: "Close the inspector, find bar or suggestions",
        group: Group::View,
    },
];

/// `label (shortcut)` for hover texts, in the platform's notation.
pub fn hint(ctx: &egui::Context, label: &str, shortcut: &KeyboardShortcut) -> String {
    let joiner = if ctx.os().is_mac() { "" } else { "+" };
    format!("{label} ({})", keys(ctx, shortcut).join(joiner))
}

/// The keys of `shortcut` one by one, as keyboards print them: "Ctrl", "Shift", "/", or on
/// a Mac "⇧", "⌘", "/". egui's names ("Slash", "Comma", "Escape") had to be translated.
pub fn keys(ctx: &egui::Context, shortcut: &KeyboardShortcut) -> Vec<&'static str> {
    let m = shortcut.modifiers;
    let command = m.command || m.mac_cmd;
    // In the order each platform writes them.
    let modifiers: [(bool, &str); 4] = if ctx.os().is_mac() {
        [(m.ctrl, "⌃"), (m.alt, "⌥"), (m.shift, "⇧"), (command, "⌘")]
    } else {
        [
            (m.ctrl || command, "Ctrl"),
            (m.alt, "Alt"),
            (m.shift, "Shift"),
            (false, ""),
        ]
    };
    let mut keys: Vec<&'static str> = modifiers
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name)
        .collect();
    keys.push(key_name(shortcut.logical_key));
    keys
}

fn key_name(key: Key) -> &'static str {
    match key {
        Key::Escape => "Esc",
        // egui's own symbols are triangles ("⏶"); keyboards print arrows.
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        other => other.symbol_or_name(),
    }
}

/// How many modifiers a shortcut needs: egui ignores extra Shift and Alt when matching, so
/// `Ctrl+Shift+R` must be consumed before `Cmd/Ctrl+R`.
fn specificity(shortcut: KeyboardShortcut) -> usize {
    let m = shortcut.modifiers;
    [m.alt, m.shift, m.ctrl, m.command || m.mac_cmd]
        .into_iter()
        .filter(|on| *on)
        .count()
}

pub(crate) fn text_field_focused(ctx: &egui::Context) -> bool {
    // Any focused widget wants the keyboard in egui's terms; only text fields keep an edit state.
    ctx.memory(egui::Memory::focused)
        .is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
}

const FIND_ROUTING: &str = "find routing";

#[derive(Clone, Default)]
struct FindRouting {
    screen: Option<Screen>,
    areas: Vec<(egui::Id, egui::Rect)>,
    requested: Option<egui::Id>,
}

/// Resolve once, before the first pane can consume the shortcut. Geometry from the
/// previous frame lets a focused pane win even when it draws after the hovered pane.
pub(crate) fn begin_find(ctx: &egui::Context, screen: Screen, enabled: bool) {
    let mut routing = ctx.data_mut(|data| {
        data.remove_temp::<FindRouting>(egui::Id::unique(FIND_ROUTING))
            .unwrap_or_default()
    });
    routing.requested = None;
    if enabled
        && routing.screen == Some(screen)
        && !routing.areas.is_empty()
        && ctx.input_mut(|i| i.consume_shortcut(&FIND))
    {
        let focused = ctx
            .memory(egui::Memory::focused)
            .and_then(|id| ctx.read_response(id))
            .map(|response| response.rect.center());
        let area_at = |point| {
            routing
                .areas
                .iter()
                .rev()
                .find(|(_, area)| area.contains(point))
        };
        routing.requested = focused
            .and_then(area_at)
            .or_else(|| ctx.pointer_hover_pos().and_then(area_at))
            .or_else(|| routing.areas.last())
            .map(|(id, _)| *id);
    }
    routing.areas.clear();
    routing.screen = enabled.then_some(screen);
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(FIND_ROUTING), routing));
}

pub(crate) fn find_in(ui: &egui::Ui, label: &str, area: egui::Rect) -> bool {
    let id = ui.make_persistent_id(("find target", label));
    ui.ctx().data_mut(|data| {
        let routing = data.get_temp_mut_or_default::<FindRouting>(egui::Id::unique(FIND_ROUTING));
        if routing.screen.is_some() {
            routing.areas.push((id, area.intersect(ui.clip_rect())));
        }
        routing.requested == Some(id)
    })
}

/// The app-owned shortcuts pressed this frame, consumed most specific first.
fn pressed(ctx: &egui::Context) -> Vec<Command> {
    // Alt+arrows belong to a focused text field, which moves its cursor with them.
    let typing = text_field_focused(ctx);
    let mut keys: Vec<(KeyboardShortcut, Command)> = ALL
        .iter()
        .filter(|s| s.command.is_global())
        .filter(|s| !(typing && matches!(s.command, Command::MoveUp | Command::MoveDown)))
        .flat_map(|s| s.keys.iter().map(move |k| (*k, s.command)))
        .collect();
    keys.sort_by_key(|(k, _)| std::cmp::Reverse(specificity(*k)));
    let mut fired = Vec::new();
    ctx.input_mut(|i| {
        for (shortcut, command) in keys {
            if i.consume_shortcut(&shortcut) && !fired.contains(&command) {
                fired.push(command);
            }
        }
    });
    fired
}

/// Turn this frame's shortcuts into actions. Nothing applies while a dialog is open.
pub fn handle(state: &mut State, ctx: &egui::Context) {
    if state.dialog.is_some() {
        return;
    }
    for command in pressed(ctx) {
        run(state, command);
    }
}

pub(crate) fn run(state: &mut State, command: Command) {
    let requests = state.screen == Screen::Requests;
    let open = state.editor.as_ref().and_then(|p| p.editor.id());
    match command {
        Command::Save if state.screen != Screen::History => state.actions.push(Action::Save),
        Command::Send if requests && state.editor.is_some() => state.actions.push(Action::Send),
        Command::New if requests => state.actions.push(Action::Prompt(new_dialog(state))),
        Command::Duplicate if requests => {
            if let Some(id) = open {
                state.actions.push(Action::DuplicateRequest(id));
            }
        }
        Command::Rename if requests => {
            if let Some((id, name)) = state
                .editor
                .as_ref()
                .and_then(|p| Some((p.editor.id()?, p.editor.name().to_owned())))
            {
                state.actions.push(Action::Prompt(Dialog::name(
                    "Rename",
                    "Name:",
                    &name,
                    NamePurpose::Rename(NodeId::Request(id)),
                )));
            }
        }
        Command::MoveUp | Command::MoveDown if requests && state.sidebar_filter.is_empty() => {
            let Some(node) = state.selected else { return };
            let Some(place) = state.tree.as_ref().and_then(|t| t.place_of(node)) else {
                return;
            };
            let index = match command {
                Command::MoveUp => place.up(),
                _ => place.down(),
            };
            if let Some(index) = index {
                state.actions.push(Action::Move {
                    node,
                    target: place.parent,
                    index,
                });
            }
        }
        Command::FocusUrl if requests && state.editor.is_some() => state.focus_url = true,
        Command::FormatBody if requests && state.editor.is_some() => {
            state.actions.push(Action::FormatBody);
        }
        Command::ToggleSidebar if requests => {
            state.layout.sidebar_visible = !state.layout.sidebar_visible;
        }
        Command::Settings => state.actions.push(Action::Screen(Screen::Settings)),
        Command::Shortcuts => state.actions.push(Action::Prompt(Dialog::Shortcuts)),
        Command::Palette | Command::Recent | Command::SwitchBack | Command::SwitchForward => {
            let palette = match command {
                Command::Palette => Palette::open(state, Mode::All),
                Command::Recent => Palette::open(state, Mode::Requests),
                Command::SwitchBack => Palette::switcher(state, Step::Back),
                _ => Palette::switcher(state, Step::Forward),
            };
            state
                .actions
                .push(Action::Prompt(Dialog::Palette(Box::new(palette))));
        }
        _ => {}
    }
}

pub fn new_dialog(state: &State) -> Dialog {
    if state.collection.is_some() {
        Dialog::name(
            "New Request",
            "Name:",
            "",
            NamePurpose::NewRequest {
                folder: crate::workspace::selected_folder(state),
            },
        )
    } else {
        Dialog::name("New Collection", "Name:", "", NamePurpose::NewCollection)
    }
}

/// A shortcut in the README's notation, the same on every platform: `Cmd/Ctrl+Shift+/`.
pub fn notation(shortcut: &KeyboardShortcut) -> String {
    let m = shortcut.modifiers;
    let mut parts: Vec<&str> = Vec::new();
    if m.command || m.mac_cmd {
        parts.push("Cmd/Ctrl");
    }
    if m.ctrl {
        parts.push("Ctrl");
    }
    if m.alt {
        parts.push("Alt");
    }
    if m.shift {
        parts.push("Shift");
    }
    parts.push(key_name(shortcut.logical_key));
    parts.join("+")
}

/// The README's shortcut table rows, generated from [`ALL`].
pub fn readme_rows() -> Vec<String> {
    ALL.iter()
        .map(|s| {
            let keys: Vec<String> = s.keys.iter().map(notation).collect();
            format!("| {} | {} |", keys.join(", "), s.description)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_written_as_keyboards_print_them() {
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        let sheet = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Slash);
        assert_eq!(keys(&ctx, &sheet), ["Ctrl", "Shift", "/"]);
        assert_eq!(keys(&ctx, &ESCAPE), ["Esc"]);
        assert_eq!(hint(&ctx, "Sheet", &sheet), "Sheet (Ctrl+Shift+/)");
        ctx.set_os(egui::os::OperatingSystem::Mac);
        assert_eq!(keys(&ctx, &sheet), ["⇧", "⌘", "/"]);
        assert_eq!(hint(&ctx, "Sheet", &sheet), "Sheet (⇧⌘/)");
    }

    #[test]
    fn no_two_commands_share_keys() {
        let keys: Vec<String> = ALL
            .iter()
            .flat_map(|s| s.keys.iter().map(notation))
            .collect();
        let mut unique = keys.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "{keys:?}");
    }

    #[test]
    fn the_readme_lists_exactly_these_shortcuts() {
        let readme = include_str!("../../../README.md");
        let table: Vec<String> = readme
            .lines()
            .skip_while(|l| !l.starts_with("| Shortcut | Action |"))
            .skip(2)
            .take_while(|l| l.starts_with('|'))
            .map(str::to_owned)
            .collect();
        assert_eq!(table, readme_rows());
    }

    #[test]
    fn notation_is_platform_neutral() {
        assert_eq!(notation(&SHORTCUTS), "Cmd/Ctrl+Shift+/");
        assert_eq!(notation(&RENAME_ALT), "Ctrl+Shift+R");
        assert_eq!(notation(&ESCAPE), "Esc");
        assert_eq!(notation(&SETTINGS), "Cmd/Ctrl+,");
    }

    #[test]
    fn more_modifiers_are_consumed_first() {
        assert!(specificity(RENAME_ALT) > specificity(SEND_ALT));
        assert!(specificity(SHORTCUTS) > specificity(FIND));
    }
}
