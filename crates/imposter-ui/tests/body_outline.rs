//! Editing and folding the same JSON request body through the real Body tab.
#![cfg(test)]
#![allow(clippy::disallowed_methods)] // drives the app from outside its event loop

mod support;

use egui::accesskit::{Action, ActionData, ActionRequest, Role, TextPosition, TextSelection};
use egui::{Event, Key, Modifiers, OutputCommand};
use egui_kittest::kittest::{NodeT, Queryable};
use imposter_app::core::model::{BodyType, RequestTemplate};
use imposter_app::store::collections::{self, create_request};
use imposter_testkit::{Server, response};
use support::{click, collection, settle, start_with, text_input};

const BODY: &str = "{\n  \"unicode\": \"λ\",\n  \"nested\": {\n    \"name\": \"é\",\n    \"id\": 2\n  },\n  \"total\": 2\n}";

fn request_with_body(body: &str, url: &str) -> support::App {
    let mut app = start_with(|store| {
        support::manual_save(store);
        let api = collection(store, "API");
        for name in ["First", "Second"] {
            let template = RequestTemplate {
                name: name.to_owned(),
                url: url.into(),
                body_type: BodyType::Json,
                body: body.as_bytes().to_vec(),
                ..Default::default()
            };
            store
                .call_blocking(move |db| create_request(db, api.id, None, &template))
                .unwrap();
        }
    });
    click(&mut app.harness, "GET First");
    settle(&mut app.harness);
    app
}

fn raw(app: &support::App) -> &str {
    &app.harness
        .state()
        .state
        .editor
        .as_ref()
        .unwrap()
        .editor
        .body_text
}

fn id(app: &support::App) -> imposter_app::core::ids::RequestId {
    app.harness
        .state()
        .state
        .editor
        .as_ref()
        .unwrap()
        .editor
        .id()
        .unwrap()
}

fn displayed(app: &support::App) -> String {
    text_input(&app.harness, "Request body")
        .query_all_by_role(Role::TextRun)
        .filter_map(|node| node.accesskit_node().value())
        .collect()
}

fn body_tool(app: &mut support::App, label: &str) {
    click(&mut app.harness, "More body tools");
    click(&mut app.harness, label);
}

/// Use the editor's accessible text coordinates to set the caret precisely.
fn caret_at(app: &mut support::App, line: &str, after: &str) {
    let field = text_input(&app.harness, "Request body");
    let (target_node, target_tree) = field.accesskit_node().locate();
    let row = field
        .query_all_by_role(Role::TextRun)
        .find(|node| {
            node.accesskit_node()
                .value()
                .is_some_and(|value| value.contains(line))
        })
        .unwrap();
    let node = row.accesskit_node();
    let value = node.value().unwrap();
    let byte = value.find(after).unwrap() + after.len();
    let at = TextPosition {
        node: node.locate().0,
        character_index: value[..byte].chars().count(),
    };
    field.focus();
    app.harness.run_steps(1);
    app.harness
        .event(Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetTextSelection,
            target_node,
            target_tree,
            data: Some(ActionData::SetTextSelection(TextSelection {
                anchor: at,
                focus: at,
            })),
        }));
    app.harness.run_steps(1);
}

fn type_text(app: &mut support::App, value: &str) {
    app.harness.event(Event::Text(value.into()));
    app.harness.run_steps(2);
}

