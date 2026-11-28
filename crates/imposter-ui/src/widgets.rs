//! Reusable widgets. Each returns whether the user changed anything, so the caller decides
//! what an edit means (dirty state, autosave, URL sync).

use std::ops::RangeInclusive;

use egui::text::LayoutJob;
use egui::{Color32, FontId, RichText, TextFormat, Ui};
use imposter_app::core::model::{
    ApiKeyIn, AuthKind, EnvColor, FormItem, FormKind, ParamItem, STANDARD_METHODS, is_method_token,
};
use imposter_app::core::settings::AppSettings;

use crate::editor::{
    AUTH_CHOICES, AuthForm, OPTION_GROUPS, OptionField, OptionsForm, Override, default_value,
};
use crate::highlight::{self, Spans};
use crate::icons::{self, Icon};
use crate::json_typing;
use crate::theme::{Tone, palette, token_color};
use crate::vars;
use crate::viewer::{self, Language};
use imposter_app::core::variables::Snapshot;

/// Shared action hierarchy. Labels use sentence case and remain the accessible name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Primary,
    Secondary,
    Ghost,
    Warning,
    Danger,
    DangerPrimary,
}

const BUTTON_PAD: f32 = 10.0;
const ICON_GAP: f32 = 6.0;
const CONTROL_RADIUS: u8 = 6;

/// A section title and its single add action share a row.
pub(crate) fn add_row_header(ui: &mut Ui, title: &str, action: &str, hint: Option<&str>) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let add = icons::button(ui, Icon::Plus, action, false).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let title = ui.label(crate::theme::section(title));
                if let Some(hint) = hint {
                    title.on_hover_text(hint);
                }
            });
            add
        })
        .inner
    })
    .inner
}

/// The right-hand actions are drawn from the edge inward, primary action first.
pub(crate) fn toolbar_row(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    toolbar_row_at_height(ui, crate::theme::spacing().control, left, right);
}

pub(crate) fn tool_columns<T>(
    ui: &mut Ui,
    state: &mut T,
    config: impl FnOnce(&mut Ui, &mut T),
    results: impl FnOnce(&mut Ui, &mut T),
) {
    let spacing = crate::theme::spacing();
    if ui.available_width() < 900.0 {
        config(ui, state);
        ui.add_space(spacing.md);
        results(ui, state);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = spacing.lg;
        let height = ui.available_height();
        let column = egui::Layout::top_down(egui::Align::Min);
        let config = ui.allocate_ui_with_layout(egui::vec2(320.0, height), column, |ui| {
            ui.set_width(320.0);
            config(ui, state);
        });
        let width = ui.available_width();
        let results = ui.allocate_ui_with_layout(egui::vec2(width, height), column, |ui| {
            ui.set_width(width);
            results(ui, state);
        });
        ui.painter().vline(
            config.response.rect.right() + spacing.lg / 2.0,
            config
                .response
                .rect
                .y_range()
                .union(results.response.rect.y_range()),
            egui::Stroke::new(1.0, palette().border),
        );
    });
}

pub(crate) fn toolbar_row_at_height(
    ui: &mut Ui,
    height: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    let spacing = crate::theme::spacing();
    let available = ui.available_rect_before_wrap();
    let row = egui::Rect::from_min_size(available.min, egui::vec2(available.width(), height));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(row)
            .layout(egui::Layout::right_to_left(egui::Align::Center))
            .accessibility_role(egui::Role::Toolbar),
        |ui| {
            ui.set_min_size(row.size());
            region_bounds(ui, row);
            ui.spacing_mut().item_spacing.x = spacing.sm;
            right(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), left);
        },
    );
    ui.add_space(spacing.sm);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(row.width(), 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, palette().field_border),
    );
    ui.add_space(spacing.sm);
}

/// egui provides automatic bounds for interactive widgets but omits them for container UIs.
pub(crate) fn region_bounds(ui: &Ui, rect: egui::Rect) {
    set_region_bounds(ui.ctx(), ui.unique_id(), rect);
}

pub(crate) fn set_region_bounds(ctx: &egui::Context, id: egui::Id, rect: egui::Rect) {
    ctx.accesskit_node_builder(id, |node| {
        node.set_bounds(egui::accesskit::Rect {
            x0: rect.left().into(),
            y0: rect.top().into(),
            x1: rect.right().into(),
            y1: rect.bottom().into(),
        });
    });
}

/// Scroll areas otherwise report unbounded content under fixed toolbars.
pub(crate) fn scroll_view_bounds(ui: &Ui) {
    region_bounds(ui, ui.clip_rect());
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(egui::Role::ScrollView);
        node.set_clips_children();
    });
}

/// The untruncated width of an action without a glyph.
pub(crate) fn action_width(ui: &Ui, label: &str) -> f32 {
    action_width_with_icon(ui, label, None)
}

pub(crate) fn action_width_with_icon(ui: &Ui, label: &str, icon: Option<Icon>) -> f32 {
    (control_text(ui, crate::theme::body(label), f32::INFINITY)
        .size()
        .x
        + icon.map_or(0.0, |_| 16.0 + ICON_GAP)
        + 2.0 * BUTTON_PAD)
        .max(24.0)
}

/// A fixed-height action with an optional leading icon, kept out of the text font.
pub fn button(ui: &mut Ui, variant: Variant, icon: Option<Icon>, label: &str) -> egui::Response {
    action_button(ui, variant, icon, label, None, None)
}

/// The request bar reserves an action slot before drawing its URL field.
pub(crate) fn request_bar_button(
    ui: &mut Ui,
    variant: Variant,
    label: &str,
    slot: egui::Vec2,
) -> egui::Response {
    action_button(ui, variant, None, label, None, Some(slot))
}

pub(crate) fn toggle_button(ui: &mut Ui, checked: &mut bool, label: &str) -> egui::Response {
    let response = action_button(ui, Variant::Secondary, None, label, Some(*checked), None);
    if response.clicked() {
        *checked = !*checked;
    }
    response
}

fn action_button(
    ui: &mut Ui,
    variant: Variant,
    icon: Option<Icon>,
    label: &str,
    selected: Option<bool>,
    slot: Option<egui::Vec2>,
) -> egui::Response {
    let icon_width = icon.map_or(0.0, |_| 16.0 + ICON_GAP);
    let galley = control_text(
        ui,
        crate::theme::body(label),
        slot.map_or_else(|| ui.available_width(), |size| size.x) - icon_width - 2.0 * BUTTON_PAD,
    );
    let elided = galley.elided;
    let size = egui::vec2(
        (galley.size().x + icon_width + 2.0 * BUTTON_PAD).max(24.0),
        crate::theme::spacing().control,
    );
    let (rect, response) = ui.allocate_exact_size(slot.unwrap_or(size), egui::Sense::click());
    response.widget_info(|| match selected {
        Some(on) => egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, label),
        None => egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label),
    });
    let p = palette();
    let (fill, color, edge) = if ui.is_enabled() {
        match variant {
            Variant::Primary => (p.accent, p.on_accent, p.accent),
            Variant::Secondary if selected == Some(true) => (p.selected, p.accent, p.field_border),
            Variant::Secondary => (p.input, p.text, p.field_border),
            Variant::Ghost => (Color32::TRANSPARENT, p.text_muted, Color32::TRANSPARENT),
            Variant::Warning => (p.input, p.warning, Color32::TRANSPARENT),
            Variant::Danger => (p.input, p.error, p.error),
            Variant::DangerPrimary => (p.error, p.on_accent, p.error),
        }
    } else {
        // The disabled Ui already fades its painter, so keep the stronger neutral text.
        (p.input, p.text, p.field_border)
    };
    if ui.is_rect_visible(rect) {
        let corners = if slot.is_some() {
            egui::CornerRadius {
                nw: 0,
                sw: 0,
                ne: CONTROL_RADIUS,
                se: CONTROL_RADIUS,
            }
        } else {
            CONTROL_RADIUS.into()
        };
        ui.painter().rect(
            rect,
            corners,
            fill,
            control_edge(&response, fill, edge),
            egui::StrokeKind::Inside,
        );
        let mut left = if slot.is_some() {
            rect.center().x - f32::midpoint(galley.size().x, icon_width)
        } else {
            rect.left() + BUTTON_PAD
        };
        if let Some(icon) = icon {
            paint_glyph(
                ui,
                icon,
                16.0,
                egui::pos2(left + 8.0, rect.center().y),
                color,
            );
            left += icon_width;
        }
        ui.painter().galley(
            egui::pos2(left, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    }
    if elided && slot.is_none() {
        response.on_hover_text(label)
    } else {
        response
    }
}

/// A rail destination uses the glyph and the rail's selection bar without a button frame.
pub fn rail_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    size: f32,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_selected(selected));
    let p = palette();
    let color = if selected {
        p.accent
    } else if response.hovered() || response.has_focus() {
        p.text
    } else {
        p.text_muted
    };
    paint_glyph(ui, icon, 16.0, rect.center(), color);
    if selected {
        selection_bar(
            ui,
            rect.translate(egui::vec2(ui.max_rect().left() - rect.left(), 0.0)),
        );
    }
    response
}

fn control_text(ui: &Ui, text: RichText, max_width: f32) -> std::sync::Arc<egui::Galley> {
    egui::WidgetText::from(text.color(Color32::PLACEHOLDER)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        max_width.max(0.0),
        egui::TextStyle::Button,
    )
}

fn control_edge(response: &egui::Response, fill: Color32, resting: Color32) -> egui::Stroke {
    let p = palette();
    if response.enabled() && response.has_focus() {
        let color = if fill == p.accent || fill == p.error {
            p.on_accent
        } else {
            p.accent
        };
        egui::Stroke::new(1.5, color)
    } else if response.hovered() || response.is_pointer_button_down_on() {
        egui::Stroke::new(1.0, p.text_muted)
    } else {
        egui::Stroke::new(1.0, resting)
    }
}

pub(crate) fn paint_glyph(ui: &Ui, icon: Icon, size: f32, center: egui::Pos2, color: Color32) {
    let galley = egui::WidgetText::from(icons::glyph_text(icon, size).color(Color32::PLACEHOLDER))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        );
    ui.painter()
        .galley(center - galley.size() / 2.0, galley, color);
}

/// All dropdowns share the same muted Phosphor caret at the box's trailing edge.
pub fn combo<'a>(id: impl egui::AsIdSalt) -> egui::ComboBox<'a> {
    egui::ComboBox::from_id_salt(id).icon(|ui, rect, _, _| {
        paint_glyph(
            ui,
            Icon::ChevronDown,
            14.0,
            rect.center(),
            palette().text_muted,
        );
    })
}

/// A toolbar picker reserves its slot even when the selected name is long.
pub(crate) fn toolbar_combo(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    width: f32,
    selected: impl Into<egui::WidgetText>,
    contents: impl FnOnce(&mut Ui),
) -> egui::Response {
    ui.allocate_ui_with_layout(
        egui::vec2(width, crate::theme::spacing().control),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            combo(id)
                .width(width)
                .truncate()
                .selected_text(selected)
                .show_ui(ui, contents)
                .response
        },
    )
    .inner
}

/// Painter for both collapsing headers and the sidebar's collapsing state.
pub fn collapsing_icon(ui: &mut Ui, openness: f32, response: &egui::Response) {
    let icon = if openness >= 0.5 {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    paint_glyph(ui, icon, 14.0, response.rect.center(), palette().text_muted);
}

/// A small drawn square within a full control-height target, with native checkbox semantics.
pub fn checkbox(ui: &mut Ui, checked: &mut bool, label: &str) -> egui::Response {
    let spacing = crate::theme::spacing();
    let leading = if label.is_empty() {
        24.0
    } else {
        24.0 + spacing.xs
    };
    let galley = egui::WidgetText::from(crate::theme::body(label).color(Color32::PLACEHOLDER))
        .into_galley(
            ui,
            Some(ui.wrap_mode()),
            (ui.available_width() - leading).max(0.0),
            egui::TextStyle::Body,
        );
    let size = egui::vec2(
        leading + galley.size().x,
        spacing.control.max(galley.size().y),
    );
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *checked, label)
    });
    if ui.is_rect_visible(rect) {
        let square = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 12.0, rect.center().y),
            egui::Vec2::splat(14.0),
        );
        let fill = if *checked && ui.is_enabled() {
            palette().accent
        } else {
            palette().input
        };
        ui.painter().rect(
            square,
            4,
            fill,
            control_edge(&response, fill, palette().field_border),
            egui::StrokeKind::Inside,
        );
        if *checked {
            let color = if ui.is_enabled() {
                palette().on_accent
            } else {
                palette().text_muted
            };
            paint_glyph(ui, Icon::Check, 12.0, square.center(), color);
        }
        ui.painter().galley(
            egui::pos2(
                rect.left() + leading,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            palette().text,
        );
    }
    response
}

/// An on/off setting with a full control-height target and checkbox semantics.
pub fn toggle(ui: &mut Ui, checked: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(
        egui::vec2(36.0, crate::theme::spacing().control),
        egui::Sense::click(),
    );
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *checked, "")
    });
    if ui.is_rect_visible(rect) {
        let p = palette();
        let (fill, knob, edge) = if !ui.is_enabled() {
            (p.input, p.text_muted, p.field_border)
        } else if *checked {
            (p.accent, p.on_accent, p.accent)
        } else {
            (p.input, p.text, p.field_border)
        };
        let track = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 18.0));
        ui.painter().rect(
            track,
            9,
            fill,
            control_edge(&response, fill, edge),
            egui::StrokeKind::Inside,
        );
        let x = if *checked {
            track.right() - 9.0
        } else {
            track.left() + 9.0
        };
        ui.painter()
            .circle_filled(egui::pos2(x, track.center().y), 5.0, knob);
    }
    response
}

struct Segment<'a, T> {
    value: T,
    label: &'a str,
    hint: Option<&'a str>,
    width: f32,
}

fn segment_width(ui: &Ui, label: &str, pad: f32, size: f32) -> f32 {
    let text = RichText::new(label).font(crate::theme::semibold(size));
    (text_width(ui, text) + 2.0 * pad).max(24.0)
}

/// Short choices share a single track; the response changes when a different segment is chosen.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    value: &mut T,
    options: &[(T, &str)],
) -> egui::Response {
    let size = crate::theme::BODY;
    let segments = equal_segments(ui, options, None);
    draw_segments(ui, id, value, &segments, BUTTON_PAD, size, None)
}

pub(crate) fn named_segments<T: PartialEq + Copy>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: &[(T, &str)],
    hint: Option<(&str, &str)>,
) -> egui::Response {
    let segments = equal_segments(ui, options, hint);
    let builder = egui::UiBuilder::new()
        .accessibility_role(egui::Role::Group)
        .accessibility_label(label);
    ui.scope_builder(builder, |ui| {
        let response = draw_segments(
            ui,
            label,
            value,
            &segments,
            BUTTON_PAD,
            crate::theme::BODY,
            Some(label),
        );
        region_bounds(ui, response.rect);
        response
    })
    .inner
}

fn equal_segments<'a, T: Copy>(
    ui: &Ui,
    options: &[(T, &'a str)],
    hint: Option<(&str, &'a str)>,
) -> Vec<Segment<'a, T>> {
    let width = options
        .iter()
        .map(|(_, label)| segment_width(ui, label, BUTTON_PAD, crate::theme::BODY))
        .fold(24.0, f32::max);
    options
        .iter()
        .map(|&(value, label)| Segment {
            value,
            label,
            hint: hint
                .filter(|(segment, _)| *segment == label)
                .map(|(_, text)| text),
            width,
        })
        .collect()
}

/// A named track with compact, label-sized segments and full names as hover text.
/// Returns false if the track would crowd the controls that follow it.
pub(crate) fn compact_segments<T: PartialEq + Copy>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: &[(T, &str, &str)],
    reserve: f32,
) -> bool {
    let pad = 3.0;
    let size = crate::theme::META;
    let segments: Vec<_> = options
        .iter()
        .map(|&(value, label, hint)| Segment {
            value,
            label,
            hint: Some(hint),
            width: segment_width(ui, label, pad, size),
        })
        .collect();
    let width: f32 = segments.iter().map(|segment| segment.width).sum();
    if width + reserve > ui.available_width() {
        return false;
    }
    let builder = egui::UiBuilder::new()
        .accessibility_role(egui::accesskit::Role::Group)
        .accessibility_label(label);
    ui.scope_builder(builder, |ui| {
        let response = draw_segments(ui, label, value, &segments, pad, size, None);
        region_bounds(ui, response.rect);
    });
    true
}

