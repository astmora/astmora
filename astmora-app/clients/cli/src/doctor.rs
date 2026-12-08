//! `astmora doctor` — 一键环境自检（Rust/Node 版本、.env 关键项、端口占用、服务健康、LLM 连通性）。
//!
//! 设计约束：
//! - 绝不打印任何密钥明文，只输出「已配置/未配置」。
//! - 缺 .env 时给出「复制 .env.example」的明确修复指引。
//! - 全部通过时输出绿色摘要并提示下一步启动命令。

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use astmora_server::launcher::resolve_astmora_home;

pub struct DoctorOptions {
    pub deep_llm: bool,
}

struct CheckResult {
    name: &'static str,
    ok: bool,
    detail: String,
    fix_hint: Option<String>,
}

pub async fn run_doctor(opts: DoctorOptions) -> Result<(), String> {
    let mut checks: Vec<CheckResult> = Vec::new();

    // 1. Rust 工具链
    checks.push(check_command_version(
        "Rust 工具链",
        "cargo",
        &["--version"],
        |out| out.lines().next().unwrap_or("").trim().to_owned(),
    ));

    // 2. Node 工具链（构建前端需要）
    checks.push(check_command_version(
        "Node.js",
        "node",
        &["--version"],
        |out| out.lines().next().unwrap_or("").trim().to_owned(),
    ));

    // 3. .env 关键项（endpoint / key / model，均不打印明文）
    let home = resolve_astmora_home(None);
    let env_values = {
        let mut values = load_env_keys(&home.join("server.env"));
        // 与服务端 load_user_env_files 的 legacy 候选保持一致（~/.config/astmora/server.env）
        if let Some(base) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".config")))
        {
            let legacy = base.join("astmora").join("server.env");
            let mut legacy_values = load_env_keys(&legacy);
            legacy_values.retain(|(k, v)| !values.iter().any(|(ek, ev)| ek == k && ev == v));
            values.extend(legacy_values);
        }
        values
    };
    let home_env_path = home.join("server.env");
    let legacy_env_path = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".config").join("astmora").join("server.env"));
    let env_candidates = [
        Some(home_env_path.clone()),
        legacy_env_path.clone(),
    ];
    let env_exists = env_candidates.iter().any(|p| p.as_ref().is_some_and(|p| p.is_file()));
    let has_endpoint = env_values
        .iter()
        .any(|(k, v)| k == "ASTMORA_LLM_ENDPOINT" && !v.is_empty());
    let has_key = env_values
        .iter()
        .any(|(k, v)| k == "ASTMORA_LLM_API_KEY" && !v.is_empty());
    let has_model = env_values
        .iter()
        .any(|(k, v)| k == "ASTMORA_LLM_MODEL" && !v.is_empty());
    let env_display = if home_env_path.is_file() {
        home_env_path.display().to_string()
    } else {
        legacy_env_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    };

    if !env_exists {
        checks.push(CheckResult {
            name: "服务端环境文件（server.env）",
            ok: false,
            detail: format!("未找到 {env_display}"),
            fix_hint: Some(format!(
                "复制模板：cp .env.example {} （仓库根目录的 .env.example 包含全部可选项）",
                home_env_path.display()
            )),
        });
    } else {
        let missing: Vec<&str> = {
            let mut items = Vec::new();
            if !has_endpoint {
                items.push("ASTMORA_LLM_ENDPOINT");
            }
            if !has_key {
                items.push("ASTMORA_LLM_API_KEY");
            }
            if !has_model {
                items.push("ASTMORA_LLM_MODEL");
            }
            items
        };
        checks.push(CheckResult {
            name: "LLM 环境变量（endpoint / api key / model）",
            ok: missing.is_empty(),
            detail: if missing.is_empty() {
                "已配置（值已隐藏）".to_owned()
            } else {
                format!("缺失：{}", missing.join("、"))
            },
            fix_hint: if missing.is_empty() {
                None
            } else {
                Some("在 server.env 中补齐上述变量（参考仓库根目录 .env.example）".to_owned())
            },
        });
    }

    // 4. 端口检查（8000 = 服务端 API；3000 = Web 工作台，README 第 4 步入口）
    let web_port = web_access_port_hint();
    for (port, label) in [
        (8000u16, "服务端 API 端口 8000"),
        (web_port, "Web 工作台端口 3000"),
    ] {
        let occupied = TcpStream::connect(("127.0.0.1", port)).is_ok();
        checks.push(CheckResult {
            name: label,
            ok: true,
            detail: if occupied {
                "已被占用（服务可能已在运行）".to_owned()
            } else {
                "空闲".to_owned()
            },
            fix_hint: None,
        });
    }

    // 5. /api/health 可达性
    let base = std::env::var("ASTMORA_BASE").unwrap_or_else(|_| "http://127.0.0.1:8000".to_owned());
    let health_ok = ping_health(&base).await;
    checks.push(CheckResult {
        name: "服务端健康检查（GET /health）",
        ok: health_ok,
        detail: if health_ok {
            "服务在线".to_owned()
        } else {
            format!("不可达（{base}）")
        },
        fix_hint: if health_ok {
            None
        } else {
            Some("启动服务：cargo run --release --bin astmora-server（首次会自动加载 server.env）".to_owned())
        },
    });

    // 5.5 Web 工作台就绪检查（服务在线时才探测 :3000 页面可达性）
    if health_ok {
        let web_ok = ping_web_workbench(web_port).await;
        checks.push(CheckResult {
            name: "Web 工作台（http://127.0.0.1:3000）",
            ok: web_ok,
            detail: if web_ok {
                "已就绪，浏览器打开 http://127.0.0.1:3000 进入工作台".to_owned()
            } else {
                "未就绪（服务在线但 Web 页面不可达）".to_owned()
            },
            fix_hint: if web_ok {
                None
            } else {
                Some(
                    "查看启动日志「Web 工作台已就绪 / 端口占用告警」；或在本机执行 `astmora web on --port 3000` 手动开启"
                        .to_owned(),
                )
            },
        });
    }

    // 6. LLM 端点深测（--llm 时才执行，普通模式只做 DNS/TCP 握手）
    if opts.deep_llm {
        if let Some((_, endpoint)) = env_values
            .iter()
            .find(|(k, v)| k == "ASTMORA_LLM_ENDPOINT" && !v.is_empty())
        {
            let url = endpoint.trim_end_matches('/');
            let probed = probe_endpoint(url).await;
            let ok = probed.is_ok();
            checks.push(CheckResult {
                name: "LLM 端点连通性（深测）",
                ok,
                detail: probed.unwrap_or_else(|err| format!("连接失败：{err}")),
                fix_hint: if ok {
                    None
                } else {
                    Some("检查网络、代理或端点地址是否可达".to_owned())
                },
            });
        } else {
            checks.push(CheckResult {
                name: "LLM 端点连通性（深测）",
                ok: false,
                detail: "ASTMORA_LLM_ENDPOINT 未配置，跳过".to_owned(),
                fix_hint: Some("先在 server.env 配置 ASTMORA_LLM_ENDPOINT".to_owned()),
            });
        }
    }

    print_report(&checks);
    if checks.iter().all(|c| c.ok) {
        println!();
        println!("\x1b[32m✓ 一切就绪，运行 cargo run --release --bin astmora-server 启动服务\x1b[0m");
        println!();
        println!("\x1b[32m🌐 启动后浏览器打开 http://127.0.0.1:{web_port} 进入 Web 工作台（:8000 为 API 端口）\x1b[0m");
        Ok(())
    } else {
        let failed = checks.iter().filter(|c| !c.ok).count();
        println!();
        println!("\x1b[31m✗ {failed} 项未通过，请按上方提示修复后重试\x1b[0m");
        Err("doctor failed".to_owned())
    }
}

