use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use serde::{Deserialize, Serialize};

/// OS-level filesystem write isolation applied to `bash` and `pty` child processes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxLevel {
    /// No OS sandbox (used in `DangerFullAccess`, explicitly approved escalations, or when disabled).
    #[default]
    None,
    /// Kernel/OS enforces zero filesystem writes (except `/dev/null` and active PTY slave).
    ReadOnly,
    /// Kernel/OS enforces writes strictly beneath `writable_dirs` (workspace + `/tmp` + explicit extras) and `/dev/null`.
    WorkspaceWrite,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandboxConfig {
    pub level: SandboxLevel,
    pub writable_dirs: Vec<PathBuf>,
    pub disable_network: bool,
}

impl SandboxConfig {
    pub fn with_network_disabled(mut self, disabled: bool) -> Self {
        self.disable_network = disabled;
        self
    }
}

/// Live OS sandbox capability probe reported via `Runtime::sandbox_status()` and `status` CLI/RPC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxStatus {
    pub backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abi_version: Option<i32>,
    pub enforced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

static SANDBOX_STATUS: OnceLock<SandboxStatus> = OnceLock::new();

/// Probe host OS sandbox capability once and cache the result.
pub fn probe_sandbox_status() -> SandboxStatus {
    SANDBOX_STATUS.get_or_init(detect_sandbox_status).clone()
}

/// Escape a path string safely for macOS Seatbelt SBPL double-quoted string literals.
fn escape_sbpl_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\0' => {}
            other => out.push(other),
        }
    }
    out
}

/// Generate a deterministic macOS Seatbelt (`sandbox-exec -p`) SBPL profile that preserves
/// normal read/execute access across system toolchains while denying all filesystem mutations
/// outside `config.writable_dirs` (and `/dev/null` / `/dev/zero`, plus PTY slave ttys when `allow_pty_ttys`).
pub fn build_macos_seatbelt_profile(config: &SandboxConfig, allow_pty_ttys: bool) -> String {
    let mut lines = vec!["(version 1)".to_owned(), "(allow default)".to_owned()];
    if config.level != SandboxLevel::None {
        lines.push("(deny file-write*)".to_owned());
        lines
            .push("(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\"))".to_owned());
        if allow_pty_ttys {
            lines.push("(allow file-write* (regex #\"^/dev/ttys[0-9]+$\"))".to_owned());
        }
        if config.level == SandboxLevel::WorkspaceWrite {
            let mut seen = Vec::<String>::new();
            for dir in &config.writable_dirs {
                let resolved = dir.canonicalize().unwrap_or_else(|_| dir.clone());
                let escaped = escape_sbpl_string(&resolved.to_string_lossy());
                if escaped.is_empty() || seen.contains(&escaped) {
                    continue;
                }
                seen.push(escaped.clone());
                lines.push(format!("(allow file-write* (subpath \"{escaped}\"))"));
                // On macOS `/tmp` and `/var` symlink to `/private/tmp` and `/private/var`; allow the
                // uncanonicalized path too so callers referencing `/tmp/...` match cleanly.
                let raw_escaped = escape_sbpl_string(&dir.to_string_lossy());
                if !raw_escaped.is_empty() && raw_escaped != escaped && !seen.contains(&raw_escaped)
                {
                    seen.push(raw_escaped.clone());
                    lines.push(format!("(allow file-write* (subpath \"{raw_escaped}\"))"));
                }
            }
        }
    }
    if config.disable_network {
        lines.push("(deny network*)".to_owned());
    }
    lines.join("\n")
}

/// Cross-platform child command wrapper returned when an OS sandbox runs via an external
/// kernel-enforced launcher (macOS `/usr/bin/sandbox-exec`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandWrapper {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
}

