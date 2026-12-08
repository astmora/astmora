//! Environment hygiene for every subprocess spawned on behalf of an external ACP agent.
//!
//! ACP CLIs (and the terminals they request) otherwise inherit the full Astmora server environment,
//! leaking server-side secrets such as `ASTMORA_AGENT_DATABASE_URL` (plaintext DB password) or
//! `ASTMORA_LLM_API_KEY` into an LLM-driven process. Only Astmora-owned secrets are stripped:
//! `PATH`/`HOME`/locale and third-party CLI auth (`ANTHROPIC_*`, `OPENAI_*`, ...) stay untouched.

use std::ffi::OsStr;

/// Astmora variables explicitly allowed through (the MCP bridge endpoint the agent must reach;
/// spawn sites also set them explicitly after sanitization).
const PRESERVED_VARS: &[&str] = &["ASTMORA_MCP_BRIDGE_URL", "ASTMORA_MCP_BRIDGE_TOKEN"];

/// Secret-like name fragments that mark an `ASTMORA_*` variable as server-only.
const ASTMORA_SECRET_MARKERS: &[&str] = &["KEY", "TOKEN", "SECRET", "PASSWORD", "DSN"];

/// Whether an inherited environment variable must be withheld from ACP child processes.
pub(crate) fn should_strip_child_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if PRESERVED_VARS.contains(&upper.as_str()) {
        return false;
    }
    if upper.ends_with("DATABASE_URL") || upper == "ASTMORA_LLM_API_KEY" {
        return true;
    }
    upper.starts_with("ASTMORA_")
        && ASTMORA_SECRET_MARKERS
            .iter()
            .any(|marker| upper.contains(marker))
}

/// Remove server-only secrets inherited from the current process environment.
///
/// Must be called right after the `Command` is created and before any explicit `.env(...)`, so
/// intentionally injected values (agent spec `env`, MCP bridge URL/token, per-server tokens) win.
pub(crate) fn sanitize_child_env(cmd: &mut tokio::process::Command) {
    remove_secret_vars(cmd, std::env::vars_os().map(|(k, _)| k));
}

fn remove_secret_vars<I, K>(cmd: &mut tokio::process::Command, inherited_names: I)
where
    I: IntoIterator<Item = K>,
    K: AsRef<OsStr>,
{
    for name in stripped_inherited_names(inherited_names) {
        cmd.env_remove(name);
    }
}

fn stripped_inherited_names<I, K>(names: I) -> Vec<K>
where
    I: IntoIterator<Item = K>,
    K: AsRef<OsStr>,
{
    names
        .into_iter()
        .filter(|name| name.as_ref().to_str().is_some_and(should_strip_child_env))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_astmora_secrets_and_database_urls() {
        for name in [
            "ASTMORA_AGENT_DATABASE_URL",
            "DATABASE_URL",
            "ASTMORA_HUB_DATABASE_URL",
            "PG_DATABASE_URL",
            "ASTMORA_LLM_API_KEY",
            "ASTMORA_ROUTER_TOKEN",
            "ASTMORA_JWT_SECRET",
            "ASTMORA_ADMIN_PASSWORD",
            "ASTMORA_SENTRY_DSN",
            "astmora_llm_api_key",
        ] {
            assert!(should_strip_child_env(name), "{name} must be stripped");
        }
    }

    #[test]
    fn keeps_bridge_vars_system_and_third_party_auth() {
        for name in [
            "ASTMORA_MCP_BRIDGE_URL",
            "ASTMORA_MCP_BRIDGE_TOKEN",
            "ASTMORA_DATA_DIR",
            "ASTMORA_LOG",
            "PATH",
            "HOME",
            "LANG",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "OPENAI_API_KEY",
            "CODEX_HOME",
        ] {
            assert!(!should_strip_child_env(name), "{name} must be preserved");
        }
    }

    #[test]
    fn selects_only_secret_names_from_inherited_env() {
        let names = vec![
            "PATH",
            "ASTMORA_AGENT_DATABASE_URL",
            "ASTMORA_MCP_BRIDGE_TOKEN",
            "ANTHROPIC_API_KEY",
            "ASTMORA_LLM_API_KEY",
        ];
        assert_eq!(
            stripped_inherited_names(names),
            vec!["ASTMORA_AGENT_DATABASE_URL", "ASTMORA_LLM_API_KEY"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn sanitized_command_drops_secrets_but_keeps_path_and_bridge_token() {
        // Simulate inherited secrets without mutating this test process's environment: the value
        // is staged on the command, then the removal pass runs over a synthetic inherited-name list.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = rt.block_on(async {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.arg("-c").arg("env");
            cmd.env("ASTMORA_AGENT_DATABASE_URL", "postgres://u:pw@db/x");
            cmd.env("ASTMORA_LLM_API_KEY", "sk-leak");
            remove_secret_vars(
                &mut cmd,
                [
                    "ASTMORA_AGENT_DATABASE_URL",
                    "ASTMORA_LLM_API_KEY",
                    "PATH",
                    "ASTMORA_MCP_BRIDGE_TOKEN",
                ],
            );
            cmd.env("ASTMORA_MCP_BRIDGE_TOKEN", "bridge-ok");
            cmd.output().await.unwrap()
        });
        let env_dump = String::from_utf8_lossy(&out.stdout);
        assert!(
            !env_dump.contains("ASTMORA_AGENT_DATABASE_URL="),
            "{env_dump}"
        );
        assert!(!env_dump.contains("ASTMORA_LLM_API_KEY="), "{env_dump}");
        assert!(
            env_dump.contains("ASTMORA_MCP_BRIDGE_TOKEN=bridge-ok"),
            "{env_dump}"
        );
        assert!(
            env_dump.lines().any(|l| l.starts_with("PATH=")),
            "{env_dump}"
        );
    }
}
