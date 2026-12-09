// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Translating a message: only the owner's click sends it, only its visible text goes, the key
//! belongs to the service's address, and the answer takes the body's place.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use mailcraft_engine::Session;
use mailcraft_html::{Block, BlockKind, Cell, Row, Span, Table};
use mailcraft_model::{FolderKind, Message};
use serde_json::json;

use super::*;
use crate::{MailApp, SecretError, SecretStore, Services};

const NOW: i64 = 1_791_993_600;

/// A host that keeps the jobs it was given and the ways to answer them.
#[derive(Default)]
struct Host {
    jobs: RefCell<Vec<TranslateJob>>,
    answers: RefCell<Vec<Sender<Result<Translated, TranslateError>>>>,
}

fn app(host: Option<Rc<Host>>) -> MailApp {
    let services = match &host {
        Some(host) => {
            let host = host.clone();
            Services {
                translate: Some(Box::new(move |job: TranslateJob| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    host.jobs.borrow_mut().push(job);
                    host.answers.borrow_mut().push(tx);
                    rx
                })),
                ..Default::default()
            }
        }
        None => Services::default(),
    };
    let mut app = MailApp::new(Session::at(mailcraft_engine::sample::mailbox(NOW, 0), NOW, 0), services);
    app.autosave = false;
    app.ui.translate_endpoint = "https://api.example.org/v1".into();
    app.ui.translate_model = "test-model".into();
    app
}

fn message(app: &MailApp) -> Arc<Message> {
    let mailbox = &app.session.mailbox;
    let account = mailbox.accounts[0].id;
    let inbox = mailbox.folder_of_kind(account, FolderKind::Inbox).unwrap();
    mailbox.messages.values().find(|m| m.folder == inbox).cloned().unwrap()
}

/// The host's answer for the job it last took.
fn deliver(host: &Host, result: Result<Translated, TranslateError>) {
    let sender = host.answers.borrow().last().cloned().expect("a translation was asked for");
    let _ = sender.send(result);
}

#[test]
fn translation_is_offered_only_once_set_up_and_only_for_received_mail_in_full() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host));
    let m = message(&app);
    assert!(offered(&app, &m, Place::Pane));
    assert!(offered(&app, &m, Place::Window(1)));
    assert!(!offered(&app, &m, Place::Quote), "a quote is not the message");
    assert!(!offered(&app, &m, Place::Preview), "a signature's sample is no mail");
    app.ui.translate_model.clear();
    assert!(!offered(&app, &m, Place::Pane), "no model, no translation");
    app.ui.translate_model = "test-model".into();
    app.services.translate = None;
    assert!(!offered(&app, &m, Place::Pane), "no host, no translation");
}

#[test]
fn only_the_text_the_owner_reads_is_collected() {
    let mut quoted = Block::new(BlockKind::Paragraph, vec![Span::plain("the old words")]);
    quoted.quote = 1;
    let hidden = Cell { blocks: vec![Block::new(BlockKind::Paragraph, vec![Span::plain("hidden cell")])], held: true, ..Default::default() };
    let shown = Cell { blocks: vec![Block::new(BlockKind::Paragraph, vec![Span::plain("shown cell")])], ..Default::default() };
    let table = Block::new(BlockKind::Table(Table { rows: vec![Row { cells: vec![hidden, shown] }], ..Default::default() }), Vec::new());
    let picture = Block::new(
        BlockKind::Image { src: "https://example.org/x.png".into(), width: None, height: None, link: None, data: None },
        vec![Span::plain("a picture")],
    );
    let blocks = vec![Block::new(BlockKind::Paragraph, vec![Span::plain("  Hello  ")]), quoted, table, picture];
    let mut text = String::new();
    let mut chars = 0usize;
    collect(&blocks, &mut text, &mut chars, 0);
    assert_eq!(text, "Hello\nshown cell\n");
}

