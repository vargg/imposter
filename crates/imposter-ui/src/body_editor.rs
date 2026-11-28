//! The request JSON body is edited in source coordinates. Its folded view only controls
//! what egui lays out and where its cursor can land.

mod input;
mod projection;

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use egui::text_selection::{TextCursorState, accesskit_text, text_cursor_state, visuals};
use egui::util::undoer::Undoer;
use egui::{FontId, Galley, Id, Pos2, Rect, Response, Sense, Ui, WidgetInfo, pos2, vec2};

use crate::highlight;
use crate::icons::Icon;
use crate::theme::palette;
use crate::widgets::{
    self, HIGHLIGHT_LIMIT, VarUi, VariableEdit, VariableField, ViewerState, name,
};
use projection::{Document, Fold, Projection};

const LABEL: &str = "Request body";
const HINT: &str = "Enter request body (JSON, XML, etc.)";
const GUTTER: f32 = 20.0;
const PAD: f32 = 5.0;

#[derive(Clone, Copy, Default, PartialEq)]
struct Selection {
    head: usize,
    anchor: usize,
    prefer_next_row: bool,
    horizontal_position: Option<f32>,
}

impl Selection {
    fn caret(at: usize) -> Self {
        Self {
            head: at,
            anchor: at,
            prefer_next_row: true,
            horizontal_position: None,
        }
    }

    fn range(self) -> Range<usize> {
        self.head.min(self.anchor)..self.head.max(self.anchor)
    }
}

#[derive(Clone)]
struct UndoPoint {
    selection: Selection,
    text: String,
}

impl PartialEq for UndoPoint {
    fn eq(&self, other: &Self) -> bool {
        // Moving the caret and folding change neither the undo groups nor the redo stack.
        self.text == other.text
    }
}

#[derive(Default)]
pub(crate) struct State {
    document: Option<Document>,
    projection: Option<Projection>,
    collapsed: BTreeSet<usize>,
    selection: Selection,
    pointer: TextCursorState,
    undo: Undoer<UndoPoint>,
    preedit: String,
    pub find: ViewerState,
}

impl State {
    pub fn sync(&mut self, text: &str) {
        if self.document.as_ref().is_none_or(|doc| doc.source != text) {
            *self = Self {
                document: Some(Document::new(text)),
                selection: Selection::caret(text.len()),
                ..Self::default()
            };
        }
    }

    pub fn formatted(&self) -> Option<&Result<String, serde_json::Error>> {
        self.document.as_ref().map(|doc| &doc.formatted)
    }

    pub fn can_collapse_all(&self) -> bool {
        self.document.as_ref().is_some_and(|doc| {
            doc.folds
                .iter()
                .any(|fold| doc.values[fold.value].depth > 0)
        })
    }

    pub fn has_collapsed_folds(&self) -> bool {
        !self.collapsed.is_empty()
    }

    pub fn collapse_all(&mut self) {
        if let Some(document) = &self.document {
            self.collapsed = document
                .folds
                .iter()
                .filter_map(|fold| {
                    (document.values[fold.value].depth > 0).then_some(fold.inside.start)
                })
                .collect();
            self.folds_changed();
        }
    }

    pub fn expand_all(&mut self) {
        self.collapsed.clear();
        self.folds_changed();
    }

    pub fn format(&mut self, text: &mut String) -> bool {
        self.sync(text);
        let Some(Ok(formatted)) = self.formatted() else {
            return false;
        };
        if *formatted == *text {
            return false;
        }
        let formatted = formatted.clone();
        self.undo.add_undo(&self.undo_point(text));
        self.expand_all();
        let at = formatted.floor_char_boundary(self.selection.head);
        self.apply(text, formatted, Selection::caret(at));
        self.undo.add_undo(&self.undo_point(text));
        true
    }

    fn toggle(&mut self, start: usize) {
        if !self.collapsed.remove(&start) {
            self.collapsed.insert(start);
        }
        self.folds_changed();
    }

