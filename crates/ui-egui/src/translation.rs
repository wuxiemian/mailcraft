// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Translating the message being read through the OpenAI-compatible service set in File ›
//! Options ([`options`]).
//!
//! The owner's own Translate button is the only way a message is sent ([`translate`]): its
//! subject and visible text (never quoted text, never hidden text, never a picture) go to the
//! service, over HTTPS, and what comes back is shown in the body's place as plain text
//! ([`bar`], [`view`]) — never as HTML, and never fetched into a layout. The API key lives in
//! the system's credential store alone, bound to the service's address
//! (`mailcraft_host::secrets::translation_secret_key`); the address, the model and the target
//! language are ordinary settings ([`crate::UiState`]).
//!
//! No translation is asked for by itself, and an agent can never ask for one
//! (`ui.translateMessage` is [`Access::Never`](mailcraft_engine::agent::Access)): sending a
//! message's text to an outside service is the owner's own click.

use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use egui::{RichText, Ui};
use mailcraft_html::{Block, BlockKind};
use mailcraft_model::{Id, Message};
use serde_json::{Value, json};

use crate::MailApp;
use crate::reading::Place;
use crate::theme::{Tokens, regular, semibold};

/// The most characters of a message's visible text that are sent.
const MAX_TEXT_CHARS: usize = 24_000;
/// The most characters of its subject that are sent.
const MAX_SUBJECT_CHARS: usize = 500;
/// The longest service address the settings keep.
const MAX_ENDPOINT_CHARS: usize = 500;
/// The longest model name the settings keep.
const MAX_MODEL_CHARS: usize = 100;
/// The longest target language the settings keep.
const MAX_TARGET_CHARS: usize = 100;
/// The longest API key the settings take: far longer than any service gives.
const MAX_KEY_CHARS: usize = 4096;
/// How deep a table's cells are read for text (a hostile message can nest them).
const MAX_TABLE_DEPTH: u8 = 24;

/// One translation for the host: what to translate, and with what. Its `Debug` says the lengths
/// of the message's texts, never the texts themselves.
#[derive(Clone, PartialEq, Eq)]
pub struct TranslateJob {
    /// The service's address, as File › Options has it.
    pub endpoint: String,
    /// The model the service translates with.
    pub model: String,
    /// The language to translate into.
    pub target: String,
    /// The message's subject, trimmed.
    pub subject: String,
    /// Its visible text, one block to a line.
    pub text: String,
}

impl fmt::Debug for TranslateJob {
    /// The service and the lengths alone: a message is private, even in a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TranslateJob")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("target", &self.target)
            .field("subject_chars", &self.subject.chars().count())
            .field("text_chars", &self.text.chars().count())
            .finish()
    }
}

/// What the service answered: the subject and the body, as plain text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Translated {
    pub subject: String,
    pub body: String,
}

impl fmt::Debug for Translated {
    /// The lengths alone: a translation is the message's content.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Translated").field("subject_chars", &self.subject.chars().count()).field("body_chars", &self.body.chars().count()).finish()
    }
}

/// Why a translation didn't come back. It never carries a secret, an address or any of the
/// message's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranslateError {
    /// The service's address or model isn't set.
    NotConfigured,
    /// The address isn't one a message may be sent to: https, or http to this computer alone.
    BadEndpoint,
    /// No API key is saved for the service's address.
    NoKey,
    /// The credential store couldn't give the key back.
    Store,
    /// The service couldn't be reached.
    Unreachable,
    /// The service's certificate isn't one this computer trusts.
    Certificate,
    /// The service answered with a status that isn't success.
    Service(u16),
    /// The answer didn't hold a translation.
    Answer,
}

