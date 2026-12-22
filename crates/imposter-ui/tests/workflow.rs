//! The request workflow through the real UI and a real database.
#![cfg(test)]
#![allow(clippy::disallowed_methods)] // drives the app from outside its event loop

mod support;

use egui::accesskit::Role;

use egui_kittest::kittest::{NodeT, Queryable};
use imposter_app::core::settings::AppSettings;
use imposter_app::store::{collections, executions, kv};
use imposter_testkit::{Server, response};
use imposter_ui::app::CloseState;
use support::{
    advance_time, answer_name, click, collection, request, save_state, settle, start, start_with,
    type_into,
};

#[test]
fn an_empty_database_offers_to_create_a_collection() {
    let mut app = start();

    app.harness.get_by_label("Start with a collection");
    assert!(
        app.harness
            .get_by_label("Collection")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        app.harness
            .get_by_label("Collection actions")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        !app.harness
            .get_by_label("New")
            .accesskit_node()
            .is_disabled()
    );
    click(&mut app.harness, "New");
    assert!(
        app.harness
            .get_by_label("New Folder")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        app.harness
            .get_by_label("New Request")
            .accesskit_node()
            .is_disabled()
    );
    support::click_menu_item(&mut app.harness, "New Collection");
    answer_name(&mut app.harness, "My API");

    app.harness.get_by_label("This collection is empty");
    assert!(
        !app.harness
            .get_by_label("Collection actions")
            .accesskit_node()
            .is_disabled()
    );
    let stored = app
        .harness
        .state()
        .store()
        .call_blocking(collections::collections)
        .unwrap();
    assert_eq!(
        stored.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["My API"]
    );
}

#[test]
fn new_requests_open_in_the_editor_and_autosave_after_window_focus_leaves() {
    let mut app = start_with(|store| {
        collection(store, "API");
    });

    click(&mut app.harness, "New");
    support::click_menu_item(&mut app.harness, "New Request");
    answer_name(&mut app.harness, "Health");
    app.harness.get_by_label("API / Health");

    advance_time(&mut app.harness, 0.0);
    type_into(
        &mut app.harness,
        "Request URL",
        "https://example.com/health?verbose=1",
    );
    assert_eq!(save_state(&app.harness, "Save request"), "Unsaved");
    assert!(support::text_input(&app.harness, "Request URL").is_focused());
    advance_time(&mut app.harness, 0.6);
    settle(&mut app.harness);
    assert_eq!(save_state(&app.harness, "Save request"), "Unsaved");
    app.harness.input_mut().focused = false;
    advance_time(&mut app.harness, 0.0);
    advance_time(&mut app.harness, 0.4);
    settle(&mut app.harness);
    assert_eq!(save_state(&app.harness, "Save request"), "Unsaved");
    advance_time(&mut app.harness, 0.2);
    settle(&mut app.harness);

    assert_eq!(save_state(&app.harness, "Save request"), "Saved");
    let id = app
        .harness
        .state()
        .state
        .editor
        .as_ref()
        .unwrap()
        .editor
        .id()
        .unwrap();
    let stored = app
        .harness
        .state()
        .store()
        .call_blocking(move |db| collections::request(db, id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.template.url, "https://example.com/health?verbose=1");
    assert_eq!(
        stored.template.queries.len(),
        1,
        "typing the URL fills the parameter rows"
    );
    assert_eq!(stored.template.queries[0].name, "verbose");
}

#[test]
fn sending_shows_the_response_and_records_a_run() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|_, _| {
        response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{"ok":true}"#,
        )
    }));
    let url = format!("{}/ping", server.url);
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        request(store, api.id, "Ping", &url);
    });
    click(&mut app.harness, "GET Ping");
    settle(&mut app.harness);

    click(&mut app.harness, "Send");
    settle(&mut app.harness);

    app.harness.get_by_label("200 OK");
    app.harness.get_by_label_contains("\"ok\": true");
    app.harness.get_by_label("Recorded runs");
    assert_eq!(server.requests().len(), 1);
    let runs = app
        .harness
        .state()
        .store()
        .call_blocking(|db| executions::count(db))
        .unwrap();
    assert_eq!(runs, 1);
}