fn clipboard(app: &mut support::App, event: Event) -> String {
    app.harness.event(event);
    app.harness.step();
    app.harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

#[test]
fn folded_json_can_be_edited_and_undo_preserves_hidden_source() {
    let mut app = request_with_body(BODY, "http://unused.test");
    click(&mut app.harness, "Fold $.nested");
    assert!(displayed(&app).contains("\"nested\": {…}"));
    assert!(!displayed(&app).contains("\"name\""));
    assert_eq!(raw(&app), BODY);

    caret_at(&mut app, "\"total\"", "\"total\": 2");
    type_text(&mut app, "3");
    assert_eq!(raw(&app), BODY.replace("\"total\": 2", "\"total\": 23"));
    app.harness.get_by_label("Unfold $.nested");

    for (modifiers, expected) in [
        (Modifiers::COMMAND, BODY.to_owned()),
        (
            Modifiers::COMMAND | Modifiers::SHIFT,
            BODY.replace("\"total\": 2", "\"total\": 23"),
        ),
    ] {
        app.harness.key_press_modifiers(modifiers, Key::Z);
        app.harness.run_steps(2);
        assert_eq!(raw(&app), expected);
        app.harness.get_by_label("Unfold $.nested");
    }
}

#[test]
fn copy_and_cut_include_hidden_text_and_delete_at_a_fold_first_reveals_it() {
    let mut app = request_with_body(BODY, "http://unused.test");
    click(&mut app.harness, "Fold $.nested");
    caret_at(&mut app, "\"nested\"", "\"nested\": {");
    app.harness.key_press(Key::Delete);
    app.harness.run_steps(2);
    assert_eq!(raw(&app), BODY);
    app.harness.get_by_label("Fold $.nested");

    click(&mut app.harness, "Fold $.nested");
    caret_at(&mut app, "\"nested\"", "\"nested\": {");
    app.harness
        .key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    app.harness.run_steps(1);
    assert_eq!(
        clipboard(&mut app, Event::Copy),
        "\n    \"name\": \"é\",\n    \"id\": 2\n  "
    );

    app.harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.harness.run_steps(1);
    assert_eq!(clipboard(&mut app, Event::Cut), BODY);
    assert_eq!(raw(&app), "");
    app.harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    app.harness.run_steps(2);
    assert_eq!(raw(&app), BODY);
}

#[test]
fn invalid_json_expands_folds_and_format_makes_compact_templates_foldable() {
    let mut app = request_with_body(BODY, "http://unused.test");
    click(&mut app.harness, "Fold $.nested");
    caret_at(&mut app, "\"total\"", "\"total\": 2");
    type_text(&mut app, "x");
    assert_eq!(raw(&app), BODY.replace("\"total\": 2", "\"total\": 2x"));
    assert!(app.harness.query_by_label("Unfold $.nested").is_none());
    assert!(displayed(&app).contains("\"name\""));
    app.harness.key_press(Key::Backspace);
    app.harness.run_steps(2);
    assert_eq!(raw(&app), BODY);
    app.harness.get_by_label("Fold $.nested");

    let compact = r#"{"nested":{"n":{{n}}}}"#;
    text_input(&app.harness, "Request body").set_text_value_accesskit(compact);
    app.harness.run_steps(2);
    assert_eq!(raw(&app), compact);
    assert!(app.harness.query_by_label("Fold $.nested").is_none());
    click(&mut app.harness, "Format body");
    assert!(raw(&app).contains("\"n\": {{n}}"));
    click(&mut app.harness, "Fold $.nested");
    assert!(displayed(&app).contains("\"nested\": {…}"));
}

#[test]
fn folds_stay_with_the_request_and_find_reveals_a_match() {
    let mut app = request_with_body(BODY, "http://unused.test");
    body_tool(&mut app, "Collapse all");
    app.harness
        .get_by_role_and_label(Role::Button, "Unfold $.nested");
    click(&mut app.harness, "GET Second");
    settle(&mut app.harness);
    app.harness.get_by_label("Fold $.nested");
    click(&mut app.harness, "GET First");
    settle(&mut app.harness);
    app.harness.get_by_label("Unfold $.nested");

    app.harness
        .get_by_label("Unfold $.nested")
        .click_accesskit();
    app.harness.run_steps(2);
    app.harness.get_by_label("Fold $.nested").focus();
    app.harness.run_steps(1);
    app.harness.key_press(Key::Enter);
    app.harness.run_steps(2);
    app.harness.get_by_label("Unfold $.nested");

    app.harness
        .get_by_role_and_label(Role::Button, "Find in request body")
        .click();
    app.harness.run_steps(2);
    let field = text_input(&app.harness, "Find in request body");
    assert!(field.is_focused());
    field.type_text("\"id\"");
    app.harness.run_steps(2);
    app.harness.get_by_label("Match 1 of 1");
    app.harness.get_by_label("Fold $.nested");
    assert!(displayed(&app).contains("\"id\""));
    body_tool(&mut app, "Collapse all");
    body_tool(&mut app, "Expand all");
    assert_eq!(raw(&app), BODY);
}

#[test]
fn multiline_containers_on_the_same_source_line_can_be_folded_independently() {
    let body = "{ \"nested\": [\n  2\n] }";
    let mut app = request_with_body(body, "http://unused.test");
    click(&mut app.harness, "Folds on this line");
    click(&mut app.harness, "Fold $.nested");
    assert!(displayed(&app).contains("{ \"nested\": […] }"));
    assert_eq!(raw(&app), body);
}

#[test]
fn saving_and_sending_a_folded_body_use_the_complete_original_text() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|_, _| response("200 OK", &[], b"ok")));
    let mut app = request_with_body(BODY, &server.url);
    click(&mut app.harness, "Fold $.nested");
    caret_at(&mut app, "\"total\"", "\"total\": 2");
    type_text(&mut app, "3");
    let expected = BODY.replace("\"total\": 2", "\"total\": 23");
    click(&mut app.harness, "Save request");
    settle(&mut app.harness);
    let request = id(&app);
    let stored = app
        .harness
        .state()
        .store()
        .call_blocking(move |db| collections::request(db, request))
        .unwrap()
        .unwrap();
    assert_eq!(stored.template.body, expected.as_bytes());
    app.harness.get_by_label("Unfold $.nested");

    click(&mut app.harness, "Send");
    settle(&mut app.harness);
    assert_eq!(server.requests()[0].body, expected.as_bytes());
    assert_eq!(raw(&app), expected);
}