/// The user's words for `error`.
fn error_text(error: TranslateError) -> String {
    match error {
        TranslateError::NotConfigured => tl!("Set the translation service's address and model in File › Options first.").to_string(),
        TranslateError::BadEndpoint => {
            tl!("The translation service's address must begin with https:// (http:// only for a service on this computer).").to_string()
        }
        TranslateError::NoKey => tl!("Save the translation service's API key in File › Options first.").to_string(),
        TranslateError::Store => tl!("The system's credential store couldn't give the translation service's key back.").to_string(),
        TranslateError::Unreachable => tl!("The translation service couldn't be reached.").to_string(),
        TranslateError::Certificate => tl!("The translation service's certificate isn't one this computer trusts.").to_string(),
        TranslateError::Service(status) => crate::i18n::fmt(tl!("The translation service answered {status}."), &[("status", &status.to_string())]),
        TranslateError::Answer => tl!("The translation service's answer didn't hold a translation.").to_string(),
    }
}

/// A translation on its way: which message and where, for which language, and the host's answer.
struct Job {
    id: Id,
    place: Place,
    target: String,
    answer: Receiver<Result<Translated, TranslateError>>,
}

/// A translation that came back (or why it didn't), kept while it is shown.
struct Ready {
    id: Id,
    place: Place,
    target: String,
    /// The translation, or what went wrong with it, in the interface's words.
    result: Result<Translated, String>,
}

/// What the window keeps of the translation feature: the one under way, the one shown, the
/// settings being typed and what the key's buttons last said.
#[derive(Default)]
pub(crate) struct State {
    job: Option<Job>,
    ready: Option<Ready>,
    /// The message being translated when the owner's button was pressed; the command takes it,
    /// so that a translation is always of what was on screen when it was asked for.
    clicked: Option<(Arc<Message>, Place)>,
    key_draft: String,
    key_said: Option<(bool, String)>,
    endpoint_draft: Option<String>,
    model_draft: Option<String>,
    target_draft: Option<String>,
}

/// Takes in the host's answer, once it comes. Called once a frame beside [`crate::reading::tick`].
pub(crate) fn poll(app: &mut MailApp) {
    let Some(job) = &mut app.translation.job else {
        return;
    };
    let result = match job.answer.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        // The host's thread is gone: the answer will never come.
        Err(TryRecvError::Disconnected) => Err(TranslateError::Unreachable),
    };
    let Some(job) = app.translation.job.take() else {
        return;
    };
    app.translation.ready = Some(Ready { id: job.id, place: job.place, target: job.target, result: result.map_err(error_text) });
}

/// The `ui.translate*` commands, when `id` is one of them (`None` otherwise).
pub(crate) fn command(app: &mut MailApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    Some(match id {
        "ui.translateMessage" => translate(app),
        "ui.showOriginal" => {
            app.translation.ready = None;
            Ok(json!({}))
        }
        "ui.translateSettings" => settings(app, p),
        "ui.translateKey" => save_key(app),
        "ui.translateKeyForget" => forget_key(app),
        _ => return None,
    })
}

/// Whether the reading pane offers translation at all: set up by the owner, and showing a
/// message that was received in full (not a draft, not a quote, not a preview).
pub(crate) fn offered(app: &MailApp, message: &Message, place: Place) -> bool {
    app.services.translate.is_some()
        && !app.ui.translate_endpoint.trim().is_empty()
        && !app.ui.translate_model.trim().is_empty()
        && matches!(place, Place::Pane | Place::Window(_))
        && !message.draft
        && !message.unfetched
}

/// The language a translation is into: the owner's choice, or the interface language's own name.
fn target_of(app: &MailApp) -> String {
    let chosen = app.ui.translate_target.trim();
    if !chosen.is_empty() {
        return chosen.to_string();
    }
    let language = app.language();
    if matches!(language, crate::i18n::Lang::Pseudo) { "English".to_string() } else { language.native_name().to_string() }
}

/// Refuses an address a message must not be sent to. The host checks it again: this is the
/// early, readable answer.
pub(crate) fn endpoint_problem(endpoint: &str) -> Option<String> {
    let endpoint = endpoint.trim();
    if !endpoint.starts_with("https://") && !endpoint.starts_with("http://") {
        return Some(tl!("The address must begin with https://.").to_string());
    }
    if endpoint.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Some(tl!("The address can't have spaces.").to_string());
    }
    let rest = endpoint.split_once("://").map(|(_, rest)| rest).unwrap_or("");
    if rest.is_empty() || rest.starts_with('/') {
        return Some(tl!("The address has no server name.").to_string());
    }
    if rest.contains('@') {
        return Some(tl!("The address can't carry a user name.").to_string());
    }
    None
}