/// Return a command wrapper when the host platform sandboxes child processes via a wrapper binary
/// (e.g. macOS Seatbelt `/usr/bin/sandbox-exec -p <profile>`). Returns `None` on Linux (uses
/// in-process Landlock `pre_exec`) and Windows (uses Win32 Job Objects + policy guard).
pub fn prepare_command_wrapper(
    config: &SandboxConfig,
    allow_pty_ttys: bool,
) -> Option<CommandWrapper> {
    if config.level == SandboxLevel::None && !config.disable_network {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let bin = Path::new("/usr/bin/sandbox-exec");
        if !bin.is_file() {
            return None;
        }
        let profile = build_macos_seatbelt_profile(config, allow_pty_ttys);
        Some(CommandWrapper {
            program: bin.to_path_buf(),
            prefix_args: vec!["-p".to_owned(), profile],
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = allow_pty_ttys;
        None
    }
}

/// Cross-platform process-tree containment handle attached to spawned child processes
/// (on Windows, assigns the child to a Win32 Job Object with `KILL_ON_JOB_CLOSE` so no
/// spawned background child can escape cleanup).
pub struct ChildContainmentGuard {
    #[cfg(target_os = "windows")]
    job_handle: isize,
}

impl ChildContainmentGuard {
    #[cfg(target_os = "windows")]
    pub fn attach(pid: Option<u32>) -> Self {
        let job_handle = pid
            .and_then(windows_job::attach_pid_to_kill_on_close_job)
            .unwrap_or(0);
        Self { job_handle }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn attach(_pid: Option<u32>) -> Self {
        Self {}
    }
}

#[cfg(target_os = "windows")]
impl Drop for ChildContainmentGuard {
    fn drop(&mut self) {
        if self.job_handle != 0 {
            windows_job::close_job(self.job_handle);
            self.job_handle = 0;
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_job {
    use std::ffi::c_void;

    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> isize;
        fn SetInformationJobObject(
            h_job: isize,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
        fn AssignProcessToJobObject(h_job: isize, h_process: isize) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    pub fn attach_pid_to_kill_on_close_job(pid: u32) -> Option<isize> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job == 0 {
                return None;
            }
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set_ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&info as *const JobObjectExtendedLimitInformation).cast(),
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
            if set_ok == 0 {
                CloseHandle(job);
                return None;
            }
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc == 0 {
                CloseHandle(job);
                return None;
            }
            let assigned = AssignProcessToJobObject(job, proc);
            CloseHandle(proc);
            if assigned == 0 {
                CloseHandle(job);
                return None;
            }
            Some(job)
        }
    }

    pub fn close_job(handle: isize) {
        unsafe {
            CloseHandle(handle);
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    )
))]
mod linux_landlock {
    use std::{
        ffi::{c_char, c_int, c_long, c_uint, c_void, CString},
        io,
        os::unix::ffi::OsStrExt,
        path::Path,
    };

    use super::{SandboxConfig, SandboxLevel, SandboxStatus};

    // Linux generic syscall numbers (x86_64, aarch64, riscv64).
    const SYS_LANDLOCK_CREATE_RULESET: c_long = 444;
    const SYS_LANDLOCK_ADD_RULE: c_long = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: c_long = 446;

    const PR_SET_NO_NEW_PRIVS: c_int = 38;
    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1 << 0;
    const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;
    const CLONE_NEWUSER: c_int = 0x1000_0000;
    const CLONE_NEWNET: c_int = 0x4000_0000;

    // From <asm-generic/fcntl.h> (identical on x86_64, aarch64, riscv64).
    const O_WRONLY: c_int = 1;
    const O_PATH: c_int = 0o10000000;
    const O_CLOEXEC: c_int = 0o2000000;

    // From <linux/landlock.h>
    const ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
    const ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
    const ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
    const ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
    const ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
    const ACCESS_FS_MAKE_REG: u64 = 1 << 8;
    const ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
    const ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
    const ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
    const ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
    const ACCESS_FS_REFER: u64 = 1 << 13; // ABI >= 2
    const ACCESS_FS_TRUNCATE: u64 = 1 << 14; // ABI >= 3

    #[repr(C)]
    struct LandlockRulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct LandlockPathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    extern "C" {
        fn syscall(num: c_long, ...) -> c_long;
        fn prctl(option: c_int, ...) -> c_int;
        fn open(pathname: *const c_char, flags: c_int, ...) -> c_int;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn close(fd: c_int) -> c_int;
        fn getuid() -> u32;
        fn getgid() -> u32;
        fn unshare(flags: c_int) -> c_int;
    }

    pub fn query_abi_version() -> Result<i32, io::Error> {
        let ret = unsafe {
            syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                std::ptr::null::<LandlockRulesetAttr>(),
                0usize,
                LANDLOCK_CREATE_RULESET_VERSION as c_uint,
            )
        };
        if ret < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(ret as i32)
        }
    }

    pub fn detect_status() -> SandboxStatus {
        match query_abi_version() {
            Ok(abi) if abi >= 1 => SandboxStatus {
                backend: "linux-landlock".to_owned(),
                abi_version: Some(abi),
                enforced: true,
                note: None,
            },
            Ok(_) => SandboxStatus {
                backend: "policy-only".to_owned(),
                abi_version: None,
                enforced: false,
                note: Some(
                    "Landlock ABI version 0 reported; falling back to policy guardrails".into(),
                ),
            },
            Err(err) => SandboxStatus {
                backend: "policy-only".to_owned(),
                abi_version: None,
                enforced: false,
                note: Some(format!(
                    "Linux Landlock unavailable ({err}); falling back to policy guardrails"
                )),
            },
        }
    }

    /// Pre-allocated, async-signal-safe Landlock + network-namespace ruleset ready for
    /// `Command::pre_exec`. All path canonicalization and formatting happen BEFORE `fork()`.
    #[derive(Clone, Debug)]
    pub struct PreparedSandbox {
        abi: i32,
        entries: Vec<(CString, bool)>, // (path, is_dir)
        disable_network: bool,
        uid_map: [u8; 48],
        uid_map_len: usize,
        gid_map: [u8; 48],
        gid_map_len: usize,
    }

    fn format_single_id_map(id: u32) -> ([u8; 48], usize) {
        let formatted = format!("{id} {id} 1\n");
        let bytes = formatted.as_bytes();
        let mut buf = [0u8; 48];
        let len = bytes.len().min(buf.len());
        buf[..len].copy_from_slice(&bytes[..len]);
        (buf, len)
    }

    unsafe fn write_proc_bytes(path_with_nul: &[u8], data: &[u8]) {
        let fd = open(
            path_with_nul.as_ptr() as *const c_char,
            O_WRONLY | O_CLOEXEC,
        );
        if fd >= 0 {
            let _ = write(fd, data.as_ptr() as *const c_void, data.len());
            let _ = close(fd);
        }
    }

    fn handled_write_mask(abi: i32) -> u64 {
        let mut mask = ACCESS_FS_WRITE_FILE
            | ACCESS_FS_REMOVE_DIR
            | ACCESS_FS_REMOVE_FILE
            | ACCESS_FS_MAKE_CHAR
            | ACCESS_FS_MAKE_DIR
            | ACCESS_FS_MAKE_REG
            | ACCESS_FS_MAKE_SOCK
            | ACCESS_FS_MAKE_FIFO
            | ACCESS_FS_MAKE_BLOCK
            | ACCESS_FS_MAKE_SYM;
        if abi >= 2 {
            mask |= ACCESS_FS_REFER;
        }
        if abi >= 3 {
            mask |= ACCESS_FS_TRUNCATE;
        }
        mask
    }

    fn file_write_mask(abi: i32) -> u64 {
        let mut mask = ACCESS_FS_WRITE_FILE;
        if abi >= 3 {
            mask |= ACCESS_FS_TRUNCATE;
        }
        mask
    }

    fn push_unique_path(entries: &mut Vec<(CString, bool)>, path: &Path, is_dir: bool) {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !resolved.exists() {
            return;
        }
        let Ok(cstr) = CString::new(resolved.as_os_str().as_bytes()) else {
            return;
        };
        if !entries.iter().any(|(existing, _)| existing == &cstr) {
            entries.push((cstr, is_dir));
        }
    }

    pub fn prepare(config: &SandboxConfig) -> Option<PreparedSandbox> {
        if config.level == SandboxLevel::None && !config.disable_network {
            return None;
        }
        let (uid_map, uid_map_len) = format_single_id_map(unsafe { getuid() });
        let (gid_map, gid_map_len) = format_single_id_map(unsafe { getgid() });
        if config.level == SandboxLevel::None {
            return Some(PreparedSandbox {
                abi: 0,
                entries: Vec::new(),
                disable_network: true,
                uid_map,
                uid_map_len,
                gid_map,
                gid_map_len,
            });
        }
        let abi = match query_abi_version().ok().filter(|&v| v >= 1) {
            Some(v) => v,
            None => {
                if config.disable_network {
                    return Some(PreparedSandbox {
                        abi: 0,
                        entries: Vec::new(),
                        disable_network: true,
                        uid_map,
                        uid_map_len,
                        gid_map,
                        gid_map_len,
                    });
                }
                return None;
            }
        };
        let mut entries = Vec::new();

        // Always allow writing to `/dev/null` (and `/dev/zero`) so shell redirections like `2>/dev/null` work.
        push_unique_path(&mut entries, Path::new("/dev/null"), false);
        push_unique_path(&mut entries, Path::new("/dev/zero"), false);

        if config.level == SandboxLevel::WorkspaceWrite {
            for dir in &config.writable_dirs {
                if dir.is_dir() {
                    push_unique_path(&mut entries, dir, true);
                } else if dir.is_file() {
                    push_unique_path(&mut entries, dir, false);
                }
            }
        }

        Some(PreparedSandbox {
            abi,
            entries,
            disable_network: config.disable_network,
            uid_map,
            uid_map_len,
            gid_map,
            gid_map_len,
        })
    }

    impl PreparedSandbox {
        /// Apply network namespace isolation (if enabled) and Landlock ruleset inside the
        /// forked child (`Command::pre_exec`). Performs ZERO heap allocations.
        pub fn apply_in_child(&self) -> io::Result<()> {
            // Isolate user+network namespace BEFORE Landlock restricts writes to `/proc/self/*`.
            if self.disable_network && unsafe { unshare(CLONE_NEWUSER | CLONE_NEWNET) } == 0 {
                unsafe {
                    write_proc_bytes(b"/proc/self/setgroups\0", b"deny");
                    write_proc_bytes(b"/proc/self/uid_map\0", &self.uid_map[..self.uid_map_len]);
                    write_proc_bytes(b"/proc/self/gid_map\0", &self.gid_map[..self.gid_map_len]);
                }
            }
            if self.abi == 0 {
                return Ok(());
            }

            let handled = handled_write_mask(self.abi);
            let file_mask = file_write_mask(self.abi);

            let attr = LandlockRulesetAttr {
                handled_access_fs: handled,
            };
            let ruleset_fd = unsafe {
                syscall(
                    SYS_LANDLOCK_CREATE_RULESET,
                    &attr as *const LandlockRulesetAttr,
                    std::mem::size_of::<LandlockRulesetAttr>(),
                    0u32 as c_uint,
                )
            };
            if ruleset_fd < 0 {
                let err = io::Error::last_os_error();
                // Graceful degrade if container seccomp blocks Landlock at exec time.
                if matches!(
                    err.raw_os_error(),
                    Some(38 /* ENOSYS */ | 95 /* EOPNOTSUPP */)
                ) {
                    return Ok(());
                }
                return Err(err);
            }
            let ruleset_fd = ruleset_fd as c_int;

            for (cpath, is_dir) in &self.entries {
                let fd = unsafe { open(cpath.as_ptr(), O_PATH | O_CLOEXEC) };
                if fd < 0 {
                    continue;
                }
                let rule = LandlockPathBeneathAttr {
                    allowed_access: if *is_dir { handled } else { file_mask },
                    parent_fd: fd,
                };
                let add_ret = unsafe {
                    syscall(
                        SYS_LANDLOCK_ADD_RULE,
                        ruleset_fd,
                        LANDLOCK_RULE_PATH_BENEATH as c_uint,
                        &rule as *const LandlockPathBeneathAttr,
                        0u32 as c_uint,
                    )
                };
                unsafe {
                    close(fd);
                }
                if add_ret < 0 {
                    let err = io::Error::last_os_error();
                    unsafe {
                        close(ruleset_fd);
                    }
                    return Err(err);
                }
            }

            if unsafe {
                prctl(
                    PR_SET_NO_NEW_PRIVS,
                    1 as c_long,
                    0 as c_long,
                    0 as c_long,
                    0 as c_long,
                )
            } < 0
            {
                let err = io::Error::last_os_error();
                unsafe {
                    close(ruleset_fd);
                }
                return Err(err);
            }

            let restrict_ret =
                unsafe { syscall(SYS_LANDLOCK_RESTRICT_SELF, ruleset_fd, 0u32 as c_uint) };
            let restrict_err = if restrict_ret < 0 {
                Some(io::Error::last_os_error())
            } else {
                None
            };
            unsafe {
                close(ruleset_fd);
            }
            if let Some(err) = restrict_err {
                return Err(err);
            }
            Ok(())
        }
    }
}

#[cfg(not(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    )
)))]
mod fallback_sandbox {
    use std::io;
    #[cfg(target_os = "macos")]
    use std::path::Path;