fn check_command_version(
    name: &'static str,
    bin: &str,
    args: &[&str],
    render: impl Fn(&str) -> String,
) -> CheckResult {
    match std::process::Command::new(bin).args(args).output() {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            CheckResult {
                name,
                ok: true,
                detail: render(&stdout),
                fix_hint: None,
            }
        }
        Ok(_) => CheckResult {
            name,
            ok: false,
            detail: "命令返回非零".to_owned(),
            fix_hint: Some(format!("请安装 {bin} 并确保在 PATH 中")),
        },
        Err(_) => CheckResult {
            name,
            ok: false,
            detail: "未安装或不在 PATH".to_owned(),
            fix_hint: Some(format!("请安装 {bin}（https://rustup.rs / https://nodejs.org）")),
        },
    }
}

fn load_env_keys(path: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(content) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            out.push((key.trim().to_owned(), value.trim().trim_matches('"').to_owned()));
        }
    }
    out
}

async fn ping_health(base: &str) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => client,
        Err(_) => return false,
    };
    let base = base.trim_end_matches('/');
    // 服务端健康端点挂载在 /health（不是 /api/health）；两者都试，兼容未来路由迁移
    for path in ["/health", "/api/health"] {
        if matches!(
            client.get(format!("{base}{path}")).send().await,
            Ok(resp) if resp.status().is_success()
        ) {
            return true;
        }
    }
    false
}

