//! Per-attempt production confirmation through the desktop, with real HTTP and History.
#![cfg(test)]
#![allow(clippy::disallowed_methods)] // drives the app from outside its event loop

mod support;

use egui::{Key, Modifiers, accesskit::Role};
use egui_kittest::kittest::Queryable;
use imposter_app::core::model::{EnvColor, Variables};
use imposter_app::store::{environments, executions, kv};
use imposter_testkit::{Received, Server, response};
use support::{click, click_button, collection, request, settle, start_with};

const PROMPT: &str = "Send to production?";
const OPTION: &str = "Confirm before sending to production";
const PROD: &str = "Live production for customers in the European region";
const OTHER_PROD: &str = "Secondary cluster";
const REQUEST: &str = "Read the current shipping status for customers and partners";

struct Fixture {
    app: support::App,
    server: Server,
    _runtime: tokio::runtime::Runtime,
}

fn fixture(respond: impl Fn(usize, &Received) -> Vec<u8> + Send + Sync + 'static) -> Fixture {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(Server::start(respond));
    let url = format!("{}/{{{{stage}}}}", server.url);
    let mut app = start_with(move |store| {
        support::manual_save(store);
        store
            .call_blocking(|db| {
                for (name, stage, color, production) in [
                    (PROD, "live", Some(EnvColor::Blue), true),
                    (OTHER_PROD, "secondary", None, true),
                    ("Dev", "dev", Some(EnvColor::Red), false),
                ] {
                    let values = Variables::from([("stage".to_owned(), stage.to_owned())]);
                    let environment = environments::create_environment(db, name, &values)?;
                    environments::set_environment_color(db, environment.id, color)?;
                    environments::set_environment_production(db, environment.id, production)?;
                    if name == PROD {
                        environments::set_active_environment(db, Some(environment.id))?;
                    }
                }
                Ok(())
            })
            .unwrap();
        let api = collection(store, "API");
        request(store, api.id, REQUEST, &url);
    });
    click(&mut app.harness, &format!("GET {REQUEST}"));
    settle(&mut app.harness);
    Fixture {
        app,
        server,
        _runtime: runtime,
    }
}

fn ok(_: usize, _: &Received) -> Vec<u8> {
    response("200 OK", &[("Content-Type", "text/plain")], b"sent")
}

fn history(app: &support::App) -> u64 {
    app.harness
        .state()
        .store()
        .call_blocking(|db| executions::count(db))
        .unwrap()
}

fn send(app: &mut support::App) {
    click(&mut app.harness, "Send");
    settle(&mut app.harness);
}

fn confirm(app: &mut support::App) {
    click_button(&mut app.harness, "Send request");
    settle(&mut app.harness);
}

fn expect_prompt(app: &support::App, target: &str) {
    app.harness.get_by_label(PROMPT);
    app.harness.get_by_label(&format!(
        "Send \"{REQUEST}\" with the \"{target}\" environment?"
    ));
}

