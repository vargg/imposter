use std::ops::Range;
use std::sync::Arc;

use egui::accesskit::{Action, ActionData, ActionRequest, TreeId};
use egui::text::CCursorRange;
use egui::text_selection::text_cursor_state::{ccursor_next_word, ccursor_previous_word};
use egui::{Event, EventFilter, Galley, Id, ImeEvent, Key, Modifiers, Ui};

use super::{Projection, Selection, State, layout};
use crate::json_typing::{self, Input};
use crate::viewer;
use crate::widgets::{HIGHLIGHT_LIMIT, VarUi};

const FILTER: EventFilter = EventFilter {
    tab: true,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: false,
};

pub(super) fn handle(
    ui: &Ui,
    id: Id,
    text: &mut String,
    state: &mut State,
    galley: &mut Arc<Galley>,
    wrap: f32,
    vars: &VarUi,
) -> bool {
    let focused = ui.memory(|mem| mem.has_focus(id));
    if focused {
        ui.memory_mut(|mem| mem.set_focus_lock_filter(id, FILTER));
    } else {
        state.preedit.clear();
    }
    let events = if focused {
        ui.input(|i| i.filtered_events(&FILTER))
    } else {
        // Assistive technology can set a field without focusing it.
        ui.input(|i| {
            i.events
                .iter()
                .filter(|event| set_value(event, id).is_some())
                .cloned()
                .collect()
        })
    };
    let now = ui.input(|i| i.time);
    if focused || !events.is_empty() || state.undo.is_in_flux() {
        state.undo.feed_state(now, &state.undo_point(text));
    }
    let mut changed = false;
    for event in &events {
        let update = handle_event(ui, id, text, state, galley, event);
        if update == Update::None {
            continue;
        }
        changed |= update == Update::Text;
        *galley = layout(ui, state, wrap, vars);
    }
    if changed {
        state.undo.feed_state(now, &state.undo_point(text));
    }
    changed
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Update {
    None,
    Display,
    Text,
}

fn set_value(event: &Event, id: Id) -> Option<&str> {
    let Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_node,
        target_tree: TreeId::ROOT,
        data: Some(ActionData::Value(value)),
    }) = event
    else {
        return None;
    };
    (*target_node == id.accesskit_id()).then_some(value)
}

fn handle_event(
    ui: &Ui,
    id: Id,
    text: &mut String,
    state: &mut State,
    galley: &Galley,
    event: &Event,
) -> Update {
    if let Some(value) = set_value(event, id) {
        return replace(text, state, 0..text.len(), value);
    }
    let selection = state.selection;
    let mut cursor = state.projection().cursors(selection);
    if cursor.on_event(ui.os(), event, galley, id) {
        state.selection = state.projection().selection(cursor);
        return Update::None;
    }
    let range = selection.range();
    match event {
        Event::Copy | Event::Cut if !range.is_empty() => {
            ui.copy_text(text[range.clone()].to_owned());
            if *event == Event::Cut {
                return replace(text, state, range, "");
            }
        }
        Event::Text(value) if !value.is_empty() && value != "\n" && value != "\r" => {
            if let Some(c) = single_typing_character(value) {
                return type_key(text, state, Input::Char(c), value);
            }
            return replace(text, state, range, value);
        }
        Event::Paste(value) if !value.is_empty() => {
            if text.trim().is_empty() {
                let mut pasted = text.clone();
                pasted.replace_range(range.clone(), value);
                if let Some(formatted) = viewer::format_json_body(&pasted) {
                    return replace(text, state, 0..text.len(), &formatted);
                }
            }
            return replace(text, state, range, value);
        }
        Event::AccessKitActionRequest(ActionRequest {
            action: Action::ReplaceSelectedText,
            target_node,
            target_tree: TreeId::ROOT,
            data: Some(ActionData::Value(value)),
        }) if *target_node == id.accesskit_id() => {
            return replace(text, state, range, value);
        }
        Event::Key {
            key,
            modifiers,
            pressed: true,
            ..
        } => {
            return keyboard(ui, text, state, galley, cursor, *key, *modifiers);
        }
        Event::Ime(event) if ui.memory(|mem| mem.owns_ime_events(id)) => {
            return ime(text, state, event, cursor);
        }
        _ => {}
    }
    Update::None
}

