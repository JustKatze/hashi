//! Hashi — Cross-platform SFTP, FTP, and FTPS client built with Rust and Rune.

#![forbid(unsafe_code)]
// Without this, Windows opens a console window next to the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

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
            ("host-key-dark", |s| {
                *s = HashiState::demo_mockup(true);
                s.show_dialog(state::ActiveDialog::HostKeyPrompt(hashi_core::HostKeyPrompt {
                    host: "sftp.example.de".into(),
                    port: 22,
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:q8Tz1vJmXk2oWn5sRb7yLcD4eFgHiJkLmNoPqRsTuVw".into(),
                    previously_known: Some(
                        "SHA256:Zx9Yw8Vu7Ts6Rq5Po4Nm3Lk2Ji1Hg0Fe9Dc8Ba7Zy6X".into(),
                    ),
                }));
            }),
            ("overwrite-light", |s| {
                *s = HashiState::demo_mockup(false);
                s.show_dialog(state::ActiveDialog::Overwrite(bridge::Conflict {
                    id: 0,
                    direction: hashi_core::TransferDirection::Upload,
                    names: vec!["index.html".into(), "style.css".into(), "app.js".into()],
                    total: 3,
                }));
            }),
        ],
        setup: Some(|s, waker| s.waker = Some(waker)),
        poll: Some(bridge::poll_backend),
        // Below this, the panes and the address bar run into each other.
        min_size: Some((1100.0, 600.0)),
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

    fn click(rt: &mut rune::Runtime<HashiState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn choosing_ftp_switches_from_key_to_password() {
        let mut state = HashiState::demo_mockup(false);
        state.set_protocol(hashi_core::Protocol::Sftp);
        assert!(matches!(state.auth_method, hashi_core::AuthMethod::KeyFile { .. }));
        state.set_protocol(hashi_core::Protocol::Ftps);
        assert_eq!(
            state.auth_method,
            hashi_core::AuthMethod::Password(String::new())
        );
        assert_eq!(state.key_input.text, "");
    }

    #[test]
    fn a_changed_host_key_warns_and_questions_wait_their_turn() {
        use crate::state::{ActiveDialog, UiAction};

        let mut rt = rune::Runtime::new(
            HashiState::demo_mockup(true),
            ui::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        let prompt = hashi_core::HostKeyPrompt {
            host: "example.com".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:new".into(),
            previously_known: Some("SHA256:old".into()),
        };
        rt.poll = Some(|s, _, _| s.show_next_dialog());
        rt.state.show_dialog(ActiveDialog::HostKeyPrompt(prompt));
        rt.state.show_dialog(ActiveDialog::Passphrase {
            path: "id".into(),
            wrong: false,
        });
        rt.frame(0.0);

        // Return must not accept the new key by accident.
        rt.key(rune::KeyEvent::from(rune::Key::Enter));
        rt.frame(0.0);
        let trusted = |rt: &rune::Runtime<HashiState>| {
            let mut actions = rt.state.pending_actions.iter();
            actions.any(|a| matches!(a, UiAction::TrustHostKey(_)))
        };
        assert!(!trusted(&rt));
        if rt.state.active_dialog.is_some() {
            click(&mut rt, "cancel");
        }
        assert!(!trusted(&rt));
        // The next question follows, and the first dialog fades out.
        rt.frame(1.0);
        rt.frame(2.0);
        assert!(matches!(
            rt.state.active_dialog,
            Some(ActiveDialog::Passphrase { .. })
        ));
        rt.state.dialog_input = crate::state::text_edit("geheim");
        click(&mut rt, "confirm");
        assert!(matches!(
            rt.state.pending_actions.last(),
            Some(UiAction::UsePassphrase(p)) if p == "geheim"
        ));
        assert_eq!(rt.state.dialog_input.text, "");
    }
}
