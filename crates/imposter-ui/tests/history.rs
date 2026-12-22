//! The History screen: list, details, filter, paging, restore as draft and clearing.
#![cfg(test)]
#![allow(clippy::disallowed_methods)] // drives the app from outside its event loop

mod support;

use egui_kittest::kittest::{NodeT, Queryable};
use imposter_app::core::execution::{ExecutionRecord, Response, Timestamp};
use imposter_app::core::model::{Request, RequestTemplate};
use imposter_app::core::settings::AppSettings;
use imposter_app::store::{collections, executions, kv};
use imposter_testkit::{Server, response};
use imposter_ui::app::{HistoryTab, Screen};
use support::{click, click_button, collection, request, settle, start_with, type_into};

fn open_history(app: &mut support::App) {
    support::open_screen(&mut app.harness, "History");
    settle(&mut app.harness);
}

fn sent_app() -> (support::App, Server, tokio::runtime::Runtime) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|_, _| {
        response("201 Created", &[("Content-Type", "text/plain")], b"made it")
    }));
    let url = format!("{}/items", server.url);
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        request(store, api.id, "Create", &url);
        request(store, api.id, "Other", "http://other.invalid");
    });
    click(&mut app.harness, "GET Create");
    settle(&mut app.harness);
    click(&mut app.harness, "Send");
    settle(&mut app.harness);
    (app, server, runtime)
}

fn footer_hint(app: &support::App, executions: &str) -> String {
    app.harness
        .get_by_label_contains(&format!("{executions} · "))
        .accesskit_node()
        .description()
        .unwrap()
}

fn assert_page(app: &support::App, usage: &str, page: &str) {
    let hint = footer_hint(app, usage);
    assert!(hint.starts_with(&format!("{page} · ")), "{hint}");
}

#[test]
fn executions_are_listed_with_their_request_and_response() {
    let (mut app, server, _runtime) = sent_app();
    open_history(&mut app);

    assert_page(&app, "1 execution", "Executions 1-1");
    let row = app.harness.get_by_label_contains("History GET");
    row.click();
    app.harness.run_steps(1);
    settle(&mut app.harness);

    // Common toolbar actions are icons, as the request bar's.
    for label in ["Refresh", "Older", "Newer", "Copy redacted cURL"] {
        support::assert_icon_button(&app.harness, label);
    }
    // The response first, as that is what a run is looked up for.
    assert_eq!(app.harness.state().state.history.tab, HistoryTab::Response);
    // One line: the request as sent, how it went and how long it took.
    let header = app
        .harness
        .get_by_label(&format!("{}/items", server.url))
        .rect();
    let status = app.harness.get_by_label("201 Created").rect();
    assert!(
        (header.center().y - status.center().y).abs() < 3.0,
        "{header:?}, {status:?}"
    );
    for label in ["Restore as draft", "Copy redacted cURL", "7 B"] {
        let rect = app.harness.get_by_label(label).rect();
        assert!((header.center().y - rect.center().y).abs() < 3.0, "{label}");
    }
    for width in [1400.0, 720.0] {
        app.harness.set_size(egui::vec2(width, 600.0));
        app.harness.run_steps(3);
        let body = app.harness.get_by_label("Body").rect();
        for label in [
            "Headers",
            "Check results",
            "Request body",
            "Request headers",
            "Copy body",
            "More tools",
        ] {
            let rect = app.harness.get_by_label(label).rect();
            assert!((rect.center().y - body.center().y).abs() < 1.0, "{label}");
        }
        assert!(app.harness.query_by_label("Response").is_none());
        assert_eq!(app.harness.query_all_by_label("201 Created").count(), 1);
    }
    // The request as sent: no JSON dump of empty template fields, and nothing printed as
    // code when there is nothing to show.
    click(&mut app.harness, "Request body");
    app.harness.get_by_label("No body");
    click(&mut app.harness, "Request headers");
    app.harness.get_by_label("No headers");
    click(&mut app.harness, "Body");
    assert_eq!(app.harness.state().state.history.tab, HistoryTab::Response);
    app.harness.get_by_label("201 Created");
    app.harness.get_by_label_contains("made it");
}

