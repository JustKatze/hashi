//! Left sidebar: saved connections list and bottom-pinned session info card.

use hashi_core::{ConnectionStatus, format_duration_hms, short_fingerprint};
use rune::{Cursor, El, ScrollSpec, col, el, icon, row, text};

use crate::icons;
use crate::state::{ActiveDialog, HashiState};
use crate::theme::{HashiTheme, typo};

pub fn sidebar(s: &HashiState, t: HashiTheme) -> El {
    let header = row()
        .key("sidebar-header")
        .w_full()
        .px(14.0)
        .pt(14.0)
        .pb(10.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(
                    text("VERBINDUNGEN ·")
                        .font(typo::SECTION_HDR)
                        .color(t.text_secondary),
                )
                .child(
                    text("連結")
                        .font(typo::CAPTION)
                        .color(t.text_secondary),
                ),
        )
        .child(
            el().key("add-profile-btn")
                .role("button")
                .label("Neue Verbindung")
                .help("Neue Verbindung als Profil speichern")
                .focusable(true)
                .cursor(Cursor::Pointer)
                .size(22.0, 22.0)
                .radius(5.0)
                .fill(t.surface)
                .border(t.hair, t.border)
                .hover(t.hover)
                .center()
                .on_press(|s: &mut HashiState| {
                    s.open_dialog(ActiveDialog::NewProfile, "");
                })
                .child(icon(&icons::PLUS, 12.0).color(t.text_secondary)),
        );

    let mut list = col()
        .key("profiles-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(10.0)
        .gap(4.0)
        .scroll(ScrollSpec::default());

    if s.profiles.is_empty() {
        list = list.child(
            col()
                .key("profiles-empty")
                .px(8.0)
                .py(12.0)
                .child(
                    text("Keine gespeicherten Profile")
                        .font(typo::CAPTION)
                        .color(t.text_muted),
                ),
        );
    } else {
        for profile in &s.profiles {
            let id = profile.id.clone();
            let is_active = s.selected_profile_id.as_deref() == Some(profile.id.as_str());
            let status = s
                .profile_statuses
                .get(&profile.id)
                .copied()
                .unwrap_or(ConnectionStatus::Disconnected);
            let dot_color = match status {
                ConnectionStatus::Connected => t.green,
                ConnectionStatus::Warning | ConnectionStatus::Connecting => t.amber,
                ConnectionStatus::Disconnected => t.idle_gray,
            };

            let mut item = row()
                .key(format!("profile-{}", profile.id))
                .role("button")
                .label(format!("{} ({})", profile.name, profile.host))
                .checked(is_active)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .px(10.0)
                .py(9.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .on_press(move |s: &mut HashiState| {
                    s.select_profile(&id);
                })
                .child(el().size(7.0, 7.0).radius(3.5).fill(dot_color).shrink_by(0.0))
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(profile.name.clone())
                                .font(if is_active { typo::BODY_MEDIUM } else { typo::BODY })
                                .color(t.text_primary)
                                .truncate(),
                        )
                        .child(
                            text(profile.host.clone())
                                .font(typo::MONO_XS)
                                .color(t.text_muted)
                                .truncate(),
                        ),
                );

            if is_active {
                let dialog = ActiveDialog::DeleteProfile {
                    id: profile.id.clone(),
                    name: profile.name.clone(),
                };
                item = item
                    .child(
                        el().key("delete-profile-btn")
                            .role("button")
                            .label("Profil löschen")
                            .help("Profil löschen")
                            .focusable(true)
                            .cursor(Cursor::Pointer)
                            .size(22.0, 22.0)
                            .radius(5.0)
                            .shrink_by(0.0)
                            .hover(t.hover)
                            .center()
                            .on_press(move |s: &mut HashiState| s.open_dialog(dialog.clone(), ""))
                            .child(icon(&icons::TRASH, 12.0).color(t.text_muted)),
                    )
                    .fill(t.surface)
                    .border(t.hair, t.border)
                    .shadow(1.0, 3.0, t.shadow);
            } else {
                item = item.hover(t.hover);
            }

            list = list.child(item);
        }
    }

    let mut side = col()
        .key("sidebar")
        .w(216.0)
        .h_full()
        .shrink_by(0.0)
        .fill(t.canvas)
        .border_sides([0.0, t.hair, 0.0, 0.0], t.border)
        .child(header)
        .child(list);

    if let Some(session) = &s.session {
        side = side.child(session_card(t, session, s.session_elapsed_secs));
    }

    side
}

fn session_card(t: HashiTheme, session: &hashi_core::SessionInfo, elapsed_secs: u64) -> El {
    let duration = format_duration_hms(elapsed_secs);
    let fp = short_fingerprint(&session.fingerprint);
    let trusted_text = if session.host_key_trusted {
        "Host-Schlüssel vertraut"
    } else {
        "Nicht vertraut"
    };
    let trusted_color = if session.host_key_trusted { t.green } else { t.amber };

    col()
        .key("session-card-wrap")
        .w_full()
        .px(12.0)
        .pb(12.0)
        .pt(8.0)
        .child(
            col()
                .key("session-card")
                .w_full()
                .padding(12.0)
                .gap(7.0)
                .radius(8.0)
                .fill(t.subtle)
                .border(t.hair, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(text("Sitzung").font(typo::CAPTION).color(t.text_muted))
                        .child(text(duration).font(typo::MONO_NUM_SM).color(t.text_primary)),
                )
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(text("Fingerprint").font(typo::CAPTION).color(t.text_muted))
                        .child(text(fp).font(typo::MONO_XS).color(t.text_primary)),
                )
                .child(
                    row()
                        .pt(2.0)
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::SHIELD_CHECK, 13.0).color(trusted_color))
                        .child(text(trusted_text).font(typo::BODY_SM).color(trusted_color)),
                ),
        )
}