fn draw_segments<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    value: &mut T,
    segments: &[Segment<'_, T>],
    pad: f32,
    size: f32,
    group: Option<&str>,
) -> egui::Response {
    let id = ui.make_persistent_id(id);
    let total: f32 = segments.iter().map(|segment| segment.width).sum();
    let available = ui.available_width().max(0.0);
    let (rect, mut response) = ui.allocate_exact_size(
        egui::vec2(total.min(available), crate::theme::spacing().control),
        egui::Sense::hover(),
    );
    if segments.is_empty() {
        return response;
    }
    let p = palette();
    ui.painter().rect(
        rect,
        CONTROL_RADIUS,
        p.input,
        egui::Stroke::new(1.0, p.field_border),
        egui::StrokeKind::Inside,
    );
    let scale = rect.width() / total;
    let mut left = rect.left();
    let mut items = Vec::with_capacity(segments.len());
    for (index, option) in segments.iter().enumerate() {
        let segment = egui::Rect::from_min_size(
            egui::pos2(left, rect.top()),
            egui::vec2(option.width * scale, rect.height()),
        );
        left = segment.right();
        let item = ui.interact(segment, id.with(index), egui::Sense::click());
        if item.clicked() && *value != option.value {
            *value = option.value;
            response.mark_changed();
        }
        items.push(item);
    }
    // Resolve the click before painting so the previous segment clears in the same frame.
    let selected_font = crate::theme::semibold(size);
    for (item, option) in items.into_iter().zip(segments) {
        let selected = *value == option.value;
        item.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, option.label)
        });
        if let Some(group) = group {
            name(&item, &format!("{group}: {}", option.label));
        }
        if let Some(hint) = option.hint {
            item.ctx
                .accesskit_node_builder(item.id, |node| node.set_description(hint));
        }
        let (fill, color) = if selected && ui.is_enabled() {
            (p.selected, p.accent)
        } else {
            (Color32::TRANSPARENT, p.text_muted)
        };
        let segment = item.rect;
        let inset = segment.shrink2(egui::vec2(1.0_f32.min(segment.width() / 2.0), 1.0));
        ui.painter().rect(
            inset,
            CONTROL_RADIUS - 1,
            fill,
            control_edge(&item, fill, Color32::TRANSPARENT),
            egui::StrokeKind::Inside,
        );
        let mut text = RichText::new(option.label).size(size);
        if selected {
            text = text.font(selected_font.clone());
        }
        let galley = control_text(ui, text, segment.width() - 2.0 * pad);
        if let Some(hint) = option.hint.or(galley.elided.then_some(option.label)) {
            item.on_hover_text(hint);
        }
        // Clip to each segment as well as the parent, including under very narrow constraints.
        ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(inset))
            .galley(segment.center() - galley.size() / 2.0, galley, color);
    }
    response
}

pub(crate) const HELP_SIZE: f32 = 24.0;

/// Quiet help that is discoverable by pointer, keyboard and assistive technology.
pub fn help(ui: &mut Ui, text: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::Vec2::splat(HELP_SIZE),
        egui::Sense::focusable_noninteractive(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), "Help"));
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_description(text));
    paint_glyph(ui, Icon::Info, 13.0, rect.center(), palette().text_muted);
    if response.has_focus() {
        response.show_tooltip_ui(|ui| {
            ui.set_max_width(ui.spacing().tooltip_width);
            ui.label(text);
        });
        response
    } else {
        response.on_hover_text(text)
    }
}

/// A visible caption and its optional explanation, without another line of prose.
pub fn label_with_help(ui: &mut Ui, label: &str, explanation: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let gap = crate::theme::spacing().xs;
        ui.spacing_mut().item_spacing.x = gap;
        let width = ui.available_width() - HELP_SIZE - gap;
        let response = ui
            .scope(|ui| {
                ui.set_max_width(width.max(0.0));
                ui.add(egui::Label::new(crate::theme::body(label)).wrap())
            })
            .inner
            .on_hover_text(explanation);
        help(ui, explanation);
        response
    })
    .inner
}

/// Give a widget an accessible name when it has no visible label (screen readers, UI tests).
pub fn name(response: &egui::Response, label: &str) {
    let label = label.to_owned();
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_label(label));
}

pub(crate) fn describe(response: egui::Response, description: &str) -> egui::Response {
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_description(description));
    response.on_hover_text(description)
}

pub fn tone_text(text: impl Into<String>, tone: Tone) -> RichText {
    RichText::new(text.into()).color(palette().tone(tone))
}

pub(crate) fn status_glyph(ui: &mut Ui, icon: Icon, label: &str, tone: Tone) {
    let response = ui.label(icons::glyph_text(icon, 14.0).color(palette().tone(tone)));
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_value(label);
    });
    response.on_hover_text(label);
}

/// What a tab shows beside its name: "3", or a raised dot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabBadge {
    pub mark: Mark,
    pub tone: Tone,
    /// What it means, for screen readers: "3 in use".
    pub description: String,
}

impl TabBadge {
    pub(crate) fn count(count: usize) -> Option<Self> {
        (count > 0).then(|| Self {
            mark: Mark::Count(count),
            tone: Tone::Muted,
            description: format!("{count} in use"),
        })
    }

    pub(crate) fn set() -> Self {
        Self {
            mark: Mark::Dot,
            tone: Tone::Ok,
            description: "Set".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Count(usize),
    /// Checks that failed: "✗1". A red total read as that many failures.
    Failed(usize),
    /// The tab holds something.
    Dot,
}

/// Append `mark` to a tab's text. The dot is small and raised to the top of the line: a
/// muted "•" at mid-height read as a separator between tabs.
fn append_mark(job: &mut LayoutJob, mark: Mark, color: Color32) {
    let text = match mark {
        Mark::Count(total) => total.to_string(),
        Mark::Failed(failed) => format!("✗{failed}"),
        Mark::Dot => {
            job.append(
                "●",
                2.0,
                TextFormat {
                    font_id: FontId::proportional(DOT_SIZE),
                    color,
                    valign: egui::Align::TOP,
                    ..Default::default()
                },
            );
            return;
        }
    };
    job.append(
        &text,
        4.0,
        TextFormat {
            font_id: FontId::proportional(12.0),
            color,
            valign: egui::Align::Center,
            ..Default::default()
        },
    );
}

const DOT_SIZE: f32 = 7.0;

/// A tab's text: its name, muted or semibold accent when selected, then its badge, smaller.
fn tab_job(ui: &Ui, label: &str, selected: bool, badge: Option<&TabBadge>) -> LayoutJob {
    let (font, color) = if selected {
        (crate::theme::semibold(13.0), palette().accent)
    } else {
        (
            egui::TextStyle::Button.resolve(ui.style()),
            palette().text_muted,
        )
    };
    let mut job = LayoutJob::default();
    job.append(
        label,
        0.0,
        TextFormat {
            font_id: font,
            color,
            valign: egui::Align::Center,
            ..Default::default()
        },
    );
    if let Some(badge) = badge {
        append_mark(&mut job, badge.mark, palette().tone(badge.tone));
    }
    job
}

/// The "More" button's text: how many tabs it hides ("+2"), and a dot when one of them
/// holds something. A count, so it does not read as the tools' "⋯" beside it; without
/// one (`hidden` is `None` where it does not fit) only the dot and the chevron.
fn more_job(ui: &Ui, hidden: Option<usize>, held: Option<Tone>) -> LayoutJob {
    let mut job = LayoutJob::default();
    if let Some(hidden) = hidden {
        job.append(
            &format!("+{hidden}"),
            0.0,
            TextFormat {
                font_id: egui::TextStyle::Button.resolve(ui.style()),
                color: palette().text_muted,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
    }
    if let Some(tone) = held {
        append_mark(&mut job, Mark::Dot, palette().tone(tone));
    }
    job
}

/// The height of tabs and of menu buttons in their rows.
pub fn tab_height() -> f32 {
    crate::theme::spacing().control + 6.0
}

/// The width of `text` on one line.
pub fn text_width(ui: &Ui, text: RichText) -> f32 {
    egui::WidgetText::from(text)
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        )
        .size()
        .x
}

/// The width `text` takes on a button, padding included.
pub fn button_width(ui: &Ui, text: RichText) -> f32 {
    text_width(ui, text) + 2.0 * ui.spacing().button_padding.x
}

/// The width of a [`menu_text_button`] showing `text`.
pub fn menu_text_button_width(ui: &Ui, text: impl Into<egui::WidgetText>) -> f32 {
    let galley = text.into().into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    galley.size().x + 2.0 * ui.spacing().button_padding.x + CHEVRON
}

/// A tab: muted text, or semibold accent text with an underline when selected; no fill.
/// Hovering previews the underline in a neutral color; keyboard focus outlines the tab.
pub fn tab(ui: &mut Ui, selected: bool, label: &str) -> egui::Response {
    tab_with(ui, selected, label, None)
}

/// A [`tab`] with a badge after its name. Its accessible name stays the label; the badge
/// is its description.
pub fn tab_with(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    badge: Option<&TabBadge>,
) -> egui::Response {
    // Framed, so it keeps the button padding, but with nothing drawn: `frame(false)` drops
    // the padding too and runs the labels together.
    let response = ui.add(
        egui::Button::new(tab_job(ui, label, selected, badge))
            .fill(Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .min_size(egui::vec2(0.0, tab_height())),
    );
    describe_tab(&response, label, badge);
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_selected(selected));
    let underline = if selected {
        Some(palette().accent)
    } else if response.hovered() {
        Some(palette().text_muted)
    } else {
        None
    };
    tab_marks(ui, &response, underline);
    response
}

fn describe_tab(response: &egui::Response, label: &str, badge: Option<&TabBadge>) {
    name(response, label);
    if let Some(badge) = badge {
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.set_description(badge.description.clone());
        });
    }
}

/// A marker inset from a button's right corner, with room for one at each end.
pub fn corner_dot(ui: &Ui, rect: egui::Rect, vertical: egui::Align, tone: Tone) {
    let center = egui::pos2(
        rect.right() - 6.0,
        egui::lerp(
            (rect.top() + 6.0)..=(rect.bottom() - 6.0),
            vertical.to_factor(),
        ),
    );
    ui.painter()
        .circle_filled(center, DOT_SIZE / 2.0, palette().tone(tone));
}

/// A tab's underline in `color`, under its text, and the outline of keyboard focus.
fn tab_marks(ui: &Ui, response: &egui::Response, underline: Option<Color32>) {
    if let Some(color) = underline {
        // Under the text, which sits inside the button's padding.
        let rect = response
            .rect
            .shrink2(egui::vec2(ui.spacing().button_padding.x, 0.0));
        ui.painter().line_segment(
            [
                rect.left_bottom() + egui::vec2(0.0, -1.0),
                rect.right_bottom() + egui::vec2(0.0, -1.0),
            ],
            egui::Stroke::new(2.0, color),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            4.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
}

/// One tab of a [`tab_strip`].
pub struct TabSpec<'a, T> {
    pub value: T,
    pub label: &'a str,
    /// The accessible name, when the label alone is ambiguous (another tab has the same text).
    pub name: Option<&'a str>,
    pub badge: Option<TabBadge>,
}

impl<'a, T> TabSpec<'a, T> {
    pub fn new(value: T, label: &'a str) -> Self {
        Self {
            value,
            label,
            name: None,
            badge: None,
        }
    }

    #[must_use]
    pub fn badge(mut self, badge: Option<TabBadge>) -> Self {
        self.badge = badge;
        self
    }

    #[must_use]
    pub fn named(mut self, name: &'a str) -> Self {
        self.name = Some(name);
        self
    }
}

/// The primary tabs that fit, followed by the selected tab if it still needs a spot.
fn shown_tabs(
    widths: &[f32],
    primary: usize,
    selected: Option<usize>,
    available: f32,
    more: f32,
    gap: f32,
) -> Vec<usize> {
    let total: f32 = widths.iter().map(|w| w + gap).sum::<f32>() - gap;
    if primary == widths.len() && total <= available {
        return (0..widths.len()).collect();
    }
    let budget = available - more;
    let mut shown = Vec::new();
    let mut used = 0.0;
    for (i, width) in widths.iter().take(primary).enumerate() {
        if used + width + gap > budget {
            break;
        }
        shown.push(i);
        used += width + gap;
    }
    if let Some(selected) = selected.filter(|s| !shown.contains(s)) {
        while used + widths[selected] + gap > budget {
            let Some(last) = shown.pop() else { break };
            used -= widths[last] + gap;
        }
        shown.push(selected);
    }
    shown
}

const CHEVRON: f32 = 12.0;

/// A frameless button showing `text` and a chevron, named `label`, that opens a menu.
pub fn menu_text_button(
    ui: &mut Ui,
    text: impl Into<egui::WidgetText>,
    label: &str,
) -> egui::Response {
    // Plain text takes the painter's muted color below; a job keeps its own colors.
    let galley = text.into().into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let pad = ui.spacing().button_padding.x;
    let size = egui::vec2(galley.size().x + 2.0 * pad + CHEVRON, tab_height());
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let color = palette().text_muted;
        let text = egui::pos2(rect.left() + pad, rect.center().y - galley.size().y / 2.0);
        painter.galley(text, galley, color);
        let c = egui::pos2(rect.right() - pad - CHEVRON / 2.0 + 2.0, rect.center().y);
        painter.add(egui::Shape::convex_polygon(
            vec![
                c + egui::vec2(-4.0, -2.0),
                c + egui::vec2(4.0, -2.0),
                c + egui::vec2(0.0, 2.5),
            ],
            color,
            egui::Stroke::NONE,
        ));
    }
    tab_marks(
        ui,
        &response,
        response.hovered().then_some(palette().text_muted),
    );
    response
}

/// One row of tabs in a horizontal `ui`. Only the first `primary` tabs and the selected
/// tab qualify for the row. Other tabs, including primaries that do not fit after reserving
/// `reserve` points for tools, go into a "More" menu.
/// `more` names the menu button for screen readers. Returns whether the user chose a tab.
pub fn tab_strip<T: Copy + PartialEq>(
    ui: &mut Ui,
    tabs: &[TabSpec<'_, T>],
    selected: &mut T,
    primary: usize,
    reserve: f32,
    more: &str,
) -> bool {
    ui.scope(|ui| {
        // Frameless tabs need less padding than buttons: their labels stay 14 points apart.
        ui.spacing_mut().button_padding.x = TAB_PADDING;
        ui.spacing_mut().item_spacing.x = 2.0;
        tab_row(ui, tabs, selected, primary, reserve, more)
    })
    .inner
}

const TAB_PADDING: f32 = 6.0;

fn tab_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    tabs: &[TabSpec<'_, T>],
    selected: &mut T,
    primary: usize,
    reserve: f32,
    more: &str,
) -> bool {
    let current = tabs.iter().position(|tab| tab.value == *selected);
    let widths: Vec<f32> = tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| {
            let job = tab_job(ui, tab.label, Some(i) == current, tab.badge.as_ref());
            ui.fonts_mut(|fonts| fonts.layout_job(job)).size().x
                + 2.0 * ui.spacing().button_padding.x
        })
        .collect();
    // Measured at its widest: a one-digit count (rows have at most 9 tabs) and the dot.
    let wide = menu_text_button_width(ui, more_job(ui, Some(9), Some(Tone::Ok)));
    let gap = ui.spacing().item_spacing.x;
    let available = ui.available_width() - reserve;
    let mut shown = shown_tabs(&widths, primary, current, available, wide, gap);
    let used: f32 = shown.iter().map(|&i| widths[i] + gap).sum();
    // When even the selected tab leaves no room for the count, More drops it.
    let counted = shown.len() == tabs.len() || used + wide <= available;
    if !counted {
        let narrow = menu_text_button_width(ui, more_job(ui, None, Some(Tone::Ok)));
        shown = shown_tabs(&widths, primary, current, available, narrow, gap);
    }
    let mut chosen = None;
    for &i in &shown {
        let spec = &tabs[i];
        let response = tab_with(ui, Some(i) == current, spec.label, spec.badge.as_ref());
        if let Some(label) = spec.name {
            name(&response, label);
        }
        if response.clicked() {
            chosen = Some(spec.value);
        }
    }
    if shown.len() < tabs.len() {
        // Hidden tabs that hold something: the button says so, and names them.
        let hidden: Vec<&TabSpec<'_, T>> = tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| !shown.contains(i))
            .map(|(_, spec)| spec)
            .collect();
        let held: Vec<String> = hidden
            .iter()
            .filter_map(|spec| {
                let badge = spec.badge.as_ref()?;
                Some(format!("{}: {}", spec.label, badge.description))
            })
            .collect();
        let text = more_job(
            ui,
            counted.then_some(hidden.len()),
            (!held.is_empty()).then_some(Tone::Ok),
        );
        // The hover text is also what screen readers hear as its description.
        let hint = if held.is_empty() {
            "More tabs".to_owned()
        } else {
            format!("More tabs: {}", held.join(", "))
        };
        let button = menu_text_button(ui, text, more).on_hover_text(hint);
        egui::Popup::menu(&button).show(|ui| {
            for (i, spec) in tabs.iter().enumerate() {
                if shown.contains(&i) {
                    continue;
                }
                let item = option(
                    ui,
                    false,
                    tab_job(ui, spec.label, false, spec.badge.as_ref()),
                );
                describe_tab(&item, spec.name.unwrap_or(spec.label), spec.badge.as_ref());
                if item.clicked() {
                    chosen = Some(spec.value);
                    ui.close();
                }
            }
        });
    }
    match chosen {
        Some(value) if value != *selected => {
            *selected = value;
            true
        }
        _ => false,
    }
}

/// A choice in a menu or list: filled when selected or hovered, never outlined, so a selected
/// row looks the same everywhere (the theme outlines controls, and egui would outline it too).
pub fn option<'a>(ui: &mut Ui, selected: bool, atoms: impl egui::IntoAtoms<'a>) -> egui::Response {
    ui.add(egui::Button::selectable(selected, atoms).stroke(egui::Stroke::NONE))
}

