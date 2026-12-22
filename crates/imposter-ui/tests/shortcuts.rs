//! Keyboard shortcuts, including palette modes and how dialogs block shortcuts.
#![cfg(test)]
#![allow(clippy::disallowed_methods)] // drives the app from outside its event loop

mod support;

use egui::{Key, Modifiers, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use imposter_app::core::settings::AppSettings;
use imposter_app::store::{collections, kv};
use imposter_testkit::{Server, response};
use imposter_ui::app::Screen;
use imposter_ui::theme::{contrast, of};
use support::{click, collection, request, save_state, settle, start, start_with, type_into};

fn press(app: &mut support::App, key: Key) {
    app.harness.key_press_modifiers(Modifiers::COMMAND, key);
    app.harness.run_steps(2);
}

fn manual_save(store: &imposter_app::store::Store) {
    store
        .call_blocking(|db| {
            kv::set_app_settings(
                db,
                &AppSettings {
                    autosave: false,
                    ..AppSettings::default()
                },
            )
        })
        .unwrap();
}

#[test]
fn send_shortcuts_send_the_open_request() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|_, _| response("200 OK", &[], b"ok")));
    let url = server.url.clone();
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        request(store, api.id, "Get", &url);
    });
    click(&mut app.harness, "GET Get");
    settle(&mut app.harness);

    press(&mut app, Key::Enter);
    settle(&mut app.harness);
    press(&mut app, Key::R);
    settle(&mut app.harness);

    assert_eq!(server.requests().len(), 2);
}

#[test]
fn save_shortcut_saves_the_request() {
    let mut app = start_with(|store| {
        manual_save(store);
        let api = collection(store, "API");
        request(store, api.id, "Get", "http://h");
    });
    app.harness.state_mut().state.settings.autosave = false;
    click(&mut app.harness, "GET Get");
    settle(&mut app.harness);
    type_into(&mut app.harness, "Request URL", "/x");

    press(&mut app, Key::S);
    settle(&mut app.harness);

    let saved = app
        .harness
        .state()
        .store()
        .call_blocking(|db| collections::requests(db, imposter_app::core::ids::CollectionId(1)))
        .unwrap();
    assert_eq!(saved[0].template.url, "http://h/x");
}

#[test]
fn new_shortcut_creates_a_request_or_first_a_collection() {
    let mut app = start();
    press(&mut app, Key::N);
    // The dialog's title; the empty pane also has a New Collection button.
    app.harness
        .get_by_role_and_label(egui::accesskit::Role::Label, "New Collection");
    click(&mut app.harness, "Cancel");

    let mut app = start_with(|store| {
        collection(store, "API");
    });
    press(&mut app, Key::N);
    app.harness
        .get_by_role_and_label(egui::accesskit::Role::Label, "New Request");
}

#[test]
fn shortcuts_do_nothing_while_a_dialog_is_open_or_off_their_screen() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|_, _| response("200 OK", &[], b"ok")));
    let url = server.url.clone();
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        request(store, api.id, "Get", &url);
    });
    click(&mut app.harness, "GET Get");
    settle(&mut app.harness);

    press(&mut app, Key::N);
    press(&mut app, Key::Enter);
    settle(&mut app.harness);
    assert_eq!(server.requests().len(), 0, "the dialog blocks Send");
    click(&mut app.harness, "Cancel");

    support::open_screen(&mut app.harness, "History");
    settle(&mut app.harness);
    press(&mut app, Key::Enter);
    press(&mut app, Key::N);
    settle(&mut app.harness);
    assert_eq!(
        server.requests().len(),
        0,
        "Send belongs to the Requests screen"
    );
    assert!(app.harness.state().state.dialog.is_none());
    assert_eq!(app.harness.state().state.screen, Screen::History);
}

