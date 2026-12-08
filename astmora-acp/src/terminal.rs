use std::{
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use serde_json::{json, Value};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

pub const DEFAULT_TERMINAL_OUTPUT_LIMIT: usize = 128 * 1024;

/// Client-hosted terminal backing ACP `terminal/*` RPC callbacks.
pub(crate) struct HostedTerminal {
    child: Child,
    output: Arc<StdMutex<TerminalOutputBuf>>,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

struct TerminalOutputBuf {
    bytes: Vec<u8>,
    truncated: bool,
    limit: usize,
}

impl TerminalOutputBuf {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            truncated: false,
            limit: limit.max(4096),
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > self.limit {
            let excess = self.bytes.len() - self.limit;
            self.bytes.drain(..excess);
            self.truncated = true;
        }
    }
}

impl HostedTerminal {
    pub fn spawn(
        command: &str,
        args: &[String],
        cwd: &Path,
        env_overrides: &[(String, String)],
        output_limit: usize,
    ) -> Result<Self, String> {
        let mut cmd = build_terminal_command(command, args);
        crate::child_env::sanitize_child_env(&mut cmd);
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
        for (k, v) in env_overrides {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .map_err(|error| format!("failed to spawn terminal command '{command}': {error}"))?;
        let output = Arc::new(StdMutex::new(TerminalOutputBuf::new(output_limit)));

        if let Some(mut stdout) = child.stdout.take() {
            let sink = output.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = stdout.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    sink.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(&buf[..n]);
                }
            });
        }
        if let Some(mut stderr) = child.stderr.take() {
            let sink = output.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    sink.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(&buf[..n]);
                }
            });
        }

        Ok(Self {
            child,
            output,
            exit_code: None,
            signal: None,
        })
    }

    pub fn poll_exit(&mut self) {
        if self.exit_code.is_some() || self.signal.is_some() {
            return;
        }
        if let Ok(Some(status)) = self.child.try_wait() {
            self.record_status(status);
        }
    }

    pub async fn wait_exit(&mut self) {
        if self.exit_code.is_some() || self.signal.is_some() {
            return;
        }
        if let Ok(status) = self.child.wait().await {
            self.record_status(status);
        }
    }

    fn record_status(&mut self, status: std::process::ExitStatus) {
        self.exit_code = status.code();
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(sig) = status.signal() {
                self.signal = Some(sig.to_string());
            }
        }
    }

    pub fn exit_status_json(&self) -> Value {
        if self.exit_code.is_none() && self.signal.is_none() {
            return Value::Null;
        }
        json!({
            "exitCode": self.exit_code,
            "signal": self.signal,
        })
    }

    pub fn snapshot_output(&self) -> (String, bool) {
        let guard = self.output.lock().unwrap_or_else(|e| e.into_inner());
        (decode_terminal_output(&guard.bytes), guard.truncated)
    }

    pub async fn kill(&mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.wait_exit()).await;
    }
}

#[derive(Debug, Default)]
struct TerminalShellEnv {
    path: String,
    program_files: String,
    program_files_x86: String,
    local_app_data: String,
}

#[derive(Debug, PartialEq, Eq)]
struct WindowsShellSpec {
    program: String,
    args: Vec<&'static str>,
}