/// A draggable tree choice fills its row and truncates its caption in place.
pub(crate) fn tree_option(ui: &mut Ui, selected: bool, text: LayoutJob) -> egui::Response {
    tree_option_with(ui, selected, text, None)
}

/// [`tree_option`] with `trailing` at the row's right end, where a long name never covers it.
pub(crate) fn tree_option_with(
    ui: &mut Ui,
    selected: bool,
    text: LayoutJob,
    trailing: Option<RichText>,
) -> egui::Response {
    let size = [ui.available_width(), crate::theme::spacing().row];
    let button = match trailing {
        Some(trailing) => egui::Button::selectable(selected, (text, egui::Atom::grow(), trailing)),
        None => egui::Button::selectable(selected, (text, egui::Atom::grow())),
    };
    ui.add_sized(
        size,
        button
            .stroke(egui::Stroke::NONE)
            .truncate()
            .sense(egui::Sense::click_and_drag()),
    )
}

/// The Variables and Settings lists share the workspace background and preferred width.
pub(crate) fn list_column(
    ui: &mut Ui,
    label: &'static str,
    preferred: Option<f32>,
) -> (Option<f32>, Ui) {
    let (min, max) = crate::layout::LIST_WIDTH;
    let width =
        preferred.unwrap_or_else(|| (ui.available_width() * 0.22).clamp(min, 192.0).round());
    let frame = egui::Frame::new()
        .fill(palette().background)
        .inner_margin(egui::Margin {
            top: 12,
            ..egui::Margin::ZERO
        });
    let (resized, list) = resizable_list_panel(ui, label, frame, width, min..=max);
    (resized.or(preferred), list)
}

pub(crate) fn scroll_list(ui: &mut Ui, draw: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            scroll_view_bounds(ui);
            draw(ui);
        });
}

fn list_group_builder(label: &str) -> egui::UiBuilder {
    egui::UiBuilder::new()
        .accessibility_role(egui::Role::Group)
        .accessibility_label(label)
}

pub(crate) fn list_group(ui: &mut Ui, label: &str, draw: impl FnOnce(&mut Ui)) -> egui::Id {
    ui.scope_builder(list_group_builder(label), |ui| {
        draw(ui);
        ui.unique_id()
    })
    .inner
}

pub(crate) fn resizable_list_panel(
    ui: &mut Ui,
    id: &'static str,
    frame: egui::Frame,
    width: f32,
    range: RangeInclusive<f32>,
) -> (Option<f32>, Ui) {
    // The caller owns the preference, so a panel's cache cannot hide a resize on
    // another screen or keep a width imposed by a narrow window.
    ui.ctx().data_mut(|data| {
        data.remove::<egui::panel::PanelState>(ui.make_persistent_id(id));
    });
    let panel = egui::Panel::left(id)
        .frame(frame)
        .resizable(true)
        .default_size(width)
        .size_range(range)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.new_child(list_group_builder(id))
        });
    let edge = panel.response.rect;
    set_region_bounds(ui.ctx(), panel.inner.unique_id(), edge);
    let center = edge.right_center();
    let near = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| (pos.x - center.x).abs() < 6.0 && edge.y_range().contains(pos.y));
    paint_split_grip(ui, center, true, near);
    let resized = edge.width().round();
    (
        ((resized - width).abs() >= 1.0).then_some(resized),
        panel.inner,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum ListIcon {
    Glyph(Icon),
    Status(Icon, Tone),
    Dot(Option<Color32>),
}

#[derive(Clone, Copy)]
pub(crate) enum ListEnd<'a> {
    None,
    Unsaved,
    Menu { name: &'a str, checked: bool },
}

/// The icon slot, caption and trailing controls keep their positions as hover and selection change.
pub(crate) fn list_row(
    ui: &mut Ui,
    label: &str,
    icon: ListIcon,
    selected: bool,
    end: ListEnd<'_>,
    hint: Option<&str>,
) -> (egui::Response, Option<egui::Response>) {
    let spacing = crate::theme::spacing();
    let (id, rect) = ui.allocate_space(egui::vec2(ui.available_width(), spacing.row));
    let mut target = rect;
    let reserved = match end {
        ListEnd::None => 0.0,
        ListEnd::Unsaved => spacing.sm,
        ListEnd::Menu { .. } => crate::theme::SECTION + spacing.xs,
    };
    if matches!(end, ListEnd::Menu { .. }) {
        target.max.x -= icons::size();
    }
    let response = ui.interact(target, id, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_selected(selected));
    let menu = if let ListEnd::Menu { name, .. } = end {
        let menu_rect = egui::Rect::from_min_max(target.right_top(), rect.right_bottom());
        let menu = ui.interact(menu_rect, id.with("menu"), egui::Sense::click());
        menu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
        Some(menu.on_hover_text(name))
    } else {
        None
    };

    let p = palette();
    let hovered = response.hovered() || menu.as_ref().is_some_and(egui::Response::hovered);
    let left = rect.left() + spacing.sm;
    let x = left + crate::theme::SECTION + spacing.sm;
    let caption_right = target.right() - spacing.sm - reserved;
    let galley = control_text(ui, crate::theme::body(label), caption_right - x);
    let elided = galley.elided;
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            p.selected
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 0, fill);
        if selected {
            selection_bar(ui, rect);
        }
        let y = rect.center().y;
        let center = egui::pos2(left + crate::theme::SECTION / 2.0, y);
        match icon {
            ListIcon::Glyph(glyph) => {
                paint_glyph(ui, glyph, crate::theme::SECTION, center, p.text_muted);
            }
            ListIcon::Status(icon, tone) => {
                paint_glyph(ui, icon, crate::theme::SECTION, center, p.tone(tone));
            }
            ListIcon::Dot(Some(color)) => {
                ui.painter().circle_filled(center, 4.0, color);
            }
            ListIcon::Dot(None) => {}
        }
        ui.painter()
            .galley(egui::pos2(x, y - galley.size().y / 2.0), galley, p.text);
        list_row_end(ui, rect, end, hovered, menu.as_ref());
        list_focus(ui, &response);
    }
    let response = if let Some(hint) = hint.or(elided.then_some(label)) {
        response.on_hover_text(hint)
    } else {
        response
    };
    (response, menu)
}

fn list_row_end(
    ui: &Ui,
    rect: egui::Rect,
    end: ListEnd<'_>,
    hovered: bool,
    menu: Option<&egui::Response>,
) {
    let p = palette();
    if matches!(end, ListEnd::Unsaved) {
        corner_dot(ui, rect, egui::Align::Min, Tone::Warning);
    }
    if let Some(menu) = menu {
        if let ListEnd::Menu { checked: true, .. } = end {
            let x = menu.rect.left() - crate::theme::spacing().sm - crate::theme::SECTION / 2.0;
            paint_glyph(
                ui,
                Icon::Check,
                crate::theme::SECTION,
                egui::pos2(x, rect.center().y),
                p.text_muted,
            );
        }
        if hovered || menu.has_focus() {
            let color = if menu.hovered() { p.text } else { p.text_muted };
            paint_glyph(ui, Icon::More, 16.0, menu.rect.center(), color);
            list_focus(ui, menu);
        }
    }
}

fn list_focus(ui: &Ui, response: &egui::Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            0,
            egui::Stroke::new(1.5, palette().accent),
            egui::StrokeKind::Inside,
        );
    }
}

/// A color's name as people say it.
pub const fn env_color_name(color: EnvColor) -> &'static str {
    match color {
        EnvColor::Red => "Red",
        EnvColor::Yellow => "Yellow",
        EnvColor::Green => "Green",
        EnvColor::Blue => "Blue",
        EnvColor::Purple => "Purple",
        EnvColor::Teal => "Teal",
        EnvColor::Pink => "Pink",
    }
}

pub(crate) fn production_badge(job: &mut LayoutJob, font: &FontId) {
    job.append(
        "PROD ",
        0.0,
        TextFormat::simple(crate::theme::semibold(font.size), palette().text),
    );
}

pub(crate) fn environment_name(name: &str, production: bool) -> std::borrow::Cow<'_, str> {
    if production {
        format!("PROD {name}").into()
    } else {
        name.into()
    }
}

pub(crate) fn describe_production(response: &egui::Response, production: bool) {
    if production {
        response
            .ctx
            .accesskit_node_builder(response.id, |node| node.set_description("Production"));
    }
}

/// An environment's name with its production badge and color dot when present.
pub fn env_text(
    name: &str,
    color: Option<EnvColor>,
    production: bool,
    font: FontId,
    text: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if production {
        production_badge(&mut job, &font);
    }
    if let Some(color) = color {
        job.append(
            "● ",
            0.0,
            TextFormat::simple(font.clone(), crate::theme::env_color(color)),
        );
    }
    job.append(name, 0.0, TextFormat::simple(font, text));
    job
}

/// An environment in a list: like [`env_text`], with the dot's room kept when it has no
/// color, so every name in the list starts at the same place.
pub fn env_option_text(
    name: &str,
    color: Option<EnvColor>,
    production: bool,
    font: FontId,
    text: Color32,
) -> LayoutJob {
    if color.is_some() {
        return env_text(name, color, production, font, text);
    }
    let mut job = LayoutJob::default();
    if production {
        production_badge(&mut job, &font);
    }
    job.append(
        "● ",
        0.0,
        TextFormat::simple(font.clone(), Color32::TRANSPARENT),
    );
    job.append(name, 0.0, TextFormat::simple(font, text));
    job
}

/// Swatches for an environment's color, including No color.
pub fn env_swatches(ui: &mut Ui, color: &mut Option<EnvColor>) {
    let side = crate::theme::spacing().control;
    ui.horizontal(|ui| {
        for choice in std::iter::once(None).chain(EnvColor::ALL.map(Some)) {
            let label = choice.map_or("No color", env_color_name);
            let selected = *color == choice;
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label)
            });
            let palette = palette();
            let painter = ui.painter();
            let center = rect.center();
            let radius = side * 0.32;
            if let Some(c) = choice {
                painter.circle_filled(center, radius, crate::theme::env_color(c));
            } else {
                // "No color": an empty circle, struck through.
                let stroke = egui::Stroke::new(1.5, palette.field_border);
                painter.circle_stroke(center, radius, stroke);
                let d = radius * std::f32::consts::FRAC_1_SQRT_2;
                painter.line_segment(
                    [center + egui::vec2(-d, d), center + egui::vec2(d, -d)],
                    stroke,
                );
            }
            if selected {
                painter.circle_stroke(center, side * 0.47, egui::Stroke::new(2.0, palette.text));
            } else if response.hovered() {
                painter.circle_stroke(
                    center,
                    side * 0.47,
                    egui::Stroke::new(1.0, palette.text_muted),
                );
            }
            if response.clicked() {
                *color = choice;
            }
            response.on_hover_text(label);
        }
    });
}

/// The grip in the middle of a split's `handle`: a short bar across the split, in the
/// control-edge color (≥3:1, so it can be found), the text color while `active`.
pub fn split_grip(ui: &Ui, handle: egui::Rect, vertical_split: bool, active: bool) {
    let edge = egui::Stroke::new(1.0, palette().field_border);
    if vertical_split {
        ui.painter()
            .vline(handle.center().x, handle.y_range(), edge);
    } else {
        ui.painter()
            .hline(handle.x_range(), handle.center().y, edge);
    }
    paint_split_grip(ui, handle.center(), vertical_split, active);
}

fn paint_split_grip(ui: &Ui, center: egui::Pos2, vertical_split: bool, active: bool) {
    let color = if active {
        palette().text_muted
    } else {
        palette().field_border
    };
    let size = if vertical_split {
        egui::vec2(3.0, GRIP_LENGTH)
    } else {
        egui::vec2(GRIP_LENGTH, 3.0)
    };
    ui.painter()
        .rect_filled(egui::Rect::from_center_size(center, size), 2.0, color);
}

/// The length of a split's grip.
pub const GRIP_LENGTH: f32 = 32.0;

/// Shortcuts drawn as key caps, with "or" between alternatives.
pub fn key_caps(ui: &mut Ui, keys: &[egui::KeyboardShortcut]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = KEY_CAPS_SPACING;
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                ui.label(tone_text("or", Tone::Muted).small());
            }
            let parts = crate::shortcuts::keys(ui.ctx(), key);
            let (rect, response) =
                ui.allocate_exact_size(caps_size(ui, &parts), egui::Sense::hover());
            paint_caps(ui, rect, &parts);
            let text = parts.join(" ");
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
        }
    });
}

const KEY_CAPS_SPACING: f32 = 6.0;

/// The width [`key_caps`] takes for `keys`.
pub fn key_caps_width(ui: &Ui, keys: &[egui::KeyboardShortcut]) -> f32 {
    let or = text_width(ui, RichText::new("or").small());
    let mut width = 0.0;
    for (i, key) in keys.iter().enumerate() {
        if i > 0 {
            width += 2.0 * KEY_CAPS_SPACING + or;
        }
        width += caps_size(ui, &crate::shortcuts::keys(ui.ctx(), key)).x;
    }
    width
}

/// The space between two keys of a chord and inside a key.
const CAP_GAP: f32 = 3.0;
const CAP_PADDING: f32 = 5.0;

fn cap_galleys(ui: &Ui, keys: &[&str]) -> Vec<std::sync::Arc<egui::Galley>> {
    keys.iter()
        .map(|key| {
            ui.fonts_mut(|fonts| {
                fonts.layout_no_wrap(
                    (*key).to_owned(),
                    egui::TextStyle::Monospace.resolve(ui.style()),
                    palette().text,
                )
            })
        })
        .collect()
}

/// The size of [`paint_caps`] for `keys`.
pub fn caps_size(ui: &Ui, keys: &[&str]) -> egui::Vec2 {
    let galleys = cap_galleys(ui, keys);
    let width = galleys
        .iter()
        .map(|galley| galley.size().x.max(galley.size().y) + 2.0 * CAP_PADDING + CAP_GAP)
        .sum::<f32>()
        - CAP_GAP;
    let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max) + 4.0;
    egui::vec2(width.max(0.0), height)
}

/// One key cap per key of a chord, from `rect`'s left and centred on it, so a chord reads
/// as keys pressed together and looks the same in the palette and the shortcut sheet.
pub fn paint_caps(ui: &Ui, rect: egui::Rect, keys: &[&str]) {
    let painter = ui.painter();
    let height = caps_size(ui, keys).y;
    let mut left = rect.left();
    for galley in cap_galleys(ui, keys) {
        // At least square, so "/" is not a sliver.
        let width = galley.size().x.max(galley.size().y) + 2.0 * CAP_PADDING;
        let cap = egui::Rect::from_min_size(
            egui::pos2(left, rect.center().y - height / 2.0),
            egui::vec2(width, height),
        );
        painter.rect(
            cap,
            4.0,
            palette().input,
            egui::Stroke::new(1.0, palette().field_border),
            egui::StrokeKind::Inside,
        );
        let at = cap.center() - galley.size() / 2.0;
        painter.galley(at, galley, palette().text);
        left = cap.right() + CAP_GAP;
    }
}

/// The marker beside a selected row: a bar on its left edge.
pub fn selection_bar(ui: &Ui, rect: egui::Rect) {
    let bar = egui::Rect::from_min_size(
        rect.left_top() + egui::vec2(0.0, 3.0),
        egui::vec2(2.0, rect.height() - 6.0),
    );
    ui.painter().rect_filled(bar, 1.0, palette().selected_bar);
}

pub fn badge(ui: &mut Ui, text: &str, tone: Tone) -> egui::Response {
    egui::Frame::new()
        .fill(palette().input)
        .stroke(egui::Stroke::new(1.0, palette().border))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            // A badge keeps its text on one line; the row around it wraps instead.
            ui.add(egui::Label::new(tone_text(text, tone).small().strong()).extend())
        })
        .inner
}

