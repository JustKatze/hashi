//! Hashi root UI composition.

pub mod browser;
pub mod dialogs;
pub mod navbar;
pub mod queue;
pub mod sidebar;
pub mod statusbar;
pub mod topbar;

use rune::{Cx, El, col, row};

use crate::state::HashiState;
use crate::theme::HashiTheme;

pub fn view(s: &HashiState, cx: &mut Cx<HashiState>) -> El {
    let dark = s.effective_dark(cx.system_dark());
    let t = HashiTheme::for_dark(dark, cx.env().scale);

    let mut main_body = row()
        .key("main-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0);

    if s.sidebar_visible {
        main_body = main_body.child(sidebar::sidebar(s, t));
    }
    main_body = main_body.child(browser::browser(s, t));

    let mut root = col()
        .key("hashi-root")
        .role("window")
        .w_full()
        .h_full()
        .fill(t.canvas)
        .child(navbar::navbar(s, t, cx.is_maximized()))
        .child(topbar::topbar(s, t))
        .child(main_body);

    if s.queue_visible {
        root = root.child(queue::queue_drawer(s, t));
    }
    root = root.child(statusbar::statusbar(s, t));

    if s.protocol_menu_open {
        root = root.child(topbar::protocol_dropdown(s, t));
    }

    if s.key_menu_open {
        root = root.child(topbar::key_dropdown(s, t));
    }

    if let Some(dialog) = &s.active_dialog {
        root = root.child(dialogs::dialog_overlay(s, t, dialog));
    }

    root
}