/// The visible text of `m`, one block to a line: what the owner reads, and only that — no
/// quoted text, no hidden text, no picture names, no table cells hidden in their place.
pub(crate) fn text_of(m: &Message) -> String {
    let mut text = String::new();
    let mut chars = 0usize;
    collect(&crate::reading::blocks_of(m), &mut text, &mut chars, 0);
    text
}

fn collect(blocks: &[Block], text: &mut String, chars: &mut usize, depth: u8) {
    if depth > MAX_TABLE_DEPTH || *chars > MAX_TEXT_CHARS {
        return;
    }
    for block in blocks {
        if *chars > MAX_TEXT_CHARS {
            return;
        }
        if block.quote > 0 {
            continue;
        }
        match &block.kind {
            BlockKind::Rule | BlockKind::Image { .. } => {}
            BlockKind::Table(table) => {
                for row in &table.rows {
                    for cell in &row.cells {
                        if !cell.held {
                            collect(&cell.blocks, text, chars, depth + 1);
                        }
                    }
                }
            }
            _ => {
                let said = block.text();
                let said = said.trim();
                if said.is_empty() {
                    continue;
                }
                *chars = chars.saturating_add(said.chars().count());
                text.push_str(said);
                text.push('\n');
            }
        }
    }
}

/// The message `ui.translateMessage` is about when the window itself didn't say: the one being
/// read in the pane.
fn selected(app: &MailApp) -> Result<(Arc<Message>, Place), String> {
    let id = app.session.reading().ok_or_else(|| tl!("Open a message to translate it.").to_string())?;
    let message = app.session.mailbox.messages.get(&id).cloned().ok_or_else(|| tl!("That message isn't here any more.").to_string())?;
    Ok((message, Place::Pane))
}

/// `ui.translateMessage`: the owner's click, and only ever theirs. The message's subject and
/// visible text go to the service once; the answer replaces the body until Show Original.
fn translate(app: &mut MailApp) -> Result<Value, String> {
    let (message, place) = match app.translation.clicked.take() {
        Some(click) => click,
        None => selected(app)?,
    };
    match start(app, &message, place) {
        Ok(()) => Ok(json!({"translating": message.id})),
        Err(error) => {
            app.translation.ready = Some(Ready { id: message.id, place, target: target_of(app), result: Err(error.clone()) });
            Err(error)
        }
    }
}

/// Sends the job for `message` to the host, if it can be sent at all.
fn start(app: &mut MailApp, message: &Message, place: Place) -> Result<(), String> {
    let Some(send) = &app.services.translate else {
        return Err(tl!("Translating a message is available in the desktop app.").to_string());
    };
    let endpoint = app.ui.translate_endpoint.trim().to_string();
    let model = app.ui.translate_model.trim().to_string();
    if endpoint.is_empty() || model.is_empty() {
        return Err(tl!("Set the translation service's address and model in File › Options first.").to_string());
    }
    if let Some(problem) = endpoint_problem(&endpoint) {
        return Err(problem);
    }
    if message.draft {
        return Err(tl!("Drafts aren't translated.").to_string());
    }
    if message.unfetched {
        return Err(tl!("Only this message's headers are here; open it in full first.").to_string());
    }
    let subject: String = message.subject.trim().chars().take(MAX_SUBJECT_CHARS).collect();
    let text = text_of(message);
    if subject.is_empty() && text.trim().is_empty() {
        return Err(tl!("This message has no text to translate.").to_string());
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(tl!("This message is too long to translate.").to_string());
    }
    let target = target_of(app);
    let job = TranslateJob { endpoint, model, target: target.clone(), subject, text };
    let answer = send(job);
    app.translation.ready = None;
    app.translation.job = Some(Job { id: message.id, place, target, answer });
    Ok(())
}