/// Variables for the editor's text fields this frame: what is defined, and the inspector.
pub struct VarUi<'a> {
    pub snapshot: Option<&'a Snapshot>,
    pub inspect: &'a mut Option<Inspection>,
}

/// An open variable inspector: explicit, so values never appear passively.
#[derive(Debug, Clone, PartialEq)]
pub struct Inspection {
    pub name: String,
    /// Opened from a password field: values stay hidden until revealed.
    pub masked: bool,
    pub anchor: egui::Pos2,
}

/// Completion popup state of one field, kept in egui memory.
/// Exists only while suggestions are open: from typing inside an unfinished `{{name` until
/// it is chosen, dismissed or the cursor leaves the token.
#[derive(Debug, Clone, Copy, Default)]
struct Completion {
    selected: usize,
    /// The popup's rect last frame, so clicking it does not count as leaving the field.
    rect: Option<egui::Rect>,
    /// The token's start and the cursor (bytes), kept for the frame in which pressing the
    /// popup has already taken focus from the field.
    token: (usize, usize),
}

fn char_to_byte(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Overlay `{{tokens}}` on highlighted spans: defined names in the accent color, unknown ones
/// in the error color on a red tint, both underlined. The tint tells them apart without
/// relying on hue: the two colors are equally bright. Only colors change, never the text.
pub fn variable_job(
    text: &str,
    spans: &Spans,
    font: &FontId,
    wrap: f32,
    snapshot: Option<&Snapshot>,
) -> LayoutJob {
    let mut job = spans_job(text, spans, font, wrap);
    for token in vars::tokens(text) {
        let defined = vars::resolves(snapshot, &token.name);
        let color = if defined {
            palette().accent
        } else {
            palette().error
        };
        restyle(&mut job, token.range, |format| {
            format.color = color;
            format.underline = egui::Stroke::new(1.0, color);
            if !defined {
                format.background = error_tint();
            }
        });
    }
    job
}

/// The horizontal padding inside a [`pill`].
pub const PILL_PADDING: i8 = 7;
/// How strongly a pill is tinted with its tone.
pub const PILL_TINT: f32 = 0.12;

/// A small rounded label tinted with its tone, for a status: "200 OK". It is at most
/// `max_width` wide; a longer text is cut, with all of it on hover.
pub fn pill(ui: &mut Ui, text: &str, tone: Tone, max_width: f32) -> egui::Response {
    let color = palette().tone(tone);
    let inner = (max_width - 2.0 * f32::from(PILL_PADDING)).max(24.0);
    egui::Frame::new()
        .fill(color.gamma_multiply(PILL_TINT))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(PILL_PADDING, 1))
        .show(ui, |ui| {
            ui.set_max_width(inner);
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .color(color)
                        .font(crate::theme::semibold(13.0)),
                )
                .truncate(),
            )
        })
        .inner
}

/// How strongly [`error_tint`] is tinted.
pub const ERROR_TINT: f32 = 0.12;

/// A faint red background: unknown `{{variables}}`, failed checks.
pub fn error_tint() -> Color32 {
    palette().error.gamma_multiply(ERROR_TINT)
}

/// A text field that marks `{{variables}}`, suggests names after `{{` and opens the inspector
/// when a token is clicked (or Alt+Enter is pressed on it).
pub fn var_edit(
    ui: &mut Ui,
    text: &mut String,
    label: &str,
    width: f32,
    password: bool,
    vars: &mut VarUi,
) -> egui::Response {
    var_edit_with(ui, text, label, width, password, vars, None)
}

/// [`var_edit`] showing `hint` in muted text while it is empty.
pub fn var_edit_hinted(
    ui: &mut Ui,
    text: &mut String,
    label: &str,
    width: f32,
    password: bool,
    vars: &mut VarUi,
    hint: &str,
) -> egui::Response {
    var_edit_with(ui, text, label, width, password, vars, Some((None, hint)))
}

/// The id of the variable field named `label` drawn next in `ui`.
pub fn var_edit_id(ui: &Ui, label: &str) -> egui::Id {
    ui.make_persistent_id(("variable field", label))
}

/// A paste into the focused field `id` that would replace all of `current` (empty, or all
/// of it selected) and that `accept` wants, taken out of this frame's input so the field
/// does not insert it.
pub fn take_whole_paste(
    ui: &Ui,
    id: egui::Id,
    current: &str,
    accept: impl Fn(&str) -> bool,
) -> Option<String> {
    let ctx = ui.ctx();
    if !ctx.memory(|m| m.has_focus(id)) {
        return None;
    }
    let all_selected = egui::TextEdit::load_state(ctx, id)
        .and_then(|state| state.cursor.char_range())
        .is_some_and(|range| {
            let [start, end] = range.sorted_cursors();
            let at = |chars: usize| egui::text::CCursor::new(chars).index;
            start.index == at(0) && end.index == at(current.chars().count())
        });
    if !current.is_empty() && !all_selected {
        return None;
    }
    ui.input_mut(|i| {
        let at = i
            .events
            .iter()
            .position(|e| matches!(e, egui::Event::Paste(text) if accept(text)))?;
        match i.events.remove(at) {
            egui::Event::Paste(text) => Some(text),
            _ => None,
        }
    })
}

fn var_edit_with(
    ui: &mut Ui,
    text: &mut String,
    label: &str,
    width: f32,
    password: bool,
    vars: &mut VarUi,
    // `Some(Some(json))` is the multi-line body editor; `Some(None)` a single line with a hint.
    hinted: Option<(Option<bool>, &str)>,
) -> egui::Response {
    let multiline = hinted.and_then(|(json, hint)| json.map(|json| (json, hint)));
    let hint = hinted.map(|(_, hint)| hint);
    let id = var_edit_id(ui, label);
    let variable_edit = VariableEdit::read(ui, id);

    let snapshot = vars.snapshot;
    let (font, body_json) = match multiline {
        Some((json, _)) => (FontId::monospace(13.0), json),
        // Fields with variables hold data (URLs, header values, paths): set in monospace.
        None => (egui::TextStyle::Monospace.resolve(ui.style()), false),
    };
    let single_line = multiline.is_none();
    let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap: f32| {
        // A single-line field scrolls sideways; wrapping would show its text on two lines.
        let wrap = if single_line { f32::INFINITY } else { wrap };
        let content = buffer.as_str();
        let spans = body_spans(content, body_json);
        let job = if content.len() <= HIGHLIGHT_LIMIT {
            variable_job(content, &spans, &font, wrap, snapshot)
        } else {
            spans_job(content, &spans, &font, wrap)
        };
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let fill = ui.available_height();
    let mut edit = match multiline {
        Some((_, hint)) => egui::TextEdit::multiline(text)
            .code_editor()
            .desired_rows(4)
            .min_size(egui::vec2(0.0, fill))
            .hint_text(hint),
        None => egui::TextEdit::singleline(text).hint_text(hint.unwrap_or_default()),
    }
    .id(id)
    .desired_width(width)
    .password(password);
    if single_line {
        // Centred in a field taller than its text, as the method and buttons beside it are.
        edit = edit.align(egui::Align2::LEFT_CENTER);
    }
    if !password {
        edit = edit.layouter(&mut layouter);
    }
    let output = edit.show(ui);
    let mut response = output.response.response;
    name(&response, label);
    let cursor = output
        .cursor_range
        .map(|range| char_to_byte(text, range.primary.index.0));
    let below = |byte: usize| {
        output
            .galley
            .pos_from_cursor(egui::text::CCursor::new(text[..byte].chars().count()))
            .left_bottom()
            + output.galley_pos.to_vec2()
    };
    let field = VariableField {
        response: &response,
        cursor,
        single_line,
        password,
        width,
    };
    if let Some((completed, at)) = variable_edit.show(ui, vars, text, field, below) {
        *text = completed;
        let mut edit_state = output.state;
        edit_state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(text[..at].chars().count()),
            )));
        edit_state.store(ui.ctx(), id);
        response.mark_changed();
    }
    response
}

pub(crate) struct VariableEdit {
    completion: Option<Completion>,
    hovering_popup: bool,
    step: i64,
    accept: bool,
    dismiss: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct VariableField<'a> {
    pub response: &'a egui::Response,
    pub cursor: Option<usize>,
    pub single_line: bool,
    pub password: bool,
    pub width: f32,
}

impl VariableEdit {
    pub fn read(ui: &Ui, id: egui::Id) -> Self {
        let ctx = ui.ctx().clone();
        let completion: Option<Completion> = ctx.data(|d| d.get_temp(id));
        // Not `rect_contains_pointer`: that is false whenever another layer (the popup) is on top.
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        let hovering_popup = completion
            .and_then(|c| c.rect)
            .zip(pointer)
            .is_some_and(|(rect, at)| rect.contains(at));
        let focused = ctx.memory(|m| m.has_focus(id));
        let (mut step, mut accept, mut dismiss) = (0_i64, false, false);
        if focused && completion.is_some() {
            ui.input_mut(|i| {
                step += i64::from(i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
                step -= i64::from(i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
                accept = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                dismiss = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            });
        }
        Self {
            completion,
            hovering_popup,
            step,
            accept,
            dismiss,
        }
    }

    pub fn show(
        self,
        ui: &Ui,
        vars: &mut VarUi,
        text: &str,
        field: VariableField<'_>,
        position: impl Fn(usize) -> egui::Pos2,
    ) -> Option<(String, usize)> {
        let Self {
            completion,
            hovering_popup,
            step,
            accept,
            dismiss,
        } = self;
        let VariableField {
            response,
            cursor,
            single_line,
            password,
            width,
        } = field;
        let ctx = ui.ctx();
        let id = response.id;
        let snapshot = vars.snapshot;
        let visible = response.rect.intersect(ui.clip_rect());
        let below = |byte| {
            let at = position(byte);
            let y = if single_line {
                response.rect.bottom()
            } else {
                at.y.clamp(visible.top(), visible.bottom())
            };
            egui::pos2(at.x.clamp(visible.left(), visible.right()), y)
        };
        let tokens = vars::tokens(text);
        if !tokens.is_empty() {
            let description: Vec<String> = tokens
                .iter()
                .map(|t| {
                    let state = if snapshot.is_some_and(|s| s.definitions.contains_key(&t.name)) {
                        "resolved"
                    } else {
                        "not defined"
                    };
                    format!("{}: {state}", t.name)
                })
                .collect();
            let description = format!("{}. Inspect variable: Alt+Enter", description.join("; "));
            ctx.accesskit_node_builder(id, |node| node.set_description(description));
        }
        let alt_enter = response.has_focus()
            && ui.input_mut(|i| i.consume_shortcut(&crate::shortcuts::INSPECT));
        if (response.clicked() || alt_enter)
            && let Some(token) = cursor.and_then(|c| vars::token_at(text, c))
        {
            *vars.inspect = Some(Inspection {
                anchor: below(token.range.start),
                name: token.name,
                masked: password,
            });
        }

        // Suggest names while typing an unfinished `{{name`; clicking into a token only inspects.
        let live = cursor
            .filter(|_| response.has_focus())
            .and_then(|c| vars::open_token(text, c).map(|(start, _)| (start, c)));
        let token = match (completion, live) {
            _ if dismiss => None,
            (Some(_), Some(token)) => Some(token),
            (None, Some(token)) if response.changed() => Some(token),
            (Some(state), None) if hovering_popup && !response.has_focus() => {
                let (start, at) = state.token;
                (text.is_char_boundary(at)
                    && vars::open_token(text, at).is_some_and(|(s, _)| s == start))
                .then_some(state.token)
            }
            _ => None,
        };
        let candidates = match (token, snapshot) {
            (Some((start, cursor)), Some(snapshot)) => {
                let query = &text[start + 2..cursor];
                Some((start, cursor, vars::suggestions(snapshot, query)))
            }
            _ => None,
        };
        let mut replacement = None;
        match candidates {
            Some((start, cursor, items)) if !items.is_empty() => {
                let mut state = completion.unwrap_or_default();
                state.token = (start, cursor);
                #[allow(
                    clippy::cast_possible_wrap,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )] // tiny list indexes
                {
                    state.selected =
                        (state.selected as i64 + step).rem_euclid(items.len() as i64) as usize;
                }
                let mut chosen = accept.then(|| items[state.selected].name.clone());
                let at = if single_line {
                    response.rect.left_bottom()
                } else {
                    below(start)
                };
                let area = egui::Area::new(id.with("completion"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(at + egui::vec2(0.0, 2.0))
                    .show(ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_max_width(width.clamp(200.0, 360.0));
                            for (index, item) in items.iter().enumerate() {
                                let row = format!("{} · {}", item.name, item.detail);
                                if option(ui, index == state.selected, row).clicked() {
                                    chosen = Some(item.name.clone());
                                }
                            }
                        });
                    });
                state.rect = Some(area.response.rect);
                if let Some(name) = chosen {
                    let (completed, at) = vars::complete(text, start, cursor, &name);
                    replacement = Some((completed, at));
                    ctx.memory_mut(|m| m.request_focus(id));
                    ctx.data_mut(|d| d.remove_temp::<Completion>(id));
                } else {
                    ctx.data_mut(|d| d.insert_temp(id, state));
                }
            }
            _ => {
                ctx.data_mut(|d| d.remove_temp::<Completion>(id));
            }
        }
        replacement
    }
}

/// Focus a single-line field and select all of its text, as Cmd/Ctrl+L does for the URL.
pub fn focus_and_select_all(ctx: &egui::Context, field: &egui::Response, chars: usize) {
    field.request_focus();
    let mut state = egui::TextEdit::load_state(ctx, field.id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(chars),
        )));
    state.store(ctx, field.id);
}

/// What the user chose in the inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InspectorAction {
    /// Edit the definition in effect on the Variables screen.
    Open(vars::Scope),
    /// Add the undefined name to this scope on the Variables screen.
    Define(vars::Scope),
    /// Make a saved value the current one.
    Choose { scope: vars::Scope, value: String },
}

/// One line of a saved value, shortened: the list is for recognizing values, not reading them.
pub fn saved_label(value: &str, masked: bool) -> vars::ValueLabel {
    const PREVIEW: usize = 60;
    vars::ValueLabel::preview(value, masked, |value| {
        let line = value.lines().next().unwrap_or_default();
        if line.chars().count() > PREVIEW || line.len() < value.len() {
            let cut: String = line.chars().take(PREVIEW).collect();
            format!("{cut}…")
        } else {
            line.to_owned()
        }
    })
}

pub(crate) fn value_text(label: &vars::ValueLabel, prefix: &str) -> RichText {
    let text = RichText::new(format!("{prefix}{}", label.display()));
    if *label == vars::ValueLabel::Empty {
        text.family(egui::FontFamily::Proportional)
            .italics()
            .color(palette().text_muted)
    } else {
        text.monospace()
    }
}

