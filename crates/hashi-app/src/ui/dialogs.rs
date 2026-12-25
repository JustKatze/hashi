//! Modal dialogs: profiles, folders, renaming, permissions, and questions from the backend.

use std::rc::Rc;

use hashi_core::{ConnectionProfile, HostKeyPrompt, TransferDirection};
use rune::{Cursor, El, col, el, icon, row, text, text_input};

use crate::bridge::{Conflict, ConflictChoice};
use crate::icons;
use crate::state::{ActiveDialog, HashiState, UiAction};
use crate::theme::{HashiTheme, typo};

/// What a dialog's main button does.
type Confirm = Rc<dyn Fn(&mut HashiState)>;

pub fn dialog_overlay(s: &HashiState, t: HashiTheme, dialog: &ActiveDialog) -> El {
    let card = match dialog.clone() {
        ActiveDialog::NewProfile => input_dialog(
            s,
            t,
            "Verbindung speichern",
            Some(
                "Speichert die Verbindungsdaten aus der oberen Leiste als Profil. Passwörter werden \
                 nicht gespeichert.",
            ),
            Field::text("Profilname"),
            "Speichern",
            save_profile,
        ),
        ActiveDialog::DeleteProfile { id, name } => confirm_dialog(
            t,
            "Profil löschen",
            format!("Das Profil „{name}“ wird aus der Liste entfernt."),
            "Löschen",
            move |s| s.push_action(UiAction::DeleteProfile(id.clone())),
        ),
        ActiveDialog::NewFolder { is_remote } => input_dialog(
            s,
            t,
            if is_remote {
                "Neuer Remote-Ordner"
            } else {
                "Neuer lokaler Ordner"
            },
            None,
            Field::text("Ordnername"),
            "Erstellen",
            move |s| {
                let name = s.dialog_input.text.trim().to_string();
                if !name.is_empty() {
                    s.push_action(UiAction::CreateFolder { is_remote, name });
                }
            },
        ),
        ActiveDialog::Rename { is_remote, old_name } => input_dialog(
            s,
            t,
            "Umbenennen",
            None,
            Field::text("Neuer Name"),
            "Speichern",
            move |s| {
                let new_name = s.dialog_input.text.trim().to_string();
                if !new_name.is_empty() && new_name != old_name {
                    s.push_action(UiAction::RenameItem {
                        is_remote,
                        old_name: old_name.clone(),
                        new_name,
                    });
                }
            },
        ),
        ActiveDialog::Delete {
            is_remote,
            name,
            is_dir,
        } => {
            let place = if is_remote {
                "auf dem Server"
            } else {
                "auf diesem Computer"
            };
            let what = if is_dir {
                format!("Der Ordner „{name}“ wird {place} mit seinem gesamten Inhalt")
            } else {
                format!("„{name}“ wird {place}")
            };
            confirm_dialog(
                t,
                "Löschen",
                format!("{what} endgültig gelöscht. Das lässt sich nicht rückgängig machen."),
                "Endgültig löschen",
                move |s| {
                    s.push_action(UiAction::DeleteItem {
                        is_remote,
                        name: name.clone(),
                    });
                },
            )
        }
        ActiveDialog::Chmod { name } => {
            let valid = parse_mode(&s.dialog_input.text).is_some();
            input_dialog(
                s,
                t,
                &format!("Rechte ändern · {name}"),
                (!valid).then_some("Drei Ziffern von 0 bis 7, zum Beispiel 644 oder 755."),
                Field::text("Rechte (oktal)"),
                "Übernehmen",
                move |s| {
                    if let Some(mode) = parse_mode(&s.dialog_input.text) {
                        let name = name.clone();
                        s.push_action(UiAction::ChmodItem { name, mode });
                    }
                },
            )
        }
        ActiveDialog::Passphrase { path, wrong } => {
            let info = if wrong {
                format!("Diese Passphrase passt nicht zu {path}. Bitte noch einmal eingeben.")
            } else {
                format!("Der Schlüssel {path} ist mit einer Passphrase geschützt.")
            };
            input_dialog(
                s,
                t,
                "Schlüssel entsperren",
                Some(&info),
                Field {
                    label: "Passphrase",
                    secret: true,
                },
                "Verbinden",
                |s| {
                    let passphrase = s.dialog_input.text.clone();
                    s.push_action(UiAction::UsePassphrase(passphrase));
                },
            )
        }
        ActiveDialog::HostKeyPrompt(prompt) => host_key_dialog(t, &prompt),
        ActiveDialog::Overwrite(conflict) => overwrite_dialog(t, &conflict),
    };

    el().key("dialog-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(t.overlay_scrim)
        .child(card)
}

fn parse_mode(input: &str) -> Option<u32> {
    let input = input.trim();
    (input.len() == 3)
        .then(|| u32::from_str_radix(input, 8).ok())
        .flatten()
}

fn save_profile(s: &mut HashiState) {
    let name = s.dialog_input.text.trim().to_string();
    let host = s.host_input.text.trim().to_string();
    if name.is_empty() || host.is_empty() {
        return;
    }
    let mut profile = ConnectionProfile::new(name, s.protocol, host);
    profile.username = s.user_input.text.trim().to_string();
    profile.auth = crate::bridge::current_auth(s).without_secrets();
    if let Ok(port) = s.port_input.text.trim().parse::<u16>() {
        profile.port = port;
    }
    s.selected_profile_id = Some(profile.id.clone());
    s.profiles.push(profile.clone());
    s.push_action(UiAction::SaveNewProfile(profile));
}

struct Field {
    label: &'static str,
    secret: bool,
}

impl Field {
    fn text(label: &'static str) -> Self {
        Self {
            label,
            secret: false,
        }
    }
}

fn paragraph(t: HashiTheme, content: impl Into<String>) -> El {
    text(content.into())
        .font(typo::BODY_SM)
        .color(t.text_secondary)
        .wrap()
}

/// Asks for one line of text. Return confirms.
fn input_dialog(
    s: &HashiState,
    t: HashiTheme,
    title: &str,
    info: Option<&str>,
    field: Field,
    confirm_label: &'static str,
    on_confirm: impl Fn(&mut HashiState) + 'static,
) -> El {
    let confirm = confirming(on_confirm);
    let submit = confirm.clone();
    let mut input = text_input(&s.dialog_input, typo::MONO)
        .key("dialog-input")
        .label(field.label)
        .single_line()
        .placeholder(field.label, t.text_muted)
        .color(t.text_primary)
        .w_full()
        .h(34.0)
        .px(10.0)
        .radius(7.0)
        .fill(t.subtle)
        .border(t.hair, t.border)
        .autofocus()
        .on_edit(|s: &mut HashiState| &mut s.dialog_input)
        .on_submit(move |s: &mut HashiState, _| submit(s));
    if field.secret {
        input = input.secure();
    }

    let mut body = col().gap(10.0);
    if let Some(info) = info {
        body = body.child(paragraph(t, info));
    }
    dialog_frame(
        t,
        title,
        body.child(input),
        vec![
            dismiss_btn(t, "Abbrechen"),
            dialog_btn(t, "confirm", confirm_label, true, confirm),
        ],
    )
}

/// Asks before something that can't be undone. The harmless button has the focus.
fn confirm_dialog(
    t: HashiTheme,
    title: &str,
    message: String,
    confirm_label: &'static str,
    on_confirm: impl Fn(&mut HashiState) + 'static,
) -> El {
    dialog_frame(
        t,
        title,
        paragraph(t, message),
        vec![
            dismiss_btn(t, "Abbrechen").autofocus(),
            dialog_btn(t, "confirm", confirm_label, true, confirming(on_confirm)),
        ],
    )
}

fn overwrite_dialog(t: HashiTheme, conflict: &Conflict) -> El {
    let place = match conflict.direction {
        TransferDirection::Upload => "auf dem Server",
        TransferDirection::Download => "auf diesem Computer",
    };
    let message = if conflict.total == 1 {
        format!("„{}“ existiert {place} bereits.", conflict.names[0])
    } else {
        let mut names = conflict.names.join("\n");
        let more = conflict.total - conflict.names.len();
        if more > 0 {
            names.push_str(&format!("\n… und {more} weitere"));
        }
        format!("{} Dateien existieren {place} bereits:\n{names}", conflict.total)
    };
    let id = conflict.id;
    let choose = move |choice| {
        confirming(move |s: &mut HashiState| {
            s.push_action(UiAction::ResolveConflict { id, choice });
        })
    };
    dialog_frame(
        t,
        "Vorhandene Dateien überschreiben?",
        paragraph(t, message),
        vec![
            dismiss_btn(t, "Abbrechen").autofocus(),
            dialog_btn(t, "skip", "Überspringen", false, choose(ConflictChoice::Skip)),
            dialog_btn(
                t,
                "confirm",
                "Überschreiben",
                true,
                choose(ConflictChoice::Overwrite),
            ),
        ],
    )
}

fn host_key_dialog(t: HashiTheme, prompt: &HostKeyPrompt) -> El {
    let fingerprint = |value: &str| {
        el().w_full()
            .padding(10.0)
            .radius(6.0)
            .fill(t.subtle)
            .border(t.hair, t.border)
            .child(
                text(value.to_string())
                    .font(typo::MONO_SM)
                    .color(t.text_primary)
                    .wrap(),
            )
    };
    let hint = |content: &'static str, color| text(content).font(typo::CAPTION).color(color).wrap();

    let mut body = col()
        .gap(10.0)
        .child(paragraph(
            t,
            format!(
                "Der Server {}:{} präsentiert einen {} Host-Schlüssel:",
                prompt.host, prompt.port, prompt.algorithm
            ),
        ))
        .child(fingerprint(&prompt.fingerprint));
    let (title, reject, accept) = match &prompt.previously_known {
        Some(previous) => {
            body = body
                .child(paragraph(t, "Bisher vertraut war:"))
                .child(fingerprint(previous))
                .child(hint(
                    "Warnung: Jemand könnte die Verbindung abfangen. Akzeptieren Sie den neuen \
                     Schlüssel nur, wenn Sie wissen, dass er auf dem Server geändert wurde.",
                    t.error,
                ));
            (
                "Host-Schlüssel geändert!",
                "Nicht verbinden",
                "Neuen Schlüssel akzeptieren",
            )
        }
        None => {
            body = body.child(hint(
                "Möchten Sie diesem Fingerabdruck vertrauen und ihn speichern?",
                t.text_muted,
            ));
            ("Unbekannter Host-Schlüssel", "Ablehnen", "Vertrauen")
        }
    };
    let changed = prompt.previously_known.is_some();
    let trusted = prompt.clone();
    let trust = confirming(move |s| s.push_action(UiAction::TrustHostKey(trusted.clone())));
    let dismiss: Confirm = Rc::new(HashiState::dismiss_dialog);

    dialog_frame(
        t,
        title,
        body,
        vec![
            // A changed key is most likely a reason to stop, so that is the prominent choice.
            dialog_btn(t, "cancel", reject, changed, dismiss).autofocus(),
            dialog_btn(t, "confirm", accept, !changed, trust),
        ],
    )
}

/// Runs `action` while the dialog's input is still there, then closes the dialog.
fn confirming(action: impl Fn(&mut HashiState) + 'static) -> Confirm {
    Rc::new(move |s| {
        action(s);
        s.close_dialog();
    })
}

fn dismiss_btn(t: HashiTheme, label: &'static str) -> El {
    dialog_btn(t, "cancel", label, false, Rc::new(HashiState::dismiss_dialog))
}

fn dialog_frame(t: HashiTheme, title: &str, body: El, actions: Vec<El>) -> El {
    let actions = row().gap(8.0).justify_end().children(actions);
    col()
        .key("dialog")
        .role("dialog")
        .label(title.to_string())
        .modal(true, HashiState::dismiss_dialog)
        .w(420.0)
        .padding(20.0)
        .gap(14.0)
        .radius(12.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .shadow(10.0, 32.0, t.shadow)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text(title.to_string()).font(typo::DIALOG_TITLE).color(t.text_primary))
                .child(
                    el().key("dialog-close")
                        .role("button")
                        .label("Schließen")
                        .cursor(Cursor::Pointer)
                        .size(24.0, 24.0)
                        .radius(5.0)
                        .hover(t.hover)
                        .center()
                        .on_press(HashiState::dismiss_dialog)
                        .child(icon(&icons::CLOSE, 13.0).color(t.text_secondary)),
                ),
        )
        .child(body)
        .child(actions)
}

fn dialog_btn(
    t: HashiTheme,
    key: &'static str,
    label: &'static str,
    primary: bool,
    on_press: Confirm,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(32.0)
        .px(14.0)
        .radius(7.0)
        .center()
        .fill(if primary { t.cta_bg } else { t.subtle })
        .border(if primary { 0.0 } else { t.hair }, t.border)
        .hover(if primary { t.cta_hover } else { t.hover })
        .on_press(move |s: &mut HashiState| on_press(s))
        .child(
            text(label)
                .font(typo::LABEL_SEMI)
                .color(if primary { t.cta_fg } else { t.text_primary }),
        )
}