    fn unfold(&mut self, range: Range<usize>) -> bool {
        let old_count = self.collapsed.len();
        if let Some(doc) = &self.document {
            for fold in &doc.folds {
                if fold.inside.start < range.end && range.start < fold.inside.end {
                    self.collapsed.remove(&fold.inside.start);
                }
            }
        }
        let changed = self.collapsed.len() != old_count;
        if changed {
            self.folds_changed();
        }
        changed
    }

    fn folds_changed(&mut self) {
        self.projection = None;
        self.pointer = TextCursorState::default();
        if let Some(doc) = &self.document {
            let selection = self.selection.range();
            for fold in &doc.folds {
                let hides = |at| fold.inside.start < at && at < fold.inside.end;
                if self.collapsed.contains(&fold.inside.start)
                    && (hides(selection.start) || hides(selection.end))
                {
                    self.selection = Selection::caret(fold.inside.start);
                    break;
                }
            }
        }
    }

    fn projection(&mut self) -> &Projection {
        let document = self
            .document
            .as_ref()
            .expect("the body is synced before layout");
        self.projection.get_or_insert_with(|| {
            Projection::new(&document.source, &document.folds, &self.collapsed)
        })
    }

    fn apply(&mut self, text: &mut String, updated: String, selection: Selection) {
        self.selection = selection;
        if *text == updated {
            return;
        }
        let document = Document::new(&updated);
        if let Some(previous) = &self.document {
            projection::retain_folds(previous, &document, &mut self.collapsed);
        }
        self.document = Some(document);
        self.find.invalidate_search();
        *text = updated;
        self.folds_changed();
    }

    fn replace(&mut self, text: &mut String, range: Range<usize>, replacement: &str) {
        let at = range.start + replacement.len();
        let mut updated = text.clone();
        updated.replace_range(range, replacement);
        self.apply(text, updated, Selection::caret(at));
    }

    fn undo_point(&self, text: &str) -> UndoPoint {
        UndoPoint {
            selection: self.selection,
            text: text.to_owned(),
        }
    }
}

impl Projection {
    fn cursor_at(&self, source: usize) -> CCursor {
        CCursor::new(
            text_cursor_state::char_index_from_byte_index(
                &self.text,
                egui::text::ByteIndex(self.display_at(source)),
            )
            .0,
        )
    }

    fn source_cursor(&self, cursor: CCursor) -> usize {
        let at = text_cursor_state::byte_index_from_char_index(&self.text, cursor.index);
        self.source_at(at.0)
    }

    fn cursors(&self, selection: Selection) -> CCursorRange {
        CCursorRange {
            primary: CCursor {
                prefer_next_row: selection.prefer_next_row,
                ..self.cursor_at(selection.head)
            },
            secondary: self.cursor_at(selection.anchor),
            h_pos: selection.horizontal_position,
        }
    }

    fn selection(&self, range: CCursorRange) -> Selection {
        Selection {
            head: self.source_cursor(range.primary),
            anchor: self.source_cursor(range.secondary),
            prefer_next_row: range.primary.prefer_next_row,
            horizontal_position: range.h_pos,
        }
    }
}

pub(crate) fn show(ui: &mut Ui, text: &mut String, state: &mut State, vars: &mut VarUi) -> bool {
    let id = ui.make_persistent_id("json request body");
    if (ui.memory(|m| m.has_focus(id)) || ui.rect_contains_pointer(ui.available_rect_before_wrap()))
        && ui.input_mut(|i| i.consume_shortcut(&crate::shortcuts::FIND))
    {
        state.find.open_find();
    }
    state.find.show_find(ui, text, "Find in request body");
    let reveal = state.find.take_match_to_reveal();
    if reveal.is_some()
        && let Some(found) = state.find.current_match().cloned()
    {
        state.unfold(found);
    }
    let fill = ui.available_height();
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(fill)
        .min_scrolled_height(fill)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            widgets::scroll_view_bounds(ui);
            editor(ui, text, state, vars, id, fill, reveal)
        })
        .inner
}

