//! Custom cross-platform window titlebar / navbar with panel toggles, quick actions, and window controls.

use rune::{ColorScheme, Cursor, El, col, el, icon, row, text};

use crate::icons;
use crate::state::{ActiveDialog, HashiState, UiAction, text_edit};
use crate::theme::{HashiTheme, typo};

pub fn navbar(s: &HashiState, t: HashiTheme, maximized: bool) -> El {
    let nav_toggle = |key: &'static str,
                      label: &'static str,
                      tooltip: &'static str,
                      ic: &'static rune::Icon,
                      active: bool,
                      on_press: fn(&mut HashiState)| {
        el().key(key)
            .role("button")
            .label(label)
            .help(tooltip)
            .checked(active)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .size(26.0, 24.0)
            .radius(5.0)
            .fill(if active { t.subtle } else { rune::Color::TRANSPARENT })
            .hover(t.hover)
            .press(t.press)
            .motion(rune::tok::motion::SNAPPY)
            .center()
            .on_press(on_press)
            .child(icon(ic, 13.0).color(if active { t.text_primary } else { t.text_muted }))
    };

    let left = row()
        .key("navbar-left")
        .gap(4.0)
        .center_y()
        .child(
            el().key("navbar-mark")
                .size(18.0, 18.0)
                .radius(4.5)
                .fill(t.accent)
                .center()
                .child(icon(&icons::HASHI_MARK, 14.0).color(rune::Color::WHITE)),
        )
        .child(
            el().pl(2.0)
                .pr(6.0)
                .child(text("Hashi").font(typo::LABEL_SEMI).color(t.text_primary)),
        )
        .child(el().w(t.hair).h(14.0).mx(2.0).fill(t.border))
        .child(nav_toggle(
            "nav-sidebar-toggle",
            "Seitenleiste",
            "Seitenleiste ein-/ausblenden",
            &icons::SIDEBAR,
            s.sidebar_visible,
            |s| s.sidebar_visible = !s.sidebar_visible,
        ))
        .child(nav_toggle(
            "nav-queue-toggle",
            "Warteschlange",
            "Transfer-Warteschlange ein-/ausblenden",
            &icons::QUEUE_PANEL,
            s.queue_visible,
            |s| s.queue_visible = !s.queue_visible,
        ))
        .child(nav_toggle(
            "nav-new-folder",
            "Neuer Ordner",
            "Neuen Remote-Ordner erstellen",
            &icons::FOLDER_PLUS,
            false,
            |s| {
                s.dialog_input = text_edit("");
                s.active_dialog = Some(ActiveDialog::NewFolder { is_remote: true });
            },
        ))
        .child(
            el().key("nav-autosync")
                .role("switch")
                .label("AutoSync")
                .help(if s.autosync_active {
                    "AutoSync aktiv – Klicken zum Stoppen"
                } else {
                    "AutoSync: Lokales Verzeichnis automatisch mit Remote synchronisieren"
                })
                .checked(s.autosync_active)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(24.0)
                .px(8.0)
                .radius(5.0)
                .fill(if s.autosync_active {
                    t.green_badge_bg
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(if s.autosync_active {
                    t.green_badge_bg
                } else {
                    t.hover
                })
                .motion(rune::tok::motion::SNAPPY)
                .center()
                .on_press(|s: &mut HashiState| {
                    if s.is_demo {
                        s.autosync_active = !s.autosync_active;
                    }
                    s.push_action(UiAction::ToggleAutoSync);
                })
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(icon(&icons::SYNC_BOLT, 11.5).color(if s.autosync_active {
                            t.green
                        } else {
                            t.text_muted
                        }))
                        .child(text("AutoSync").font(typo::CAPTION).color(
                            if s.autosync_active {
                                t.green
                            } else {
                                t.text_secondary
                            },
                        )),
                ),
        );

    // Center draggable title showing active connection
    let center_label = if let Some(sess) = &s.session {
        format!("{}  ·  {}", sess.profile_name, sess.host)
    } else {
        "SFTP · FTP · FTPS".to_string()
    };

    let center_drag = row()
        .key("navbar-drag")
        .grow(1.0)
        .h_full()
        .center()
        .window_drag()
        .child(
            text(center_label)
                .font(typo::MONO_XS)
                .color(t.text_muted)
                .truncate(),
        );

    let theme_icon = if t.dark { &icons::SUN } else { &icons::MOON };
    let theme_btn = el()
        .key("nav-theme-toggle")
        .role("button")
        .label("Design wechseln")
        .help(if t.dark {
            "Zum hellen Design wechseln"
        } else {
            "Zum dunklen Design wechseln"
        })
        .focusable(true)
        .cursor(Cursor::Pointer)
        .size(26.0, 24.0)
        .radius(5.0)
        .hover(t.hover)
        .center()
        .on_press(|s: &mut HashiState, tx: &mut rune::Tx| {
            let next = match s.color_scheme {
                ColorScheme::Dark => ColorScheme::Light,
                ColorScheme::Light | ColorScheme::System => ColorScheme::Dark,
            };
            s.color_scheme = next;
            tx.set_color_scheme(next);
            tx.color_motion(rune::tok::motion::CALM);
        })
        .child(icon(theme_icon, 12.5).color(t.text_secondary));

    let win_btn = |key: &'static str,
                   label: &'static str,
                   ic: &'static rune::Icon,
                   danger: bool,
                   action: fn(&mut HashiState, &mut rune::Tx)| {
        el().key(key)
            .role("button")
            .label(label)
            .help(label)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .size(32.0, 24.0)
            .radius(5.0)
            .hover(if danger { t.accent } else { t.hover })
            .press(t.press)
            .center()
            .on_press(action)
            .child(icon(ic, 11.5).color(t.text_secondary))
    };

    let max_icon = if maximized {
        &icons::WIN_RESTORE
    } else {
        &icons::WIN_MAX
    };
    let max_label = if maximized {
        "Wiederherstellen"
    } else {
        "Maximieren"
    };

    let right = row()
        .key("navbar-right")
        .gap(2.0)
        .center_y()
        .child(theme_btn)
        .child(el().w(t.hair).h(14.0).mx(4.0).fill(t.border))
        .child(win_btn(
            "win-minimize",
            "Minimieren",
            &icons::WIN_MIN,
            false,
            |_, tx| tx.minimize(),
        ))
        .child(win_btn(
            "win-maximize",
            max_label,
            max_icon,
            false,
            |_, tx| tx.toggle_maximized(),
        ))
        .child(win_btn(
            "win-close",
            "Schließen",
            &icons::CLOSE,
            true,
            |_, tx| tx.close_window(),
        ));

    col()
        .key("custom-navbar")
        .w_full()
        .h(36.0)
        .shrink_by(0.0)
        .fill(t.surface)
        .border_sides([0.0, 0.0, t.hair, 0.0], t.border)
        .child(
            row()
                .w_full()
                .h_full()
                .px(12.0)
                .center_y()
                .window_drag()
                .child(left)
                .child(center_drag)
                .child(right),
        )
}