#[test]
fn history_keeps_the_response_tools_and_checks_in_its_unified_detail() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|_, _| {
        response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{"data":{"count":1}}"#,
        )
    }));
    let url = server.url.clone();
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        store
            .call_blocking(move |db| {
                use imposter_app::core::check::{Check, Op};
                use imposter_app::core::select::Selector;
                let template = RequestTemplate {
                    name: "Data".into(),
                    url,
                    checks: vec![Check::new(Selector::Status, Op::Equals, "200")],
                    ..RequestTemplate::default()
                };
                collections::create_request(db, api.id, None, &template)
            })
            .unwrap();
    });
    click(&mut app.harness, "GET Data");
    settle(&mut app.harness);
    click(&mut app.harness, "Send");
    settle(&mut app.harness);
    open_history(&mut app);
    app.harness.get_by_label_contains("History GET").click();
    settle(&mut app.harness);

    app.harness.get_by_label("Fold $.data");
    support::viewer_tool(&mut app.harness, "Wrap");
    assert!(!app.harness.state().state.history.response.body_view.wrap);
    support::viewer_tool(&mut app.harness, "Collapse all");
    assert!(
        !app.harness
            .state()
            .state
            .history
            .response
            .body_folds
            .is_empty()
    );
    click(&mut app.harness, "Checks: 1 passed");
    app.harness.get_by_label("Passed");
    app.harness.get_by_label("status = 200");
}

#[test]
fn history_keeps_whole_body_actions_next_to_the_preview_tools() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let limit = imposter_ui::viewer::PreviewLimit::default().bytes();
    let server = runtime.block_on(Server::start(move |_, _| {
        let mut body = "a line of text\n".repeat(limit / 12);
        body.push_str("end of the response");
        response("200 OK", &[("Content-Type", "text/plain")], body.as_bytes())
    }));
    let url = server.url.clone();
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        request(store, api.id, "Large", &url);
    });
    click(&mut app.harness, "GET Large");
    settle(&mut app.harness);
    click(&mut app.harness, "Send");
    settle(&mut app.harness);
    app.harness.set_size(egui::vec2(720.0, 480.0));
    open_history(&mut app);
    app.harness.get_by_label_contains("History GET").click();
    settle(&mut app.harness);

    let tab = app.harness.get_by_label("Body").rect();
    for label in ["Copy full body", "Save body…", "More tools"] {
        let tool = app.harness.get_by_label(label).rect();
        assert!((tool.center().y - tab.center().y).abs() < 1.0, "{label}");
    }
    app.harness.get_by_label("Copy full body").click();
    app.harness.step();
    assert!(
        app.harness
            .output()
            .platform_output
            .commands
            .iter()
            .any(|command| {
                matches!(command, egui::OutputCommand::CopyText(text)
            if text.len() > limit && text.ends_with("end of the response"))
            })
    );
}

#[test]
fn history_says_how_much_it_holds_beside_its_limits() {
    let (mut app, _server, _runtime) = sent_app();
    open_history(&mut app);
    let hint = footer_hint(&app, "1 execution");
    assert!(hint.contains("1 of 1000 executions"), "{hint}");
    assert!(hint.ends_with(" of 250 MiB"), "{hint}");

    // The Settings screen; a "Settings" request tab is open too.
    app.harness
        .key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
    settle(&mut app.harness);
    assert_eq!(app.harness.state().state.screen, Screen::Settings);
    support::open_settings_category(&mut app.harness, "History");
    app.harness
        .get_by_label_contains("History holds 1 execution, ");

    // The screen's button; Settings has a History heading.
    click_button(&mut app.harness, "History");
    settle(&mut app.harness);
    click(&mut app.harness, "History actions");
    click(&mut app.harness, "Clear all history…");
    click_button(&mut app.harness, "Delete history");
    settle(&mut app.harness);
    app.harness.get_by_label("0 executions · 0 B");
    assert_eq!(
        footer_hint(&app, "0 executions"),
        "0 of 1000 executions · 0 B of 250 MiB"
    );
}

#[test]
fn restoring_opens_an_unsaved_draft_without_sending() {
    let (mut app, server, _runtime) = sent_app();
    open_history(&mut app);
    app.harness.get_by_label_contains("History GET").click();
    app.harness.run_steps(1);
    settle(&mut app.harness);

    click(&mut app.harness, "Restore as draft");
    settle(&mut app.harness);

    assert_eq!(app.harness.state().state.screen, Screen::Requests);
    app.harness.get_by_label("Unsaved draft / Create");
    assert_eq!(server.requests().len(), 1, "restoring never sends");
    assert!(
        app.harness
            .state()
            .state
            .editor
            .as_ref()
            .unwrap()
            .editor
            .is_draft()
    );
    // The run it came from is shown, and the draft says it is in no collection yet.
    app.harness.get_by_label("201 Created");
    app.harness.get_by_label_contains("made it");
    app.harness
        .get_by_label("This draft is not in a collection yet.");
    click(&mut app.harness, "Save draft to collection");
    app.harness.get_by_label("Request name in API");
}

