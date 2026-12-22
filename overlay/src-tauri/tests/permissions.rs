//! Which window may call which of the app's commands, as Tauri itself resolves
//! the capabilities and permissions built into the app.

use tauri::ipc::Origin;

const CARD: [&str; 6] = [
    "ask_stream",
    "get_health",
    "get_init",
    "hide_overlay",
    "resize_overlay",
    "dictation_check",
];

#[test]
fn each_window_may_call_only_its_own_commands() {
    let mut context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let authority = context.runtime_authority_mut();
    let may = |window: &str, command: &str, origin: &Origin| {
        authority
            .resolve_access(command, window, window, origin)
            .is_some()
    };

    let local = Origin::Local;
    for window in ["main", "offer", "pill", "dashboard"] {
        for command in CARD {
            let allowed = window == "main";
            assert_eq!(may(window, command, &local), allowed, "{window} {command}");
        }
        let allowed = window == "offer";
        assert_eq!(may(window, "offer_answer", &local), allowed, "{window}");
    }
    // What the pages call through Tauri's own API.
    for window in ["main", "offer", "pill"] {
        assert!(may(window, "plugin:event|listen", &local), "{window}");
        assert!(may(window, "plugin:event|unlisten", &local), "{window}");
    }
    assert!(may("main", "plugin:window|start_dragging", &local));
    assert!(may(
        "main",
        "plugin:window|internal_toggle_maximize",
        &local
    ));
    assert!(!may("main", "plugin:menu|new", &local));

    // The dashboard's page is served by the engine, not by the app.
    let engine = Origin::Remote {
        url: "http://127.0.0.1:4820/".parse().unwrap(),
    };
    for command in CARD
        .into_iter()
        .chain(["offer_answer", "plugin:event|listen"])
    {
        assert!(!may("dashboard", command, &engine), "{command}");
    }
}