    use super::{SandboxConfig, SandboxStatus};

    pub fn detect_status() -> SandboxStatus {
        #[cfg(target_os = "macos")]
        {
            if Path::new("/usr/bin/sandbox-exec").is_file() {
                return SandboxStatus {
                    backend: "macos-seatbelt".to_owned(),
                    abi_version: Some(1),
                    enforced: true,
                    note: None,
                };
            }
            return SandboxStatus {
                backend: "policy-only".to_owned(),
                abi_version: None,
                enforced: false,
                note: Some(
                    "/usr/bin/sandbox-exec not found; falling back to policy guardrails".into(),
                ),
            };
        }
        #[cfg(target_os = "windows")]
        {
            return SandboxStatus {
                backend: "windows-job-object+policy".to_owned(),
                abi_version: None,
                enforced: false,
                note: Some("Win32 Job Object process containment + canonical path/PowerShell policy active (OS filesystem/network sandbox not enforced on Windows)".into()),
            };
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            SandboxStatus {
                backend: "policy-only".to_owned(),
                abi_version: None,
                enforced: false,
                note: Some(
                    "OS filesystem sandbox unavailable on this target; policy guardrails active"
                        .into(),
                ),
            }
        }
    }

    #[derive(Clone, Debug)]
    pub struct PreparedSandbox;