#[test]
fn restoring_over_unsaved_changes_asks_first() {
    let (mut app, _server, _runtime) = sent_app();
    app.harness
        .state()
        .store()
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
    app.harness.state_mut().state.settings.autosave = false;
    type_into(&mut app.harness, "Request URL", "/edited");
    open_history(&mut app);
    app.harness.get_by_label_contains("History GET").click();
    app.harness.run_steps(1);
    settle(&mut app.harness);

    click(&mut app.harness, "Restore as draft");
    app.harness
        .get_by_label("Save changes to \"Create\" before continuing?");
    click(&mut app.harness, "Cancel");
    settle(&mut app.harness);
    assert_eq!(app.harness.state().state.screen, Screen::History);
}

#[test]
fn the_filter_shows_only_the_open_request() {
    let (mut app, _server, _runtime) = sent_app();
    support::open_screen(&mut app.harness, "Requests");
    click(&mut app.harness, "GET Other");
    settle(&mut app.harness);
    open_history(&mut app);
    assert_page(&app, "1 execution", "Executions 1-1");

    click(&mut app.harness, "Current request only");
    settle(&mut app.harness);

    app.harness.get_by_label("No executions yet");
}

#[test]
fn clearing_asks_and_removes_everything() {
    let (mut app, _server, _runtime) = sent_app();
    open_history(&mut app);

    click(&mut app.harness, "History actions");
    click(&mut app.harness, "Clear all history…");
    click_button(&mut app.harness, "Delete history");
    settle(&mut app.harness);

    app.harness.get_by_label("No executions yet");
    assert_eq!(
        app.harness
            .state()
            .store()
            .call_blocking(|db| executions::count(db))
            .unwrap(),
        0
    );
}

#[test]
fn pages_move_between_newer_and_older() {
    let mut app = start_with(|store| {
        store
            .call_blocking(|db| {
                for i in 0..55 {
                    let request = Request {
                        template: RequestTemplate {
                            url: format!("http://h/{i}"),
                            ..RequestTemplate::default()
                        },
                        ..Request::default()
                    };
                    let record = ExecutionRecord {
                        timestamp: Timestamp(1_700_000_000_000 + i),
                        request_id: None,
                        template: request.clone(),
                        resolved: request,
                        settings: AppSettings::default(),
                        environment_id: None,
                        environment: "Global".into(),
                        response: Response {
                            status: 200,
                            ..Response::default()
                        },
                        via: imposter_app::core::execution::Via::App,
                    };
                    executions::record(db, &record, 1000, u64::MAX)?;
                }
                Ok(())
            })
            .unwrap();
    });
    open_history(&mut app);
    assert_page(&app, "55 executions", "Executions 1-50");

    click(&mut app.harness, "Older");
    settle(&mut app.harness);
    assert_page(&app, "55 executions", "Executions 51-55");
    click(&mut app.harness, "Newer");
    settle(&mut app.harness);
    assert_page(&app, "55 executions", "Executions 1-50");
}

#[test]
fn runs_from_the_command_line_are_marked_and_found_with_via() {
    let mut app = start_with(|store| {
        store
            .call_blocking(|db| {
                for (i, via) in [
                    imposter_app::core::execution::Via::App,
                    imposter_app::core::execution::Via::CommandLine,
                ]
                .into_iter()
                .enumerate()
                {
                    let request = Request {
                        template: RequestTemplate {
                            url: format!("http://h/{i}"),
                            ..RequestTemplate::default()
                        },
                        ..Request::default()
                    };
                    let record = ExecutionRecord {
                        timestamp: Timestamp(1_700_000_000_000),
                        request_id: None,
                        template: request.clone(),
                        resolved: request,
                        settings: AppSettings::default(),
                        environment_id: None,
                        environment: "Global".into(),
                        response: Response::default(),
                        via,
                    };
                    executions::record(db, &record, 1000, u64::MAX)?;
                }
                Ok(())
            })
            .unwrap();
    });
    open_history(&mut app);
    let marked = app
        .harness
        .query_all_by_label_contains("from the command line")
        .count();
    assert_eq!(marked, 1);
    type_into(&mut app.harness, "Filter history", "via:cli");
    settle(&mut app.harness);
    assert_page(&app, "2 executions", "Matches 1-1");
    app.harness.get_by_label_contains("History GET http://h/1 ");
    assert_eq!(
        app.harness
            .query_all_by_label_contains("History GET http://h/0 ")
            .count(),
        0,
        "Send's run is filtered out"
    );
}