fn single_typing_character(text: &str) -> Option<char> {
    match text.as_bytes() {
        [c @ (b'{' | b'[' | b'}' | b']' | b'"')] => Some(char::from(*c)),
        _ => None,
    }
}

fn type_key(text: &mut String, state: &mut State, input: Input, plain: &str) -> Update {
    let range = state.selection.range();
    if text.len() <= HIGHLIGHT_LIMIT
        && let Some(edit) = json_typing::assisted(text, range.clone(), input)
    {
        let changed = *text != edit.text;
        let mut selection = Selection::caret(edit.selection.end);
        selection.anchor = edit.selection.start;
        state.apply(text, edit.text, selection);
        return if changed { Update::Text } else { Update::None };
    }
    replace(text, state, range, plain)
}

fn replace(text: &mut String, state: &mut State, range: Range<usize>, replacement: &str) -> Update {
    let changed = &text[range.clone()] != replacement;
    if changed {
        state.replace(text, range, replacement);
        Update::Text
    } else {
        state.selection = Selection::caret(range.end);
        Update::None
    }
}

fn keyboard(
    ui: &Ui,
    text: &mut String,
    state: &mut State,
    galley: &Galley,
    cursor: CCursorRange,
    key: Key,
    modifiers: Modifiers,
) -> Update {
    let undo = key == Key::Z && modifiers.matches_logically(Modifiers::COMMAND);
    let redo = (key == Key::Z
        && modifiers.matches_logically(Modifiers::COMMAND | Modifiers::SHIFT))
        || (key == Key::Y && modifiers.matches_logically(Modifiers::COMMAND));
    if undo || redo {
        let point = state.undo_point(text);
        let restored = if redo {
            state.undo.redo(&point)
        } else {
            state.undo.undo(&point)
        };
        if let Some(restored) = restored.cloned() {
            state.preedit.clear();
            // The previous caret may be inside a fold opened after this edit.
            state.apply(text, restored.text, restored.selection);
            for at in [restored.selection.head, restored.selection.anchor] {
                state.unfold(at..at.saturating_add(1));
            }
            state.selection = restored.selection;
            return Update::Text;
        }
        return Update::None;
    }
    if key == Key::Enter && !modifiers.alt && !modifiers.command && !modifiers.ctrl {
        return if modifiers.shift {
            replace(text, state, state.selection.range(), "\n")
        } else {
            type_key(text, state, Input::Enter, "\n")
        };
    }
    if key == Key::Tab {
        return indent(text, state, modifiers.shift);
    }
    if key == Key::Delete && modifiers.shift && ui.os() == egui::os::OperatingSystem::Windows {
        return Update::None;
    }
    let Some(deletion) = Deletion::from_key(key, modifiers) else {
        return Update::None;
    };
    let range = deletion.range(galley, cursor, state.projection());
    if cursor.is_empty() && state.unfold(range.clone()) {
        return Update::Display;
    }
    if key == Key::Backspace
        && modifiers.is_none()
        && text.len() <= HIGHLIGHT_LIMIT
        && let Some(edit) = json_typing::assisted(text, state.selection.range(), Input::Backspace)
    {
        state.apply(text, edit.text, Selection::caret(edit.selection.end));
        return Update::Text;
    }
    replace(text, state, range, "")
}

fn indent(text: &mut String, state: &mut State, backwards: bool) -> Update {
    let range = state.selection.range();
    if !backwards {
        return replace(text, state, range, "\t");
    }
    let line = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let indent = if text[line..].starts_with('\t') {
        1
    } else {
        text[line..]
            .bytes()
            .take(4)
            .take_while(|&c| c == b' ')
            .count()
    };
    if indent == 0 {
        return Update::None;
    }
    let mut updated = text.clone();
    updated.replace_range(line..line + indent, "");
    let shift = |at: usize| at - indent.min(at - line);
    let selection = Selection {
        head: shift(state.selection.head),
        anchor: shift(state.selection.anchor),
        ..state.selection
    };
    state.apply(text, updated, selection);
    Update::Text
}