fn layout(ui: &Ui, state: &mut State, wrap: f32, vars: &VarUi) -> Arc<Galley> {
    let font = FontId::monospace(13.0);
    let large = state
        .document
        .as_ref()
        .is_some_and(|doc| doc.source.len() > HIGHLIGHT_LIMIT);
    let found = state.find.current_match().cloned();
    let display = state.projection();
    let text = &display.text;
    let mut job = if large {
        egui::text::LayoutJob::simple(text.clone(), font, palette().text, wrap)
    } else {
        widgets::variable_job(text, &highlight::json(text), &font, wrap, vars.snapshot)
    };
    if !large {
        for fold in &display.hidden {
            // The ellipsis sits between two punctuation spans.
            if let Ok(index) = job
                .sections
                .binary_search_by_key(&fold.display.start, |s| s.byte_range.start.0)
                && job.sections[index].byte_range.end.0 == fold.display.end
            {
                job.sections[index].format.color = palette().text_muted;
            }
        }
    }
    if let Some(found) = found {
        widgets::mark(
            &mut job,
            display.display_at(found.start)..display.display_at(found.end),
            palette().accent.gamma_multiply(0.6),
        );
    }
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

fn editor(
    ui: &mut Ui,
    text: &mut String,
    state: &mut State,
    vars: &mut VarUi,
    id: Id,
    fill: f32,
    reveal: Option<usize>,
) -> bool {
    let width = ui.available_width();
    let wrap = (width - GUTTER - 2.0 * PAD).max(1.0);
    let mut galley = layout(ui, state, wrap, vars);
    let (_, rect) = ui.allocate_space(vec2(width, (galley.size().y + 2.0 * PAD).max(fill)));
    let origin = rect.min + vec2(GUTTER + PAD, PAD);
    let edit_rect = Rect::from_min_max(pos2(rect.left() + GUTTER, rect.top()), rect.max);
    let mut response = ui.interact(edit_rect, id, Sense::click_and_drag());
    // egui and app shortcuts recognize an editable field by the presence of this state.
    if egui::TextEdit::load_state(ui.ctx(), id).is_none() {
        egui::TextEdit::store_state(ui.ctx(), id, egui::text_edit::TextEditState::default());
    }
    let variable_edit = VariableEdit::read(ui, id);
    let selection_before = state.selection;
    state.handle_pointer(ui, &response, origin, &galley);
    let changed = input::handle(ui, id, text, state, &mut galley, wrap, vars);
    if changed {
        response.mark_changed();
        ui.request_repaint();
    }
    let field = VariableField {
        response: &response,
        cursor: Some(state.selection.head),
        single_line: false,
        password: false,
        width,
    };
    if let Some((completed, at)) = variable_edit.show(ui, vars, text, field, |byte| {
        galley
            .pos_from_cursor(
                state
                    .projection
                    .as_ref()
                    .map_or_else(CCursor::default, |p| p.cursor_at(byte)),
            )
            .left_bottom()
            + origin.to_vec2()
    }) {
        state.apply(text, completed, Selection::caret(at));
        state
            .undo
            .feed_state(ui.input(|i| i.time), &state.undo_point(text));
        response.mark_changed();
        galley = layout(ui, state, wrap, vars);
        ui.request_repaint();
    }
    let row = FontId::monospace(13.0);
    let row_height = ui.fonts_mut(|f| f.row_height(&row));
    let selection = state.selection;
    let cursors = state.projection().cursors(selection);
    let caret = text_cursor_state::cursor_rect(&galley, &cursors.primary, row_height)
        .translate(origin.to_vec2());
    if let Some(byte) = reveal {
        let at = state.projection().cursor_at(byte.min(text.len()));
        ui.scroll_to_rect(
            galley.pos_from_cursor(at).translate(origin.to_vec2()),
            Some(egui::Align::Center),
        );
    } else if response.has_focus() && (response.changed() || selection_before != state.selection) {
        ui.scroll_to_rect(caret, None);
    }
    paint(ui, state, &response, rect, origin, caret, &galley, cursors);
    accessible(ui, text, &response, origin, &galley, cursors);
    row_menu(state, &response, origin, &galley);
    if let Some(at) = gutter(ui, state, id, rect, origin, &galley) {
        state.toggle(at);
        if ui.memory(|m| m.had_focus_last_frame(id)) && ui.input(|i| i.pointer.primary_clicked()) {
            response.request_focus();
        }
        ui.request_repaint();
    }
    if text.len() > HIGHLIGHT_LIMIT {
        response
            .clone()
            .on_hover_text("Large body: highlighting is off");
    }
    response.changed()
}

impl State {
    fn handle_pointer(&mut self, ui: &Ui, response: &Response, origin: Pos2, galley: &Galley) {
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let selection = self.selection;
        let range = self.projection().cursors(selection);
        if self.pointer.char_range() != Some(range) {
            self.pointer.set_char_range(Some(range));
        }
        let at = galley.cursor_from_pos(pointer - origin);
        if self
            .pointer
            .pointer_interaction(ui, response, at, galley, response.dragged())
            && let Some(range) = self.pointer.char_range()
        {
            self.selection = self.projection().selection(range);
            response.request_focus();
            if !self.preedit.is_empty() {
                self.preedit.clear();
                ui.memory_mut(egui::Memory::interrupt_ime);
            }
        }
    }
}

#[expect(clippy::too_many_arguments)] // drawing uses the field, galley and its positioned caret
fn paint(
    ui: &Ui,
    state: &State,
    response: &Response,
    frame: Rect,
    origin: Pos2,
    caret: Rect,
    galley: &Arc<Galley>,
    cursors: CCursorRange,
) {
    let focused = response.has_focus();
    let painter = ui.painter();
    let colors = palette();
    let stroke = if focused {
        colors.accent
    } else {
        colors.border
    };
    painter.rect(
        frame,
        4.0,
        colors.input,
        (1.0, stroke),
        egui::StrokeKind::Inside,
    );
    let mut galley = galley.clone();
    if focused {
        visuals::paint_text_selection(&mut galley, ui.visuals(), &cursors, None);
    }
    if galley.text().is_empty() {
        painter.text(
            origin,
            egui::Align2::LEFT_TOP,
            HINT,
            FontId::monospace(13.0),
            colors.text_muted,
        );
    } else {
        painter.galley(origin, galley, colors.text);
    }
    if !focused {
        return;
    }
    visuals::paint_cursor_end(painter, ui.visuals(), caret);
    if !state.preedit.is_empty() {
        let font = FontId::monospace(13.0);
        let galley = painter.layout_no_wrap(state.preedit.clone(), font, colors.text);
        let area = Rect::from_min_size(caret.left_top(), galley.size());
        painter.rect_filled(area, 0.0, colors.input);
        painter.galley(area.min, galley, colors.text);
        painter.hline(area.x_range(), area.bottom(), (1.0, colors.accent));
    }
    if ui.memory(|mem| mem.owns_ime_events(response.id)) {
        let to_global = ui
            .ctx()
            .layer_transform_to_global(ui.layer_id())
            .unwrap_or_default();
        ui.output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: to_global * response.rect.intersect(ui.clip_rect()),
                cursor_rect: to_global * caret,
                should_interrupt_composition: false,
            });
        });
    }
}

