//! Dual-pane file browser: Local card, center transfer action buttons, Remote card.

use hashi_core::{FileEntry, SortField, format_date_de, format_size_de, local_fs::breadcrumb_segments};
use rune::{Align, Cursor, El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};

use crate::icons;
use crate::state::{ActiveDialog, HashiState, UiAction};
use crate::theme::{HashiTheme, typo};

pub fn browser(s: &HashiState, t: HashiTheme) -> El {
    let local_summary = if s.is_demo && s.local_entries.len() == 7 {
        "7 Elemente · 62,4 MB".to_string()
    } else {
        format!(
            "{} Elemente · {}",
            s.local_entries.len(),
            format_size_de(s.local_total_bytes())
        )
    };

    let remote_selected_count = usize::from(s.remote_selected.is_some());
    let remote_summary = if remote_selected_count > 0 {
        format!("{} Elemente · {} ausgewählt", s.remote_entries.len(), remote_selected_count)
    } else {
        format!("{} Elemente", s.remote_entries.len())
    };

    let remote_badge = s.session.as_ref().map(|sess| sess.profile_name.clone());

    row()
        .key("browser")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(14.0)
        .gap(8.0)
        .child(file_pane(
            s,
            t,
            false,
            "local-pane",
            "手元",
            "Lokal",
            None,
            &local_summary,
            &s.local_path,
            &s.local_entries,
            s.local_selected.as_deref(),
        ))
        .child(center_actions(s, t))
        .child(file_pane(
            s,
            t,
            true,
            "remote-pane",
            "遠隔",
            "Remote",
            remote_badge,
            &remote_summary,
            &s.remote_path,
            &s.remote_entries,
            s.remote_selected.as_deref(),
        ))
}

fn center_actions(s: &HashiState, t: HashiTheme) -> El {
    let btn = |key: &'static str, label: &'static str, tooltip: &'static str, ic: &'static rune::Icon, color: rune::Color, action: fn(&mut HashiState)| {
        el().key(key)
            .role("button")
            .label(label)
            .help(tooltip)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .size(34.0, 34.0)
            .radius(17.0)
            .fill(t.surface)
            .border(t.hair, t.border)
            .shadow(1.0, 3.0, t.shadow)
            .hover(t.hover)
            .press(t.press)
            .motion(rune::tok::motion::SNAPPY)
            .center()
            .on_press(action)
            .child(icon(ic, 14.0).color(color))
    };

    let sync_active = s.autosync_active;
    let autosync_btn = el()
        .key("action-autosync")
        .role("switch")
        .label("AutoSync (Verzeichnis synchron halten)")
        .help(if sync_active {
            "AutoSync aktiv – Klicken zum Stoppen"
        } else {
            "AutoSync: Lokale Änderungen automatisch hochladen"
        })
        .checked(sync_active)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .size(34.0, 34.0)
        .radius(17.0)
        .fill(if sync_active { t.green_badge_bg } else { t.surface })
        .border(t.hair, if sync_active { t.green } else { t.border })
        .shadow(1.0, 3.0, t.shadow)
        .hover(if sync_active { t.green_badge_bg } else { t.hover })
        .press(t.press)
        .motion(rune::tok::motion::SNAPPY)
        .center()
        .on_press(|s: &mut HashiState| {
            if s.is_demo {
                s.autosync_active = !s.autosync_active;
            }
            s.push_action(UiAction::ToggleAutoSync);
        })
        .child(
            icon(&icons::SYNC_BOLT, 14.0)
                .color(if sync_active { t.green } else { t.text_secondary }),
        );

    col()
        .key("center-actions")
        .w(44.0)
        .h_full()
        .shrink_by(0.0)
        .center()
        .gap(10.0)
        .child(btn(
            "action-upload",
            "Hochladen",
            "Hochladen (Lokal → Remote)",
            &icons::ARROW_RIGHT,
            t.accent,
            |s| s.push_action(UiAction::UploadSelected),
        ))
        .child(btn(
            "action-download",
            "Herunterladen",
            "Herunterladen (Remote → Lokal)",
            &icons::ARROW_LEFT,
            t.text_primary,
            |s| s.push_action(UiAction::DownloadSelected),
        ))
        .child(btn(
            "action-refresh",
            "Aktualisieren",
            "Beide Verzeichnisse aktualisieren",
            &icons::REFRESH,
            t.text_secondary,
            |s| s.push_action(UiAction::RefreshBoth),
        ))
        .child(autosync_btn)
}

