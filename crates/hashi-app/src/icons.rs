//! Clean static SVG icons for Hashi (`stroke="currentColor"`).

use rune::Icon;

pub static FOLDER: Icon = Icon {
    name: "folder",
    view: 16.0,
    body: r#"<path d="M1.75 4.25a1.5 1.5 0 0 1 1.5-1.5h2.6l1.4 1.5h5.5a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5v-7.5z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

pub static FILE: Icon = Icon {
    name: "file",
    view: 16.0,
    body: r#"<path d="M4 2.25h5.25l3 3v8.5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-10.5a1 1 0 0 1 1-1z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M9.25 2.25v3h3" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
};

pub static ARROW_RIGHT: Icon = Icon {
    name: "arrow-right",
    view: 16.0,
    body: r#"<path d="M3 8h10M9 4l4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ARROW_LEFT: Icon = Icon {
    name: "arrow-left",
    view: 16.0,
    body: r#"<path d="M13 8H3M7 4L3 8l4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ARROW_UP: Icon = Icon {
    name: "arrow-up",
    view: 16.0,
    body: r#"<path d="M8 13V3.5M4.5 7L8 3.5 11.5 7" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ARROW_DOWN: Icon = Icon {
    name: "arrow-down",
    view: 16.0,
    body: r#"<path d="M8 3v9.5M4.5 9L8 12.5 11.5 9" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static REFRESH: Icon = Icon {
    name: "refresh",
    view: 16.0,
    body: r#"<path d="M13 8a5 5 0 1 1-1.35-3.42M13 2.5v2.75h-2.75" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static SHIELD_CHECK: Icon = Icon {
    name: "shield-check",
    view: 16.0,
    body: r#"<path d="M8 1.75L2.75 3.75v4.1c0 3.15 2.15 5.45 5.25 6.4 3.1-.95 5.25-3.25 5.25-6.4v-4.1L8 1.75z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/><path d="M5.75 8.1l1.6 1.6 3.1-3.2" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static PLUS: Icon = Icon {
    name: "plus",
    view: 16.0,
    body: r#"<path d="M8 3.25v9.5M3.25 8h9.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

pub static CHEVRON_DOWN: Icon = Icon {
    name: "chevron-down",
    view: 16.0,
    body: r#"<path d="M4.25 6.25L8 10l3.75-3.75" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static SUN: Icon = Icon {
    name: "sun",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.75" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 1.75v1.5M8 12.75v1.5M1.75 8h1.5M12.75 8h1.5M3.6 3.6l1.05 1.05M11.35 11.35l1.05 1.05M12.4 3.6l-1.05 1.05M4.65 11.35L3.6 12.4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

pub static MOON: Icon = Icon {
    name: "moon",
    view: 16.0,
    body: r#"<path d="M12.9 9.85A5.25 5.25 0 0 1 6.15 3.1a5.25 5.25 0 1 0 6.75 6.75z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linejoin="round"/>"#,
};

pub static CLOSE: Icon = Icon {
    name: "close",
    view: 16.0,
    body: r#"<path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

pub static SYNC_BOLT: Icon = Icon {
    name: "sync-bolt",
    view: 16.0,
    body: r#"<path d="M9.2 1.75L3.75 8.8h4.1l-1.05 5.45 5.45-7.05h-4.1l1.05-5.45z" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static WIN_MIN: Icon = Icon {
    name: "win-min",
    view: 16.0,
    body: r#"<path d="M3.5 8.5h9" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub static WIN_MAX: Icon = Icon {
    name: "win-max",
    view: 16.0,
    body: r#"<rect x="3.5" y="3.5" width="9" height="9" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.3"/>"#,
};

pub static WIN_RESTORE: Icon = Icon {
    name: "win-restore",
    view: 16.0,
    body: r#"<rect x="3" y="5" width="7.5" height="7.5" rx="1" fill="none" stroke="currentColor" stroke-width="1.25"/><path d="M5.5 5V3.75c0-.41.34-.75.75-.75h6c.41 0 .75.34.75.75v6c0 .41-.34.75-.75.75H10.5" fill="none" stroke="currentColor" stroke-width="1.25"/>"#,
};

pub static SIDEBAR: Icon = Icon {
    name: "sidebar",
    view: 16.0,
    body: r#"<rect x="2" y="2.5" width="12" height="11" rx="1.75" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M5.75 2.5v11" fill="none" stroke="currentColor" stroke-width="1.3"/>"#,
};

pub static QUEUE_PANEL: Icon = Icon {
    name: "queue-panel",
    view: 16.0,
    body: r#"<rect x="2" y="2.5" width="12" height="11" rx="1.75" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M2 9.75h12" fill="none" stroke="currentColor" stroke-width="1.3"/>"#,
};

pub static FOLDER_PLUS: Icon = Icon {
    name: "folder-plus",
    view: 16.0,
    body: r#"<path d="M1.75 4.25A1.25 1.25 0 0 1 3 3h3.1l1.4 1.5H13a1.25 1.25 0 0 1 1.25 1.25v6A1.25 1.25 0 0 1 13 13H3a1.25 1.25 0 0 1-1.25-1.25v-7.5z" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round"/><path d="M8 6.75v4M6 8.75h4" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

/// Hashi bridge-and-wave emblem (matches assets/logo-squircle.png).
pub static HASHI_MARK: Icon = Icon {
    name: "hashi-mark",
    view: 32.0,
    body: r#"<path d="M7.5 18.5C11 11.5 21 11.5 24.5 18.5" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round"/><circle cx="7.5" cy="18.5" r="2.9" fill="currentColor"/><circle cx="24.5" cy="18.5" r="2.9" fill="currentColor"/><path d="M8.5 24.2c1.8-1.6 3.5-1.6 5.2 0s3.4 1.6 5.1 0 3.4-1.6 5.1 0" fill="none" stroke="currentColor" stroke-opacity="0.82" stroke-width="2.1" stroke-linecap="round"/>"#,
};

pub static TRASH: Icon = Icon {
    name: "trash",
    view: 16.0,
    body: r#"<path d="M2.75 4.25h10.5M6.25 4.25V2.75h3.5v1.5M4 4.25l.6 9h6.8l.6-9M6.75 7v3.75M9.25 7v3.75" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static PENCIL: Icon = Icon {
    name: "pencil",
    view: 16.0,
    body: r#"<path d="M10.75 2.75l2.5 2.5-7.75 7.75-3 .5.5-3 7.75-7.75zM9.25 4.25l2.5 2.5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static LOCK: Icon = Icon {
    name: "lock",
    view: 16.0,
    body: r#"<rect x="3.25" y="7" width="9.5" height="6.5" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M5.25 7V5a2.75 2.75 0 0 1 5.5 0v2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};