/// `ui.translateSettings`: the service, the model and the language. Changing the service's
/// address forgets the key saved for the old one: a key belongs to the address it was given for.
fn settings(app: &mut MailApp, p: &Value) -> Result<Value, String> {
    if !p.is_object() {
        return Err("`ui.translateSettings` takes an object of settings".to_string());
    }
    if let Some(value) = p.get("endpoint") {
        let typed = value.as_str().ok_or_else(|| "`endpoint` must be a string".to_string())?;
        let text = endpoint_setting(typed)?;
        if text != app.ui.translate_endpoint {
            let old = std::mem::replace(&mut app.ui.translate_endpoint, text);
            forget_secret(app, &old);
            app.translation.key_said = None;
        }
    }
    if let Some(value) = p.get("model") {
        let typed = value.as_str().ok_or_else(|| "`model` must be a string".to_string())?;
        app.ui.translate_model = setting_text(typed, MAX_MODEL_CHARS, tl!("The model's name is too long."))?;
    }
    if let Some(value) = p.get("target") {
        let typed = value.as_str().ok_or_else(|| "`target` must be a string".to_string())?;
        app.ui.translate_target = setting_text(typed, MAX_TARGET_CHARS, tl!("The language's name is too long."))?;
    }
    Ok(json!({
        "endpoint": app.ui.translate_endpoint,
        "model": app.ui.translate_model,
        "target": app.ui.translate_target,
    }))
}

fn endpoint_setting(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.chars().count() > MAX_ENDPOINT_CHARS {
        return Err(tl!("The address is too long.").to_string());
    }
    if text.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(tl!("The address can't have spaces.").to_string());
    }
    Ok(text.to_string())
}

fn setting_text(text: &str, max: usize, too_long: &str) -> Result<String, String> {
    let text = text.trim();
    if text.chars().count() > max {
        return Err(too_long.to_string());
    }
    if text.chars().any(char::is_control) {
        return Err(tl!("This setting has a character that can't be used here.").to_string());
    }
    Ok(text.to_string())
}

/// Removes the API key kept for `endpoint` from the credential store and from the list of names
/// to forget with the data.
fn forget_secret(app: &mut MailApp, endpoint: &str) {
    let Some(name) = mailcraft_host::secrets::translation_secret_key(endpoint) else {
        return;
    };
    if let Some(store) = &app.services.secrets {
        store.delete(&name);
    }
    app.ui.remembered_keys.retain(|key| key != &name);
}

/// `ui.translateKey`: keeps the typed key in the system's credential store, under the service's
/// address. The key is never written to `ui.json`, to a log, or into a command's params.
fn save_key(app: &mut MailApp) -> Result<Value, String> {
    let endpoint = app.ui.translate_endpoint.trim().to_string();
    if endpoint.is_empty() {
        return Err(tl!("Set the translation service's address first.").to_string());
    }
    if let Some(problem) = endpoint_problem(&endpoint) {
        return Err(problem);
    }
    let key = app.translation.key_draft.trim().to_string();
    if key.is_empty() {
        return Err(tl!("Type the key first.").to_string());
    }
    if key.chars().count() > MAX_KEY_CHARS || key.chars().any(char::is_control) {
        return Err(tl!("That isn't a key the service could have given: it has characters a key can't, or it is too long.").to_string());
    }
    let Some(name) = mailcraft_host::secrets::translation_secret_key(&endpoint) else {
        return Err(tl!("Set the translation service's address first.").to_string());
    };
    let Some(store) = &app.services.secrets else {
        return Err(tl!("This computer has no credential store to keep the key in.").to_string());
    };
    store.set(&name, &key).map_err(|_| tl!("The key couldn't be kept in the system's credential store.").to_string())?;
    app.translation.key_draft.clear();
    app.translation.key_said = Some((true, tl!("Saved in the system's credential store.").to_string()));
    app.index_secret_key(name);
    Ok(json!({"saved": true}))
}

/// `ui.translateKeyForget`: the key for the service's address is gone from this computer.
fn forget_key(app: &mut MailApp) -> Result<Value, String> {
    let endpoint = app.ui.translate_endpoint.trim().to_string();
    if endpoint.is_empty() {
        return Err(tl!("Set the translation service's address first.").to_string());
    }
    forget_secret(app, &endpoint);
    app.translation.key_draft.clear();
    app.translation.key_said = Some((true, tl!("The key is forgotten.").to_string()));
    Ok(json!({"forgotten": true}))
}

