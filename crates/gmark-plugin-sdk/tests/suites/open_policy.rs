// @author kongweiguang

//! Integration tests for `OpenPolicyGlobal` migrated from `gmark-ui`.

use std::collections::BTreeSet;

use gmark_application::OpenPolicySnapshot;
use gmark_plugin_sdk::OpenPolicyGlobal;

#[test]
fn open_policy_global_rejects_stale_revisions() {
    let policy = OpenPolicyGlobal::new();
    let mut disabled = BTreeSet::new();
    disabled.insert("gmark.plugin.pdf".to_owned());

    assert!(policy.apply_snapshot(OpenPolicySnapshot {
        revision: 2,
        disabled_plugins: disabled.clone(),
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 2);
    assert!(!policy.is_plugin_enabled("gmark.plugin.pdf"));
    assert!(policy.is_plugin_enabled("gmark.plugin.markdown"));

    // Older revision must be ignored.
    assert!(!policy.apply_snapshot(OpenPolicySnapshot {
        revision: 1,
        disabled_plugins: BTreeSet::new(),
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 2);
    assert!(!policy.is_plugin_enabled("gmark.plugin.pdf"));
    assert_eq!(policy.disabled_plugins(), disabled);
}

#[test]
fn open_policy_global_set_snapshot_if_changed_bumps_only_on_diff() {
    let mut policy = OpenPolicyGlobal::new();
    let mut disabled = BTreeSet::new();
    disabled.insert("gmark.plugin.typst".to_owned());

    // Identical policy content (even with different revision) is a no-op.
    assert!(!policy.set_snapshot_if_changed(OpenPolicySnapshot::default()));
    assert_eq!(policy.revision(), 0);

    // Changing policy content stores it and bumps revision monotonically.
    assert!(policy.set_snapshot_if_changed(OpenPolicySnapshot {
        revision: 0,
        disabled_plugins: disabled.clone(),
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 1);
    assert!(!policy.is_plugin_enabled("gmark.plugin.typst"));

    // Repeating same content with any revision does not bump revision again.
    assert!(!policy.set_snapshot_if_changed(OpenPolicySnapshot {
        revision: 99,
        disabled_plugins: disabled,
        ..OpenPolicySnapshot::default()
    }));
    assert_eq!(policy.revision(), 1);
}