struct Deletion {
    backwards: bool,
    unit: DeleteUnit,
}

enum DeleteUnit {
    Character,
    Word,
    Paragraph,
}

impl Deletion {
    fn from_key(key: Key, modifiers: Modifiers) -> Option<Self> {
        let backwards = match key {
            Key::Backspace => true,
            Key::Delete => false,
            Key::H | Key::U | Key::W if modifiers.ctrl => true,
            Key::K if modifiers.ctrl => false,
            _ => return None,
        };
        let unit = match key {
            Key::K | Key::U => DeleteUnit::Paragraph,
            Key::W => DeleteUnit::Word,
            Key::H => DeleteUnit::Character,
            _ if modifiers.mac_cmd => DeleteUnit::Paragraph,
            _ if modifiers.alt || modifiers.ctrl => DeleteUnit::Word,
            _ => DeleteUnit::Character,
        };
        Some(Self { backwards, unit })
    }

    fn range(self, galley: &Galley, cursor: CCursorRange, display: &Projection) -> Range<usize> {
        let [start, end] = cursor.sorted_cursors();
        if start.index != end.index {
            return display.source_cursor(start)..display.source_cursor(end);
        }
        let other = match (self.unit, self.backwards) {
            (DeleteUnit::Character, true) => galley.cursor_left_one_character(&start),
            (DeleteUnit::Character, false) => galley.cursor_right_one_character(&end),
            (DeleteUnit::Word, true) => ccursor_previous_word(&display.text, start),
            (DeleteUnit::Word, false) => ccursor_next_word(&display.text, end),
            (DeleteUnit::Paragraph, true) => {
                let at = galley.cursor_begin_of_paragraph(&start);
                if at == start {
                    galley.cursor_left_one_character(&start)
                } else {
                    at
                }
            }
            (DeleteUnit::Paragraph, false) => {
                let at = galley.cursor_end_of_paragraph(&end);
                if at == end {
                    galley.cursor_right_one_character(&end)
                } else {
                    at
                }
            }
        };
        let point = display.source_cursor(start);
        let other = display.source_cursor(other);
        point.min(other)..point.max(other)
    }
}

fn ime(text: &mut String, state: &mut State, event: &ImeEvent, cursor: CCursorRange) -> Update {
    match event {
        ImeEvent::Preedit { text, .. } => state.preedit.clone_from(text),
        ImeEvent::Commit(value) => {
            let composing = !state.preedit.is_empty();
            state.preedit.clear();
            if (composing || !value.is_empty()) && value != "\n" && value != "\r" {
                return replace(text, state, state.selection.range(), value);
            }
        }
        ImeEvent::DeleteSurrounding {
            before_chars,
            after_chars,
        } => {
            let [start, end] = cursor.sorted_cursors();
            let display = state.projection();
            let from = display.source_cursor(start - *before_chars);
            let to = display.source_cursor(end + *after_chars);
            let selected = state.selection.range();
            if state.unfold(from..selected.start) | state.unfold(selected.end..to) {
                return Update::Display;
            }
            let mut updated = text.clone();
            updated.replace_range(selected.end..to, "");
            updated.replace_range(from..selected.start, "");
            let skipped = selected.start - from;
            let selection = Selection {
                head: state.selection.head - skipped,
                anchor: state.selection.anchor - skipped,
                ..state.selection
            };
            if *text != updated {
                state.apply(text, updated, selection);
                return Update::Text;
            }
        }
        #[expect(deprecated)] // older platform integrations still send these notifications
        ImeEvent::Enabled | ImeEvent::Disabled => state.preedit.clear(),
    }
    Update::None
}