#[allow(dead_code)]
fn select_windows_shell(
    env: &TerminalShellEnv,
    exists: &dyn Fn(&str) -> bool,
) -> WindowsShellSpec {
    let mut git_roots = Vec::new();
    for (base, rest) in [
        (&env.program_files, "Git"),
        (&env.program_files_x86, "Git"),
        (&env.local_app_data, "Programs\\Git"),
    ] {
        let clean = base.trim().trim_end_matches(['\\', '/']);
        if !clean.is_empty() {
            git_roots.push(format!("{clean}\\{rest}"));
        }
    }
    let find_shell = |names: &[&str]| -> Option<String> {
        for root in &git_roots {
            for sub in ["bin", "usr\\bin"] {
                for name in names {
                    let candidate = format!("{root}\\{sub}\\{name}");
                    if exists(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
        for dir in env.path.split(';') {
            let dir = dir.trim().trim_end_matches(['\\', '/']);
            let leaf = dir.rsplit(['\\', '/']).next().unwrap_or(dir);
            if dir.is_empty()
                || matches!(
                    leaf.to_ascii_lowercase().as_str(),
                    "system32" | "syswow64" | "sysnative"
                )
            {
                continue;
            }
            for name in names {
                let candidate = format!("{dir}\\{name}");
                if exists(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    };

    if let Some(program) = find_shell(&["bash.exe", "bash"]) {
        return WindowsShellSpec {
            program,
            args: vec!["--noprofile", "--norc", "-c"],
        };
    }
    if let Some(program) = find_shell(&["sh.exe", "sh"]) {
        return WindowsShellSpec {
            program,
            args: vec!["-c"],
        };
    }
    WindowsShellSpec {
        program: "cmd.exe".to_owned(),
        args: vec!["/C"],
    }
}

fn build_terminal_command(command: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if args.is_empty() {
            let env = TerminalShellEnv {
                path: std::env::var("PATH").unwrap_or_default(),
                program_files: std::env::var("ProgramFiles").unwrap_or_default(),
                program_files_x86: std::env::var("ProgramFiles(x86)").unwrap_or_default(),
                local_app_data: std::env::var("LOCALAPPDATA").unwrap_or_default(),
            };
            let spec = select_windows_shell(&env, &|p| Path::new(p).is_file());
            let mut cmd = Command::new(&spec.program);
            cmd.args(spec.args).arg(command);
            cmd.creation_flags(CREATE_NO_WINDOW);
            cmd
        } else {
            let mut direct = crate::spawn_command(Path::new(command));
            direct.args(args);
            direct
        }
    }
    #[cfg(not(windows))]
    {
        if args.is_empty() {
            let mut sh = Command::new("sh");
            sh.arg("-lc").arg(command);
            sh
        } else {
            let mut direct = Command::new(command);
            direct.args(args);
            direct
        }
    }
}

#[cfg(windows)]
fn decode_windows_codepage(bytes: &[u8], codepage: u32, fail_on_invalid: bool) -> Option<String> {
    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }
    if bytes.is_empty() {
        return Some(String::new());
    }
    let len_i32 = i32::try_from(bytes.len()).ok()?;
    let flags = if fail_on_invalid {
        MB_ERR_INVALID_CHARS
    } else {
        0
    };
    unsafe {
        let needed = MultiByteToWideChar(
            codepage,
            flags,
            bytes.as_ptr(),
            len_i32,
            std::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            codepage,
            flags,
            bytes.as_ptr(),
            len_i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written <= 0 {
            return None;
        }
        wide.truncate(written as usize);
        Some(String::from_utf16_lossy(&wide))
    }
}

fn decode_terminal_output(bytes: &[u8]) -> String {
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    #[cfg(windows)]
    {
        const CP_ACP: u32 = 0;
        const CP_OEMCP: u32 = 1;
        if let Some(decoded) = decode_windows_codepage(bytes, CP_OEMCP, true)
            .or_else(|| decode_windows_codepage(bytes, CP_ACP, true))
            .or_else(|| decode_windows_codepage(bytes, CP_OEMCP, false))
        {
            return decoded;
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_shell_prefers_git_bash_and_falls_back_to_cmd() {
        let env = TerminalShellEnv {
            path: r"C:\Windows\System32;D:\Git\bin".into(),
            program_files: r"C:\Program Files".into(),
            ..TerminalShellEnv::default()
        };
        let git_bash = select_windows_shell(&env, &|p| {
            p.eq_ignore_ascii_case(r"C:\Program Files\Git\bin\bash.exe")
                || p.eq_ignore_ascii_case(r"C:\Windows\System32\bash.exe")
        });
        assert_eq!(git_bash.program, r"C:\Program Files\Git\bin\bash.exe");
        assert_eq!(git_bash.args, ["--noprofile", "--norc", "-c"]);

        let fallback = select_windows_shell(&TerminalShellEnv::default(), &|_| false);
        assert_eq!(fallback.program, "cmd.exe");
        assert_eq!(fallback.args, ["/C"]);
    }

    #[test]
    fn decode_terminal_output_preserves_utf8() {
        assert_eq!(decode_terminal_output("hello 中文".as_bytes()), "hello 中文");
    }
}
