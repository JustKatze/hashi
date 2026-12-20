//! Hashi — Cross-platform SFTP, FTP, and FTPS client built with Rust and Rune.

#![forbid(unsafe_code)]

mod bridge;
mod icons;
mod state;
mod theme;
mod ui;

use rune::{App, AppSpec, Titlebar};
use state::HashiState;

fn main() {
    rune::prewarm_gpu();

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let spec = AppSpec::<HashiState> {
        scenes: &[
            ("light", |s| *s = HashiState::demo_mockup(false)),
            ("dark", |s| *s = HashiState::demo_mockup(true)),
            ("keys-light", |s| {
                *s = HashiState::demo_mockup(false);
                s.key_menu_open = true;
            }),
            ("keys-dark", |s| {
                *s = HashiState::demo_mockup(true);
                s.key_menu_open = true;
            }),
            ("autosync-dark", |s| {
                *s = HashiState::demo_mockup(true);
                s.autosync_active = true;
                s.autosync_count = 3;
            }),
        ],
        poll: Some(bridge::poll_backend),
        ..AppSpec::new("Hashi", (1280.0, 800.0), HashiState::live_initial, ui::view)
    };
    App::new(spec)
        .titlebar(Titlebar::new(36.0).controls(false).own_frame(true))
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::QueueTab;

    #[test]
    fn renders_light_and_dark_scenes_without_panicking() {
        for dark in [false, true] {
            let mut rt = rune::Runtime::new(
                HashiState::demo_mockup(dark),
                ui::view,
                (1280.0, 800.0),
                rune::Env::new(dark, 1.0),
            );
            rt.frame(0.0);
            assert!(rt.find("topbar").is_some());
            assert!(rt.find("sidebar").is_some());
            assert!(rt.find("local-pane").is_some());
            assert!(rt.find("remote-pane").is_some());
            assert!(rt.find("queue-drawer").is_some());
            assert!(rt.find("statusbar").is_some());
        }
    }

    #[test]
    fn queue_tabs_and_protocol_dropdown_are_interactive() {
        let mut rt = rune::Runtime::new(
            HashiState::demo_mockup(false),
            ui::view,
            (1280.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Switch queue tabs
        let (x, y) = rt.find("tab-completed").expect("completed tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.queue_tab, QueueTab::Completed);

        let (x, y) = rt.find("tab-failed").expect("failed tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.queue_tab, QueueTab::Failed);

        let (x, y) = rt.find("tab-queue").expect("queue tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.queue_tab, QueueTab::Queue);

        // Open protocol dropdown and select FTPS
        let (x, y) = rt.find("protocol-pill").expect("protocol pill");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.protocol_menu_open);

        let (x, y) = rt.find("FTPS").expect("FTPS menu item");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.protocol_menu_open);
        assert_eq!(rt.state.protocol, hashi_core::Protocol::Ftps);
        assert_eq!(rt.state.port_input.text, "21");
    }

    #[test]
    fn selecting_rows_and_profiles_updates_state() {
        let mut rt = rune::Runtime::new(
            HashiState::demo_mockup(true),
            ui::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);

        let (x, y) = rt.find("profile-staging").expect("staging profile");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.selected_profile_id.as_deref(), Some("staging"));
        assert_eq!(rt.state.host_input.text, "staging.example.de");

        let (x, y) = rt.find("local-pane-row-3-app.tar.gz").expect("local app.tar.gz");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.local_selected.as_deref(), Some("app.tar.gz"));
    }

    #[test]
    fn key_source_picker_selects_1password_and_bitwarden_keys() {
        let mut rt = rune::Runtime::new(
            HashiState::demo_mockup(false),
            ui::view,
            (1280.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Open key picker dropdown
        let (x, y) = rt.find("key-menu-btn").expect("key menu btn");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.key_menu_open);

        // Pick 1Password key directly from discovered agent keys
        let (x, y) = rt.find("agent-key-0").expect("1Password agent key");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.key_menu_open);
        assert!(matches!(
            rt.state.auth_method,
            hashi_core::AuthMethod::Agent {
                source: hashi_core::AgentSource::OnePassword,
                key_label: Some(ref lbl),
                ..
            } if lbl == "deploy@produktion"
        ));

        // Open again and switch to Bitwarden SSH-Agent
        let (x, y) = rt.find("key-menu-btn").expect("key menu btn");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let (x, y) = rt.find("auth-bitwarden").expect("Bitwarden option");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.auth_method,
            hashi_core::AuthMethod::Agent {
                source: hashi_core::AgentSource::Bitwarden,
                ..
            }
        ));
    }

    #[test]
    fn autosync_button_toggles_live_sync_mode() {
        let mut rt = rune::Runtime::new(
            HashiState::demo_mockup(true),
            ui::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        assert!(!rt.state.autosync_active);

        let (x, y) = rt.find("action-autosync").expect("autosync button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.autosync_active);
        assert!(rt.find("status-autosync").is_some());
    }
}
