use std::path::Path;

use serde_json::json;

use astmora_core::{
    capability::{
        blueprint_install_from_tap_with_deps, blueprint_search, load_locks, load_taps,
        pack_approve_staging, pack_doctor, pack_export, pack_fetch_to_staging, pack_promote,
        pack_publish_to_tap, pack_reject_staging, pack_rollback, pack_search, parse_capability_id,
        run_pack_eval, static_scan_pack, strip_pack_subset, tap_add, tap_remove, tap_update,
        CanonicalModelTarget, CapabilityRegistry,
    },
    domain::HUB_AGENT_ID,
    llm::LlmClient,
};

use super::CoreBootstrap;

pub(crate) async fn handle_tap_command(args: &[String], boot: &CoreBootstrap) -> i32 {
    let sub = args.get(1).map(String::as_str).unwrap_or("list");
    let root = boot.runtime.capabilities().root();
    match sub {
        "list" | "ls" => match load_taps(root) {
            Ok(file) => {
                println!("{}", serde_json::to_string_pretty(&file).unwrap());
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "add" => {
            let Some(name) = args.get(2) else {
                eprintln!("usage: astmora-core tap add <name> <url> [--branch <b|main>] [--trust <tier>]");
                return 2;
            };
            let Some(url) = args.get(3) else {
                eprintln!("usage: astmora-core tap add <name> <url>");
                return 2;
            };
            let branch = flag_val(args, "--branch");
            let trust = flag_val(args, "--trust");
            match tap_add(root, name, url, branch.as_deref(), trust.as_deref()) {
                Ok(entry) => {
                    let sync = tap_update(root, Some(name)).ok().map(|v| v.len()).unwrap_or(0);
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "tap": entry,
                            "synced_indices": sync
                        }))
                        .unwrap()
                    );
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "remove" | "rm" => {
            let Some(name) = args.get(2) else {
                eprintln!("usage: astmora-core tap remove <name>");
                return 2;
            };
            match tap_remove(root, name) {
                Ok(removed) => {
                    println!("{}", json!({ "ok": true, "removed": removed }));
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "update" => {
            let filter = args.get(2).filter(|s| !s.starts_with('-')).map(String::as_str);
            match tap_update(root, filter) {
                Ok(updated) => {
                    let summary: Vec<_> = updated
                        .into_iter()
                        .map(|(n, idx)| {
                            json!({
                                "tap": n,
                                "packs": idx.packs.len(),
                                "blueprints": idx.blueprints.len(),
                                "git_commit": idx.git_commit,
                            })
                        })
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&json!({ "ok": true, "updated": summary })).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!("unknown tap subcommand: {other} (expected list|add|remove|update)");
            2
        }
    }
}

pub(crate) async fn handle_pack_command(args: &[String], boot: &CoreBootstrap) -> i32 {
    let sub = args.get(1).map(String::as_str).unwrap_or("list");
    let caps = boot.runtime.capabilities();
    let root = caps.root();

    match sub {
        "list" | "ls" => match caps.list_packs() {
            Ok(packs) => {
                println!("{}", serde_json::to_string_pretty(&json!({ "ok": true, "packs": packs })).unwrap());
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "search" => {
            let query = args.get(2).map(String::as_str).unwrap_or("");
            match pack_search(root, query) {
                Ok(hits) => {
                    println!("{}", serde_json::to_string_pretty(&json!({ "ok": true, "hits": hits })).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "inspect" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack inspect <pack_id> [--model <id>]");
                return 2;
            };
            let model = flag_val(args, "--model").map(|m| CanonicalModelTarget::from_api_model_id(&m));
            let local = caps.load_pack_for_model(pack_id, model.as_ref()).ok().flatten();
            let locked = load_locks(root).ok().and_then(|l| l.packages.get(pack_id).cloned());
            let tap_hits = pack_search(root, pack_id).unwrap_or_default();
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": local.is_some() || !tap_hits.is_empty(),
                    "pack_id": pack_id,
                    "local_pack": local,
                    "locked": locked,
                    "tap_entries": tap_hits,
                }))
                .unwrap()
            );
            0
        }
        "install" | "upgrade" => {
            let Some(spec) = args.get(2) else {
                eprintln!("usage: astmora-core pack {sub} <pack[@ver]|path|tarball> [--llm-audit] [--model <id>]");
                return 2;
            };
            let run_llm_audit = has_flag(args, "--llm-audit");
            let model_opt = flag_val(args, "--model");
            let receipt = match pack_fetch_to_staging(root, spec) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return 1;
                }
            };
            if !receipt.hash_matched {
                let _ = pack_reject_staging(root, &receipt.staging_id);
                eprintln!(
                    "error: tree_sha256 mismatch (expected={:?}, actual={:?})",
                    receipt.expected_tree_sha256, receipt.actual_tree_sha256
                );
                return 1;
            }
            if receipt.static_scan.blocked || !receipt.static_scan.passed {
                let _ = pack_reject_staging(root, &receipt.staging_id);
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": false,
                        "rejected": true,
                        "reason": "blocked by Pass 1 static security scan",
                        "staged": receipt,
                    }))
                    .unwrap()
                );
                return 1;
            }
            let mut llm_audit_val = serde_json::Value::Null;
            if run_llm_audit {
                let _ = boot.llm.api().catalog_models(false).await;
                match boot
                    .runtime
                    .run_isolated_staging_audit(&receipt.staging_id, model_opt.as_deref())
                    .await
                {
                    Ok(rep) => {
                        let rec = rep
                            .get("final_recommendation")
                            .and_then(|v| v.as_str())
                            .unwrap_or("reject");
                        llm_audit_val = rep.clone();
                        if rec == "reject" {
                            let _ = pack_reject_staging(root, &receipt.staging_id);
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&json!({
                                    "ok": false,
                                    "rejected": true,
                                    "reason": "rejected by Pass 2 isolated LLM audit",
                                    "audit": rep,
                                }))
                                .unwrap()
                            );
                            return 1;
                        }
                    }
                    Err(e) => {
                        let _ = pack_reject_staging(root, &receipt.staging_id);
                        eprintln!("error: isolated audit failed: {e}");
                        return 1;
                    }
                }
            }
            match pack_approve_staging(
                root,
                &receipt.staging_id,
                &receipt.source_tap,
                &receipt.git_tag,
                &receipt.git_commit,
                HUB_AGENT_ID,
                &format!("cli_{sub}"),
                false,
            ) {
                Ok(locked) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "action": sub,
                            "pack_id": receipt.pack_id,
                            "locked": locked,
                            "static_scan": receipt.static_scan,
                            "llm_audit": llm_audit_val,
                        }))
                        .unwrap()
                    );
                    0
                }
                Err(e) => {
                    let _ = pack_reject_staging(root, &receipt.staging_id);
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "audit" => {
            let Some(target) = args.get(2) else {
                eprintln!("usage: astmora-core pack audit <staging_id|dir> [--llm] [--model <id>]");
                return 2;
            };
            let run_llm = has_flag(args, "--llm");
            let model_opt = flag_val(args, "--model");
            if run_llm {
                match boot
                    .runtime
                    .run_isolated_staging_audit(target, model_opt.as_deref())
                    .await
                {
                    Ok(rep) => {
                        println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                        0
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        1
                    }
                }
            } else {
                let p = if Path::new(target).is_dir() {
                    Path::new(target).to_path_buf()
                } else {
                    caps.staging_dir().join(target)
                };
                match static_scan_pack(&p) {
                    Ok(rep) => {
                        println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                        if rep.passed { 0 } else { 1 }
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        1
                    }
                }
            }
        }
        "mount" | "unmount" => {
            let Some(pack_spec) = args.get(2) else {
                eprintln!("usage: astmora-core pack {sub} <pack[skills]> [--agent <id>]");
                return 2;
            };
            let agent_id = flag_val(args, "--agent").unwrap_or_else(|| HUB_AGENT_ID.to_owned());
            let mut agent = match boot.runtime.agents().get(&agent_id) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("error: {e}");
                    return 1;
                }
            };
            if sub == "mount" {
                if !agent.capability_packs.iter().any(|p| p == pack_spec) {
                    agent.capability_packs.push(pack_spec.clone());
                }
            } else {
                agent.capability_packs.retain(|p| p != pack_spec);
            }
            agent.updated_at = chrono::Utc::now();
            match boot.runtime.agents().save(&agent) {
                Ok(()) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "agent_id": agent.id,
                            "capability_packs": agent.capability_packs,
                        }))
                        .unwrap()
                    );
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "doctor" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack doctor <pack_id> [--model <id>]");
                return 2;
            };
            let model = flag_val(args, "--model").map(|m| CanonicalModelTarget::from_api_model_id(&m));
            match pack_doctor(caps, pack_id, model.as_ref()) {
                Ok(rep) => {
                    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                    if rep.ok { 0 } else { 1 }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "eval" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack eval <pack_id> [--skill <id>] [--model <id>] [--generic]");
                return 2;
            };
            let skill = flag_val(args, "--skill");
            let _ = boot.llm.api().catalog_models(false).await;
            let model = flag_val(args, "--model").unwrap_or_else(|| boot.llm.api().default_model());
            let force_generic = has_flag(args, "--generic");
            let target = CanonicalModelTarget::from_api_model_id(&model);
            let llm_dyn: std::sync::Arc<dyn astmora_core::llm::LlmClient> = boot.llm.api().clone();
            match run_pack_eval(
                &llm_dyn,
                caps,
                pack_id,
                skill.as_deref(),
                &model,
                &target,
                force_generic,
            )
            .await
            {
                Ok(rep) => {
                    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "rollback" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack rollback <pack_id>");
                return 2;
            };
            match pack_rollback(root, pack_id) {
                Ok(locked) => {
                    println!("{}", serde_json::to_string_pretty(&json!({ "ok": true, "locked": locked })).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "promote" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack promote <pack_id> [--skill <id>]");
                return 2;
            };
            let skill = flag_val(args, "--skill");
            match pack_promote(caps, pack_id, skill.as_deref(), None) {
                Ok(rep) => {
                    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "publish" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack publish <pack_id> [--tap official] [--bump patch|minor|major] [--changelog <msg>]");
                return 2;
            };
            let tap = flag_val(args, "--tap").unwrap_or_else(|| "official".to_owned());
            let bump = flag_val(args, "--bump").unwrap_or_else(|| "patch".to_owned());
            let note = flag_val(args, "--changelog");
            match pack_publish_to_tap(caps, pack_id, &tap, &bump, note.as_deref()) {
                Ok(rep) => {
                    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "export" => {
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack export <pack_id> --out <path> [--format astpack|agentskills]");
                return 2;
            };
            let fmt = flag_val(args, "--format").unwrap_or_else(|| "astpack".to_owned());
            let Some(out) = flag_val(args, "--out") else {
                eprintln!("error: --out <path> is required");
                return 2;
            };
            match pack_export(caps, pack_id, &fmt, Path::new(&out)) {
                Ok(rep) => {
                    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "resolve" => {
            // Diagnostic helper: show exact variant loaded by astmora-core for a given model!
            let Some(pack_id) = args.get(2) else {
                eprintln!("usage: astmora-core pack resolve <pack_id> --model <id>");
                return 2;
            };
            let model_raw = flag_val(args, "--model").unwrap_or_else(|| boot.llm.api().default_model());
            let target = if let Some(acp_id) = model_raw.strip_prefix("acp:") {
                CanonicalModelTarget::from_acp(acp_id, None)
            } else {
                CanonicalModelTarget::from_api_model_id(&model_raw)
            };
            match caps.load_pack_for_model(pack_id, Some(&target)) {
                Ok(Some(pack)) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "pack_id": pack.manifest.id,
                            "version": pack.manifest.version,
                            "target": target,
                            "resolutions": pack.resolutions,
                        }))
                        .unwrap()
                    );
                    0
                }
                Ok(None) => {
                    eprintln!("error: pack not found: {pack_id}");
                    1
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!(
                "unknown pack subcommand: {other} (expected list|search|inspect|install|upgrade|audit|mount|unmount|doctor|eval|rollback|promote|publish|export|resolve)"
            );
            2
        }
    }
}

fn flag_val(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{flag}=")) {
            return Some(rest.to_owned());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

pub(crate) async fn handle_blueprint_command(args: &[String], boot: &CoreBootstrap) -> i32 {
    let sub = args.get(1).map(String::as_str).unwrap_or("list");
    let caps = boot.runtime.capabilities();
    let root = caps.root();

    match sub {
        "list" | "ls" => match caps.list_blueprints() {
            Ok(blueprints) => {
                if has_flag(args, "--json") {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({ "ok": true, "blueprints": blueprints }))
                            .unwrap()
                    );
                } else {
                    for bp in blueprints {
                        let perm = bp.permission_mode.as_deref().unwrap_or("inherit");
                        println!(
                            "{:<20} v{:<7} {:<11} perm={:<15} packs={:?}  {}",
                            bp.id, bp.version, bp.category, perm, bp.capability_packs, bp.description
                        );
                    }
                }
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        "search" => {
            let query = args
                .get(2)
                .filter(|s| !s.starts_with('-'))
                .map(String::as_str)
                .unwrap_or("");
            match blueprint_search(root, query) {
                Ok(hits) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({ "ok": true, "blueprints": hits }))
                            .unwrap()
                    );
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "install" => {
            let Some(spec) = args.get(2).filter(|s| !s.starts_with('-')) else {
                eprintln!(
                    "usage: astmora-core blueprints install <blueprint_id|tap/blueprint_id> [--no-deps] [--llm-audit] [--model <id>]"
                );
                return 2;
            };
            let auto_deps = !has_flag(args, "--no-deps");
            let llm_audit = has_flag(args, "--llm-audit");
            let model_opt = flag_val(args, "--model");
            let sync_deps = auto_deps && !llm_audit;
            match blueprint_install_from_tap_with_deps(root, spec, HUB_AGENT_ID, sync_deps) {
                Ok(mut rep) => {
                    let mut llm_audits = Vec::new();
                    if auto_deps && llm_audit && !rep.missing_packs.is_empty() {
                        let _ = boot.llm.api().catalog_models(false).await;
                        let mut remaining = Vec::new();
                        for missing_pid in rep.missing_packs.drain(..) {
                            let raw_spec = rep
                                .requires_packs
                                .iter()
                                .find(|raw| {
                                    parse_capability_id(raw).unwrap_or(raw.as_str()) == missing_pid
                                })
                                .map(|raw| strip_pack_subset(raw).to_owned())
                                .unwrap_or_else(|| missing_pid.clone());
                            let preferred = if raw_spec.contains('/') {
                                raw_spec.clone()
                            } else {
                                format!("{}/{}", rep.source_tap, raw_spec)
                            };
                            let staged = pack_fetch_to_staging(root, &preferred).or_else(|e| {
                                if preferred != raw_spec {
                                    pack_fetch_to_staging(root, &raw_spec).map_err(|_| e)
                                } else {
                                    Err(e)
                                }
                            });
                            match staged {
                                Ok(receipt) => {
                                    if !receipt.hash_matched
                                        || receipt.static_scan.blocked
                                        || !receipt.static_scan.passed
                                    {
                                        let _ = pack_reject_staging(root, &receipt.staging_id);
                                        rep.warnings.push(format!(
                                            "required pack '{missing_pid}' rejected by hash/static scan"
                                        ));
                                        remaining.push(missing_pid);
                                        continue;
                                    }
                                    match boot
                                        .runtime
                                        .run_isolated_staging_audit(
                                            &receipt.staging_id,
                                            model_opt.as_deref(),
                                        )
                                        .await
                                    {
                                        Ok(audit_rep) => {
                                            let rec = audit_rep
                                                .get("final_recommendation")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("reject");
                                            llm_audits.push(json!({
                                                "pack_id": missing_pid,
                                                "audit": audit_rep,
                                            }));
                                            if rec == "reject" {
                                                let _ = pack_reject_staging(root, &receipt.staging_id);
                                                rep.warnings.push(format!(
                                                    "required pack '{missing_pid}' rejected by Pass 2 isolated LLM audit"
                                                ));
                                                remaining.push(missing_pid);
                                                continue;
                                            }
                                        }
                                        Err(e) => {
                                            let _ = pack_reject_staging(root, &receipt.staging_id);
                                            rep.warnings.push(format!(
                                                "required pack '{missing_pid}' audit error: {e}"
                                            ));
                                            remaining.push(missing_pid);
                                            continue;
                                        }
                                    }
                                    match pack_approve_staging(
                                        root,
                                        &receipt.staging_id,
                                        &receipt.source_tap,
                                        &receipt.git_tag,
                                        &receipt.git_commit,
                                        HUB_AGENT_ID,
                                        &format!("cli_bp_dep_{}", rep.blueprint_id),
                                        false,
                                    ) {
                                        Ok(locked) => rep.auto_installed_packs.push(locked),
                                        Err(e) => {
                                            let _ = pack_reject_staging(root, &receipt.staging_id);
                                            rep.warnings.push(format!(
                                                "failed approving required pack '{missing_pid}': {e}"
                                            ));
                                            remaining.push(missing_pid);
                                        }
                                    }
                                }
                                Err(e) => {
                                    rep.warnings.push(format!(
                                        "failed fetching required pack '{missing_pid}': {e}"
                                    ));
                                    remaining.push(missing_pid);
                                }
                            }
                        }
                        rep.missing_packs = remaining;
                    }
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "blueprint": rep,
                            "llm_audits": llm_audits,
                        }))
                        .unwrap()
                    );
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        "sync" => {
            let Some(agent_id) = args.get(2).filter(|s| !s.starts_with('-')) else {
                eprintln!(
                    "usage: astmora-core blueprints sync <agent_id> [--blueprint <id>] [--sync-prompt]"
                );
                return 2;
            };
            let bp_override = flag_val(args, "--blueprint");
            let sync_prompt = has_flag(args, "--sync-prompt");
            match boot.runtime.sync_agent_from_blueprint(
                agent_id,
                bp_override.as_deref(),
                sync_prompt,
                None,
            ) {
                Ok(report) => {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!("unknown blueprints subcommand: {other} (expected list|search|install|sync)");
            2
        }
    }
}

#[allow(dead_code)]
fn _keep_registry_import(_: &CapabilityRegistry) {}
