//! Modal dialogs: New Connection, New Folder, Rename, Chmod, Host-Key Trust Prompt.

use hashi_core::ConnectionProfile;
use rune::{Cursor, El, col, el, icon, row, text, text_input};

use crate::icons;
use crate::state::{ActiveDialog, HashiState, UiAction};
use crate::theme::{HashiTheme, typo};

pub fn dialog_overlay(s: &HashiState, t: HashiTheme, dialog: &ActiveDialog) -> El {
    let card = match dialog {
        ActiveDialog::NewProfile => new_profile_dialog(s, t),
        ActiveDialog::NewFolder { is_remote } => simple_input_dialog(
            s,
            t,
            "dialog-new-folder",
            if *is_remote {
                "Neuer Remote-Ordner"
            } else {
                "Neuer lokaler Ordner"
            },
            "Ordnername",
            "Erstellen",
            {
                let is_remote = *is_remote;
                move |s: &mut HashiState| {
                    let name = s.dialog_input.text.trim().to_string();
                    if !name.is_empty() {
                        s.push_action(UiAction::CreateFolder { is_remote, name });
                    }
                    s.active_dialog = None;
                }
            },
        ),
        ActiveDialog::Rename { is_remote, old_name } => simple_input_dialog(
            s,
            t,
            "dialog-rename",
            "Umbenennen",
            "Neuer Name",
            "Speichern",
            {
                let is_remote = *is_remote;
                let old_name = old_name.clone();
                move |s: &mut HashiState| {
                    let new_name = s.dialog_input.text.trim().to_string();
                    if !new_name.is_empty() && new_name != old_name {
                        s.push_action(UiAction::RenameItem {
                            is_remote,
                            old_name: old_name.clone(),
                            new_name,
                        });
                    }
                    s.active_dialog = None;
                }
            },
        ),
        ActiveDialog::Chmod { name, mode_octal } => simple_input_dialog(
            s,
            t,
            "dialog-chmod",
            &format!("Rechte ändern · {name}"),
            mode_octal,
            "Übernehmen",
            {
                let name = name.clone();
                move |s: &mut HashiState| {
                    if let Ok(mode) = u32::from_str_radix(s.dialog_input.text.trim(), 8) {
                        s.push_action(UiAction::ChmodItem {
                            name: name.clone(),
                            mode,
                        });
                    }
                    s.active_dialog = None;
                }
            },
        ),
        ActiveDialog::HostKeyPrompt(prompt) => host_key_dialog(t, prompt),
    };

    el().key("dialog-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(t.overlay_scrim)
        .child(card)
}

fn new_profile_dialog(s: &HashiState, t: HashiTheme) -> El {
    let name_field = text_input(&s.dialog_input, typo::BODY)
        .key("new-profile-name")
        .label("Profilname")
        .single_line()
        .placeholder("z. B. produktion", t.text_muted)
        .color(t.text_primary)
        .w_full()
        .h(34.0)
        .px(10.0)
        .radius(7.0)
        .fill(t.subtle)
        .border(t.hair, t.border)
        .on_edit(|s: &mut HashiState| &mut s.dialog_input);

    dialog_frame(
        t,
        "dialog-new-profile",
        "Verbindung speichern",
        col()
            .gap(10.0)
            .child(
                text("Speichert die aktuellen Verbindungsdaten aus der oberen Leiste als Profil.")
                    .font(typo::BODY_SM)
                    .color(t.text_secondary)
                    .wrap(),
            )
            .child(name_field),
        row()
            .gap(8.0)
            .justify_end()
            .child(dialog_btn(t, "cancel", "Abbrechen", false, |s: &mut HashiState| {
                s.active_dialog = None;
            }))
            .child(dialog_btn(t, "save", "Speichern", true, |s: &mut HashiState| {
                let name = s.dialog_input.text.trim().to_string();
                let host = s.host_input.text.trim().to_string();
                if !name.is_empty() && !host.is_empty() {
                    let mut profile = ConnectionProfile::new(name, s.protocol, host);
                    profile.username = s.user_input.text.trim().to_string();
                    if let Ok(port) = s.port_input.text.trim().parse::<u16>() {
                        profile.port = port;
                    }
                    let id = profile.id.clone();
                    s.profiles.push(profile.clone());
                    s.selected_profile_id = Some(id);
                    s.push_action(UiAction::SaveNewProfile(profile));
                }
                s.active_dialog = None;
            })),
    )
}

fn simple_input_dialog(
    s: &HashiState,
    t: HashiTheme,
    key: &'static str,
    title: &str,
    placeholder: &str,
    confirm_label: &'static str,
    on_confirm: impl Fn(&mut HashiState) + 'static,
) -> El {
    let field = text_input(&s.dialog_input, typo::MONO)
        .key("dialog-input")
        .label(placeholder)
        .single_line()
        .placeholder(placeholder, t.text_muted)
        .color(t.text_primary)
        .w_full()
        .h(34.0)
        .px(10.0)
        .radius(7.0)
        .fill(t.subtle)
        .border(t.hair, t.border)
        .on_edit(|s: &mut HashiState| &mut s.dialog_input);

    dialog_frame(
        t,
        key,
        title,
        field,
        row()
            .gap(8.0)
            .justify_end()
            .child(dialog_btn(t, "cancel", "Abbrechen", false, |s: &mut HashiState| {
                s.active_dialog = None;
            }))
            .child(dialog_btn(t, "confirm", confirm_label, true, on_confirm)),
    )
}

fn host_key_dialog(t: HashiTheme, prompt: &hashi_core::HostKeyPrompt) -> El {
    let prompt_for_trust = prompt.clone();
    let changed = prompt.previously_known.is_some();
    let title = if changed {
        "Host-Schlüssel geändert!"
    } else {
        "Unbekannter Host-Schlüssel"
    };

    let body = col()
        .gap(10.0)
        .child(
            text(format!(
                "Der Server {}:{} präsentiert einen {} Host-Schlüssel:",
                prompt.host, prompt.port, prompt.algorithm
            ))
            .font(typo::BODY_SM)
            .color(t.text_secondary)
            .wrap(),
        )
        .child(
            el().w_full()
                .padding(10.0)
                .radius(6.0)
                .fill(t.subtle)
                .border(t.hair, t.border)
                .child(
                    text(prompt.fingerprint.clone())
                        .font(typo::MONO_SM)
                        .color(t.text_primary)
                        .wrap(),
                ),
        )
        .child(
            text(if changed {
                "Warnung: Dieser Schlüssel stimmt nicht mit dem gespeicherten Fingerabdruck überein."
            } else {
                "Möchten Sie diesem Fingerabdruck vertrauen und ihn speichern?"
            })
            .font(typo::CAPTION)
            .color(if changed { t.error } else { t.text_muted })
            .wrap(),
        );

    dialog_frame(
        t,
        "dialog-host-key",
        title,
        body,
        row()
            .gap(8.0)
            .justify_end()
            .child(dialog_btn(t, "reject", "Ablehnen", false, |s: &mut HashiState| {
                s.active_dialog = None;
            }))
            .child(dialog_btn(
                t,
                "trust",
                "Vertrauen",
                true,
                move |s: &mut HashiState| {
                    s.push_action(UiAction::TrustHostKey(prompt_for_trust.clone()));
                    s.active_dialog = None;
                },
            )),
    )
}

fn dialog_frame(t: HashiTheme, key: &'static str, title: &str, body: El, actions: El) -> El {
    col()
        .key(key)
        .role("dialog")
        .label(title.to_string())
        .modal(true, |s: &mut HashiState| {
            s.active_dialog = None;
        })
        .w(400.0)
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
                        .on_press(|s: &mut HashiState| {
                            s.active_dialog = None;
                        })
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
    on_press: impl Fn(&mut HashiState) + 'static,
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
        .on_press(on_press)
        .child(
            text(label)
                .font(typo::LABEL_SEMI)
                .color(if primary { t.cta_fg } else { t.text_primary }),
        )
}