#[test]
fn a_failed_send_explains_itself_without_recording() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Broken", "not a url");
    });
    click(&mut app.harness, "GET Broken");
    settle(&mut app.harness);

    click(&mut app.harness, "Send");
    settle(&mut app.harness);

    app.harness
        .get_by_label("Not sent: Enter an absolute HTTP or HTTPS URL");
    assert_eq!(
        app.harness
            .state()
            .store()
            .call_blocking(|db| executions::count(db))
            .unwrap(),
        0
    );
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
fn switching_requests_with_unsaved_changes_asks_and_discard_restores_the_saved_state() {
    let mut app = start_with(|store| {
        manual_save(store);
        let api = collection(store, "API");
        request(store, api.id, "First", "http://first");
        request(store, api.id, "Second", "http://second");
    });
    click(&mut app.harness, "GET First");
    settle(&mut app.harness);
    type_into(&mut app.harness, "Request URL", "/changed");

    click(&mut app.harness, "GET Second");
    app.harness
        .get_by_label("Save changes to \"First\" before continuing?");
    click(&mut app.harness, "Discard");
    settle(&mut app.harness);

    app.harness.get_by_label("API / Second");
    let first = app
        .harness
        .state()
        .store()
        .call_blocking(collections::collections)
        .unwrap()[0]
        .id;
    let tree = app
        .harness
        .state()
        .store()
        .call_blocking(move |db| collections::tree(db, first))
        .unwrap()
        .unwrap();
    let first_id = tree.requests.iter().find(|r| r.name == "First").unwrap().id;
    let stored = app
        .harness
        .state()
        .store()
        .call_blocking(move |db| collections::request(db, first_id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.template.url, "http://first");
}

#[test]
fn saving_from_the_guard_persists_then_navigates() {
    let mut app = start_with(|store| {
        manual_save(store);
        let api = collection(store, "API");
        request(store, api.id, "First", "http://first");
        request(store, api.id, "Second", "http://second");
    });
    click(&mut app.harness, "GET First");
    settle(&mut app.harness);
    type_into(&mut app.harness, "Request URL", "/saved");
    assert_eq!(save_state(&app.harness, "Save request"), "Unsaved");

    click(&mut app.harness, "GET Second");
    click(&mut app.harness, "Save");
    settle(&mut app.harness);

    app.harness.get_by_label("API / Second");
    let stored = app.harness.state().store().call_blocking(|db| {
        let api = collections::collections(db)?[0].id;
        let tree = collections::tree(db, api)?.unwrap();
        let first = tree.requests.iter().find(|r| r.name == "First").unwrap().id;
        collections::request(db, first)
    });
    assert_eq!(stored.unwrap().unwrap().template.url, "http://first/saved");
}

#[test]
fn cancel_keeps_the_edits_and_the_current_request() {
    let mut app = start_with(|store| {
        manual_save(store);
        let api = collection(store, "API");
        request(store, api.id, "First", "http://first");
        request(store, api.id, "Second", "http://second");
    });
    click(&mut app.harness, "GET First");
    settle(&mut app.harness);
    type_into(&mut app.harness, "Request URL", "/kept");

    click(&mut app.harness, "GET Second");
    click(&mut app.harness, "Cancel");
    settle(&mut app.harness);

    app.harness.get_by_label("API / First");
    assert_eq!(
        app.harness
            .state()
            .state
            .editor
            .as_ref()
            .unwrap()
            .editor
            .url,
        "http://first/kept"
    );
}

#[test]
fn closing_saves_pending_edits_and_ui_state_then_closes() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Only", "http://only");
    });
    click(&mut app.harness, "GET Only");
    settle(&mut app.harness);
    type_into(&mut app.harness, "Request URL", "/edited");

    app.harness.state_mut().request_close();
    settle(&mut app.harness);

    assert_eq!(app.harness.state().close_state(), CloseState::Ready);
    let store = app.harness.state().store().clone();
    let saved = store
        .call_blocking(|db| {
            let api = collections::collections(db)?[0].id;
            let tree = collections::tree(db, api)?.unwrap();
            collections::request(db, tree.requests[0].id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(saved.template.url, "http://only/edited");
    let last: Option<serde_json::Value> = store
        .call_blocking(|db| kv::get(db, kv::Table::UiState, "last"))
        .unwrap();
    assert_eq!(
        last.unwrap()["request_id"],
        serde_json::json!(saved.id.unwrap().0)
    );
}

#[test]
fn the_last_request_reopens_on_the_next_start() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Remembered", "http://remembered");
    });
    click(&mut app.harness, "GET Remembered");
    settle(&mut app.harness);
    app.harness.state_mut().request_close();
    settle(&mut app.harness);
    let dir = app.dir;
    drop(app.harness);

    let mut reopened = support::harness_at(dir.path(), egui::vec2(1400.0, 900.0));
    settle(&mut reopened);

    reopened.get_by_label("API / Remembered");
}