/// The bar between a message's header and its body: Translate, or what the translation is and
/// the way back to the original. Answers whether the translation is what takes the body's place
/// (a job under way or an error keeps the message itself below the bar).
pub(crate) fn bar(app: &mut MailApp, ui: &mut Ui, message: &Arc<Message>, place: Place) -> bool {
    if !offered(app, message, place) {
        return false;
    }
    let t = Tokens::get(ui.ctx());
    let id = message.id;
    let busy = app.translation.job.as_ref().is_some_and(|job| job.id == id && job.place == place);
    let ready = app.translation.ready.as_ref().filter(|ready| ready.id == id && ready.place == place);
    let translated_to = ready.filter(|ready| ready.result.is_ok()).map(|ready| ready.target.clone());
    let error = ready.and_then(|ready| ready.result.as_ref().err().cloned());
    let shown = translated_to.is_some();
    egui::Frame::NONE.fill(t.ribbon).inner_margin(egui::Margin { left: 20, right: 20, top: 6, bottom: 6 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if busy {
                ui.spinner();
                ui.label(RichText::new(tl!("Translating…")).font(regular(12.0)).color(t.text_dim));
            } else if let Some(language) = &translated_to {
                let said = crate::i18n::fmt(tl!("Translated into {language}"), &[("language", language)]);
                ui.label(RichText::new(said).font(regular(12.0)).color(t.text_dim));
                if ui.button(tl!("Show Original")).clicked() {
                    let _ = app.run("ui.showOriginal", json!({}));
                }
            } else {
                let button = ui
                    .button(tl!("Translate"))
                    .on_hover_text(tl!(
                        "Sends this message's subject and text, once, to the translation service set in File › Options, over HTTPS. The answer is shown here as plain text; nothing else is sent, and no translation is asked for by itself."
                    ));
                app.hit.add("translate", id, button.rect);
                if button.clicked() {
                    app.translation.clicked = Some((message.clone(), place));
                    let _ = app.run("ui.translateMessage", json!({}));
                    app.translation.clicked = None;
                }
            }
            if let Some(said) = &error {
                ui.label(RichText::new(said).font(regular(12.0)).color(t.orange));
                if ui.button(tl!("Options")).clicked() {
                    let _ = app.run("ui.backstage", json!({"value": true, "page": "options"}));
                }
            }
        });
    });
    shown
}

/// The translation in the body's place: the subject and the paragraphs, as selectable plain
/// text (nothing in it is HTML, and nothing in it is fetched).
pub(crate) fn view(app: &MailApp, ui: &mut Ui, message: &Message, place: Place) {
    let Some(ready) = app.translation.ready.as_ref().filter(|ready| ready.id == message.id && ready.place == place) else {
        return;
    };
    let Ok(translated) = &ready.result else {
        return;
    };
    let t = Tokens::get(ui.ctx());
    let room = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
        egui::ScrollArea::both().auto_shrink([false, false]).id_salt(("translation", message.id, place)).show(ui, |ui| {
            egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 20, top: 12, bottom: 24 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !translated.subject.trim().is_empty() {
                    ui.add(egui::Label::new(RichText::new(translated.subject.trim()).font(semibold(17.0)).color(t.text)).wrap().selectable(true));
                    ui.add_space(10.0);
                }
                for line in translated.body.split('\n') {
                    if line.trim().is_empty() {
                        ui.add_space(6.0);
                    } else {
                        ui.add(egui::Label::new(RichText::new(line).color(t.text)).wrap().selectable(true));
                    }
                }
            });
        });
    });
}

/// One of the three settings File › Options › Translation keeps.
#[derive(Clone, Copy)]
enum Field {
    Endpoint,
    Model,
    Target,
}

