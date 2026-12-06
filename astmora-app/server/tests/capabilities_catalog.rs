use std::{collections::HashSet, path::PathBuf};

use astmora_server::{
    capability::{static_scan_blueprint_yaml, static_scan_pack, verify_pack, CapabilityRegistry},
    domain::AgentConfig,
};

#[tokio::test]
async fn loads_and_verifies_app_business_packs_blueprints_and_core_session_compact_overlay() {
    let app_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("server/ parent is astmora-app root")
        .to_path_buf();
    let reg = CapabilityRegistry::discover(&app_root);

    // Minimal kernel keeps ONLY `session-compact` (from `astmora-core` fallback);
    // all business SOPs/plugins/blueprints live cleanly in `astmora-plugins` marketplace.
    let expected_packs = ["session-compact"];
    let listed: Vec<String> = reg
        .list_packs()
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    for id in expected_packs {
        assert!(
            listed.iter().any(|x| x == id),
            "expected pack '{id}' in layered registry {listed:?}"
        );
        let report = verify_pack(&reg, id, None, None, None, None).await.unwrap();
        assert!(
            report.passed,
            "pack '{id}' failed verification: {:?}",
            report.issues
        );
        assert!(
            report.missing_skills.is_empty(),
            "pack '{id}' has missing skills: {:?}",
            report.missing_skills
        );
        assert!(
            report.script_checks.iter().all(|c| c.ok),
            "pack '{id}' had script syntax failure: {:?}",
            report.script_checks
        );
    }

    // Verify `session-compact` actually comes from `astmora-core`, not duplicated in `astmora-app`.
    let compact_pack = reg.load_pack("session-compact").unwrap().unwrap();
    assert!(
        compact_pack.root_dir.contains("astmora-core"),
        "expected session-compact to resolve from astmora-core fallback root, got {}",
        compact_pack.root_dir
    );

    let blueprints = reg.list_blueprints().unwrap();
    for bp in blueprints {
        assert!(reg.load_blueprint(&bp.id).unwrap().is_some());
    }
}

#[test]
fn workspace_ai_plugins_and_blueprints_pass_zero_trust_scan_and_expose_review_hooks() {
    let ws = tempfile::tempdir().unwrap();
    let ai_root = ws.path().join("_ai");
    let plugin_dir = ai_root.join("plugins/demo-review-plugin");
    let scripts_dir = plugin_dir.join("scripts");
    let bp_dir = ai_root.join("blueprints");
    std::fs::create_dir_all(&scripts_dir).unwrap();
    std::fs::create_dir_all(&bp_dir).unwrap();

    std::fs::write(
        plugin_dir.join("PLUGIN.yaml"),
        r#"schema_version: 2
id: demo-review-plugin
name: Demo Review Plugin
version: "1.0.0"
category: data
description: Test plugin under workspace/_ai/plugins
capabilities:
  - prompt
  - tools
  - guard
required_tools:
  - read
  - bash
permissions:
  network_domains: []
  filesystem_write: workspace_only
  exec_scripts: true
hooks:
  - event: before_tool
    matcher: "bash:*"
    action: run_script
    script: "scripts/before.py"
    timeout_secs: 15
  - event: after_tool
    matcher: "bash:*"
    action: run_script
    script: "scripts/after.py"
    timeout_secs: 15
compatibility:
  min_core_version: "0.1.0"
"#,
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("SKILL.md"),
        "---\nname: Demo Review Plugin\ndescription: Test skill\ntools:\n  - read\n  - bash\n---\nBody\n",
    )
    .unwrap();
    std::fs::write(scripts_dir.join("before.py"), "print('{\"decision\":\"allow\"}')\n").unwrap();
    std::fs::write(scripts_dir.join("after.py"), "print('{\"decision\":\"allow\"}')\n").unwrap();

    let bp_raw = r#"id: demo-analyst
name: Demo Analyst
version: "1.0.0"
category: data
description: Demo analyst blueprint under workspace/_ai/blueprints
default_engine: api
permission_mode: workspace_write
capability_packs: []
extra_skills:
  - demo-review-plugin
trigger: event_only
system_prompt: Read only analyst
"#;
    std::fs::write(bp_dir.join("demo-analyst.yaml"), bp_raw).unwrap();

    let scan = static_scan_pack(&plugin_dir).unwrap();
    assert!(
        scan.passed && !scan.blocked,
        "demo-review-plugin failed static_scan_pack: {:?}",
        scan.findings
    );

    let bp_scan = static_scan_blueprint_yaml("blueprints/demo-analyst.yaml", bp_raw);
    assert!(
        bp_scan.passed && !bp_scan.blocked,
        "demo-analyst failed static_scan_blueprint_yaml: {:?}",
        bp_scan.findings
    );

    let reg = CapabilityRegistry::discover(ws.path());
    assert_eq!(reg.root(), ai_root);
    assert!(!ws.path().join("capabilities").exists());

    let loaded_plugin = reg
        .load_plugin_as_pack_for_model("demo-review-plugin", None)
        .unwrap()
        .expect("demo-review-plugin should load from _ai/plugins");
    assert_eq!(loaded_plugin.manifest.hooks.len(), 2);

    let bp = reg
        .load_blueprint("demo-analyst")
        .unwrap()
        .expect("demo-analyst blueprint should load from _ai/blueprints");
    assert!(bp.extra_skills.iter().any(|s| s == "demo-review-plugin"));

    let mut agent = AgentConfig::default_hub();
    agent.id = "demo-analyst".into();
    agent.extra_skills = bp.extra_skills.clone();
    let hooks = reg.collect_agent_hooks(&agent, &HashSet::new());
    assert_eq!(hooks.len(), 2);
    assert!(hooks.iter().any(|h| h.spec.event == "before_tool" && h.spec.action == "run_script"));
    assert!(hooks.iter().any(|h| h.spec.event == "after_tool" && h.spec.action == "run_script"));
}