#[test]
fn find_opens_in_the_viewer_under_the_pointer() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Get", "http://h");
    });
    click(&mut app.harness, "GET Get");
    settle(&mut app.harness);
    app.harness.state_mut().state.response.show(
        imposter_app::core::execution::Response {
            status: 200,
            body: b"alpha".to_vec(),
            ..Default::default()
        },
        imposter_ui::viewer::PreviewLimit::default(),
    );
    app.harness.run_steps(2);
    let body = app.harness.get_by_label("Copy body").rect();
    app.harness.hover_at(body.center() + egui::vec2(0.0, 80.0));
    app.harness.run_steps(1);

    press(&mut app, Key::F);

    app.harness.get_by_label("Find in response body");
}

#[test]
fn the_save_icon_saves_and_the_status_is_one_word() {
    use egui_kittest::kittest::NodeT;
    let mut app = start_with(|store| {
        manual_save(store);
        let api = collection(store, "API");
        request(store, api.id, "Get", "http://h");
    });
    app.harness.state_mut().state.settings.autosave = false;
    click(&mut app.harness, "GET Get");
    settle(&mut app.harness);
    let disabled = |app: &support::App| {
        app.harness
            .get_by_label("Save request")
            .accesskit_node()
            .is_disabled()
    };
    // The icon is in the text color only while there is something to save.
    let icon_colors = |app: &support::App| {
        let area = app.harness.get_by_label("Save request").rect();
        app.harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect)
                    if area.contains_rect(rect.rect) && rect.stroke.width > 0.0 =>
                {
                    Some(rect.stroke.color)
                }
                egui::Shape::LineSegment { points, stroke } if area.contains(points[0]) => {
                    Some(stroke.color)
                }
                egui::Shape::Text(glyph)
                    if area.contains_rect(glyph.visual_bounding_rect())
                        && glyph.galley.job.text
                            == imposter_ui::icons::Icon::Save.glyph().to_string() =>
                {
                    Some(glyph.fallback_color)
                }
                _ => None,
            })
            .filter(|color| *color != egui::Color32::TRANSPARENT)
            .collect::<Vec<_>>()
    };
    let text = imposter_ui::theme::palette().text;
    assert_eq!(save_state(&app.harness, "Save request"), "Saved");
    assert!(disabled(&app), "nothing to save");
    let resting = icon_colors(&app);
    assert!(
        !resting.is_empty() && !resting.contains(&text),
        "{resting:?}"
    );

    type_into(&mut app.harness, "Request URL", "/x");
    assert_eq!(save_state(&app.harness, "Save request"), "Unsaved");
    assert!(!disabled(&app));
    app.harness.hover_at(egui::pos2(0.0, 0.0));
    app.harness.run_steps(2);
    let ready = icon_colors(&app);
    assert!(
        !ready.is_empty() && ready.iter().all(|c| *c == text),
        "{ready:?}"
    );
    click(&mut app.harness, "Save request");
    settle(&mut app.harness);

    assert_eq!(save_state(&app.harness, "Save request"), "Saved");
    let saved = app
        .harness
        .state()
        .store()
        .call_blocking(|db| collections::requests(db, imposter_app::core::ids::CollectionId(1)))
        .unwrap();
    assert_eq!(saved[0].template.url, "http://h/x");
}

fn with_open_request() -> support::App {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Get", "http://h/old");
    });
    click(&mut app.harness, "GET Get");
    settle(&mut app.harness);
    app
}

#[test]
fn palette_shift_p_opens_the_command_palette() {
    let mut app = start();
    app.harness
        .key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::P);
    settle(&mut app.harness);

    app.harness
        .get_by_role_and_label(egui::Role::Label, "Command palette");
    assert!(app.harness.query_by_label("Recent requests").is_none());
    support::text_input(&app.harness, "Command palette search").type_text("Go to Settings");
    app.harness.run_steps(2);
    app.harness.get_by_label("Go to Settings");
}