#[test]
fn every_production_attempt_prompts_and_dismissal_preserves_the_result() {
    let Fixture {
        mut app,
        server,
        _runtime,
    } = fixture(ok);
    app.harness.set_size(imposter_ui::layout::MIN_WINDOW.into());
    app.harness.run_steps(2);
    app.harness
        .key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    settle(&mut app.harness);
    expect_prompt(&app, PROD);
    let window = app.harness.ctx.content_rect();
    for label in [PROMPT, "Cancel", "Send request"] {
        let rect = app.harness.get_by_label(label).rect();
        assert!(window.contains_rect(rect), "{label}: {rect:?}");
    }
    assert_eq!(server.requests().len(), 0);
    assert_eq!(history(&app), 0);

    // Repeating the Send shortcut while the modal is open cannot activate the button.
    app.harness
        .key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    settle(&mut app.harness);
    expect_prompt(&app, PROD);
    assert_eq!(server.requests().len(), 0);

    confirm(&mut app);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.requests()[0].target(), "/live");
    app.harness.get_by_label("200 OK");

    app.harness
        .key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    settle(&mut app.harness);
    support::text_input(&app.harness, "Command palette search").type_text("Send Request");
    app.harness.run_steps(2);
    click(&mut app.harness, "Send Request");
    settle(&mut app.harness);
    expect_prompt(&app, PROD);
    app.harness.key_press(Key::Escape);
    settle(&mut app.harness);
    assert!(app.harness.query_by_label(PROMPT).is_none());
    app.harness.get_by_label("200 OK");
    assert_eq!(history(&app), 1);
    assert_eq!(server.requests().len(), 1);

    send(&mut app);
    expect_prompt(&app, PROD);
    click_button(&mut app.harness, "Cancel");
    settle(&mut app.harness);
    assert!(app.harness.query_by_label(PROMPT).is_none());
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn ordinary_red_and_production_with_the_setting_off_send_directly() {
    let Fixture {
        mut app,
        server,
        _runtime,
    } = fixture(ok);
    click(&mut app.harness, "Environment");
    click(&mut app.harness, "Dev");
    settle(&mut app.harness);
    send(&mut app);
    assert!(app.harness.query_by_label(PROMPT).is_none());
    assert_eq!(server.requests()[0].target(), "/dev");

    support::open_screen(&mut app.harness, "Settings");
    settle(&mut app.harness);
    support::open_settings_category(&mut app.harness, "General");
    app.harness
        .get_by_role_and_label(Role::CheckBox, OPTION)
        .click();
    app.harness.run_steps(2);
    click_button(&mut app.harness, "Save settings");
    settle(&mut app.harness);
    assert!(
        !app.harness
            .state()
            .store()
            .call_blocking(|db| Ok(kv::app_settings(db)?.confirm_production_sends))
            .unwrap()
    );
    support::open_screen(&mut app.harness, "Requests");
    click(&mut app.harness, "Environment");
    click(&mut app.harness, PROD);
    settle(&mut app.harness);
    send(&mut app);
    assert!(app.harness.query_by_label(PROMPT).is_none());
    assert_eq!(server.requests().len(), 2);
    assert_eq!(server.requests()[1].target(), "/live");
}

#[test]
fn retry_requires_its_own_confirmation() {
    let Fixture {
        mut app,
        server,
        _runtime,
    } = fixture(|index, request| {
        if index == 0 {
            b"invalid response\r\n\r\n".to_vec()
        } else {
            ok(index, request)
        }
    });
    send(&mut app);
    confirm(&mut app);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(history(&app), 1);
    click(&mut app.harness, "Retry");
    settle(&mut app.harness);
    expect_prompt(&app, PROD);
    assert_eq!(server.requests().len(), 1);
    confirm(&mut app);
    assert_eq!(server.requests().len(), 2);
    assert_eq!(history(&app), 2);
    app.harness.get_by_label("200 OK");
}

#[test]
fn a_changed_request_or_store_environment_invalidates_the_approval() {
    let Fixture {
        mut app,
        server,
        _runtime,
    } = fixture(ok);
    send(&mut app);
    expect_prompt(&app, PROD);
    app.harness
        .state_mut()
        .state
        .editor
        .as_mut()
        .unwrap()
        .editor
        .url
        .push_str("/edited");
    confirm(&mut app);
    app.harness
        .get_by_label_contains("The request or environment changed");
    assert_eq!(server.requests().len(), 0);

    send(&mut app);
    expect_prompt(&app, PROD);
    app.harness
        .state()
        .store()
        .call_blocking(|db| {
            let active = environments::environments(db)?
                .into_iter()
                .find(|environment| environment.name == OTHER_PROD)
                .unwrap();
            environments::set_active_environment(db, Some(active.id))
        })
        .unwrap();
    confirm(&mut app);
    assert_eq!(server.requests().len(), 0);
    assert_eq!(history(&app), 0);

    send(&mut app);
    expect_prompt(&app, OTHER_PROD);
    confirm(&mut app);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.requests()[0].target(), "/secondary/edited");
}