#[test]
fn the_click_sends_what_the_owner_sees_and_the_answer_is_kept() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host.clone()));
    let m = message(&app);
    let rev = app.session.rev();
    app.translation.clicked = Some((m.clone(), Place::Pane));
    assert_eq!(app.execute("ui.translateMessage", json!({})).unwrap()["translating"], json!(m.id));
    assert_eq!(host.jobs.borrow().len(), 1);
    let job = host.jobs.borrow()[0].clone();
    assert_eq!(job.endpoint, "https://api.example.org/v1");
    assert_eq!(job.model, "test-model");
    assert_eq!(job.target, "English");
    assert_eq!(job.subject, m.subject.trim());
    assert_eq!(job.text, text_of(&m));
    // Translating changes nothing in the mailbox.
    assert_eq!(app.session.rev(), rev);
    deliver(&host, Ok(Translated { subject: "Sujet".into(), body: "Bonjour.\n\nMerci.".into() }));
    poll(&mut app);
    let ready = app.translation.ready.as_ref().expect("the answer is kept");
    assert_eq!(ready.id, m.id);
    assert_eq!(ready.place, Place::Pane);
    assert_eq!(ready.target, "English");
    let translated = ready.result.as_ref().expect("a translation");
    assert_eq!(translated.subject, "Sujet");
    assert_eq!(translated.body, "Bonjour.\n\nMerci.");
}

#[test]
fn without_a_click_the_message_being_read_is_translated() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host.clone()));
    let m = message(&app);
    app.execute("mail.select", json!({"id": m.id})).unwrap();
    app.execute("ui.translateMessage", json!({})).unwrap();
    assert_eq!(host.jobs.borrow()[0].subject, m.subject.trim());
    assert_eq!(host.jobs.borrow()[0].text, text_of(&m));
}

#[test]
fn nothing_is_sent_without_a_message() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host.clone()));
    let error = app.execute("ui.translateMessage", json!({})).unwrap_err();
    assert!(error.contains("Open a message"), "{error}");
    assert!(host.jobs.borrow().is_empty());
}

#[test]
fn a_service_that_cannot_be_used_says_so_where_the_button_is() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host.clone()));
    let m = message(&app);
    app.ui.translate_endpoint = "ftp://api.example.org/v1".into();
    app.translation.clicked = Some((m.clone(), Place::Pane));
    let error = app.execute("ui.translateMessage", json!({})).unwrap_err();
    assert!(error.contains("https://"), "{error}");
    let ready = app.translation.ready.as_ref().expect("the refusal is kept for the bar");
    assert_eq!(ready.result.as_ref().unwrap_err(), &error);
    assert_eq!(ready.id, m.id);
    // The host's own answer, when it is one of failure, is said in the bar's words too.
    app.ui.translate_endpoint = "https://api.example.org/v1".into();
    app.translation.clicked = Some((m.clone(), Place::Pane));
    app.execute("ui.translateMessage", json!({})).unwrap();
    deliver(&host, Err(TranslateError::NoKey));
    poll(&mut app);
    let said = app.translation.ready.as_ref().unwrap().result.as_ref().unwrap_err();
    assert!(said.contains("API key"), "{said}");
}

#[derive(Default)]
struct Store(Mutex<BTreeMap<String, String>>);

impl SecretStore for Store {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().ok().and_then(|map| map.get(key).cloned())
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), SecretError> {
        if let Ok(mut map) = self.0.lock() {
            map.insert(key.to_string(), secret.to_string());
        }
        Ok(())
    }
    fn delete(&self, key: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(key);
        }
    }
}