/// The inspector popover for an open [`Inspection`]. `blocked` is a scope whose saved values
/// cannot be chosen now (the Variables screen has unsaved edits to it); `define_in` is where
/// an undefined name would be added, and that scope's name.
pub fn inspector(
    ctx: &egui::Context,
    inspection: &mut Option<Inspection>,
    snapshot: Option<&Snapshot>,
    error: Option<&str>,
    blocked: Option<vars::Scope>,
    define_in: (vars::Scope, &str),
) -> Option<InspectorAction> {
    let current = inspection.as_mut()?;
    // A secret stays hidden until revealed, whatever field it was opened from.
    if imposter_app::core::variables::secret_name(&current.name).is_some() {
        current.masked = true;
    }
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut open = None;
    let reveal_id = egui::Id::unique(("inspector reveal", current.name.as_str()));
    let mut revealed: bool = ctx.data(|d| d.get_temp(reveal_id)).unwrap_or(false);
    // One example per opening, so it does not change every frame.
    let sample_id = egui::Id::unique(("generated sample", current.name.as_str()));
    let area = egui::Area::new(egui::Id::unique("variable inspector"))
        .order(egui::Order::Foreground)
        .fixed_pos(current.anchor + egui::vec2(-INSPECTOR_POINTER_INSET, INSPECTOR_POINTER))
        .show(ctx, |ui| {
            // A control edge (≥3:1), so the frame and its pointer can be seen on the bar.
            let edge = egui::Stroke::new(1.0, palette().field_border);
            egui::Frame::popup(ui.style()).stroke(edge).show(ui, |ui| {
                ui.set_min_width(320.0);
                ui.set_max_width(480.0);
                ui.horizontal(|ui| {
                    ui.heading(current.name.as_str());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let close_button =
                            icons::button_with_hint(ui, Icon::Close, "Close", "Close (Esc)", false);
                        if close_button.clicked() {
                            close = true;
                        }
                    });
                });
                let definitions = snapshot.and_then(|s| s.definitions.get(&current.name));
                match (definitions, error) {
                    (_, Some(error)) => {
                        ui.label(tone_text(error, Tone::Error));
                    }
                    (Some(definitions), None) => {
                        egui::ScrollArea::vertical().max_height(230.0).show(ui, |ui| {
                            for (heading, value) in vars::describe(definitions, current.masked && !revealed) {
                                ui.label(tone_text(&heading, Tone::Muted).small());
                                let empty = value == vars::ValueLabel::Empty;
                                let line = ui.add(egui::Label::new(value_text(&value, "")).selectable(!empty));
                                if empty {
                                    ui.ctx().accesskit_node_builder(line.id, |node| {
                                        node.set_value(value.accessible_name(&heading));
                                    });
                                }
                                ui.add_space(6.0);
                            }
                        });
                    }
                    (None, None) => match imposter_app::core::generate::describe(&current.name) {
                        Some(Ok(description)) => {
                            ui.label(
                                tone_text(
                                    "Generated on each send; the response's Request tab shows the value sent",
                                    Tone::Muted,
                                )
                                .small(),
                            );
                            ui.label(description);
                            let sample: String = ctx.data_mut(|d| {
                                d.get_temp_mut_or_insert_with(sample_id, || {
                                    imposter_app::core::generate::generate(
                                        &current.name,
                                        &mut imposter_app::executor::SystemEntropy::default(),
                                    )
                                    .unwrap_or_default()
                                })
                                .clone()
                            });
                            ui.label(tone_text(format!("For example: {sample}"), Tone::Muted));
                        }
                        Some(Err(reason)) => {
                            ui.label(tone_text(reason, Tone::Error));
                        }
                        None => {
                            ui.label(tone_text("Not defined", Tone::Error));
                        }
                    },
                }
                let effective = definitions.and_then(|d| d.first()).filter(|_| error.is_none());
                if let Some(effective) = effective.filter(|d| !d.saved.is_empty())
                    && let Some(scope) = vars::Scope::of(&effective.source)
                {
                    ui.separator();
                    ui.label(tone_text("Saved values", Tone::Muted).small());
                    let enabled = blocked != Some(scope);
                    let masked = current.masked && !revealed;
                    let list = ui.add_enabled_ui(enabled, |ui| {
                        egui::ScrollArea::vertical().id_salt("saved values").max_height(160.0).show(ui, |ui| {
                            for (index, value) in effective.saved.iter().enumerate() {
                                let chosen = *value == effective.value;
                                let text = saved_label(value, masked);
                                let row = option(ui, chosen, value_text(&text, ""));
                                name(&row, &text.accessible_name(&format!("Use saved value {}", index + 1)));
                                if row.clicked() && !chosen {
                                    open = Some(InspectorAction::Choose { scope, value: value.clone() });
                                    close = true;
                                }
                            }
                        });
                    });
                    if !enabled {
                        list.response.on_disabled_hover_text(
                            "The Variables screen has unsaved changes to this scope; save or revert them first.",
                        );
                    }
                }
                ui.horizontal(|ui| {
                    if current.masked && definitions.is_some() && ui.button(if revealed { "Hide value" } else { "Reveal" }).clicked() {
                        revealed = !revealed;
                    }
                    if let Some(effective) = definitions.and_then(|d| d.first()) {
                        let target = vars::Scope::of(&effective.source);
                        let button = ui.add_enabled(target.is_some(), egui::Button::new("Open definition"));
                        let button = if target.is_none() {
                            button.on_disabled_hover_text("The original collection was deleted; this value comes from execution history.")
                        } else {
                            button
                        };
                        if button.clicked() {
                            open = target.map(InspectorAction::Open);
                            close = true;
                        }
                    } else if snapshot.is_some()
                        && error.is_none()
                        && imposter_app::core::generate::describe(&current.name).is_none()
                    {
                        let (scope, place) = define_in;
                        if ui.button(format!("Define in {place}")).clicked() {
                            open = Some(InspectorAction::Define(scope));
                            close = true;
                        }
                    }
                    let value = definitions.and_then(|d| d.first()).filter(|_| error.is_none());
                    if let Some(value) = value {
                        // Copying is explicit, so a masked value is copied as it is.
                        let copy = icons::button_with_hint(
                            ui,
                            Icon::Copy,
                            "Copy value",
                            "Copy the value a send would use",
                            false,
                        );
                        if copy.clicked() {
                            ui.ctx().copy_text(value.value.clone());
                        }
                    }
                });
            });
        });
    // A small pointer from the frame up to the token.
    let fill = ctx.global_style().visuals.window_fill;
    let stroke = egui::Stroke::new(1.0, palette().field_border);
    let tip = current.anchor + egui::vec2(0.0, 1.0);
    let half = INSPECTOR_POINTER;
    let painter = ctx.layer_painter(area.response.layer_id);
    painter.add(egui::Shape::convex_polygon(
        vec![
            tip,
            tip + egui::vec2(half, half + 1.0),
            tip + egui::vec2(-half, half + 1.0),
        ],
        fill,
        egui::Stroke::NONE,
    ));
    painter.line_segment([tip + egui::vec2(-half, half), tip], stroke);
    painter.line_segment([tip, tip + egui::vec2(half, half)], stroke);
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
        && !area.response.contains_pointer()
        && !area.response.hovered();
    ctx.data_mut(|d| d.insert_temp(reveal_id, revealed));
    if close || (clicked_outside && !ctx.input(|i| i.pointer.any_released())) {
        ctx.data_mut(|d| {
            d.remove_temp::<bool>(reveal_id);
            d.remove_temp::<String>(sample_id);
        });
        *inspection = None;
    }
    open
}

/// The height of the inspector's pointer, and how far right of the frame's edge it sits.
const INSPECTOR_POINTER: f32 = 6.0;
const INSPECTOR_POINTER_INSET: f32 = 16.0;

/// Above this size the body editor stops highlighting (see AGENTS.md: editor decision).
pub const HIGHLIGHT_LIMIT: usize = 64 * 1024;

pub fn spans_job(text: &str, spans: &Spans, font: &FontId, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (range, token) in spans {
        job.append(
            &text[range.clone()],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: token_color(*token),
                ..TextFormat::default()
            },
        );
    }
    job.wrap.max_width = wrap;
    job
}

/// A left-aligned muted heading occupying exactly `width`.
pub fn heading_cell(ui: &mut Ui, width: f32, text: &str) {
    let height = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.label(tone_text(text, Tone::Muted));
        },
    );
}

/// Where a screen's saving stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveWord {
    Saved,
    Unsaved,
    /// A request not in a collection yet.
    Draft,
    Saving,
    Failed,
    Invalid,
    Loading,
    /// The screen's data could not be loaded.
    Unavailable,
}

impl SaveWord {
    pub fn text(self) -> &'static str {
        match self {
            Self::Saved => "Saved",
            Self::Unsaved => "Unsaved",
            Self::Draft => "Draft",
            Self::Saving => "Saving…",
            Self::Failed => "Save failed",
            Self::Invalid => "Invalid fields",
            Self::Loading => "Loading…",
            Self::Unavailable => "Not loaded",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Saved | Self::Saving | Self::Loading => Tone::Muted,
            Self::Unsaved | Self::Draft => Tone::Warning,
            Self::Failed | Self::Invalid | Self::Unavailable => Tone::Error,
        }
    }

    /// Whether the word is written beside the icon. Saved, Unsaved and Draft are already
    /// told by the icon (in the text color while there is something to save) and, for a
    /// draft, by its banner; the rest say what the icon cannot.
    pub fn shown(self) -> bool {
        !matches!(self, Self::Saved | Self::Unsaved | Self::Draft)
    }
}

/// A screen's save state: its word, the explanation for the hover text, and whether Save
/// can run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveStatus<'a> {
    pub word: SaveWord,
    pub detail: &'a str,
    pub enabled: bool,
}

/// The save controls every screen shares, at its top right: the state when the icon does
/// not tell it, then a disk icon named `action` with the shortcut in its hover text. Screen
/// readers hear the state as the icon's description. Call inside a right-to-left layout.
/// Returns whether Save was clicked.
pub fn save_controls(ui: &mut Ui, status: &SaveStatus<'_>, action: &str) -> bool {
    save_controls_with(ui, status, action, |_| {})
}

/// [`save_controls`] with `between` drawn after the icon and before the word, so a word
/// that comes and goes ("Saving…") never moves the controls `between` draws.
pub fn save_controls_with(
    ui: &mut Ui,
    status: &SaveStatus<'_>,
    action: &str,
    between: impl FnOnce(&mut Ui),
) -> bool {
    let shortcut = crate::shortcuts::hint(ui.ctx(), action, &crate::shortcuts::SAVE);
    let hint = match (status.word.shown(), status.detail.is_empty()) {
        (false, false) => format!("{}\n{shortcut}", status.detail),
        (false, true) => format!("{}\n{shortcut}", status.word.text()),
        (true, _) => shortcut,
    };
    let response = ui
        .add_enabled_ui(status.enabled, |ui| {
            // With something to save the icon is in the text color, apart from disabled.
            if status.enabled {
                icons::ready_button(ui, Icon::Save, action, &hint)
            } else {
                icons::button_with_hint(ui, Icon::Save, action, &hint, false)
            }
        })
        .inner;
    let word = status.word.text().to_owned();
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_description(word));
    between(ui);
    if status.word.shown() {
        let label = ui.label(tone_text(status.word.text(), status.word.tone()));
        if !status.detail.is_empty() {
            label.on_hover_text(status.detail);
        }
    }
    response.clicked()
}

/// How long a remove button stays armed after its first click.
pub const REMOVE_ARMED_SECONDS: f64 = 3.0;

/// A remove target has the same width in both densities.
pub(crate) const REMOVE_WIDTH: f32 = 24.0;

/// A × button that removes only on a second click: the first arms it (red, "Click again to
/// remove …"). It disarms after [`REMOVE_ARMED_SECONDS`] or once the pointer is somewhere
/// else outside it. Returns whether to remove now.
pub fn remove_button(ui: &mut Ui, id: egui::Id, what: &str, height: f32) -> bool {
    two_click(ui, id, what, RemoveControl::Row(height))
}

/// A two-click trash button with the accessible name of the delete action.
pub fn delete_button(ui: &mut Ui, id: egui::Id, what: &str, text: &str) -> bool {
    two_click(ui, id, what, RemoveControl::Icon(Some(text)))
}

pub(crate) fn remove_icon_button(ui: &mut Ui, id: egui::Id, what: &str) -> bool {
    two_click(ui, id, what, RemoveControl::Icon(None))
}

#[derive(Clone, Copy)]
enum RemoveControl<'a> {
    Row(f32),
    Icon(Option<&'a str>),
}

fn two_click(ui: &mut Ui, id: egui::Id, what: &str, control: RemoveControl<'_>) -> bool {
    let (now, pointer) = ui.input(|i| (i.time, i.pointer.latest_pos()));
    // When it was armed, and where the pointer was then.
    let armed_at: Option<(f64, Option<egui::Pos2>)> = ui.data(|d| d.get_temp(id));
    let armed = armed_at.is_some_and(|(at, _)| now - at < REMOVE_ARMED_SECONDS);
    let label = if armed {
        format!("Click again to remove {what}")
    } else if let RemoveControl::Icon(Some(label)) = control {
        label.to_owned()
    } else {
        format!("Remove {what}")
    };
    let response = match control {
        RemoveControl::Row(height) => {
            let button = if armed {
                egui::Button::new(RichText::new("×").strong().color(palette().error))
                    .stroke(egui::Stroke::new(1.0, palette().error))
            } else {
                egui::Button::new("×")
            };
            // 24 points in every density: tables reserve exactly that for it.
            ui.scope(|ui| {
                ui.spacing_mut().button_padding.x = 4.0;
                ui.add_sized([REMOVE_WIDTH, height], button)
            })
            .inner
        }
        RemoveControl::Icon(_) => icons::remove(ui, &label, armed),
    };
    let response = if matches!(control, RemoveControl::Icon(_)) {
        response
    } else {
        name(&response, &label);
        response.on_hover_text(&label)
    };
    let disarm = |ui: &mut Ui| ui.data_mut(|d| d.remove_temp::<(f64, Option<egui::Pos2>)>(id));
    if response.clicked() {
        if armed {
            disarm(ui);
            return true;
        }
        ui.data_mut(|d| d.insert_temp(id, (now, pointer)));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(REMOVE_ARMED_SECONDS));
        return false;
    }
    if let Some((at, origin)) = armed_at {
        let away = pointer.is_some_and(|p| !response.rect.contains(p) && Some(p) != origin);
        if !armed || away {
            disarm(ui);
        } else {
            let left = (REMOVE_ARMED_SECONDS - (now - at)).max(0.0);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
    }
    false
}

pub(crate) const ENABLED_WIDTH: f32 = 24.0;

pub(crate) fn blank_cell(ui: &mut Ui, width: f32) {
    ui.allocate_space(egui::vec2(width, crate::theme::spacing().control));
}

pub(crate) fn key_value_widths(ui: &Ui, extra: f32) -> [f32; 2] {
    let gap = ui.spacing().item_spacing.x;
    let available = ui.available_width() - ENABLED_WIDTH - icons::size() - 3.0 * gap - extra;
    let name = (available * 0.35).min(280.0);
    [name, available - name]
}

pub(crate) fn table_text(
    ui: &mut Ui,
    text: &mut dyn egui::TextBuffer,
    id: egui::Id,
    label: &str,
    width: f32,
    hint: &str,
    password: bool,
) -> egui::Response {
    let response = ui.add_sized(
        [width, crate::theme::spacing().control],
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .password(password)
            .align(egui::Align2::LEFT_CENTER),
    );
    name(&response, label);
    response
}

/// Redraw after promotion so the edited row gets its controls and the next composer
/// appears in the same frame. Both passes use the same field IDs and cursor state.
pub(crate) fn append_row<T>(ui: &Ui, rows: &mut Vec<T>, row: T) -> bool {
    rows.push(row);
    ui.request_discard("a table row was created");
    ui.ctx().request_repaint();
    true
}

fn var_pair(
    ui: &mut Ui,
    fields: [&mut String; 2],
    widths: [f32; 2],
    row: &str,
    composer: Option<&str>,
    vars: &mut VarUi,
) -> bool {
    let mut changed = false;
    for ((text, width), column) in fields.into_iter().zip(widths).zip(["name", "value"]) {
        let label = format!("{row} {column}");
        let response = if let Some(composer) = composer {
            // The widget ID comes from the real row label even while the composer is empty.
            let response = var_edit_hinted(ui, text, &label, width, false, vars, column);
            name(&response, &format!("{composer} {column}"));
            response
        } else {
            var_edit(ui, text, &label, width, false, vars)
        };
        changed |= response.changed();
    }
    changed
}

/// One editable row list: enabled, name, value, remove, and an empty composer.
pub fn rows_table(
    ui: &mut Ui,
    id: &str,
    rows: &mut Vec<ParamItem>,
    confirm_clear: &mut bool,
    vars: &mut VarUi,
) -> bool {
    let mut changed = false;
    let mut remove = None;
    let height = crate::theme::spacing().control;
    let widths = key_value_widths(ui, 0.0);
    ui.horizontal(|ui| {
        blank_cell(ui, ENABLED_WIDTH);
        heading_cell(ui, widths[0], "Name");
        heading_cell(ui, widths[1], "Value");
        clear_table_button(ui, !rows.is_empty(), confirm_clear);
    });
    changed |= confirm_clear_table(ui, rows, confirm_clear);
    for (index, row) in rows.iter_mut().enumerate() {
        let label = format!("{id} row {}", index + 1);
        ui.horizontal(|ui| {
            let enabled = checkbox(ui, &mut row.is_enabled, "");
            name(&enabled, &format!("{label} enabled"));
            changed |= enabled.changed();
            changed |= var_pair(
                ui,
                [&mut row.name, &mut row.value],
                widths,
                &label,
                None,
                vars,
            );
            if remove_button(ui, egui::Id::unique(("remove", id, index)), &label, height) {
                remove = Some(index);
            }
        });
    }
    let mut row = ParamItem::new("", "");
    ui.horizontal(|ui| {
        blank_cell(ui, ENABLED_WIDTH);
        var_pair(
            ui,
            [&mut row.name, &mut row.value],
            widths,
            &format!("{id} row {}", rows.len() + 1),
            Some(&format!("{id} new row")),
            vars,
        );
        blank_cell(ui, icons::size());
    });
    if !row.name.is_empty() || !row.value.is_empty() {
        changed |= append_row(ui, rows, row);
    }
    if let Some(index) = remove {
        rows.remove(index);
        changed = true;
    }
    changed
}

fn clear_table_button(ui: &mut Ui, populated: bool, confirm: &mut bool) {
    if !populated || *confirm {
        blank_cell(ui, icons::size());
    } else if icons::button_with_hint(ui, Icon::Trash, "Clear all", "Remove all rows…", false)
        .clicked()
    {
        *confirm = true;
    }
}