#[test]
fn deleting_the_open_request_clears_the_editor() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Doomed", "http://doomed");
    });
    click(&mut app.harness, "GET Doomed");
    settle(&mut app.harness);
    let id = app
        .harness
        .state()
        .state
        .editor
        .as_ref()
        .unwrap()
        .editor
        .id()
        .unwrap();

    app.harness.state_mut().state.dialog = Some(imposter_ui::dialogs::Dialog::Confirm {
        title: "Delete".into(),
        message: "Delete \"Doomed\"?".into(),
        confirm: "Delete".into(),
        purpose: imposter_ui::dialogs::ConfirmPurpose::Delete(imposter_ui::tree::NodeId::Request(
            id,
        )),
    });
    app.harness.run_steps(2);
    support::click_button(&mut app.harness, "Delete");
    settle(&mut app.harness);

    app.harness.get_by_label("This collection is empty");
    assert!(
        app.harness
            .state()
            .store()
            .call_blocking(move |db| collections::request(db, id))
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_chosen_layout_does_not_change_with_the_window_width() {
    use imposter_ui::layout::Orientation;
    let dir = tempfile::tempdir().unwrap();
    let mut wide = support::harness_at(dir.path(), egui::vec2(1600.0, 900.0));
    click(&mut wide, "Stack request and response");
    for width in [1600.0, 900.0, imposter_ui::layout::MIN_WINDOW[0]] {
        wide.set_size(egui::vec2(width, 700.0));
        wide.run_steps(2);
        assert_eq!(wide.state().state.layout.orientation, Orientation::Stacked);
    }
    click(&mut wide, "Put request and response side by side");
    wide.run_steps(2);
    assert_eq!(
        wide.state().state.layout.orientation,
        Orientation::SideBySide,
        "side by side even in the narrowest window, when chosen"
    );
}

#[test]
fn navigation_and_request_controls_fit_the_minimum_window() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Health", "http://localhost/health");
    });
    let size = egui::Vec2::from(imposter_ui::layout::MIN_WINDOW);
    app.harness.set_size(size);
    app.harness.run_steps(2);
    click(&mut app.harness, "GET Health");
    settle(&mut app.harness);
    support::open_tab(&mut app.harness, "Query");
    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    for label in [
        "Request URL",
        "Send",
        "Environment",
        "Stack request and response",
        "Save request",
        "Copy as curl",
        "Settings",
        // Request tabs that do not fit are under More (tests/fit.rs).
        "More request tabs",
        "Query new row name",
        "Query new row value",
    ] {
        assert!(
            viewport.contains_rect(app.harness.get_by_label(label).rect()),
            "{label} must fit the window"
        );
    }
    support::open_tab(&mut app.harness, "Auth");
    app.harness
        .get_by_label("No authentication is configured for this request.");
    assert_eq!(
        app.harness.state().state.editor.as_ref().unwrap().tab,
        imposter_ui::app::EditorTab::Auth
    );

    support::open_screen(&mut app.harness, "Variables");
    settle(&mut app.harness);
    app.harness.get_by_label("Global");
    type_into(&mut app.harness, "New variable name", "base_url");
    type_into(
        &mut app.harness,
        "Add value to variable 1",
        "http://localhost",
    );
    click(&mut app.harness, "Save variables");
    settle(&mut app.harness);
    assert!(!app.harness.state().variables_dirty());
    support::open_screen(&mut app.harness, "Requests");
    app.harness.get_by_label("API / Health");
    app.harness.get_by_label("Send");
}

