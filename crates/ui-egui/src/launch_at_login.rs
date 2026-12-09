// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! File › Options › General: start MailCraft when the owner signs in. The desktop host owns the
//! system's own entry (the user's Run key on Windows, a launch agent on macOS, an XDG autostart
//! file on Linux and the BSDs); the window shows the switch and `ui.launchAtLogin` turns it on or
//! off. What the system says is not kept in `ui.json`: the entry may be removed elsewhere, and the
//! switch then says so instead of disagreeing with the system.

use egui::{Id, Ui};
use serde_json::{Value, json};

use crate::MailApp;

/// Where the switch keeps what the host last answered, until a command changes it.
fn state() -> Id {
    Id::unique("mailcraft.launchAtLogin")
}

/// The switch in File › Options › General; nothing where the host has no such setting (the
/// browser, a Flatpak).
pub(crate) fn option(app: &mut MailApp, ui: &mut Ui) {
    let Some(service) = app.services.login_item.as_ref() else { return };
    let mut on = match ui.data(|data| data.get_temp::<bool>(state())) {
        Some(on) => on,
        None => match service(None) {
            Ok(on) => {
                ui.data_mut(|data| data.insert_temp(state(), on));
                on
            }
            Err(e) => {
                log::warn!("the system's start-at-sign-in setting couldn't be read: {e}");
                return;
            }
        },
    };
    let switch = ui.checkbox(&mut on, tl!("Start MailCraft when I sign in to this computer"));
    app.hit.add("optionLaunchAtLogin", 0, switch.rect);
    if switch.changed() {
        let _ = app.run("ui.launchAtLogin", json!({"value": on}));
    }
}

/// `ui.launchAtLogin` with `{"value": true|false}`: the host writes or removes the system's entry
/// and answers where it now stands, so a switch that couldn't be kept is seen at once.
pub(crate) fn command(app: &mut MailApp, id: &str, params: &Value) -> Option<Result<Value, String>> {
    if id != "ui.launchAtLogin" {
        return None;
    }
    let Some(value) = params.get("value").and_then(Value::as_bool) else {
        return Some(Err("`value` is true or false".into()));
    };
    let Some(service) = app.services.login_item.as_ref() else {
        return Some(Err(tl!("Starting MailCraft when you sign in isn't available here.").into()));
    };
    Some(match service(Some(value)) {
        Ok(on) => {
            if let Some(ctx) = &app.ctx {
                ctx.data_mut(|data| data.insert_temp(state(), on));
            }
            Ok(json!({"value": on}))
        }
        Err(e) => Err(e),
    })
}
