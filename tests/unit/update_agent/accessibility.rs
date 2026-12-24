// @author kongweiguang

use accesskit::{Live, Role};

use super::{Bridge, Snapshot, build_tree};

#[test]
fn busy_state_is_a_polite_progress_indicator() {
    let tree = build_tree(Snapshot {
        phase: "Installing".to_owned(),
        message: "Installing update".to_owned(),
        failure: false,
    });
    let status = tree.nodes.iter().find(|(id, _)| id.0 == 1).unwrap();
    assert_eq!(status.1.role(), Role::ProgressIndicator);
    assert_eq!(status.1.live(), Some(Live::Polite));
}

#[test]
fn failure_is_an_assertive_alert() {
    let tree = build_tree(Snapshot {
        phase: "Failed".to_owned(),
        message: "rollback failed".to_owned(),
        failure: true,
    });
    let status = tree.nodes.iter().find(|(id, _)| id.0 == 1).unwrap();
    assert_eq!(status.1.role(), Role::Alert);
    assert_eq!(status.1.live(), Some(Live::Assertive));
}

fn state_snapshot(phase: &str, failure: bool) -> Snapshot {
    Snapshot {
        phase: String::from(phase),
        message: String::from("update details"),
        failure,
    }
}

#[test]
fn bridge_callbacks_track_activation_deactivation_and_latest_snapshot() {
    let (bridge, callbacks) = Bridge::prepare_for_test(state_snapshot("Waiting", false));

    let initial = (callbacks.activation)().expect("initial tree");
    let initial_status = initial
        .nodes
        .iter()
        .find(|(id, _)| id.0 == 1)
        .expect("initial status");
    assert_eq!(initial_status.1.label(), Some("Waiting"));

    assert!(
        bridge
            .publish_for_test(state_snapshot("Installing", false))
            .is_some()
    );
    (callbacks.deactivation)();
    assert!(
        bridge
            .publish_for_test(state_snapshot("Failed", true))
            .is_none()
    );

    // Activation after deactivation returns the most recently stored state.
    let reactivated = (callbacks.activation)().expect("reactivated tree");
    let status = reactivated
        .nodes
        .iter()
        .find(|(id, _)| id.0 == 1)
        .expect("reactivated status");
    assert_eq!(status.1.label(), Some("Failed"));
    assert_eq!(status.1.role(), Role::Alert);
}

#[test]
fn prepare_disables_native_accessibility_for_test_windows() {
    let (_bridge, accessibility) = Bridge::prepare(state_snapshot("Waiting", false));
    assert!(matches!(accessibility, gpui::WindowAccessibility::Disabled));
}