/// Buttons that act on the pane's folder or its selected entry.
fn pane_tools(s: &HashiState, t: HashiTheme, is_remote: bool) -> El {
    let tool = |key: &'static str, label: &'static str, ic: &'static rune::Icon, enabled: bool| {
        let button = el()
            .key(format!("{}-{key}", if is_remote { "remote" } else { "local" }))
            .role("button")
            .label(label)
            .help(label)
            .size(24.0, 24.0)
            .radius(5.0)
            .center()
            .disabled(!enabled)
            .child(icon(ic, 13.0).color(if enabled {
                t.text_secondary
            } else {
                t.text_muted.alpha(0.45)
            }));
        if enabled {
            button.focusable(true).cursor(Cursor::Pointer).hover(t.hover)
        } else {
            button
        }
    };
    let usable = !is_remote || s.session.is_some();
    let selected = usable && s.selected_entry(is_remote).is_some();

    let mut tools = row()
        .gap(2.0)
        .center_y()
        .child(
            tool("new-folder", "Neuer Ordner", &icons::FOLDER_PLUS, usable).on_press(
                move |s: &mut HashiState| s.open_dialog(ActiveDialog::NewFolder { is_remote }, ""),
            ),
        )
        .child(
            tool("rename", "Umbenennen (F2)", &icons::PENCIL, selected)
                .on_press(move |s: &mut HashiState| s.ask_rename(is_remote)),
        );
    if is_remote {
        tools = tools.child(
            tool("chmod", "Rechte ändern", &icons::LOCK, selected)
                .on_press(|s: &mut HashiState| s.ask_chmod()),
        );
    }
    tools.child(
        tool("delete", "Löschen (Entf)", &icons::TRASH, selected)
            .on_press(move |s: &mut HashiState| s.ask_delete(is_remote)),
    )
}