fn confirm_clear_table<T>(ui: &mut Ui, rows: &mut Vec<T>, confirm: &mut bool) -> bool {
    if rows.is_empty() {
        *confirm = false;
    }
    if !*confirm {
        return false;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(tone_text("Remove all rows?", Tone::Warning));
        if button(ui, Variant::Danger, None, "Remove all").clicked() {
            rows.clear();
            *confirm = false;
            return true;
        }
        if button(ui, Variant::Secondary, None, "Keep").clicked() {
            *confirm = false;
        }
        false
    })
    .inner
}

/// What a click on "Choose file…" asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRequest {
    Binary,
    /// Add a new multipart file field.
    MultipartNew,
    /// A path field on the Settings screen.
    Setting(crate::settings_screen::PathField),
}

pub fn multipart_table(
    ui: &mut Ui,
    rows: &mut Vec<FormItem>,
    confirm_clear: &mut bool,
    pick: &mut Option<FileRequest>,
    vars: &mut VarUi,
) -> bool {
    let mut changed = false;
    let mut remove = None;
    let height = crate::theme::spacing().control;
    let gap = ui.spacing().item_spacing.x;
    let wide = ui.available_width() >= 560.0;
    // Keep the primary fields and header actions in view in the split request pane.
    let metadata = if wide {
        [80.0, 112.0, 96.0]
    } else {
        let rest = ui.available_width() - ENABLED_WIDTH - 3.0 * gap - 76.0;
        [76.0, rest * 0.5, rest * 0.5]
    };
    let extra = icons::size()
        + gap
        + if wide {
            metadata.iter().sum::<f32>() + 3.0 * gap
        } else {
            0.0
        };
    let widths = key_value_widths(ui, extra);
    ui.horizontal(|ui| {
        blank_cell(ui, ENABLED_WIDTH);
        heading_cell(ui, widths[0], "Name");
        heading_cell(ui, widths[1], if wide { "Value / path" } else { "Value" });
        if wide {
            for (width, heading) in metadata
                .into_iter()
                .zip(["Type", "Content type", "Filename"])
            {
                heading_cell(ui, width, heading);
            }
        }
        if icons::button_with_hint(
            ui,
            Icon::Paperclip,
            "Add file field",
            "Add a file field…",
            false,
        )
        .clicked()
        {
            *pick = Some(FileRequest::MultipartNew);
        }
        clear_table_button(ui, !rows.is_empty(), confirm_clear);
    });
    changed |= confirm_clear_table(ui, rows, confirm_clear);
    for (index, row) in rows.iter_mut().enumerate() {
        let label = format!("Multipart row {}", index + 1);
        ui.horizontal(|ui| {
            let enabled = checkbox(ui, &mut row.is_enabled, "");
            name(&enabled, &format!("{label} enabled"));
            changed |= enabled.changed();
            changed |= var_pair(
                ui,
                [&mut row.name, &mut row.value],
                widths,
                &label,
                None,
                vars,
            );
            if wide {
                changed |= multipart_metadata(ui, row, &label, metadata, vars);
            }
            blank_cell(ui, icons::size());
            let what = format!("multipart field {}", index + 1);
            if remove_button(ui, egui::Id::unique(("remove field", index)), &what, height) {
                remove = Some(index);
            }
        });
        if !wide {
            ui.horizontal(|ui| {
                blank_cell(ui, ENABLED_WIDTH);
                changed |= multipart_metadata(ui, row, &label, metadata, vars);
            });
        }
    }
    let mut row = FormItem::text("", "");
    ui.horizontal(|ui| {
        blank_cell(ui, ENABLED_WIDTH);
        var_pair(
            ui,
            [&mut row.name, &mut row.value],
            widths,
            &format!("Multipart row {}", rows.len() + 1),
            Some("New multipart field"),
            vars,
        );
        if wide {
            for width in metadata {
                blank_cell(ui, width);
            }
        }
        blank_cell(ui, icons::size());
        blank_cell(ui, icons::size());
    });
    if !row.name.is_empty() || !row.value.is_empty() {
        changed |= append_row(ui, rows, row);
    }
    if let Some(index) = remove {
        rows.remove(index);
        changed = true;
    }
    changed
}

fn multipart_metadata(
    ui: &mut Ui,
    row: &mut FormItem,
    label: &str,
    [kind, content_type, filename]: [f32; 3],
    vars: &mut VarUi,
) -> bool {
    let mut changed = false;
    let choice = combo((label, "type"))
        .width(kind)
        .selected_text(if row.kind == FormKind::File {
            "file"
        } else {
            "text"
        })
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(&mut row.kind, FormKind::Text, "text")
                .changed();
            changed |= ui
                .selectable_value(&mut row.kind, FormKind::File, "file")
                .changed();
        });
    name(&choice.response, &format!("{label} type"));
    for (text, width, hint) in [
        (&mut row.content_type, content_type, "content type"),
        (&mut row.filename, filename, "filename"),
    ] {
        changed |= var_edit_hinted(
            ui,
            text,
            &format!("{label} {hint}"),
            width,
            false,
            vars,
            hint,
        )
        .changed();
    }
    changed
}

/// The auth form's label column, so fields line up whatever the label.
const AUTH_LABELS: f32 = 76.0;

pub fn auth_form(ui: &mut Ui, auth: &mut AuthForm, vars: &mut VarUi) -> bool {
    let mut changed = false;
    let selected = AUTH_CHOICES
        .iter()
        .find(|(kind, _)| *kind == auth.kind)
        .map_or("None", |(_, label)| label);
    // Fields take the rest of the pane; inside a grid cell the cell is all a field would see.
    let width = (ui.available_width() - AUTH_LABELS - 12.0).max(64.0);
    egui::Grid::new("auth form")
        .num_columns(2)
        .min_col_width(AUTH_LABELS)
        .spacing([12.0, 10.0])
        .show(ui, |ui| {
            let caption = ui.label("Type");
            let combo = combo("auth type")
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for (kind, label) in AUTH_CHOICES {
                        changed |= ui.selectable_value(&mut auth.kind, kind, label).changed();
                    }
                });
            combo.response.labelled_by(caption.id);
            ui.end_row();
            match auth.kind {
                None => {
                    ui.label("");
                    ui.label(tone_text(
                        "No authentication is configured for this request.",
                        Tone::Muted,
                    ));
                    ui.end_row();
                }
                Some(AuthKind::Basic | AuthKind::Digest) => {
                    ui.label("Username");
                    changed |=
                        var_edit(ui, &mut auth.username, "Username", width, false, vars).changed();
                    ui.end_row();
                    ui.label("Password");
                    changed |= secret_edit(ui, &mut auth.password, "Password", width, vars);
                    ui.end_row();
                }
                Some(AuthKind::BearerToken) => {
                    ui.label("Token");
                    changed |= secret_edit(ui, &mut auth.token, "Token", width, vars);
                    ui.end_row();
                }
                Some(AuthKind::ApiKey) => {
                    let caption = ui.label("Add to");
                    let places = [(ApiKeyIn::Header, "Header"), (ApiKeyIn::Query, "Query")];
                    let shown = places
                        .iter()
                        .find(|(place, _)| *place == auth.key_in)
                        .map_or("Header", |(_, label)| label);
                    self::combo("api key place")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for (place, label) in places {
                                changed |= ui
                                    .selectable_value(&mut auth.key_in, place, label)
                                    .changed();
                            }
                        })
                        .response
                        .labelled_by(caption.id);
                    ui.end_row();
                    ui.label("Key name");
                    changed |=
                        var_edit(ui, &mut auth.key_name, "Key name", width, false, vars).changed();
                    ui.end_row();
                    ui.label("Value");
                    changed |= secret_edit(ui, &mut auth.key_value, "Value", width, vars);
                    ui.end_row();
                }
                Some(AuthKind::OAuth2) => changed |= oauth_rows(ui, &mut auth.oauth, width, vars),
            }
        });
    changed
}

/// The OAuth 2.0 rows of the auth grid: the token endpoint, the client and what to ask for.
fn oauth_rows(
    ui: &mut Ui,
    oauth: &mut imposter_app::core::model::OAuth2,
    width: f32,
    vars: &mut VarUi,
) -> bool {
    use imposter_app::core::model::{ClientAuth, OAuthGrant};
    let mut changed = false;
    let caption = ui.label("Grant");
    let grants = [
        (OAuthGrant::ClientCredentials, "Client credentials"),
        (OAuthGrant::AuthorizationCode, "Authorization code"),
    ];
    let shown = grants
        .iter()
        .find(|(grant, _)| *grant == oauth.grant)
        .map_or("Client credentials", |(_, label)| label);
    // Cut to the field's width in a narrow pane; the hover text has it whole.
    combo("oauth grant")
        .selected_text(shown)
        .width(width.min(200.0))
        .truncate()
        .show_ui(ui, |ui| {
            for (grant, label) in grants {
                changed |= ui.selectable_value(&mut oauth.grant, grant, label).changed();
            }
        })
        .response
        .on_hover_text(format!("{shown}. Client credentials: a token for the client, fetched on Send. Authorization code: you sign in in the browser, with PKCE."))
        .labelled_by(caption.id);
    ui.end_row();
    let signs_in = oauth.grant == OAuthGrant::AuthorizationCode;
    if signs_in {
        ui.label("Auth URL");
        changed |= var_edit(ui, &mut oauth.auth_url, "Auth URL", width, false, vars).changed();
        ui.end_row();
    }
    for (label, field, secret) in [
        ("Token URL", &mut oauth.token_url, false),
        ("Client ID", &mut oauth.client_id, false),
        ("Secret", &mut oauth.client_secret, true),
        ("Scope", &mut oauth.scope, false),
        ("Audience", &mut oauth.audience, false),
    ] {
        ui.label(label);
        changed |= if secret {
            secret_edit(ui, field, "Client secret", width, vars)
        } else {
            var_edit(ui, field, label, width, false, vars).changed()
        };
        ui.end_row();
    }
    let caption = ui.label("Client auth");
    let ways = [(ClientAuth::Basic, "Header"), (ClientAuth::Body, "Body")];
    let shown = ways
        .iter()
        .find(|(way, _)| *way == oauth.client_auth)
        .map_or("Header", |(_, label)| label);
    combo("oauth client auth")
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for (way, label) in ways {
                changed |= ui
                    .selectable_value(&mut oauth.client_auth, way, label)
                    .changed();
            }
        })
        .response
        .on_hover_text("How the client ID and secret reach the token endpoint: a Basic header, or fields in the form")
        .labelled_by(caption.id);
    ui.end_row();
    if signs_in {
        let caption = ui.label("Redirect port");
        let mut port = oauth.redirect_port.unwrap_or(0);
        let field = ui
            .add(
                egui::DragValue::new(&mut port)
                    .range(0..=65535)
                    .custom_formatter(|port, _| {
                        if port == 0.0 {
                            "any".to_owned()
                        } else {
                            format!("{port}")
                        }
                    }),
            )
            .on_hover_text("The browser comes back to http://127.0.0.1:<port>/callback. any: a free port; set one when the server only accepts a registered redirect URI.")
            .labelled_by(caption.id);
        if field.changed() {
            oauth.redirect_port = (port != 0).then_some(port);
            changed = true;
        }
        ui.end_row();
    }
    changed
}

/// A secret's field, masked until its eye button shows it. Shown or not is remembered per
/// field for the session, never stored.
fn secret_edit(ui: &mut Ui, text: &mut String, label: &str, width: f32, vars: &mut VarUi) -> bool {
    let id = ui.make_persistent_id(("shown secret", label));
    let mut shown: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let changed = ui
        .horizontal(|ui| {
            let eye = icons::size() + ui.spacing().item_spacing.x;
            let changed =
                var_edit(ui, text, label, (width - eye).max(40.0), !shown, vars).changed();
            let (icon, action) = if shown {
                (Icon::EyeOff, format!("Hide {}", label.to_lowercase()))
            } else {
                (Icon::Eye, format!("Show {}", label.to_lowercase()))
            };
            if icons::button(ui, icon, &action, false).clicked() {
                shown = !shown;
            }
            changed
        })
        .inner;
    ui.data_mut(|d| d.insert_temp(id, shown));
    changed
}

pub(crate) const SETTINGS_WIDTH: f32 = 640.0;
const SETTINGS_LABEL_WIDTH: f32 = 200.0;
const SETTINGS_CONTROL_MIN: f32 = 196.0;

pub(crate) fn settings_heading(ui: &mut Ui, title: &str) {
    ui.label(crate::theme::section(title));
    ui.add_space(crate::theme::spacing().xs);
}

/// Keep the field column aligned across groups, or put controls under captions in narrow panes.
pub(crate) fn settings_row<T>(
    ui: &mut Ui,
    label: &str,
    explanation: &str,
    control: impl FnOnce(&mut Ui) -> T,
) -> T {
    let spacing = crate::theme::spacing();
    let result = if ui.available_width() < SETTINGS_LABEL_WIDTH + spacing.md + SETTINGS_CONTROL_MIN
    {
        label_with_help(ui, label, explanation);
        control(ui)
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = spacing.md;
            ui.allocate_ui_with_layout(
                egui::vec2(SETTINGS_LABEL_WIDTH, spacing.control),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(egui::vec2(SETTINGS_LABEL_WIDTH, spacing.control));
                    label_with_help(ui, label, explanation);
                },
            );
            ui.vertical(control).inner
        })
        .inner
    };
    ui.add_space((spacing.md - ui.spacing().item_spacing.y).max(0.0));
    result
}

/// A text setting in one line: the field shows the default while it is inherited, and
/// typing makes it the request's own; the reset icon after it goes back to the default.
fn override_text(
    ui: &mut Ui,
    field: OptionField,
    value: &mut Override<String>,
    default: &str,
    vars: &mut VarUi,
) -> bool {
    let password = field == OptionField::Password;
    let limit = field == OptionField::DownloadLimit;
    let gap = ui.spacing().item_spacing.x;
    let reset_room = icons::size() + ui.spacing().item_spacing.x;
    let units = crate::theme::meta("KiB").color(palette().text_muted);
    let units_room = if limit {
        text_width(ui, units.clone()) + gap
    } else {
        0.0
    };
    let width = (ui.available_width() - reset_room - units_room).max(0.0);
    let inherited = value.inherit;
    let mut changed = false;
    if inherited {
        let mut draft = String::new();
        let default = if limit {
            default.strip_suffix(" KiB").unwrap_or(default)
        } else {
            default
        };
        let hint = format!("Default: {default}");
        let typed = var_edit_hinted(ui, &mut draft, field.label(), width, password, vars, &hint);
        if typed.changed() && !draft.is_empty() {
            value.value = draft;
            value.inherit = false;
            changed = true;
        }
    } else {
        changed |= var_edit(ui, &mut value.value, field.label(), width, password, vars).changed();
    }
    if limit {
        ui.label(units);
    }
    if !inherited {
        let reset = icons::button_with_hint(
            ui,
            Icon::Revert,
            &format!("Use application default for {}", field.label()),
            &format!("Back to the application default: {default}"),
            false,
        );
        if reset.clicked() {
            value.inherit = true;
            changed = true;
        }
    }
    changed
}

/// An on/off setting exposes its inherited value on the Default segment.
fn override_bool(
    ui: &mut Ui,
    field: OptionField,
    value: &mut Override<bool>,
    default: &str,
) -> bool {
    let mut selected = (!value.inherit).then_some(value.value);
    let hint = format!("Default: {default}, from Settings");
    let changed = named_segments(
        ui,
        field.label(),
        &mut selected,
        &[(None, "Default"), (Some(true), "On"), (Some(false), "Off")],
        Some(("Default", &hint)),
    )
    .changed();
    if changed {
        value.inherit = selected.is_none();
        if let Some(on) = selected {
            value.value = on;
        }
    }
    changed
}