#[test]
fn palette_p_finds_requests_only() {
    let mut app = with_open_request();
    press(&mut app, Key::P);
    settle(&mut app.harness);

    app.harness.get_by_label("Recent requests");
    app.harness.get_by_label("GET API › Get");
    for label in ["Command palette", "Actions", "Environments"] {
        assert!(
            app.harness
                .query_by_role_and_label(egui::Role::Label, label)
                .is_none(),
            "{label}"
        );
    }
}

#[test]
fn palette_k_opens_no_dialog() {
    let mut app = start();
    press(&mut app, Key::K);
    settle(&mut app.harness);

    assert!(app.harness.state().state.dialog.is_none());
}

#[test]
fn select_url_shortcut_lets_typing_replace_the_url() {
    let mut app = with_open_request();
    press(&mut app, Key::L);
    app.harness.run_steps(2);
    app.harness.key_press(Key::Backspace);
    app.harness.run_steps(1);
    support::text_input(&app.harness, "Request URL").type_text("http://h/new");
    app.harness.run_steps(2);

    let pane = app.harness.state().state.editor.as_ref().unwrap();
    assert_eq!(pane.editor.url, "http://h/new");
}

fn assert_selected_url_is_readable(theme: Theme, theme_label: &str) {
    let url = "http://{{host}}/users";
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Users", url);
    });
    support::open_screen(&mut app.harness, "Settings");
    support::open_settings_category(&mut app.harness, "Appearance");
    click(&mut app.harness, theme_label);
    support::open_screen(&mut app.harness, "Requests");
    click(&mut app.harness, "GET Users");
    settle(&mut app.harness);
    press(&mut app, Key::L);
    app.harness.step();

    assert_eq!(app.harness.ctx.theme(), theme);
    let field = support::text_input(&app.harness, "Request URL");
    assert_eq!(field.accesskit_node().text_selection().unwrap().text(), url);

    let text = app
        .harness
        .output()
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text)
                if text.galley.job.text == url && field.rect().contains(text.pos) =>
            {
                Some(text)
            }
            _ => None,
        })
        .unwrap();
    let [row] = text.galley.rows.as_slice() else {
        panic!("the URL should fit on one line");
    };
    let background = of(theme).selected;
    let mesh = &row.visuals.mesh;
    let glyphs = row.visuals.glyph_vertex_range.clone();
    assert!(
        mesh.vertices[glyphs.end..]
            .iter()
            .any(|vertex| vertex.color == background),
        "{theme:?} URL selection background"
    );
    assert!(!glyphs.is_empty());
    for vertex in &mesh.vertices[glyphs] {
        assert_eq!(
            vertex.color.a(),
            255,
            "{theme:?} selected URL glyph opacity"
        );
        let ratio = contrast(vertex.color, background);
        assert!(
            ratio >= 4.5,
            "{theme:?} selected URL glyph contrast: {ratio:.2}"
        );
    }
}

#[test]
fn selected_url_glyphs_are_readable_in_dark_theme() {
    assert_selected_url_is_readable(Theme::Dark, "Theme: Dark");
}

#[test]
fn selected_url_glyphs_are_readable_in_light_theme() {
    assert_selected_url_is_readable(Theme::Light, "Theme: Light");
}

#[test]
fn duplicate_and_rename_shortcuts_act_on_the_open_request() {
    let mut app = with_open_request();
    press(&mut app, Key::D);
    settle(&mut app.harness);
    let names: Vec<String> = app
        .harness
        .state()
        .state
        .tree
        .as_ref()
        .unwrap()
        .source
        .requests
        .iter()
        .map(|r| r.name.clone())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");

    app.harness.key_press(Key::F2);
    app.harness.run_steps(2);
    app.harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Rename");
    click(&mut app.harness, "Cancel");
    app.harness
        .key_press_modifiers(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::R);
    app.harness.run_steps(2);
    app.harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Rename");
    click(&mut app.harness, "Cancel");
    settle(&mut app.harness);
    let sent = app
        .harness
        .state()
        .store()
        .call_blocking(|db| imposter_app::store::executions::count(db))
        .unwrap();
    assert_eq!(sent, 0, "Ctrl+Shift+R renames; it does not send");
}