fn accessible(
    ui: &Ui,
    text: &str,
    response: &Response,
    origin: Pos2,
    galley: &Galley,
    cursors: CCursorRange,
) {
    response.widget_info(|| WidgetInfo::text_edit(ui.is_enabled(), text, text, HINT));
    name(response, LABEL);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        use egui::accesskit::{Action, Role};
        node.set_role(Role::MultilineTextInput);
        node.add_action(Action::SetValue);
        node.add_action(Action::ReplaceSelectedText);
        node.add_action(Action::SetTextSelection);
    });
    accesskit_text::update_accesskit_for_text_widget(
        ui.ctx(),
        response.id,
        Some(cursors),
        egui::emath::TSTransform::from_translation(origin.to_vec2()),
        galley,
    );
}

fn row_menu(state: &State, response: &Response, origin: Pos2, galley: &Galley) {
    let Some(document) = &state.document else {
        return;
    };
    let Some(display) = &state.projection else {
        return;
    };
    if document.values.is_empty() {
        return;
    }
    // Hold the row's source position while the popup is open.
    let key = response.id.with("body row menu");
    let pointer_at = || {
        response
            .interact_pointer_pos()
            .map_or(state.selection.head, |pos| {
                display.source_cursor(galley.cursor_from_pos(pos - origin))
            })
    };
    if response.secondary_clicked() {
        response
            .ctx
            .data_mut(|data| data.insert_temp(key, pointer_at()));
    }
    response.context_menu(|ui| {
        let at = response
            .ctx
            .data(|data| data.get_temp::<usize>(key))
            .unwrap_or(state.selection.head);
        let line = document.source[..document.source.floor_char_boundary(at)]
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let end = document.source[line..]
            .find('\n')
            .map_or(document.source.len(), |end| line + end);
        let target = document
            .value_at(at)
            .filter(|value| value.source.start >= line)
            .or_else(|| {
                document
                    .values
                    .iter()
                    .find(|value| (line..end).contains(&value.source.start))
            })
            .or_else(|| document.value_at(at));
        if let Some(value) = target {
            ui.label(&value.path);
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(value.path.clone());
                ui.close();
            }
            if ui.button("Copy value").clicked() {
                let raw = &document.source[value.source.clone()];
                let copied = serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.to_owned());
                ui.ctx().copy_text(copied);
                ui.close();
            }
        }
    });
}

