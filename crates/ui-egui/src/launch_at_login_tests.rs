// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The start-at-sign-in switch is a command like the other Options switches; the desktop host
//! owns the system's entry, so these tests give it one that only records what it was asked.

use std::cell::RefCell;
use std::rc::Rc;

use mailcraft_engine::Session;
use mailcraft_model::Mailbox;
use serde_json::json;

use crate::{MailApp, Services};

fn app(service: impl Fn(Option<bool>) -> Result<bool, String> + 'static) -> MailApp {
    let mut app = MailApp::new(Session::new(Mailbox::default()), Services { login_item: Some(Box::new(service)), ..Default::default() });
    app.autosave = false;
    app
}

#[test]
fn the_command_asks_the_host_and_answers_where_the_system_stands() {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = asked.clone();
    let mut app = app(move |value| {
        seen.borrow_mut().push(value);
        Ok(value.unwrap_or(false))
    });
    assert_eq!(app.execute("ui.launchAtLogin", json!({"value": true})).unwrap()["value"], json!(true));
    assert_eq!(app.execute("ui.launchAtLogin", json!({"value": false})).unwrap()["value"], json!(false));
    assert_eq!(asked.borrow().as_slice(), &[Some(true), Some(false)]);
}

#[test]
fn the_command_refuses_junk_and_says_why_a_host_could_not() {
    let mut app = app(|_| Err("the system refused".into()));
    for junk in [json!({}), json!({"value": "on"}), json!(null), json!([]), json!({"value": 1}), json!({"value": null})] {
        assert!(app.execute("ui.launchAtLogin", junk).is_err());
    }
    let error = app.execute("ui.launchAtLogin", json!({"value": true})).unwrap_err();
    assert!(error.contains("the system refused"));
}

#[test]
fn the_command_is_unavailable_without_a_host() {
    let mut app = MailApp::new(Session::new(Mailbox::default()), Services::default());
    app.autosave = false;
    assert!(app.execute("ui.launchAtLogin", json!({"value": true})).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_checkbox_follows_the_system_and_a_click_changes_it() {
    use egui_kittest::kittest::Queryable as _;

    let system = Rc::new(RefCell::new(false));
    let set = system.clone();
    let mut app = app(move |value| match value {
        Some(value) => {
            *set.borrow_mut() = value;
            Ok(value)
        }
        None => Ok(*set.borrow()),
    });
    app.execute("ui.backstage", json!({"value": true, "page": "options"})).unwrap();
    let mut harness = egui_kittest::Harness::builder()
        .with_accessibility_check(false)
        .allow_missing_glyphs()
        .with_size(egui::vec2(1280.0, 800.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut MailApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    harness.run_steps(4);
    assert!(!*system.borrow());
    harness.get_by_label("Start MailCraft when I sign in to this computer").click();
    harness.run_steps(4);
    assert!(*system.borrow());
    harness.get_by_label("Start MailCraft when I sign in to this computer").click();
    harness.run_steps(4);
    assert!(!*system.borrow());
}