#[test]
fn sidebar_settings_and_the_shortcut_sheet() {
    let mut app = with_open_request();
    assert!(app.harness.state().state.layout.sidebar_visible);
    press(&mut app, Key::B);
    assert!(!app.harness.state().state.layout.sidebar_visible);
    press(&mut app, Key::B);
    assert!(app.harness.state().state.layout.sidebar_visible);

    app.harness
        .key_press_modifiers(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Slash);
    app.harness.run_steps(2);
    app.harness.get_by_label("Keyboard shortcuts");
    app.harness
        .get_by_label("Show or hide the collections sidebar");
    // Grouped, with alternatives joined by "or" (Send and Rename have two each).
    for group in ["Navigate", "Send", "Edit", "View"] {
        // By role: "Send" also names the Send button.
        app.harness
            .get_by_role_and_label(egui::accesskit::Role::Label, group);
    }
    assert_eq!(app.harness.query_all_by_label("or").count(), 2);
    // Keys as keyboards print them, one cap each; never egui's "Slash".
    app.harness.get_by_label("Ctrl Shift /");
    app.harness.get_by_label("Ctrl Shift P");
    assert!(app.harness.query_by_label_contains("Slash").is_none());
    // The widest keys (two alternatives) do not push their description out of line.
    let send = app
        .harness
        .get_by_label("Send (or cancel the running request)")
        .rect();
    let settings = app.harness.get_by_label("Open Settings").rect();
    assert!(
        (send.left() - settings.left()).abs() < 0.5,
        "{send:?} {settings:?}"
    );
    let navigate = app.harness.get_by_label("Navigate").rect();
    let view = app.harness.get_by_label("View").rect();
    assert!(navigate.top() < view.top());
    press(&mut app, Key::B);
    assert!(
        app.harness.state().state.layout.sidebar_visible,
        "shortcuts are inert while the sheet is open"
    );
    app.harness.key_press(Key::Escape);
    app.harness.run_steps(2);
    assert!(
        app.harness.query_by_label("Keyboard shortcuts").is_none(),
        "Esc closes the sheet"
    );

    press(&mut app, Key::Comma);
    settle(&mut app.harness);
    assert_eq!(app.harness.state().state.screen, Screen::Settings);
}

#[test]
fn find_uses_the_focused_json_editor_before_the_hovered_response() {
    use imposter_app::core::execution::Response;
    use imposter_app::core::model::{BodyType, RequestTemplate};
    use imposter_ui::viewer::PreviewLimit;

    let mut app = start_with(|store| {
        let api = collection(store, "API");
        store
            .call_blocking(move |db| {
                let template = RequestTemplate {
                    name: "Editor".into(),
                    url: "http://h".into(),
                    body_type: BodyType::Json,
                    body: br#"{"value":1}"#.to_vec(),
                    ..Default::default()
                };
                collections::create_request(db, api.id, None, &template)
            })
            .unwrap();
    });
    click(&mut app.harness, "GET Editor");
    settle(&mut app.harness);
    app.harness.state_mut().state.response.show(
        Response {
            status: 200,
            body: b"another pane".to_vec(),
            ..Default::default()
        },
        PreviewLimit::default(),
    );
    app.harness.run_steps(2);
    click(&mut app.harness, "Request body");
    let response = app.harness.get_by_label("Copy body").rect();
    app.harness
        .hover_at(response.center() + egui::vec2(0.0, 64.0));
    app.harness.run_steps(2);
    press(&mut app, Key::F);
    app.harness
        .get_by_role_and_label(egui::accesskit::Role::TextInput, "Find in request body");
    assert!(
        app.harness
            .query_by_label("Find in response body")
            .is_none()
    );
}