fn gutter(
    ui: &mut Ui,
    state: &State,
    id: Id,
    frame: Rect,
    origin: Pos2,
    galley: &Galley,
) -> Option<usize> {
    let doc = state.document.as_ref()?;
    let display = state.projection.as_ref()?;
    if doc.folds.is_empty() {
        return None;
    }
    let clip = ui.clip_rect();
    let mut selected = None;
    let mut chars = display.text.char_indices();
    let visible_folds = doc.folds.iter().filter_map(|fold| {
        let opener = fold.inside.start - 1;
        let at = display.display_at(opener);
        (display.source_at(at) == opener).then_some((at, fold))
    });
    let mut visible_folds = visible_folds.peekable();
    for row in &galley.rows {
        let rect = row.rect().translate(origin.to_vec2());
        if rect.top() > clip.bottom() {
            break;
        }
        let count = row.glyphs.len() + usize::from(row.ends_with_newline);
        if count == 0 {
            continue;
        }
        let end = chars
            .nth(count - 1)
            .map_or(display.text.len(), |(at, c)| at + c.len_utf8());
        let mut group = Vec::new();
        while visible_folds.peek().is_some_and(|(at, _)| *at < end) {
            if let Some((_, fold)) = visible_folds.next()
                && rect.bottom() >= clip.top()
            {
                group.push(fold);
            }
        }
        if let Some(first) = group.first() {
            let target = Rect::from_min_max(
                pos2(frame.left(), rect.top()),
                pos2(frame.left() + GUTTER, rect.bottom()),
            );
            let response = ui.interact(
                target,
                id.with(("fold", first.inside.start)),
                Sense::click(),
            );
            if let Some(action) = fold_control(ui, state, doc, &response, &group) {
                selected = Some(action);
            }
        }
    }
    selected
}

fn fold_control(
    ui: &mut Ui,
    state: &State,
    doc: &Document,
    response: &Response,
    group: &[&Fold],
) -> Option<usize> {
    let open = |fold: &Fold| !state.collapsed.contains(&fold.inside.start);
    let label = |fold: &Fold| {
        let verb = if open(fold) { "Fold" } else { "Unfold" };
        format!("{verb} {}", doc.values[fold.value].path)
    };
    let [first, remaining @ ..] = group else {
        return None;
    };
    let (icon, accessible_label) = if remaining.is_empty() {
        let expanded = open(first);
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_expanded(expanded));
        (
            if expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            label(first),
        )
    } else {
        (Icon::More, "Folds on this line".to_owned())
    };
    response.widget_info(|| {
        WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible_label)
    });
    let color = if response.hovered() || response.has_focus() {
        palette().accent
    } else {
        palette().text_muted
    };
    widgets::paint_glyph(ui, icon, 13.0, response.rect.center(), color);
    if remaining.is_empty() {
        return response.clicked().then_some(first.inside.start);
    }
    let mut chosen = None;
    egui::Popup::menu(response).show(|ui| {
        for fold in group {
            if widgets::option(ui, false, label(fold)).clicked() {
                chosen = Some(fold.inside.start);
                ui.close();
            }
        }
    });
    chosen
}
