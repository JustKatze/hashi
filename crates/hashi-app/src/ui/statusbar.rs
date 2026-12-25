//! Bottom 28px status bar: connection indicator, cipher, latency, aggregate throughput, theme toggle.

use hashi_core::format_speed_de;
use rune::{ColorScheme, Cursor, El, el, icon, row, text};

use crate::icons;
use crate::state::HashiState;
use crate::theme::{HashiTheme, typo};

pub fn statusbar(s: &HashiState, t: HashiTheme) -> El {
    let left = if let Some(sess) = &s.session {
        let mut r = row()
            .key("status-left")
            .gap(16.0)
            .center_y()
            .child(
                row()
                    .gap(7.0)
                    .center_y()
                    .child(el().size(7.0, 7.0).radius(3.5).fill(t.green))
                    .child(
                        text(format!("Verbunden mit {}", sess.profile_name))
                            .font(typo::STATUS)
                            .color(t.status_fg),
                    ),
            )
            .child(
                text(format!("{} · {}", sess.protocol.label(), sess.cipher))
                    .font(typo::STATUS_MONO)
                    .color(t.status_muted),
            );
        if let Some(lat) = sess.latency_ms {
            r = r.child(
                text(format!("Latenz {lat} ms"))
                    .font(typo::STATUS_MONO)
                    .color(t.status_muted),
            );
        }
        if let Some(notice) = &s.status_notice {
            r = r.child(
                row()
                    .key("status-notice")
                    .min_w(0.0)
                    .gap(7.0)
                    .center_y()
                    .child(el().size(7.0, 7.0).radius(3.5).fill(t.amber).shrink_by(0.0))
                    .child(
                        text(notice.clone())
                            .font(typo::STATUS)
                            .color(t.status_fg)
                            .truncate(),
                    ),
            );
        }
        if s.autosync_active {
            let sync_label = if s.autosync_count > 0 {
                format!("AutoSync · {} synchronisiert", s.autosync_count)
            } else {
                "AutoSync aktiv".to_string()
            };
            r = r.child(
                row()
                    .key("status-autosync")
                    .gap(5.0)
                    .px(8.0)
                    .h(18.0)
                    .radius(9.0)
                    .center_y()
                    .fill(t.green.alpha(0.2))
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut HashiState| {
                        if s.is_demo {
                            s.autosync_active = false;
                        }
                        s.push_action(crate::state::UiAction::ToggleAutoSync);
                    })
                    .child(icon(&icons::SYNC_BOLT, 10.0).color(t.green))
                    .child(text(sync_label).font(typo::BADGE).color(t.green)),
            );
        }
        r
    } else if let Some(notice) = &s.status_notice {
        row()
            .key("status-left")
            .gap(7.0)
            .center_y()
            .child(el().size(7.0, 7.0).radius(3.5).fill(t.amber))
            .child(
                text(notice.clone())
                    .font(typo::STATUS)
                    .color(t.status_fg)
                    .truncate(),
            )
    } else {
        row()
            .key("status-left")
            .gap(7.0)
            .center_y()
            .child(el().size(7.0, 7.0).radius(3.5).fill(t.idle_gray))
            .child(text("Nicht verbunden").font(typo::STATUS).color(t.status_muted))
    };

    let toggle_icon = if t.dark { &icons::SUN } else { &icons::MOON };
    let toggle_label = if t.dark {
        "Helles Design"
    } else {
        "Dunkles Design"
    };

    let right = row()
        .key("status-right")
        .gap(16.0)
        .center_y()
        .child(
            text(format!("↑ {}", format_speed_de(s.aggregate_up_bps)))
                .font(typo::STATUS_MONO)
                .color(t.status_fg),
        )
        .child(
            text(format!("↓ {}", format_speed_de(s.aggregate_down_bps)))
                .font(typo::STATUS_MONO)
                .color(t.status_fg),
        )
        .child(
            el().key("theme-toggle")
                .role("button")
                .label(toggle_label)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .size(20.0, 20.0)
                .radius(4.0)
                .center()
                .hover(rune::Color::WHITE.alpha(0.12))
                .on_press(|s: &mut HashiState, tx: &mut rune::Tx| {
                    let next = match s.color_scheme {
                        ColorScheme::Dark => ColorScheme::Light,
                        ColorScheme::Light | ColorScheme::System => ColorScheme::Dark,
                    };
                    s.color_scheme = next;
                    tx.set_color_scheme(next);
                    tx.color_motion(rune::tok::motion::CALM);
                })
                .child(icon(toggle_icon, 12.0).color(t.status_muted)),
        );

    row()
        .key("statusbar")
        .w_full()
        .h(28.0)
        .shrink_by(0.0)
        .px(14.0)
        .center_y()
        .justify_between()
        .fill(t.status_bg)
        .gap(16.0)
        .child(left.min_w(0.0))
        .child(right.shrink_by(0.0))
}