#[allow(clippy::too_many_arguments)]
fn file_pane(
    s: &HashiState,
    t: HashiTheme,
    is_remote: bool,
    key: &'static str,
    kanji: &'static str,
    title: &'static str,
    badge: Option<String>,
    summary: &str,
    path: &str,
    entries: &[FileEntry],
    selected: Option<&str>,
) -> El {
    let mut left_hdr = row()
        .gap(8.0)
        .center_y()
        .child(text(kanji).font(typo::PANE_KANJI).color(t.text_primary))
        .child(text(title).font(typo::PANE_TITLE).color(t.text_primary));

    if let Some(badge_text) = badge {
        left_hdr = left_hdr.child(
            el().key("remote-badge")
                .h(20.0)
                .px(8.0)
                .center()
                .radius(10.0)
                .fill(t.green_badge_bg)
                .max_w(140.0)
                .child(text(badge_text).font(typo::BADGE).color(t.green_badge_fg).truncate()),
        );
    }

    let pane_header = row()
        .key("pane-header")
        .w_full()
        .h(40.0)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, t.hair, 0.0], t.divider)
        .child(left_hdr.shrink_by(0.0))
        .child(
            // Gives way first when the pane is narrow.
            el().grow(1.0).min_w(0.0).child(
                text(summary.to_string())
                    .w_full()
                    .font(typo::CAPTION)
                    .color(t.text_muted)
                    .align(rune::Align::End)
                    .truncate(),
            ),
        )
        .child(pane_tools(s, t, is_remote).shrink_by(0.0));

    // Breadcrumbs
    let segs = breadcrumb_segments(path);
    let mut crumbs = row()
        .key("breadcrumbs")
        .w_full()
        .h(34.0)
        .px(16.0)
        .gap(5.0)
        .center_y()
        .border_sides([0.0, 0.0, t.hair, 0.0], t.divider);

    for (i, (seg_label, full_path)) in segs.iter().enumerate() {
        let is_last = i + 1 == segs.len();
        if i > 0 && segs[i - 1].0 != "/" {
            crumbs = crumbs.child(text("/").font(typo::MONO_SM).color(t.text_muted));
        }
        let target = full_path.clone();
        crumbs = crumbs.child(
            el().key(format!("crumb-{i}"))
                .role("button")
                .label(seg_label.clone())
                .cursor(Cursor::Pointer)
                .px(2.0)
                .py(1.0)
                .radius(4.0)
                .hover(t.hover)
                .on_press(move |s: &mut HashiState| {
                    if is_remote {
                        s.navigate_remote(target.clone());
                    } else {
                        s.navigate_local(target.clone());
                    }
                })
                .child(
                    text(seg_label.clone())
                        .font(typo::MONO)
                        .color(if is_last { t.text_primary } else { t.text_secondary }),
                ),
        );
    }

    // Column headers
    let mut col_hdr = row()
        .key("col-headers")
        .w_full()
        .h(28.0)
        .px(16.0)
        .center_y()
        .border_sides([0.0, 0.0, t.hair, 0.0], t.divider)
        .child(sort_header(t, "NAME", SortField::Name, is_remote, None, true, Align::Start))
        .child(sort_header(t, "GRÖSSE", SortField::Size, is_remote, Some(82.0), false, Align::End))
        .child(sort_header(
            t,
            "GEÄNDERT",
            SortField::Modified,
            is_remote,
            Some(82.0),
            false,
            Align::End,
        ));

    if is_remote {
        col_hdr = col_hdr.child(sort_header(
            t,
            "RECHTE",
            SortField::Permissions,
            true,
            Some(96.0),
            false,
            Align::End,
        ));
    }

    // Scrollable file rows
    let mut list = col()
        .key("file-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default());

    if entries.is_empty() {
        list = list.child(
            el().key("empty")
                .w_full()
                .py(28.0)
                .center()
                .child(
                    text(if is_remote && s.session.is_none() {
                        "Nicht verbunden"
                    } else {
                        "Ordner ist leer"
                    })
                    .font(typo::CAPTION)
                    .color(t.text_muted),
                ),
        );
    } else {
        for (idx, entry) in entries.iter().enumerate() {
            let is_sel = selected == Some(entry.name.as_str());
            let name_for_press = entry.name.clone();
            let path_for_dbl = entry.path.clone();
            let is_dir = entry.is_dir;

            let ic_el = if entry.is_dir {
                icon(&icons::FOLDER, 14.0).color(t.accent)
            } else {
                icon(&icons::FILE, 14.0).color(t.text_muted)
            };

            let size_str = if entry.is_dir {
                "—".to_string()
            } else {
                format_size_de(entry.size)
            };
            let date_str = format_date_de(entry.modified);

            let mut r = row()
                .key(format!("{key}-row-{idx}-{}", entry.name))
                .role("row")
                .label(entry.name.clone())
                .checked(is_sel)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .w_full()
                .h(34.0)
                .px(16.0)
                .center_y()
                .fill(if is_sel { t.accent_soft } else { rune::Color::TRANSPARENT })
                .hover(if is_sel { t.accent_soft } else { t.hover })
                .border_sides([0.0, 0.0, t.hair, 0.0], t.divider)
                .on_press(move |s: &mut HashiState| {
                    if is_remote {
                        s.remote_selected = Some(name_for_press.clone());
                    } else {
                        s.local_selected = Some(name_for_press.clone());
                    }
                })
                .on_double_press(move |s: &mut HashiState| {
                    if is_dir {
                        if is_remote {
                            s.navigate_remote(path_for_dbl.clone());
                        } else {
                            s.navigate_local(path_for_dbl.clone());
                        }
                    } else if is_remote {
                        s.push_action(UiAction::DownloadSelected);
                    } else {
                        s.push_action(UiAction::UploadSelected);
                    }
                })
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(10.0)
                        .center_y()
                        .child(ic_el.shrink_by(0.0))
                        .child(
                            text(entry.name.clone())
                                .font(typo::BODY)
                                .color(t.text_primary)
                                .truncate(),
                        ),
                )
                .child(
                    el().w(82.0)
                        .shrink_by(0.0)
                        .child(
                            text(size_str)
                                .w_full()
                                .font(typo::MONO_NUM_SM)
                                .color(t.text_secondary)
                                .align(Align::End),
                        ),
                )
                .child(
                    el().w(82.0)
                        .shrink_by(0.0)
                        .child(
                            text(date_str)
                                .w_full()
                                .font(typo::MONO_NUM_SM)
                                .color(t.text_muted)
                                .align(Align::End),
                        ),
                );

            if is_remote {
                let perms = entry.permissions.as_deref().unwrap_or("—").to_string();
                r = r.child(
                    el().w(96.0)
                        .shrink_by(0.0)
                        .child(
                            text(perms)
                                .w_full()
                                .font(typo::MONO_XS)
                                .color(t.text_secondary)
                                .align(Align::End),
                        ),
                );
            }

            list = list.child(r);
        }
    }

    col()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(10.0)
        .fill(t.surface)
        .border(t.hair, t.border)
        .shadow(1.0, 4.0, t.shadow_soft)
        .clip_rounded(10.0)
        .on_key(move |s: &mut HashiState, ev: &KeyEvent, _: &mut Tx| {
            match ev.key {
                Key::Delete => s.ask_delete(is_remote),
                Key::Function(2) => s.ask_rename(is_remote),
                Key::Function(5) => s.push_action(UiAction::RefreshBoth),
                _ => return false,
            }
            true
        })
        .child(pane_header)
        .child(crumbs)
        .child(col_hdr)
        .child(list)
}

fn sort_header(
    t: HashiTheme,
    label: &'static str,
    field: SortField,
    is_remote: bool,
    width: Option<f32>,
    grow: bool,
    align: Align,
) -> El {
    let mut h = el()
        .role("button")
        .label(format!("Sortieren nach {label}"))
        .cursor(Cursor::Pointer)
        .h_full()
        .center_y()
        .on_press(move |s: &mut HashiState| {
            if is_remote {
                s.toggle_remote_sort(field);
            } else {
                s.toggle_local_sort(field);
            }
        })
        .child(
            text(label)
                .w_full()
                .font(typo::TABLE_HDR)
                .color(t.text_muted)
                .align(align),
        );

    if grow {
        h = h.grow(1.0).min_w(0.0);
    } else if let Some(w) = width {
        h = h.w(w).shrink_by(0.0);
    }
    h
}