#[test]
fn save_is_at_the_right_edge_of_each_toolbars_actions() {
    let mut app = start_with(|store| {
        let api = collection(store, "API");
        request(store, api.id, "Health", "http://localhost/health");
    });
    click(&mut app.harness, "GET Health");
    settle(&mut app.harness);
    for (screen, save) in [
        ("Requests", "Save request"),
        ("Variables", "Save variables"),
        ("Settings", "Save settings"),
    ] {
        support::open_screen(&mut app.harness, screen);
        settle(&mut app.harness);
        let toolbar = app.harness.get_by_role(Role::Toolbar);
        let icon = toolbar.get_by_role_and_label(Role::Button, save).rect();
        assert!(toolbar.rect().contains_rect(icon), "{screen}: {icon:?}");
        if screen == "Requests" {
            let curl = toolbar.get_by_label("Copy as curl").rect();
            let toggle = toolbar.get_by_label("Hide Collections").rect();
            assert!(curl.right() < icon.left() && icon.right() < toggle.left());
        } else {
            assert!(
                (icon.right() - toolbar.rect().right()).abs() < 0.5,
                "{screen}: {icon:?}"
            );
        }
        // A muted icon already says there is nothing to save; the word is for screen readers.
        assert_eq!(save_state(&app.harness, save), "Saved", "{screen}");
        assert!(
            app.harness.query_by_label("Saved").is_none(),
            "{screen}: no word repeats what the icon shows"
        );
    }
    assert!(
        app.harness.state().state.logo.is_some(),
        "the header shows the app icon"
    );
}

#[test]
fn brand_and_header_controls_fit_both_layouts_and_keep_the_full_accessible_name() {
    use imposter_ui::layout::Orientation;
    for width in [720.0, 1400.0] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = support::harness_at(dir.path(), egui::vec2(width, 480.0));
        for orientation in [Orientation::Stacked, Orientation::SideBySide] {
            app.state_mut().state.layout.choose_orientation(orientation);
            settle(&mut app);
            for (role, label) in [
                (Role::Image, "I’mposter"),
                (Role::Button, "Requests"),
                (Role::Button, "Variables"),
                (Role::Button, "History"),
                (Role::Button, "Settings"),
                (Role::Button, "Mocks"),
                (Role::Button, "Run"),
                (Role::Button, "Load"),
                (Role::ComboBox, "Environment"),
            ] {
                let node = app.get_by_role_and_label(role, label);
                let rect = node.rect();
                assert!(
                    rect.min.x >= 0.0 && rect.max.x <= width,
                    "{label}: {rect:?}"
                );
            }
        }
    }
}

#[test]
fn the_first_run_offers_a_way_in_and_says_it_once() {
    let mut app = start();
    app.harness.get_by_label("Start with a collection");
    assert!(
        app.harness
            .query_by_label("Your response will appear here")
            .is_none(),
        "nothing to send yet, so no invitation to"
    );
    for label in ["Import Collection…", "Paste curl…"] {
        app.harness.get_by_label(label);
    }
    // The buttons are centred under the title, and the first, the next step, is filled.
    let title = app.harness.get_by_label("Start with a collection").rect();
    let button = |app: &support::App, label: &str| {
        app.harness
            .get_all_by_label(label)
            .map(|node| node.rect())
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap()
    };
    let first = button(&app, "New Collection");
    let last = button(&app, "Paste curl…");
    assert!(
        (f32::midpoint(first.left(), last.right()) - title.center().x).abs() < 2.0,
        "{first:?} … {last:?} under {title:?}"
    );
    let accent = imposter_ui::theme::palette().accent;
    let filled = |area: egui::Rect| {
        app.harness.output().shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Rect(rect)
                if rect.fill == accent && rect.rect.contains(area.center()))
        })
    };
    assert!(filled(first));
    assert!(!filled(last));
    // One pane says it: no empty request bar or response pane beside it.
    let pane = app
        .harness
        .get_by_role_and_label(Role::Group, "Request pane")
        .rect();
    let message_center = title.union(last).center().y;
    assert!(
        (message_center - pane.center().y).abs() <= 1.0,
        "{title:?} … {last:?} in {pane:?}"
    );
    assert!(
        app.harness
            .query_by_role_and_label(Role::Group, "Response pane")
            .is_none()
    );
    assert!(app.harness.output().shapes.iter().all(|clipped| {
        !matches!(&clipped.shape, egui::Shape::Rect(rect)
            if rect.rect == pane && rect.fill == imposter_ui::theme::palette().surface)
    }));
    assert!(app.harness.query_by_label("Request URL").is_none());
    // The New menu says why its folder and request items are greyed, without a hover.
    click(&mut app.harness, "New");
    app.harness.get_by_label("Create a collection first");
    app.harness.key_press(egui::Key::Escape);
    app.harness.run_steps(2);
    click(&mut app.harness, "New Collection");
    app.harness.get_by_label("Name");
    assert!(app.harness.state().state.dialog.is_some());
}
