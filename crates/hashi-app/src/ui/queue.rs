//! Bottom transfer queue drawer with tabs, progress bars, percentages, and speeds.

use hashi_core::{TransferDirection, TransferItem, TransferStatus, format_speed_de};
use rune::{Align, Cursor, El, ScrollSpec, col, el, icon, row, text};

use crate::icons;
use crate::state::{HashiState, QueueTab};
use crate::theme::{HashiTheme, typo};

pub fn queue_drawer(s: &HashiState, t: HashiTheme) -> El {
    let queue_count = s.active_queue_count();
    let completed_count = s.completed_count();
    let failed_count = s.failed_count();

    let tabs = row()
        .key("queue-tabs")
        .gap(20.0)
        .h_full()
        .center_y()
        .child(queue_tab_btn(
            t,
            "tab-queue",
            "Warteschlange",
            queue_count,
            s.queue_tab == QueueTab::Queue,
            QueueTab::Queue,
        ))
        .child(queue_tab_btn(
            t,
            "tab-completed",
            "Erledigt",
            completed_count,
            s.queue_tab == QueueTab::Completed,
            QueueTab::Completed,
        ))
        .child(queue_tab_btn(
            t,
            "tab-failed",
            "Fehlgeschlagen",
            failed_count,
            s.queue_tab == QueueTab::Failed,
            QueueTab::Failed,
        ));

    let header = row()
        .key("queue-header")
        .w_full()
        .h(38.0)
        .px(18.0)
        .center_y()
        .justify_between()
        .border_sides([0.0, 0.0, t.hair, 0.0], t.border)
        .child(tabs)
        .child(
            text(format!("{} parallele Verbindungen", s.max_parallel))
                .font(typo::CAPTION)
                .color(t.text_muted),
        );

    let visible = s.visible_transfers();
    let mut list = col()
        .key("queue-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default());

    if visible.is_empty() {
        let empty_msg = match s.queue_tab {
            QueueTab::Queue => "Keine aktiven Übertragungen",
            QueueTab::Completed => "Noch keine abgeschlossenen Übertragungen",
            QueueTab::Failed => "Keine fehlgeschlagenen Übertragungen",
        };
        list = list.child(
            el().key("queue-empty")
                .w_full()
                .h(64.0)
                .center()
                .child(text(empty_msg).font(typo::CAPTION).color(t.text_muted)),
        );
    } else {
        for (idx, item) in visible.iter().enumerate() {
            list = list.child(transfer_row(t, idx, item));
        }
    }

    col()
        .key("queue-drawer")
        .w_full()
        .h(184.0)
        .shrink_by(0.0)
        .fill(t.surface)
        .border_sides([t.hair, 0.0, 0.0, 0.0], t.border)
        .child(header)
        .child(list)
}

fn queue_tab_btn(
    t: HashiTheme,
    key: &'static str,
    label: &'static str,
    count: usize,
    active: bool,
    target: QueueTab,
) -> El {
    let label_color = if active { t.text_primary } else { t.text_secondary };
    let count_color = if active { t.accent_text } else { t.text_muted };

    col()
        .key(key)
        .role("tab")
        .label(format!("{label} {count}"))
        .checked(active)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h_full()
        .justify_between()
        .on_press(move |s: &mut HashiState| {
            s.queue_tab = target;
        })
        .child(el().h(2.0))
        .child(
            row()
                .gap(5.0)
                .center_y()
                .child(
                    text(label)
                        .font(if active { typo::LABEL_SEMI } else { typo::LABEL })
                        .color(label_color),
                )
                .child(text(count.to_string()).font(typo::LABEL_SEMI).color(count_color)),
        )
        .child(
            el().key("tab-underline")
                .w_full()
                .h(2.0)
                .fill(if active { t.accent } else { rune::Color::TRANSPARENT })
                .motion(rune::tok::motion::SNAPPY),
        )
}

fn transfer_row(t: HashiTheme, idx: usize, item: &TransferItem) -> El {
    let is_upload = matches!(item.direction, TransferDirection::Upload);
    let arrow_ic = if is_upload { &icons::ARROW_UP } else { &icons::ARROW_DOWN };
    let arrow_color = if is_upload { t.accent } else { t.text_primary };
    let bar_fill = if is_upload {
        t.progress_upload
    } else {
        t.progress_download
    };

    let fraction = item.progress_fraction();
    let pct_str = format!("{}%", item.progress_percent());
    let status_text = match &item.status {
        TransferStatus::Queued => "wartet".to_string(),
        TransferStatus::Paused => "pausiert".to_string(),
        TransferStatus::Running => format_speed_de(item.speed_bps),
        TransferStatus::Completed => "fertig".to_string(),
        TransferStatus::Failed(msg) => {
            if msg.is_empty() {
                "fehler".to_string()
            } else {
                msg.clone()
            }
        }
        TransferStatus::Cancelled => "abgebrochen".to_string(),
    };

    let bar_track_w = 210.0_f32;
    let bar_fill_w = (bar_track_w * fraction).max(if fraction > 0.0 { 4.0 } else { 0.0 });

    let progress_bar = el()
        .key("progress-track")
        .w(bar_track_w)
        .h(4.0)
        .radius(2.0)
        .fill(t.progress_track)
        .child(
            el().key("progress-fill")
                .w(bar_fill_w)
                .h(4.0)
                .radius(2.0)
                .fill(bar_fill)
                .motion(rune::tok::motion::SNAPPY),
        );

    row()
        .key(format!("transfer-row-{idx}"))
        .w_full()
        .h(44.0)
        .px(18.0)
        .gap(14.0)
        .center_y()
        .border_sides([0.0, 0.0, t.hair, 0.0], t.divider)
        .child(icon(arrow_ic, 13.0).color(arrow_color).shrink_by(0.0))
        .child(
            el().w(220.0)
                .shrink_by(0.0)
                .child(
                    text(item.file_name.clone())
                        .font(typo::BODY_MEDIUM)
                        .color(t.text_primary)
                        .single_line(),
                ),
        )
        .child(
            el().grow(1.0)
                .min_w(0.0)
                .child(
                    text(item.display_route())
                        .font(typo::MONO_SM)
                        .color(t.text_muted)
                        .single_line(),
                ),
        )
        .child(progress_bar.shrink_by(0.0))
        .child(
            el().w(44.0)
                .shrink_by(0.0)
                .child(
                    text(pct_str)
                        .w_full()
                        .font(typo::MONO_NUM_SM)
                        .color(t.text_primary)
                        .align(Align::End),
                ),
        )
        .child(
            el().w(78.0)
                .shrink_by(0.0)
                .child(
                    text(status_text)
                        .w_full()
                        .font(typo::MONO_NUM_SM)
                        .color(t.text_muted)
                        .align(Align::End),
                ),
        )
}