/// The request's settings: one row per setting under a heading per group, each showing
/// what it inherits until the request sets its own.
pub fn options_form(
    ui: &mut Ui,
    options: &mut OptionsForm,
    defaults: &AppSettings,
    errors: &[(OptionField, &'static str)],
    vars: &mut VarUi,
) -> bool {
    let mut changed = false;
    scroll_view_bounds(ui);
    ui.set_max_width(ui.available_width().min(SETTINGS_WIDTH));
    let mut control = |ui: &mut Ui, field: OptionField| {
        let default = default_value(field, defaults);
        ui.horizontal(|ui| {
            let text = |ui: &mut Ui, value: &mut Override<String>, vars: &mut VarUi| {
                override_text(ui, field, value, &default, vars)
            };
            changed |= match field {
                OptionField::FollowRedirects => {
                    override_bool(ui, field, &mut options.follow_redirects, &default)
                }
                OptionField::AttachCookies => {
                    override_bool(ui, field, &mut options.attach_cookies, &default)
                }
                OptionField::CookieJar => {
                    override_bool(ui, field, &mut options.cookie_jar, &default)
                }
                OptionField::VerifySsl => {
                    override_bool(ui, field, &mut options.verify_ssl, &default)
                }
                OptionField::Timeout => text(ui, &mut options.timeout, vars),
                OptionField::DownloadLimit => text(ui, &mut options.download_limit, vars),
                OptionField::ProxyUrl => text(ui, &mut options.proxy_url, vars),
                OptionField::CaBundle => text(ui, &mut options.ca_bundle, vars),
                OptionField::CertificatePath => text(ui, &mut options.certificate_path, vars),
                OptionField::KeyFile => text(ui, &mut options.key_file, vars),
                OptionField::Password => text(ui, &mut options.password, vars),
                OptionField::StreamSeconds => text(ui, &mut options.stream_seconds, vars),
                OptionField::StreamEvents => text(ui, &mut options.stream_events, vars),
            };
        });
        if let Some((_, message)) = errors.iter().find(|(f, _)| *f == field) {
            ui.add(egui::Label::new(tone_text(*message, Tone::Error)).wrap());
        }
    };
    for (title, fields) in OPTION_GROUPS {
        settings_heading(ui, title);
        for &field in fields {
            settings_row(ui, field.label(), field.help(), |ui| control(ui, field));
        }
    }
    changed
}

/// Standard methods plus a custom token, which keeps its case.
pub fn method_picker(ui: &mut Ui, method: &mut String, custom: &mut Option<String>) -> bool {
    let mut changed = false;
    // While a custom method is typed, its field takes the picker's place, so the row
    // beside it (the URL) keeps its room.
    if let Some(mut draft) = custom.take() {
        // A field of its own, framed even where the picker is not (the request bar).
        ui.scope(|ui| {
            ui.set_style(ui.ctx().global_style());
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(4.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .desired_width(72.0)
                    .hint_text("METHOD"),
            );
            name(&field, "Custom HTTP method");
            let valid = is_method_token(&draft);
            if ui.add_enabled(valid, egui::Button::new("Use")).clicked()
                || (valid && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                *method = draft;
                changed = true;
            } else if !ui
                .small_button("×")
                .on_hover_text("Keep the method")
                .clicked()
            {
                if !valid && !draft.is_empty() {
                    ui.label(tone_text("No spaces allowed", Tone::Error))
                        .on_hover_text(
                            "A method is one word of letters, digits and !#$%&'*+-.^_`|~",
                        );
                }
                *custom = Some(draft);
            }
            ui.add_space(4.0);
        });
        return changed;
    }
    let response = combo("method")
        .width(100.0)
        .height(320.0)
        .selected_text(
            RichText::new(method.as_str())
                .monospace()
                .strong()
                .color(crate::theme::method_color(method)),
        )
        .show_ui(ui, |ui| {
            for standard in STANDARD_METHODS {
                if option(ui, method == standard, standard).clicked() && method != standard {
                    standard.clone_into(method);
                    changed = true;
                }
            }
            if option(ui, false, "Custom method…").clicked() {
                *custom = Some(method.clone());
            }
        });
    name(&response.response, "HTTP method");
    changed
}

/// Fill the pane below the header with an independently scrolling text editor.
pub(crate) fn body_editor(ui: &mut Ui, text: &mut String, vars: &mut VarUi) -> bool {
    let width = ui.available_width();
    let fill = ui.available_height();
    egui::ScrollArea::vertical()
        .id_salt("request body")
        .max_height(fill)
        .min_scrolled_height(fill)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut field = var_edit_with(
                ui,
                text,
                "Request body",
                width,
                false,
                vars,
                Some((Some(false), "Enter request body (JSON, XML, etc.)")),
            );
            if text.len() > HIGHLIGHT_LIMIT {
                field = field.on_hover_text("Large body: highlighting is off");
            }
            field.changed()
        })
        .inner
}

fn body_spans(text: &str, json: bool) -> Spans {
    if json && text.len() <= HIGHLIGHT_LIMIT {
        highlight::json(text)
    } else {
        vec![(0..text.len(), highlight::Token::Plain)]
    }
}

pub(crate) fn plain_body_editor(
    ui: &mut Ui,
    text: &mut String,
    json: bool,
    label: &str,
    height: f32,
) -> bool {
    egui::ScrollArea::vertical()
        .id_salt(label)
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            scroll_view_bounds(ui);
            let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap: f32| {
                let text = buffer.as_str();
                let font = FontId::monospace(crate::theme::BODY);
                let job = spans_job(text, &body_spans(text, json), &font, wrap);
                ui.fonts_mut(|fonts| fonts.layout_job(job))
            };
            let response = ui.add(
                egui::TextEdit::multiline(text)
                    .code_editor()
                    .desired_rows(1)
                    .min_size(egui::vec2(0.0, height))
                    .desired_width(ui.available_width())
                    .layouter(&mut layouter),
            );
            name(&response, label);
            if json && text.len() > HIGHLIGHT_LIMIT {
                response
                    .on_hover_text("Large body: highlighting is off")
                    .changed()
            } else {
                response.changed()
            }
        })
        .inner
}

/// A key typed into a code field, with the text and selection before it, for the typing
/// aids of `json_typing` (closing pairs, indenting new lines).
pub struct Typing {
    before: String,
    selection: std::ops::Range<usize>,
    input: json_typing::Input,
}

impl Typing {
    /// Read before the field draws: the key it gets this frame, if it may get help.
    pub fn read(ui: &Ui, id: egui::Id, text: &str) -> Option<Self> {
        typing_input(ui, id, text).map(|(input, selection)| Self {
            before: text.to_owned(),
            selection,
            input,
        })
    }

    /// Apply the help after the field drew, only where egui made exactly the plain edit: an
    /// accepted suggestion, IME or anything else stays as egui left it.
    pub fn help(self, ui: &Ui, id: egui::Id, text: &mut String, changed: bool) {
        let plain = json_typing::plain(&self.before, self.selection.clone(), self.input);
        if !changed || *text != plain.text {
            return;
        }
        let Some(edit) = json_typing::assisted(&self.before, self.selection, self.input) else {
            return;
        };
        *text = edit.text;
        let at = |byte: usize| egui::text::CCursor::new(text[..byte].chars().count());
        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                at(edit.selection.start),
                at(edit.selection.end),
            )));
        state.store(ui.ctx(), id);
    }
}

/// The key the focused body field `id` gets this frame, when it is the only edit and one
/// the JSON aids may help with, and the field's selection before it (byte offsets).
fn typing_input(
    ui: &Ui,
    id: egui::Id,
    text: &str,
) -> Option<(json_typing::Input, std::ops::Range<usize>)> {
    use egui::{Event, Key};
    use json_typing::Input;
    if !ui.ctx().memory(|m| m.has_focus(id)) {
        return None;
    }
    let (mut edits, mut input) = (0, None);
    ui.input(|i| {
        for event in &i.events {
            match event {
                Event::Text(typed) => {
                    edits += 1;
                    let mut chars = typed.chars();
                    input = match (chars.next(), chars.next()) {
                        (Some(c @ ('{' | '[' | '"' | '}' | ']')), None) => Some(Input::Char(c)),
                        _ => None,
                    };
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => match key {
                    Key::Enter | Key::Backspace => {
                        edits += 1;
                        input = (modifiers.is_none()).then_some(if *key == Key::Enter {
                            Input::Enter
                        } else {
                            Input::Backspace
                        });
                    }
                    Key::Delete
                    | Key::Tab
                    | Key::ArrowLeft
                    | Key::ArrowRight
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::Home
                    | Key::End
                    | Key::PageUp
                    | Key::PageDown => edits += 1,
                    _ => {}
                },
                Event::Paste(_) | Event::Cut | Event::Ime(_) => edits += 1,
                _ => {}
            }
        }
    });
    let input = input.filter(|_| edits == 1)?;
    let range = egui::TextEdit::load_state(ui.ctx(), id)?
        .cursor
        .char_range()?;
    let [start, end] = range.sorted_cursors();
    Some((
        input,
        char_to_byte(text, start.index.0)..char_to_byte(text, end.index.0),
    ))
}

/// Find state and options of one code viewer.
#[derive(Debug, Default)]
pub struct ViewerState {
    pub wrap: bool,
    pub find_open: bool,
    pub query: String,
    matches: Vec<std::ops::Range<usize>>,
    current: usize,
    searched: Option<(String, usize)>,
    scroll_to: Option<usize>,
    focus_find: bool,
}

impl ViewerState {
    pub fn new() -> Self {
        Self {
            wrap: true,
            ..Self::default()
        }
    }

    pub fn open_find(&mut self) {
        self.find_open = true;
        self.focus_find = true;
    }

    pub fn match_status(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "No matches".to_owned()
        } else {
            format!("Match {} of {}", self.current + 1, self.matches.len())
        }
    }

    fn refresh(&mut self, text: &str) {
        let key = (self.query.clone(), text.len());
        if self.searched.as_ref() != Some(&key) {
            self.matches = viewer::find_all(text, &self.query);
            self.current = 0;
            self.searched = Some(key);
            self.scroll_to = self.matches.first().map(|m| m.start);
        }
    }

    fn step(&mut self, forward: bool) {
        if self.matches.is_empty() {
            return;
        }
        let count = self.matches.len();
        self.current = if forward {
            (self.current + 1) % count
        } else {
            (self.current + count - 1) % count
        };
        self.scroll_to = Some(self.matches[self.current].start);
    }
    pub(crate) fn invalidate_search(&mut self) {
        self.searched = None;
        self.matches.clear();
        self.scroll_to = None;
    }

    pub(crate) fn take_match_to_reveal(&mut self) -> Option<usize> {
        self.scroll_to.take()
    }

    pub(crate) fn current_match(&self) -> Option<&std::ops::Range<usize>> {
        self.find_open
            .then(|| self.matches.get(self.current))
            .flatten()
    }

    pub(crate) fn show_find(&mut self, ui: &mut Ui, text: &str, label: &str) {
        if !self.find_open {
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = crate::theme::spacing().xs;
            let gap = ui.spacing().item_spacing.x;
            let available = ui.available_width() - 3.0 * (icons::size() + gap);
            let status_width = text_width(ui, RichText::new("Match 1 of 1"));
            let width = (available - status_width - gap).clamp(72.0, 220.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Find in displayed text")
                    .desired_width(width),
            );
            name(&field, label);
            if self.focus_find {
                field.request_focus();
                self.focus_find = false;
            }
            self.refresh(text);
            if field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.find_open = false;
            }
            let next =
                icons::button_with_hint(ui, Icon::ChevronDown, "Next", "Next (Enter)", false);
            if (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                || next.clicked()
            {
                self.step(true);
            }
            if icons::button(ui, Icon::ChevronUp, "Previous", false).clicked() {
                self.step(false);
            }
            if icons::button(ui, Icon::Close, "Close", false).clicked() {
                self.find_open = false;
            }
            ui.add(egui::Label::new(self.match_status()).truncate());
        });
    }
}

/// A text viewer's common tools.
pub fn viewer_tools(ui: &mut Ui, state: &mut ViewerState, text: &str, copy_label: &str) {
    let tools = ViewerTools {
        copy: Some(copy_label),
        wrap: state.wrap,
        ..ViewerTools::default()
    };
    if let Some(tool) = tools.show(ui) {
        tool.apply(ui.ctx(), state, text, None);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerTool {
    Save,
    Copy,
    Find,
    Filter,
    Wrap,
    Collapse,
    Expand,
}

impl ViewerTool {
    pub fn apply(
        self,
        ctx: &egui::Context,
        state: &mut ViewerState,
        text: &str,
        folding: Option<Folding<'_>>,
    ) {
        match self {
            Self::Copy => ctx.copy_text(text.to_owned()),
            Self::Find => state.open_find(),
            Self::Wrap => state.wrap = !state.wrap,
            Self::Collapse => {
                if let Some(folding) = folding {
                    *folding.folded = folding.outline.collapse_all();
                }
            }
            Self::Expand => {
                if let Some(folding) = folding {
                    folding.folded.clear();
                }
            }
            Self::Save | Self::Filter => {}
        }
    }
}

/// Find and Copy stay in easy reach. Save joins them when it fits; view options
/// always share the same menu so the toolbar doesn't grow with the document's features.
#[derive(Default)]
pub(crate) struct ViewerTools<'a> {
    pub copy: Option<&'a str>,
    pub wrap: bool,
    pub filter_open: Option<bool>,
    pub fold: bool,
    pub save: bool,
}

impl ViewerTools<'_> {
    pub fn show(&self, ui: &mut Ui) -> Option<ViewerTool> {
        let text = self.copy.is_some();
        let mut chosen = None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let gap = ui.spacing().item_spacing.x;
            let save_visible =
                self.save && (!text || ui.available_width() >= 4.0 * icons::size() + 3.0 * gap);
            if save_visible && icons::button(ui, Icon::Save, "Save body…", false).clicked() {
                chosen = Some(ViewerTool::Save);
            }
            let Some(copy) = self.copy else { return };
            let find_visible = ui.available_width() >= 3.0 * icons::size() + 2.0 * gap;
            let copy_visible = find_visible || ui.available_width() >= 2.0 * icons::size() + gap;
            if copy_visible && icons::button(ui, Icon::Copy, copy, false).clicked() {
                chosen = Some(ViewerTool::Copy);
            }
            if find_visible && icons::button(ui, Icon::Search, "Find", false).clicked() {
                chosen = Some(ViewerTool::Find);
            }
            icons::menu(ui, Icon::More, "More tools", |ui| {
                for (show, tool, label) in [
                    (self.fold, ViewerTool::Collapse, "Collapse all"),
                    (self.fold, ViewerTool::Expand, "Expand all"),
                    (!find_visible, ViewerTool::Find, "Find"),
                    (!copy_visible, ViewerTool::Copy, copy),
                    (self.save && !save_visible, ViewerTool::Save, "Save body…"),
                ] {
                    if show && option(ui, false, label).clicked() {
                        chosen = Some(tool);
                        ui.close();
                    }
                }
                for (tool, state, label) in [
                    (ViewerTool::Wrap, Some(self.wrap), "Wrap"),
                    (ViewerTool::Filter, self.filter_open, "Filter with JSONPath"),
                ] {
                    if let Some(mut checked) = state
                        && checkbox(ui, &mut checked, label).changed()
                    {
                        chosen = Some(tool);
                        ui.close();
                    }
                }
            });
        });
        chosen
    }
}

/// Headers as a table: names muted, values selectable and wrapping. The row under the
/// pointer offers a copy of `name: value`; `id` names its scroll area.
pub fn headers_table(ui: &mut Ui, id: &str, headers: &[(String, String)]) {
    egui::ScrollArea::vertical()
        .id_salt((id, "headers table"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let gap = ui.spacing().item_spacing.x;
            let width = ui.available_width();
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let widest = headers
                .iter()
                .map(|(name, _)| {
                    ui.fonts_mut(|fonts| {
                        fonts
                            .layout_no_wrap(name.clone(), font.clone(), Color32::PLACEHOLDER)
                            .size()
                            .x
                    })
                })
                .fold(0.0, f32::max);
            let names = widest.min(MAX_NAME_COLUMN);
            let copy = icons::size();
            let values = width - names - copy - 2.0 * gap;
            // Too narrow for two columns, each value goes under its name: narrow columns
            // broke "content-length" and "application/json" mid-word.
            let stacked = values < MIN_VALUE_COLUMN;
            let text = if stacked { width - copy - gap } else { values };
            let pointer = ui.input(|i| i.pointer.hover_pos());
            let name_label = |name: &str| {
                egui::Label::new(RichText::new(name).monospace().color(palette().text_muted)).wrap()
            };
            let value_label = |value: &str| {
                egui::Label::new(RichText::new(value).monospace())
                    .selectable(true)
                    .wrap()
            };
            for (name, value) in headers {
                ui.horizontal_top(|ui| {
                    let top = ui.cursor().top();
                    if stacked {
                        ui.allocate_ui(egui::vec2(text, 0.0), |ui| {
                            ui.set_width(text);
                            ui.vertical(|ui| {
                                ui.add(name_label(name));
                                ui.add(value_label(value));
                            });
                        });
                    } else {
                        ui.allocate_ui(egui::vec2(names, 0.0), |ui| {
                            ui.set_width(names);
                            ui.add(name_label(name));
                        });
                        ui.allocate_ui(egui::vec2(text, 0.0), |ui| {
                            ui.set_width(text);
                            ui.add(value_label(value));
                        });
                    }
                    let bottom = ui.min_rect().bottom();
                    let hovered = pointer.is_some_and(|p| {
                        ui.max_rect().x_range().contains(p.x) && (top..=bottom).contains(&p.y)
                    });
                    if hovered {
                        let label = format!("Copy {name}");
                        if icons::button(ui, Icon::Copy, &label, false).clicked() {
                            ui.ctx().copy_text(format!("{name}: {value}"));
                        }
                    } else {
                        ui.allocate_space(egui::vec2(copy, copy));
                    }
                });
                if stacked {
                    ui.add_space(4.0);
                }
            }
        });
}

