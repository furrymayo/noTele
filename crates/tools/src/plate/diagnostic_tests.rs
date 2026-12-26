//! D3 offline diagnostics; no runtime oracle option.
use super::diagnostic_run::*;
use serde_json::json;

#[test]
fn diagnostic_identity_oracle_refuses_missing_or_flickering_truth() {
    assert!(identity_truth(&json!({"shot":{}}), &json!({"frame":0})).is_ok());
    assert!(
        identity_truth(
            &json!({"shot":{"light_flicker":{"amp":0.1}}}),
            &json!({"frame":0})
        )
        .is_err()
    );
    assert!(identity_truth(&json!({"shot":{}}), &json!({"frame":0,"light_gain":1.1})).is_err());
    assert!(identity_truth(&json!({}), &json!({"frame":0})).is_err());
}

#[test]
fn diagnostic_histogram_and_shadow_support_have_explicit_boundaries() {
    assert_eq!(key_bin(65535), 10);
    assert_eq!(key_bin(0), 0);
    assert_eq!(reflection_bin(0.1), 1);
    assert_eq!(reflection_bin(1.0), 4);
    assert_eq!(contact_shadow(0.0, 0.4, 0.35), 0.35);
    assert_eq!(contact_shadow(1.21, 0.4, 0.35), 0.0);
}