/// Web 工作台端口（默认 3000）：优先取 `ASTMORA_WEB_PORT` 覆盖值。
fn web_access_port_hint() -> u16 {
    std::env::var("ASTMORA_WEB_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p > 0)
        .unwrap_or(3000)
}

/// 探测 Web 工作台页面可达性（GET / 返回 200 即视为就绪；
/// 启用 token 时会返回 401，也说明 Web 监听器在正常伺服）。
async fn ping_web_workbench(port: u16) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return false;
    };
    let Ok(resp) = client.get(format!("http://127.0.0.1:{port}/")).send().await else {
    return false;
    };
    let status = resp.status().as_u16();
    status == 200 || status == 401
}

async fn probe_endpoint(endpoint: &str) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|err| err.to_string())?;
    let resp = client
        .head(endpoint)
        .send()
        .await
        .map_err(|err| err.to_string())?;
    let status = resp.status().as_u16();
    // 4xx/5xx 也说明端点网络可达（鉴权方式因厂商而异），连通性层面视为成功
    Ok(format!("可达（HTTP {status}）"))
}

fn print_report(checks: &[CheckResult]) {
    println!("Astmora doctor — 环境自检");
    println!();
    for check in checks {
        let mark = if check.ok { "\x1b[32m✓\x1b[0m" } else { "\x1b[31m✗\x1b[0m" };
        println!("{mark} {}: {}", check.name, check.detail);
        if let Some(hint) = &check.fix_hint {
            println!("    \x1b[33m修复建议：{hint}\x1b[0m");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_ignores_comments_and_blank_lines() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("server.env"),
            "# comment\n\nASTMORA_LLM_ENDPOINT=https://api.example.com/v1\nASTMORA_LLM_API_KEY=\"sk-test\"\nASTMORA_LLM_MODEL=\n",
        )
        .unwrap();
        let keys = load_env_keys(&dir.path().join("server.env"));
        assert!(keys.contains(&("ASTMORA_LLM_ENDPOINT".to_owned(), "https://api.example.com/v1".to_owned())));
        assert!(keys.contains(&("ASTMORA_LLM_API_KEY".to_owned(), "sk-test".to_owned())));
        assert!(keys.contains(&("ASTMORA_LLM_MODEL".to_owned(), String::new())));
    }

    #[test]
    fn env_missing_file_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_env_keys(&dir.path().join("server.env")).is_empty());
    }

    #[test]
    fn web_access_port_hint_defaults_to_3000_and_respects_env() {
        // Env mutations are safe here: cargo runs unit tests in parallel threads
        // within one process, but no other test reads ASTMORA_WEB_PORT.
        let saved = std::env::var("ASTMORA_WEB_PORT").ok();
        std::env::remove_var("ASTMORA_WEB_PORT");
        assert_eq!(web_access_port_hint(), 3000);
        std::env::set_var("ASTMORA_WEB_PORT", "8123");
        assert_eq!(web_access_port_hint(), 8123);
        std::env::set_var("ASTMORA_WEB_PORT", "0");
        assert_eq!(web_access_port_hint(), 3000, "port 0 must fall back to default");
        std::env::set_var("ASTMORA_WEB_PORT", "not-a-port");
        assert_eq!(web_access_port_hint(), 3000, "invalid value must fall back");
        match saved {
            Some(v) => std::env::set_var("ASTMORA_WEB_PORT", v),
            None => std::env::remove_var("ASTMORA_WEB_PORT"),
        }
    }
}