    pub fn prepare(_config: &SandboxConfig) -> Option<PreparedSandbox> {
        None
    }

    impl PreparedSandbox {
        pub fn apply_in_child(&self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    )
))]
pub use linux_landlock::PreparedSandbox;

#[cfg(not(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    )
)))]
pub use fallback_sandbox::PreparedSandbox;

fn detect_sandbox_status() -> SandboxStatus {
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )
    ))]
    {
        linux_landlock::detect_status()
    }
    #[cfg(not(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )
    )))]
    {
        fallback_sandbox::detect_status()
    }
}

pub fn prepare_sandbox(config: &SandboxConfig) -> Option<PreparedSandbox> {
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )
    ))]
    {
        linux_landlock::prepare(config)
    }
    #[cfg(not(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )
    )))]
    {
        fallback_sandbox::prepare(config)
    }
}

/// Build the default writable directories list for `WorkspaceWrite` OS sandboxing:
/// `workspace_root`, `/tmp`, `/var/tmp` (if present), plus any explicitly configured extras.
pub fn workspace_sandbox_config(
    workspace_root: &Path,
    extra_writable_roots: &[PathBuf],
) -> SandboxConfig {
    let mut dirs = vec![workspace_root.to_path_buf()];
    for tmp_dir in [Path::new("/tmp"), Path::new("/var/tmp")] {
        if tmp_dir.is_dir() {
            dirs.push(tmp_dir.to_path_buf());
        }
    }
    let os_tmp = std::env::temp_dir();
    if os_tmp.is_dir() && !dirs.iter().any(|d| d == &os_tmp) {
        dirs.push(os_tmp);
    }
    dirs.extend(extra_writable_roots.iter().cloned());
    SandboxConfig {
        level: SandboxLevel::WorkspaceWrite,
        writable_dirs: dirs,
        disable_network: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn macos_seatbelt_profile_generates_valid_readonly_and_workspace_sbpl() {
        let ro = build_macos_seatbelt_profile(
            &SandboxConfig {
                level: SandboxLevel::ReadOnly,
                writable_dirs: vec![PathBuf::from("/ignored/in/readonly")],
                disable_network: false,
            },
            false,
        );
        assert!(ro.contains("(version 1)"));
        assert!(ro.contains("(deny file-write*)"));
        assert!(ro.contains("(literal \"/dev/null\")"));
        assert!(!ro.contains("/ignored/in/readonly"));
        assert!(!ro.contains("/dev/ttys"));

        let ws = build_macos_seatbelt_profile(
            &SandboxConfig {
                level: SandboxLevel::WorkspaceWrite,
                writable_dirs: vec![
                    PathBuf::from("/Users/dev/my \"quoted\" project"),
                    PathBuf::from("/tmp"),
                ],
                disable_network: true,
            },
            true,
        );
        assert!(ws.contains("(allow file-write* (regex #\"^/dev/ttys[0-9]+$\"))"));
        assert!(
            ws.contains("(allow file-write* (subpath \"/Users/dev/my \\\"quoted\\\" project\"))")
        );
        assert!(ws.contains("(allow file-write* (subpath \"/tmp\"))"));
        assert!(ws.contains("(deny network*)"));
    }

    #[test]
    fn linux_landlock_enforces_workspace_and_readonly_boundaries() {
        let status = probe_sandbox_status();
        if !status.enforced || status.backend != "linux-landlock" {
            return;
        }
        assert!(status.abi_version.unwrap_or(0) >= 1);

        let root = tempdir().unwrap();
        let ws = root.path().join("workspace");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "top-secret\n").unwrap();

        let cfg = SandboxConfig {
            level: SandboxLevel::WorkspaceWrite,
            writable_dirs: vec![ws.clone()],
            disable_network: false,
        };
        let prepared = prepare_sandbox(&cfg).expect("landlock ruleset should prepare");

        let ok_file = ws.join("allowed.txt");
        let escape_file = outside.join("escaped.txt");
        let script = format!(
            "echo ok > '{}' 2>/dev/null && python3 -c \"open('{}', 'w').write('pwn')\"",
            ok_file.display(),
            escape_file.display()
        );

        let mut cmd = Command::new("bash");
        cmd.arg("-lc").arg(&script).current_dir(&ws);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let sb = prepared.clone();
            unsafe {
                cmd.pre_exec(move || sb.apply_in_child());
            }
        }
        let out = cmd.output().unwrap();
        assert!(
            !out.status.success(),
            "Landlock must block Python write outside workspace! stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("PermissionError") || stderr.contains("Permission denied"),
            "expected kernel EACCES/PermissionError, got: {stderr}"
        );
        assert_eq!(std::fs::read_to_string(&ok_file).unwrap().trim(), "ok");
        assert!(!escape_file.exists());

        let ro_cfg = SandboxConfig {
            level: SandboxLevel::ReadOnly,
            writable_dirs: Vec::new(),
            disable_network: false,
        };
        let ro_prepared = prepare_sandbox(&ro_cfg).expect("readonly landlock ruleset");
        let ro_target = ws.join("ro_blocked.txt");
        let ro_script = format!(
            "cat '{}' >/dev/null && touch '{}'",
            ok_file.display(),
            ro_target.display()
        );
        let mut ro_cmd = Command::new("bash");
        ro_cmd.arg("-lc").arg(&ro_script).current_dir(&ws);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let sb = ro_prepared.clone();
            unsafe {
                ro_cmd.pre_exec(move || sb.apply_in_child());
            }
        }
        let ro_out = ro_cmd.output().unwrap();
        assert!(!ro_out.status.success());
        assert!(!ro_target.exists());
    }

    #[test]
    fn linux_sandbox_disable_network_blocks_outbound_sockets_while_preserving_workspace_writes() {
        let status = probe_sandbox_status();
        if !status.enforced || status.backend != "linux-landlock" {
            return;
        }
        let root = tempdir().unwrap();
        let ws = root.path().join("workspace");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let cfg = SandboxConfig {
            level: SandboxLevel::WorkspaceWrite,
            writable_dirs: vec![ws.clone()],
            disable_network: true,
        };
        let prepared = prepare_sandbox(&cfg).expect("sandbox with disable_network should prepare");

        let ok_file = ws.join("net_off_ok.txt");
        let escape_file = outside.join("net_off_escape.txt");
        let write_script = format!(
            "echo ok > '{}' && python3 -c \"open('{}', 'w').write('pwn')\"",
            ok_file.display(),
            escape_file.display()
        );
        let mut cmd = Command::new("bash");
        cmd.arg("-lc").arg(&write_script).current_dir(&ws);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let sb = prepared.clone();
            unsafe {
                cmd.pre_exec(move || sb.apply_in_child());
            }
        }
        let write_out = cmd.output().unwrap();
        assert!(!write_out.status.success());
        let stderr = String::from_utf8_lossy(&write_out.stderr);
        assert!(
            stderr.contains("PermissionError") || stderr.contains("Permission denied"),
            "expected kernel EACCES/PermissionError, got: {stderr}"
        );
        assert_eq!(std::fs::read_to_string(&ok_file).unwrap().trim(), "ok");
        assert!(!escape_file.exists());

        let mut net_cmd = Command::new("python3");
        net_cmd
            .arg("-c")
            .arg("import socket; socket.create_connection(('1.1.1.1', 80), 1)")
            .current_dir(&ws);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let sb = prepared;
            unsafe {
                net_cmd.pre_exec(move || sb.apply_in_child());
            }
        }
        let net_out = net_cmd.output().unwrap();
        assert!(
            !net_out.status.success(),
            "disable_network must block outbound sockets; stdout={} stderr={}",
            String::from_utf8_lossy(&net_out.stdout),
            String::from_utf8_lossy(&net_out.stderr)
        );
    }
}