impl Field {
    fn key(self) -> &'static str {
        match self {
            Field::Endpoint => "endpoint",
            Field::Model => "model",
            Field::Target => "target",
        }
    }

    fn stored(self, ui: &crate::UiState) -> &str {
        match self {
            Field::Endpoint => &ui.translate_endpoint,
            Field::Model => &ui.translate_model,
            Field::Target => &ui.translate_target,
        }
    }

    fn draft(self, state: &State) -> &Option<String> {
        match self {
            Field::Endpoint => &state.endpoint_draft,
            Field::Model => &state.model_draft,
            Field::Target => &state.target_draft,
        }
    }

    fn set_draft(self, state: &mut State, text: Option<String>) {
        *match self {
            Field::Endpoint => &mut state.endpoint_draft,
            Field::Model => &mut state.model_draft,
            Field::Target => &mut state.target_draft,
        } = text;
    }
}

/// A settings row: the text as it is typed (kept while it isn't committed), committed with the
/// command when the field is left.
fn draft_row(app: &mut MailApp, ui: &mut Ui, field: Field, label: &str, hint: &str, hover: &str) {
    let mut text = field.draft(&app.translation).clone().unwrap_or_else(|| field.stored(&app.ui).to_string());
    let mut changed = false;
    let mut done = false;
    crate::backstage::row(ui, label, |ui| {
        let edit = ui.add(egui::TextEdit::singleline(&mut text).hint_text(hint).desired_width(360.0)).on_hover_text(hover);
        changed = edit.changed();
        done = edit.lost_focus();
    });
    if done {
        field.set_draft(&mut app.translation, None);
        let _ = app.run("ui.translateSettings", json!({ field.key(): text.trim() }));
    } else if changed {
        field.set_draft(&mut app.translation, Some(text));
    }
}

/// File › Options › Translation: the service, the model, the language and the key.
pub(crate) fn options(app: &mut MailApp, ui: &mut Ui, t: &Tokens) {
    crate::backstage::section(ui, tl!("Translation"), t);
    draft_row(
        app,
        ui,
        Field::Endpoint,
        tl!("Translation service"),
        "https://api.openai.com/v1",
        tl!("An OpenAI-compatible service's address, ending in /v1 for most (for example https://api.openai.com/v1)."),
    );
    let endpoint = app.ui.translate_endpoint.trim();
    if !endpoint.is_empty()
        && let Some(problem) = endpoint_problem(endpoint)
    {
        ui.label(RichText::new(problem).color(t.orange));
    }
    draft_row(
        app,
        ui,
        Field::Model,
        tl!("Model"),
        "gpt-4o-mini",
        tl!("The model the service translates with, as its documentation names it (for example gpt-4o-mini)."),
    );
    draft_row(
        app,
        ui,
        Field::Target,
        tl!("Translate into"),
        tl!("The interface language"),
        tl!("The language to translate into; empty uses the interface language's own name."),
    );
    crate::backstage::row(ui, tl!("API key"), |ui| {
        ui.add(egui::TextEdit::singleline(&mut app.translation.key_draft).password(true).hint_text(tl!("Paste the key")).desired_width(240.0))
            .on_hover_text(tl!("The key is only ever kept in the system's credential store, never in MailCraft's settings."));
        if ui.button(tl!("Save")).on_hover_text(tl!("Keep the key in the system's credential store, under this service's address.")).clicked()
            && let Err(error) = app.run("ui.translateKey", json!({}))
        {
            app.translation.key_said = Some((false, error));
        }
        if ui
            .button(tl!("Forget"))
            .on_hover_text(tl!("Remove the key saved for this service's address from the system's credential store."))
            .clicked()
            && let Err(error) = app.run("ui.translateKeyForget", json!({}))
        {
            app.translation.key_said = Some((false, error));
        }
    });
    if let Some((saved, said)) = &app.translation.key_said {
        ui.label(RichText::new(said).color(if *saved { t.text_dim } else { t.orange }));
    }
    ui.label(
        RichText::new(tl!(
            "A key belongs to the service's address: changing the address forgets it. The key and the translation are kept in memory, and neither is ever written to the settings or the logs."
        ))
        .color(t.text_dim),
    );
    ui.label(
        RichText::new(tl!(
            "A message's subject and text go to the service only when you press Translate on it, over HTTPS. Nothing is translated by itself, and an agent can't translate."
        ))
        .color(t.text_dim),
    );
}

#[cfg(test)]
#[path = "translation_tests.rs"]
mod tests;