#[test]
fn the_key_lives_in_the_credential_store_and_belongs_to_the_address() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host));
    let store = Arc::new(Store::default());
    app.services.secrets = Some(store.clone());
    app.translation.key_draft = "sk-a-secret".into();
    app.execute("ui.translateKey", json!({})).unwrap();
    let name = "translation-api-key:https://api.example.org/v1".to_string();
    assert_eq!(store.get(&name).as_deref(), Some("sk-a-secret"));
    assert!(app.ui.remembered_keys.contains(&name));
    assert!(app.translation.key_draft.is_empty(), "the field is cleared once saved");
    // The key is nowhere in the settings that are written to ui.json, nor in what was said.
    assert!(!serde_json::to_string(&app.ui).unwrap().contains("sk-a-secret"));
    let said = app.translation.key_said.as_ref().expect("the button's answer");
    assert!(said.0);
    assert!(!said.1.contains("sk-a-secret"));
    // Changing the address forgets the key saved for the old one.
    app.execute("ui.translateSettings", json!({"endpoint": "https://other.example.org/v1"})).unwrap();
    assert_eq!(store.get(&name), None);
    assert!(!app.ui.remembered_keys.contains(&name));
    // And Forget removes the one for the current address.
    let other = "translation-api-key:https://other.example.org/v1".to_string();
    app.translation.key_draft = "sk-b-secret".into();
    app.execute("ui.translateKey", json!({})).unwrap();
    assert_eq!(store.get(&other).as_deref(), Some("sk-b-secret"));
    app.execute("ui.translateKeyForget", json!({})).unwrap();
    assert_eq!(store.get(&other), None);
    assert!(!app.ui.remembered_keys.contains(&other));
}

#[test]
fn settings_commands_refuse_junk() {
    let mut app = app(None);
    for junk in [
        json!(null),
        json!([]),
        json!({"endpoint": 1}),
        json!({"model": null}),
        json!({"target": 2}),
        json!({"endpoint": "https://x.example.org\ny"}),
    ] {
        assert!(app.execute("ui.translateSettings", junk).is_err());
    }
    // A missing parameter is not junk: it leaves that setting as it is.
    let all = app.execute("ui.translateSettings", json!({})).unwrap();
    assert_eq!(all["endpoint"], json!("https://api.example.org/v1"));
    assert_eq!(all["model"], json!("test-model"));
    assert_eq!(all["target"], json!(""));
}

#[test]
fn junk_params_never_panic() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host));
    let m = message(&app);
    app.translation.clicked = Some((m.clone(), Place::Pane));
    for id in ["ui.translateMessage", "ui.showOriginal", "ui.translateSettings", "ui.translateKey", "ui.translateKeyForget"] {
        for junk in [json!(null), json!([]), json!({"endpoint": null}), json!({"endpoint": 1}), json!({"model": true}), json!({"target": {}})] {
            let _ = app.execute(id, junk);
        }
    }
}

#[test]
fn no_translation_is_asked_for_by_itself() {
    let host = Rc::new(Host::default());
    let mut app = app(Some(host.clone()));
    let _ = message(&app);
    let ctx = egui::Context::default();
    app.logic(&ctx);
    assert!(host.jobs.borrow().is_empty());
}

#[test]
fn the_reading_pane_offers_translate_and_then_the_translation() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    let host = Rc::new(Host::default());
    let mut app = app(Some(host.clone()));
    let m = message(&app);
    app.execute("mail.select", json!({"id": m.id})).unwrap();
    let mut harness = Harness::builder()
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
    assert!(harness.state().hit.rect("translate", m.id).is_some(), "the bar offers Translate");
    harness.state_mut().translation.clicked = Some((m.clone(), Place::Pane));
    harness.state_mut().execute("ui.translateMessage", json!({})).unwrap();
    deliver(&host, Ok(Translated { subject: "Sujet traduit".into(), body: "Bonjour.".into() }));
    harness.run_steps(3);
    assert!(harness.state().hit.rect("translate", m.id).is_none(), "Translate is no longer offered");
    assert!(harness.query_by_label("Sujet traduit").is_some(), "the translated subject is shown");
    assert!(harness.query_by_label("Show Original").is_some(), "the way back is offered");
}