/// The widest the names' column gets; longer names wrap.
const MAX_NAME_COLUMN: f32 = 240.0;
/// Below this, values go under their names instead of beside them.
const MIN_VALUE_COLUMN: f32 = 160.0;

/// Folding and the row menu of a viewer showing formatted JSON.
pub struct Folding<'a> {
    pub outline: &'a viewer::Outline,
    /// Lines whose containers are folded.
    pub folded: &'a mut std::collections::BTreeSet<usize>,
    /// Offer "Add check" and "Set variable" in the row menu (the response belongs to the
    /// open request).
    pub add_check: bool,
}

/// What a row menu asks the caller to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowAction {
    /// Add a check on the value at `path`; `value` is its text, as "Copy value" gives it.
    AddCheck { path: String, value: Option<String> },
    /// Capture the value at `path` into a variable.
    Capture { path: String },
}

const GUTTER: f32 = 12.0;

/// The fold marker of `line`, or the same space without one.
fn fold_marker(ui: &mut Ui, folding: &mut Folding<'_>, line: usize, first: bool, height: f32) {
    let foldable = first
        && folding
            .outline
            .lines
            .get(line)
            .is_some_and(|l| l.close.is_some());
    if !foldable {
        ui.allocate_space(egui::vec2(GUTTER, height));
        return;
    }
    let (rect, response) = ui.allocate_exact_size(egui::vec2(GUTTER, height), egui::Sense::click());
    let open = !folding.folded.contains(&line);
    let path = &folding.outline.lines[line].path;
    name(
        &response,
        &format!("{} {path}", if open { "Fold" } else { "Unfold" }),
    );
    if response.clicked() && !folding.folded.remove(&line) {
        folding.folded.insert(line);
    }
    let color = if response.hovered() {
        palette().accent
    } else {
        palette().text_muted
    };
    let c = rect.center();
    let points = if open {
        vec![
            c + egui::vec2(-4.0, -2.0),
            c + egui::vec2(4.0, -2.0),
            c + egui::vec2(0.0, 3.0),
        ]
    } else {
        vec![
            c + egui::vec2(-2.0, -4.0),
            c + egui::vec2(3.0, 0.0),
            c + egui::vec2(-2.0, 4.0),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
}

/// Copy path and Copy value for the line under a row, and Add check when offered.
fn row_menu(
    ui: &mut Ui,
    folding: &Folding<'_>,
    text: &str,
    line: usize,
    action: &mut Option<RowAction>,
) {
    let outline = folding.outline;
    let Some(entry) = outline.lines.get(line) else {
        return;
    };
    // What the actions act on.
    ui.label(
        RichText::new(&entry.path)
            .monospace()
            .color(palette().text_muted),
    );
    ui.separator();
    if folding.add_check && ui.button("Add check").clicked() {
        *action = Some(RowAction::AddCheck {
            path: entry.path.clone(),
            value: outline.copy_value(text, line),
        });
        ui.close();
    }
    if folding.add_check && ui.button("Set variable").clicked() {
        *action = Some(RowAction::Capture {
            path: entry.path.clone(),
        });
        ui.close();
    }
    if ui.button("Copy path").clicked() {
        ui.ctx().copy_text(entry.path.clone());
        ui.close();
    }
    if let Some(value) = outline.copy_value(text, line)
        && ui.button("Copy value").clicked()
    {
        ui.ctx().copy_text(value);
        ui.close();
    }
}

/// The line under the pointer is highlighted and offers its row menu from a "⋯" at the
/// right of the viewer, so the actions are found without right-clicking. Both stay while
/// the menu is open.
fn row_actions(
    ui: &mut Ui,
    background: egui::layers::ShapeIdx,
    folding: &Folding<'_>,
    text: &str,
    line: usize,
    action: &mut Option<RowAction>,
) {
    let Some(entry) = folding.outline.lines.get(line) else {
        return;
    };
    let clip = ui.clip_rect();
    let row = egui::Rect::from_x_y_ranges(clip.x_range(), ui.min_rect().y_range());
    let id = ui.make_persistent_id(("row actions", line));
    let open = egui::Popup::is_id_open(ui.ctx(), id.with("popup"));
    let hovered = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|pointer| row.contains(pointer));
    if !(hovered || open) {
        return;
    }
    ui.painter().set(
        background,
        egui::Shape::rect_filled(row, 2.0, palette().hover),
    );
    let spot = egui::Rect::from_min_max(
        egui::pos2(row.right() - ROW_ACTIONS_WIDTH, row.top()),
        row.max,
    );
    let button = ui.interact(spot, id, egui::Sense::click());
    // An unwrapped line can still reach the edge: the "⋯" sits on the row's own fill.
    ui.painter().rect_filled(spot, 2.0, palette().hover);
    let label = format!("Row actions {}", entry.path);
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let color = if button.hovered() || open {
        palette().text
    } else {
        palette().text_muted
    };
    for dx in [-5.0, 0.0, 5.0] {
        ui.painter()
            .circle_filled(spot.center() + egui::vec2(dx, 0.0), 1.5, color);
    }
    // Under the row, so the line acted on stays in view.
    egui::Popup::menu(&button)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| row_menu(ui, folding, text, line, action));
}

const ROW_ACTIONS_WIDTH: f32 = 24.0;

/// A read-only viewer over bounded text: only visible rows are laid out.
pub fn code_viewer(
    ui: &mut Ui,
    id: &str,
    state: &mut ViewerState,
    text: &str,
    language: Language,
    mut folding: Option<Folding<'_>>,
) -> Option<RowAction> {
    let mut action = None;
    let area = ui.max_rect();
    if ui.rect_contains_pointer(area)
        && ui.input_mut(|i| i.consume_shortcut(&crate::shortcuts::FIND))
    {
        state.open_find();
    }
    state.show_find(ui, text, &format!("Find in {id}"));

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let font = FontId::monospace(12.5);
        let char_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M')).max(1.0);
        let row_height = ui.fonts_mut(|fonts| fonts.row_height(&font));
        // Fold markers on the left; on the right the row actions' "⋯", which wrapped
        // lines must not run under.
        let gutter = if folding.is_some() {
            GUTTER + ui.spacing().item_spacing.x + ROW_ACTIONS_WIDTH
        } else {
            0.0
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // a positive count of columns
        let columns = state
            .wrap
            .then(|| ((ui.available_width() - 16.0 - gutter) / char_width).max(20.0) as usize);
        let mut rows = viewer::rows(text, columns);
        if let Some(folding) = &mut folding {
            if let Some(offset) = state.scroll_to {
                unfold_around(folding, offset, text);
            }
            rows = viewer::unfolded(rows, folding.outline, folding.folded);
        }
        let target_row = state.scroll_to.take().and_then(|offset| {
            rows.iter()
                .position(|r| r.range.end >= offset && r.range.start <= offset)
        });
        let mut scroll = egui::ScrollArea::both()
            .id_salt(id)
            .auto_shrink([false, false]);
        if let Some(row) = target_row {
            #[allow(clippy::cast_precision_loss)]
            // row indexes are far below f32 precision limits
            let offset = row as f32 * (row_height + ui.spacing().item_spacing.y);
            scroll = scroll.vertical_scroll_offset((offset - 40.0).max(0.0));
        }
        let current = state.matches.get(state.current).cloned();
        scroll.show_rows(ui, row_height, rows.len(), |ui, visible| {
            // A row with a fold marker must stay exactly as tall as a plain row: the
            // scroll area places rows by a fixed height.
            ui.spacing_mut().interact_size.y = row_height;
            // Whole lines are highlighted, so a wrapped row continuing a string stays a string.
            let mut line_spans: Option<(usize, usize, Spans)> = None;
            for index in visible {
                let row = &rows[index];
                let range = &row.range;
                let line = &text[range.clone()];
                let (start, spans) = match &line_spans {
                    Some((at, start, spans)) if *at == row.line => (*start, spans),
                    _ => {
                        let same = |other: &viewer::Row| other.line == row.line;
                        let first = rows[..index]
                            .iter()
                            .rposition(|r| !same(r))
                            .map_or(0, |i| i + 1);
                        let last = rows[index..]
                            .iter()
                            .position(|r| !same(r))
                            .map_or(rows.len(), |i| index + i);
                        let whole = rows[first].range.start..rows[last - 1].range.end;
                        let spans = highlight::line(language, &text[whole.clone()]);
                        let (_, start, spans) = line_spans.insert((row.line, whole.start, spans));
                        (*start, &*spans)
                    }
                };
                let spans = highlight::slice(spans, range.start - start..range.end - start);
                let mut job = spans_job(line, &spans, &font, f32::INFINITY);
                let first = index == 0 || rows[index - 1].line != row.line;
                let last = rows.get(index + 1).is_none_or(|next| next.line != row.line);
                for found in &state.matches {
                    if found.start < range.end && found.end > range.start {
                        let start = found.start.max(range.start) - range.start;
                        let end = found.end.min(range.end) - range.start;
                        let strong = current.as_ref() == Some(found);
                        mark(
                            &mut job,
                            start..end,
                            if strong {
                                palette().accent.gamma_multiply(0.6)
                            } else {
                                palette().accent.gamma_multiply(0.25)
                            },
                        );
                    }
                }
                let label = |job| {
                    egui::Label::new(job)
                        .selectable(true)
                        .wrap_mode(egui::TextWrapMode::Extend)
                };
                let Some(folding) = &mut folding else {
                    ui.add(label(job));
                    continue;
                };
                if last
                    && folding.folded.contains(&row.line)
                    && let Some(close) = folding.outline.lines[row.line].close
                {
                    let closing = text.split('\n').nth(close).unwrap_or_default().trim();
                    job.append(
                        &format!(" … {closing}"),
                        0.0,
                        TextFormat::simple(font.clone(), palette().text_muted),
                    );
                }
                ui.horizontal(|ui| {
                    // Filled in below once the row's extent is known.
                    let background = ui.painter().add(egui::Shape::Noop);
                    fold_marker(ui, folding, row.line, first, row_height);
                    let response = ui.add(label(job));
                    response.context_menu(|ui| {
                        row_menu(ui, folding, text, row.line, &mut action);
                    });
                    if first {
                        row_actions(ui, background, folding, text, row.line, &mut action);
                    }
                });
            }
        });
    });
    action
}

/// Unfold every container that hides the text at byte `offset`, so Find can show it.
fn unfold_around(folding: &mut Folding<'_>, offset: usize, text: &str) {
    let line = text[..offset.min(text.len())].matches('\n').count();
    folding.folded.retain(|&opener| {
        folding.outline.lines[opener]
            .close
            .is_none_or(|close| !(opener < line && line <= close))
    });
}

/// Give a byte range of a laid-out job a background, splitting sections as needed.
pub(crate) fn mark(job: &mut LayoutJob, range: std::ops::Range<usize>, background: Color32) {
    restyle(job, range, |format| format.background = background);
}

/// Change the format of a byte range of a laid-out job, splitting sections as needed.
fn restyle(job: &mut LayoutJob, range: std::ops::Range<usize>, change: impl Fn(&mut TextFormat)) {
    use egui::text::ByteIndex;
    let mut sections = Vec::with_capacity(job.sections.len() + 2);
    for section in job.sections.drain(..) {
        let (start, end): (usize, usize) = (
            section.byte_range.start.into(),
            section.byte_range.end.into(),
        );
        let cut = |a: usize, b: usize, highlighted: bool| {
            let mut part = section.clone();
            part.byte_range = ByteIndex(a)..ByteIndex(b);
            if highlighted {
                change(&mut part.format);
            }
            part
        };
        let (lo, hi) = (range.start.clamp(start, end), range.end.clamp(start, end));
        for (a, b, highlighted) in [(start, lo, false), (lo, hi, true), (hi, end, false)] {
            if a < b {
                sections.push(cut(a, b, highlighted));
            }
        }
    }
    job.sections = sections;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_states_the_save_icon_cannot_show_are_written() {
        let quiet = [SaveWord::Saved, SaveWord::Unsaved, SaveWord::Draft];
        for word in quiet {
            assert!(!word.shown(), "{word:?}");
        }
        for word in [
            SaveWord::Saving,
            SaveWord::Failed,
            SaveWord::Invalid,
            SaveWord::Loading,
            SaveWord::Unavailable,
        ] {
            assert!(word.shown(), "{word:?}");
        }
        assert_eq!(SaveWord::Failed.tone(), Tone::Error);
        assert_eq!(SaveWord::Unsaved.tone(), Tone::Warning);
    }

    #[test]
    fn an_unknown_variable_is_tinted_and_a_known_one_is_not() {
        let text = "{{$uuid}} {{missing}}";
        let job = variable_job(
            text,
            &vec![(0..text.len(), highlight::Token::Plain)],
            &FontId::monospace(12.0),
            f32::INFINITY,
            None,
        );
        let background = |at: usize| {
            job.sections
                .iter()
                .find(|section| section.byte_range.contains(&egui::text::ByteIndex(at)))
                .map(|section| section.format.background)
        };
        assert_eq!(
            background(2),
            Some(Color32::TRANSPARENT),
            "generated, so known"
        );
        assert_eq!(background(12), Some(error_tint()));
    }

    #[test]
    fn tabs_that_do_not_fit_leave_the_row_but_the_selected_one_stays() {
        let widths = [40.0, 40.0, 40.0, 40.0];
        // 4 × 40 + 3 gaps of 4 = 172.
        assert_eq!(
            shown_tabs(&widths, widths.len(), Some(0), 172.0, 30.0, 4.0),
            [0, 1, 2, 3]
        );
        // 100 wide, 30 for More: two tabs (88 with their gaps) fit before it.
        assert_eq!(
            shown_tabs(&widths, widths.len(), Some(0), 120.0, 30.0, 4.0),
            [0, 1]
        );
        // The selected tab takes the place of the last one that fitted.
        assert_eq!(
            shown_tabs(&widths, widths.len(), Some(3), 120.0, 30.0, 4.0),
            [0, 3]
        );
        // Even when nothing else fits.
        assert_eq!(
            shown_tabs(&widths, widths.len(), Some(2), 50.0, 30.0, 4.0),
            [2]
        );
        assert_eq!(
            shown_tabs(&widths, widths.len(), None, 50.0, 30.0, 4.0),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn saved_values_are_labelled_by_their_first_line_shortened() {
        assert_eq!(saved_label("42", false).display(), "42");
        assert_eq!(saved_label("", false), vars::ValueLabel::Empty);
        assert_eq!(saved_label("secret", true).display(), "••••••••");
        assert_eq!(
            saved_label("line one\nline two", false).display(),
            "line one…"
        );
        let long = "x".repeat(61);
        assert_eq!(
            saved_label(&long, false).display(),
            format!("{}…", "x".repeat(60))
        );
        assert_eq!(
            saved_label(&"x".repeat(60), false).display(),
            "x".repeat(60)
        );
    }

    #[test]
    fn marking_splits_sections_and_keeps_the_text() {
        let font = FontId::monospace(12.0);
        let text = "\"key\": 1";
        let mut job = spans_job(text, &highlight::json(text), &font, f32::INFINITY);
        mark(&mut job, 2..7, Color32::RED);
        let range = |s: &egui::text::LayoutSection| -> std::ops::Range<usize> {
            s.byte_range.start.into()..s.byte_range.end.into()
        };
        let covered: Vec<_> = job.sections.iter().map(range).collect();
        assert_eq!(covered.first().unwrap().start, 0);
        assert_eq!(covered.last().unwrap().end, text.len());
        assert!(covered.windows(2).all(|w| w[0].end == w[1].start));
        let marked: String = job
            .sections
            .iter()
            .filter(|s| s.format.background == Color32::RED)
            .map(|s| &text[range(s)])
            .collect();
        assert_eq!(marked, "ey\": ");
    }

    #[test]
    fn viewer_search_steps_and_wraps_around() {
        let mut state = ViewerState::new();
        state.query = "ab".into();
        state.refresh("ab ab ab");
        assert_eq!(state.match_status(), "Match 1 of 3");
        state.step(false);
        assert_eq!(state.match_status(), "Match 3 of 3");
        state.step(true);
        assert_eq!(state.match_status(), "Match 1 of 3");
        state.query = "zz".into();
        state.refresh("ab ab ab");
        assert_eq!(state.match_status(), "No matches");
        state.step(true);
        state.query.clear();
        state.refresh("ab");
        assert_eq!(state.match_status(), "");
    }
}
