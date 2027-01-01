#![allow(unused_imports)]
use super::*;

#[test]
fn record_transient_upstream_cooldown_escalates_and_resets_on_success() {
    let router = ApiLlmClient::new(None, "MiniMax-M4").expect("client");
    let d1 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
    let d2 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
    let d3 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
    let d4 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
    let d5 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
    assert_eq!(d1, Duration::from_secs(30));
    assert_eq!(d2, Duration::from_secs(60));
    assert_eq!(d3, Duration::from_secs(120));
    assert_eq!(d4, Duration::from_secs(240));
    assert_eq!(d5, Duration::from_secs(300));
    let (models, families) = router.active_cooldown_snapshot();
    assert!(models.contains("MiniMax-M4"));
    assert!(!families.contains("hub:minimax"), "upstream 502 cooldown must stay per-model, not family-wide");

    router.record_auto_model_success("MiniMax-M4", "hub:minimax");
    let (models_after, _) = router.active_cooldown_snapshot();
    assert!(!models_after.contains("MiniMax-M4"));
    let d_reset = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
    assert_eq!(d_reset, Duration::from_secs(30), "strike counter must reset after a successful call");
}
