//! Top connection toolbar: brand mark, protocol picker, inline connection pills, CTA button.

use hashi_core::{AgentSource, AuthMethod, Protocol, short_fingerprint};
use rune::{Align, Cursor, El, Side, col, el, icon, row, text, text_input};

use crate::icons;
use crate::state::{HashiState, UiAction};
use crate::theme::{HashiTheme, typo};

pub fn topbar(s: &HashiState, t: HashiTheme) -> El {
    let brand_badge = el()
        .key("brand-badge")
        .size(32.0, 32.0)
        .radius(8.0)
        .fill(t.accent)
        .center()
        .child(icon(&icons::HASHI_MARK, 24.0).color(rune::Color::WHITE));

    let brand_text = col()
        .key("brand-text")
        .gap(1.0)
        .child(text("Hashi").key("title").font(typo::BRAND_TITLE).color(t.text_primary))
        .child(text("はし · SFTP / FTP / FTPS").key("sub").font(typo::BRAND_SUB).color(t.text_muted));

    let brand = row()
        .key("brand")
        .w(200.0)
        .shrink_by(0.0)
        .center_y()
        .gap(10.0)
        .child(brand_badge)
        .child(brand_text);

    // Protocol selector pill
    let protocol_pill = row()
        .key("protocol-pill")
        .role("button")
        .label("Protokoll wählen")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(34.0)
        .px(11.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .hover(t.hover)
        .on_press(|s: &mut HashiState| {
            s.protocol_menu_open = !s.protocol_menu_open;
        })
        .child(text("Protokoll").font(typo::CAPTION).color(t.text_muted))
        .child(text(s.protocol.label()).font(typo::LABEL_SEMI).color(t.text_primary))
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(t.text_secondary));

    let host_pill = input_pill(
        t,
        "host-pill",
        "Host",
        "sftp.example.de",
        &s.host_input,
        |s| &mut s.host_input,
        true,
        None,
    );

    let user_pill = input_pill(
        t,
        "user-pill",
        "Benutzer",
        "deploy",
        &s.user_input,
        |s| &mut s.user_input,
        false,
        Some(166.0),
    );

    let port_pill = input_pill(
        t,
        "port-pill",
        "Port",
        "22",
        &s.port_input,
        |s| &mut s.port_input,
        false,
        Some(86.0),
    );

    let key_prefix = match &s.auth_method {
        AuthMethod::KeyFile { .. } => "Schlüssel",
        AuthMethod::Password(_) => "Passwort",
        AuthMethod::Agent { source, .. } => match source {
            AgentSource::OnePassword => "1Password",
            AgentSource::Bitwarden => "Bitwarden",
            AgentSource::System | AgentSource::Auto => "Agent",
            AgentSource::Custom(_) => "Agent",
        },
    };

    let key_pill = key_selector_pill(s, t, key_prefix);

    let is_connected_live = s.session.is_some() && !s.is_demo;
    let cta_label = if is_connected_live { "Trennen" } else { "Verbinden" };
    let cta = el()
        .key("connect-btn")
        .role("button")
        .label(cta_label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(34.0)
        .px(18.0)
        .shrink_by(0.0)
        .center()
        .radius(8.0)
        .fill(t.cta_bg)
        .hover(t.cta_hover)
        .on_press(move |s: &mut HashiState| {
            s.protocol_menu_open = false;
            s.key_menu_open = false;
            if s.session.is_some() && !s.is_demo {
                s.push_action(UiAction::Disconnect);
            } else {
                s.push_action(UiAction::Connect);
            }
        })
        .child(text(cta_label).font(typo::LABEL_SEMI).color(t.cta_fg).align(Align::Center));

    row()
        .key("topbar")
        .w_full()
        .h(56.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .fill(t.canvas)
        .border_sides([0.0, 0.0, t.hair, 0.0], t.border)
        .child(brand)
        .child(protocol_pill)
        .child(host_pill)
        .child(user_pill)
        .child(port_pill)
        .child(key_pill)
        .child(cta)
}

#[allow(clippy::too_many_arguments)]
fn input_pill(
    t: HashiTheme,
    key: &'static str,
    prefix: &'static str,
    placeholder: &'static str,
    value: &rune::TextEdit,
    accessor: fn(&mut HashiState) -> &mut rune::TextEdit,
    grow: bool,
    fixed_w: Option<f32>,
) -> El {
    let field = text_input(value, typo::MONO)
        .key("field")
        .label(prefix)
        .single_line()
        .placeholder(placeholder, t.text_muted)
        .color(t.text_primary)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(accessor)
        .on_submit(|s: &mut HashiState, _| {
            s.protocol_menu_open = false;
            s.push_action(UiAction::Connect);
        });

    let mut pill = row()
        .key(key)
        .h(34.0)
        .px(11.0)
        .gap(7.0)
        .center_y()
        .radius(8.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .child(text(prefix).font(typo::CAPTION).color(t.text_muted).shrink_by(0.0))
        .child(field);

    if grow {
        pill = pill.grow(1.0).min_w(140.0);
    } else if let Some(w) = fixed_w {
        pill = pill.w(w).shrink_by(0.0);
    }
    pill
}

/// Floating protocol dropdown rendered as an overlay when `protocol_menu_open` is true.
pub fn protocol_dropdown(s: &HashiState, t: HashiTheme) -> El {
    let mut card = col()
        .key("protocol-menu")
        .w(130.0)
        .padding(4.0)
        .gap(2.0)
        .radius(8.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .shadow(4.0, 14.0, t.shadow);

    for proto in Protocol::ALL {
        let active = s.protocol == proto;
        card = card.child(
            row()
                .key(proto.label())
                .role("menuitem")
                .label(proto.label())
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(28.0)
                .px(10.0)
                .radius(5.0)
                .center_y()
                .justify_between()
                .fill(if active { t.accent_soft } else { rune::Color::TRANSPARENT })
                .hover(if active { t.accent_soft } else { t.hover })
                .on_press(move |s: &mut HashiState| {
                    s.protocol = proto;
                    s.port_input = crate::state::text_edit(&proto.default_port().to_string());
                    s.protocol_menu_open = false;
                })
                .child(
                    text(proto.label())
                        .font(if active { typo::LABEL_SEMI } else { typo::LABEL })
                        .color(if active { t.accent_text } else { t.text_primary }),
                )
                .child(
                    text(format!(":{}", proto.default_port()))
                        .font(typo::MONO_XS)
                        .color(t.text_muted),
                ),
        );
    }

    el().key("protocol-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_press(|s: &mut HashiState| {
            s.protocol_menu_open = false;
        })
        .child(card.anchored("protocol-pill", Side::Bottom, Align::Start, 6.0))
}

fn key_selector_pill(s: &HashiState, t: HashiTheme, prefix: &'static str) -> El {
    let is_agent = matches!(s.auth_method, AuthMethod::Agent { .. });
    let is_password = matches!(s.auth_method, AuthMethod::Password(_));

    let value_el = if is_agent {
        let display = match &s.auth_method {
            AuthMethod::Agent {
                key_label: Some(label),
                ..
            } if !label.is_empty() => label.clone(),
            _ => "Alle Keys".to_string(),
        };
        el().key("key-agent-label")
            .grow(1.0)
            .min_w(0.0)
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut HashiState| {
                s.protocol_menu_open = false;
                s.key_menu_open = !s.key_menu_open;
                if s.key_menu_open {
                    s.push_action(UiAction::RefreshAgentKeys);
                }
            })
            .child(
                text(display)
                    .font(typo::MONO)
                    .color(t.text_primary)
                    .truncate(),
            )
    } else {
        let placeholder = if is_password { "••••••••" } else { "id_ed25519" };
        let mut field = text_input(&s.key_input, typo::MONO)
            .key("field")
            .label(prefix)
            .single_line()
            .placeholder(placeholder, t.text_muted)
            .color(t.text_primary)
            .grow(1.0)
            .min_w(0.0)
            .on_edit(|s: &mut HashiState| &mut s.key_input)
            .on_submit(|s: &mut HashiState, _| {
                s.protocol_menu_open = false;
                s.key_menu_open = false;
                s.push_action(UiAction::Connect);
            });
        if is_password {
            field = field.secure();
        }
        field
    };

    let chevron_btn = el()
        .key("key-menu-btn")
        .role("button")
        .label("SSH-Key-Quelle wählen")
        .help("Authentifizierung & SSH-Key-Quelle (Datei, 1Password, Bitwarden, Agent)")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .size(20.0, 24.0)
        .radius(4.0)
        .center()
        .hover(t.hover)
        .on_press(|s: &mut HashiState| {
            s.protocol_menu_open = false;
            s.key_menu_open = !s.key_menu_open;
            if s.key_menu_open {
                s.push_action(UiAction::RefreshAgentKeys);
            }
        })
        .child(icon(&icons::CHEVRON_DOWN, 11.0).color(t.text_secondary));

    row()
        .key("key-pill")
        .h(34.0)
        .w(196.0)
        .shrink_by(0.0)
        .pl(11.0)
        .pr(5.0)
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .child(
            text(prefix)
                .font(typo::CAPTION)
                .color(if is_agent { t.accent_text } else { t.text_muted })
                .shrink_by(0.0),
        )
        .child(value_el)
        .child(chevron_btn)
}

/// Floating key/auth source dropdown for Key-File, 1Password, Bitwarden, System SSH-Agent, and Password.
pub fn key_dropdown(s: &HashiState, t: HashiTheme) -> El {
    let agent_available = |src: &AgentSource| -> bool {
        s.detected_agents
            .iter()
            .find(|a| &a.source == src)
            .is_some_and(|a| a.available)
    };

    let mut card = col()
        .key("key-menu")
        .w(292.0)
        .padding(6.0)
        .gap(2.0)
        .radius(10.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .shadow(6.0, 18.0, t.shadow);

    card = card.child(
        el().px(8.0)
            .pt(4.0)
            .pb(4.0)
            .child(text("AUTHENTIFIZIERUNG").font(typo::TABLE_HDR).color(t.text_muted)),
    );

    // 1. Key file
    let keyfile_active = matches!(s.auth_method, AuthMethod::KeyFile { .. });
    card = card.child(auth_option_row(
        t,
        "auth-keyfile",
        "Schlüsseldatei",
        "~/.ssh/…",
        None,
        keyfile_active,
        |s| {
            s.auth_method = AuthMethod::default();
            s.key_input = crate::state::text_edit("id_ed25519");
            s.key_menu_open = false;
        },
    ));

    // 2. 1Password SSH-Agent
    let op_active = matches!(
        s.auth_method,
        AuthMethod::Agent {
            source: AgentSource::OnePassword,
            ..
        }
    );
    let op_avail = agent_available(&AgentSource::OnePassword);
    card = card.child(auth_option_row(
        t,
        "auth-1password",
        "1Password SSH-Agent",
        if op_avail { "aktiv" } else { "nicht aktiv" },
        Some(op_avail),
        op_active,
        |s| {
            s.auth_method = AuthMethod::Agent {
                source: AgentSource::OnePassword,
                key_fingerprint: None,
                key_label: None,
            };
            s.key_menu_open = false;
        },
    ));

    // 3. Bitwarden SSH-Agent
    let bw_active = matches!(
        s.auth_method,
        AuthMethod::Agent {
            source: AgentSource::Bitwarden,
            ..
        }
    );
    let bw_avail = agent_available(&AgentSource::Bitwarden);
    card = card.child(auth_option_row(
        t,
        "auth-bitwarden",
        "Bitwarden SSH-Agent",
        if bw_avail { "aktiv" } else { "nicht aktiv" },
        Some(bw_avail),
        bw_active,
        |s| {
            s.auth_method = AuthMethod::Agent {
                source: AgentSource::Bitwarden,
                key_fingerprint: None,
                key_label: None,
            };
            s.key_menu_open = false;
        },
    ));

    // 4. System SSH-Agent
    let sys_active = matches!(
        s.auth_method,
        AuthMethod::Agent {
            source: AgentSource::System | AgentSource::Auto,
            ..
        }
    );
    let sys_avail = agent_available(&AgentSource::System);
    card = card.child(auth_option_row(
        t,
        "auth-system-agent",
        "System SSH-Agent",
        if sys_avail { "aktiv" } else { "nicht aktiv" },
        Some(sys_avail),
        sys_active,
        |s| {
            s.auth_method = AuthMethod::Agent {
                source: AgentSource::System,
                key_fingerprint: None,
                key_label: None,
            };
            s.key_menu_open = false;
        },
    ));

    // 5. Password
    let pw_active = matches!(s.auth_method, AuthMethod::Password(_));
    card = card.child(auth_option_row(
        t,
        "auth-password",
        "Passwort",
        "Benutzer / Passwort",
        None,
        pw_active,
        |s| {
            s.auth_method = AuthMethod::Password(String::new());
            s.key_input = crate::state::text_edit("");
            s.key_menu_open = false;
        },
    ));

    // Live keys discovered in 1Password / Bitwarden / System SSH-Agent
    if !s.agent_keys.is_empty() {
        card = card
            .child(el().w_full().h(t.hair).my(4.0).fill(t.divider))
            .child(
                el().px(8.0)
                    .pt(2.0)
                    .pb(4.0)
                    .child(text("ERKANNTE AGENT-KEYS").font(typo::TABLE_HDR).color(t.text_muted)),
            );

        for (i, key) in s.agent_keys.iter().take(6).enumerate() {
            let is_selected = matches!(
                &s.auth_method,
                AuthMethod::Agent {
                    key_fingerprint: Some(fp),
                    ..
                } if fp == &key.fingerprint
            );
            let src = key.source.clone();
            let fp = key.fingerprint.clone();
            let comment = key.comment.clone();
            let short_fp = short_fingerprint(&key.fingerprint);
            let badge = key.source.label().to_string();

            card = card.child(
                row()
                    .key(format!("agent-key-{i}"))
                    .role("menuitem")
                    .label(key.comment.clone())
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .radius(6.0)
                    .center_y()
                    .justify_between()
                    .fill(if is_selected { t.accent_soft } else { rune::Color::TRANSPARENT })
                    .hover(if is_selected { t.accent_soft } else { t.hover })
                    .on_press(move |s: &mut HashiState| {
                        s.auth_method = AuthMethod::Agent {
                            source: src.clone(),
                            key_fingerprint: Some(fp.clone()),
                            key_label: Some(comment.clone()),
                        };
                        s.key_menu_open = false;
                    })
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(key.comment.clone())
                                    .font(typo::BODY_SM)
                                    .color(if is_selected { t.accent_text } else { t.text_primary })
                                    .truncate(),
                            )
                            .child(
                                text(short_fp)
                                    .font(typo::MONO_XS)
                                    .color(t.text_muted),
                            ),
                    )
                    .child(
                        el().h(18.0)
                            .px(6.0)
                            .center()
                            .radius(4.0)
                            .fill(t.subtle)
                            .child(text(badge).font(typo::BADGE).color(t.text_secondary)),
                    ),
            );
        }
    }

    el().key("key-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_press(|s: &mut HashiState| {
            s.key_menu_open = false;
        })
        .child(card.anchored("key-pill", Side::Bottom, Align::End, 6.0))
}

fn auth_option_row(
    t: HashiTheme,
    key: &'static str,
    title: &'static str,
    subtitle: &'static str,
    available_dot: Option<bool>,
    active: bool,
    on_press: fn(&mut HashiState),
) -> El {
    let mut right = row().gap(5.0).center_y();
    if let Some(avail) = available_dot {
        right = right.child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(if avail { t.green } else { t.idle_gray }),
        );
    }
    right = right.child(text(subtitle).font(typo::CAPTION).color(t.text_muted));

    row()
        .key(key)
        .role("menuitem")
        .label(title)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(30.0)
        .px(8.0)
        .radius(6.0)
        .center_y()
        .justify_between()
        .fill(if active { t.accent_soft } else { rune::Color::TRANSPARENT })
        .hover(if active { t.accent_soft } else { t.hover })
        .on_press(on_press)
        .child(
            text(title)
                .font(if active { typo::LABEL_SEMI } else { typo::LABEL })
                .color(if active { t.accent_text } else { t.text_primary }),
        )
        .child(right)
}