#[test]
fn the_filter_finds_runs_by_status_method_and_text() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(|index, _| {
        let status = ["200 OK", "404 Not Found", "500 Internal Server Error"][index % 3];
        response(status, &[], b"")
    }));
    let users = format!("{}/users", server.url);
    let orders = format!("{}/orders", server.url);
    let mut app = start_with(move |store| {
        let api = collection(store, "API");
        request(store, api.id, "Users", &users);
        request(store, api.id, "Orders", &orders);
    });
    for name in ["GET Users", "GET Users", "GET Orders"] {
        click(&mut app.harness, name);
        settle(&mut app.harness);
        click(&mut app.harness, "Send");
        settle(&mut app.harness);
    }
    open_history(&mut app);
    assert_page(&app, "3 executions", "Executions 1-3");

    let shown = |app: &support::App| -> Vec<String> {
        app.harness
            .state()
            .state
            .history
            .rows
            .iter()
            .map(|r| format!("{} {}", r.name, r.status))
            .collect()
    };
    type_into(&mut app.harness, "Filter history", "status:4xx");
    settle(&mut app.harness);
    assert_page(&app, "3 executions", "Matches 1-1");
    assert_eq!(shown(&app), ["Users 404"]);

    type_into(&mut app.harness, "Filter history", " OR orders");
    settle(&mut app.harness);
    assert_eq!(shown(&app), ["Orders 500", "Users 404"]);

    app.harness.state_mut().state.history.filter = "status:2xx -users".into();
    app.harness
        .state_mut()
        .state
        .actions
        .push(imposter_ui::app::Action::History(
            imposter_ui::app::HistoryAction::Filtered,
        ));
    settle(&mut app.harness);
    app.harness.get_by_label("No matching executions");
}

#[test]
fn leaving_a_restored_draft_offers_to_keep_it_as_a_new_request() {
    let (mut app, _server, _runtime) = sent_app();
    open_history(&mut app);
    app.harness.get_by_label_contains("History GET").click();
    app.harness.run_steps(1);
    settle(&mut app.harness);
    click(&mut app.harness, "Restore as draft");
    settle(&mut app.harness);

    click(&mut app.harness, "GET Other");
    settle(&mut app.harness);
    app.harness.get_by_label("Keep this draft?");
    app.harness
        .get_by_label("Save \"Create\" as a new request in \"API\"?");
    click_button(&mut app.harness, "Stay");
    settle(&mut app.harness);
    assert!(
        app.harness
            .state()
            .state
            .editor
            .as_ref()
            .unwrap()
            .editor
            .is_draft(),
        "staying keeps the draft"
    );

    click(&mut app.harness, "GET Other");
    settle(&mut app.harness);
    click_button(&mut app.harness, "Save as new request");
    settle(&mut app.harness);
    // Saving a draft asks for its name, prefilled.
    click_button(&mut app.harness, "Save");
    settle(&mut app.harness);
    let names: Vec<String> = app
        .harness
        .state()
        .store()
        .call_blocking(|db| {
            let api = collections::collections(db)?[0].id;
            collections::tree(db, api)
        })
        .unwrap()
        .unwrap()
        .requests
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(
        names.iter().filter(|n| n.starts_with("Create")).count(),
        2,
        "the draft became a new request beside the original: {names:?}"
    );
}

/// Painted text runs and their colors.
fn painted(app: &support::App) -> Vec<(String, egui::Color32)> {
    app.harness
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => Some(text.galley.job.clone()),
            _ => None,
        })
        .flat_map(|job| {
            job.sections
                .iter()
                .map(|section| {
                    let range = section.byte_range.start.0..section.byte_range.end.0;
                    (job.text[range].to_owned(), section.format.color)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_list_is_a_table_of_name_method_url_status_and_time() {
    let (mut app, server, _runtime) = sent_app();
    app.harness.set_size(egui::vec2(1500.0, 850.0));
    open_history(&mut app);
    for title in [
        "When",
        "Name",
        "Method",
        "URL",
        "Status",
        "Time",
        "Environment",
    ] {
        app.harness
            .get_by_role_and_label(egui::accesskit::Role::Label, title);
    }
    let palette = imposter_ui::theme::palette();
    let runs = painted(&app);
    let has = |text: &str, color: egui::Color32| runs.iter().any(|(t, c)| t == text && *c == color);
    assert!(has("just now", palette.text_muted), "relative time");
    assert!(has("Create", palette.text), "the request's name");
    // The origin repeats from row to row, so it is muted; the path is not.
    assert!(has(&server.url, palette.text_muted), "{runs:?}");
    assert!(has("/items", palette.text));
    assert!(has("201", palette.ok), "a status pill");
    // The exact time is a hover away.
    let row = app.harness.get_by_label_contains("History GET");
    assert!(
        row.accesskit_node()
            .description()
            .is_some_and(|d| d.contains(':'))
    );

    // Clearing everything is not beside the everyday tools.
    assert!(app.harness.query_by_label("Clear all history…").is_none());

    // Narrow, the environment column gives way to the URL.
    app.harness.set_size(imposter_ui::layout::MIN_WINDOW.into());
    app.harness.run_steps(2);
    assert!(
        app.harness
            .query_by_role_and_label(egui::accesskit::Role::Label, "Environment")
            .is_none()
    );
}
