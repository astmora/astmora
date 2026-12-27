//! A local pseudo-terminal. The shell runs on the machine that starts the CLI.

use std::io::{self, IsTerminal, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

static WINDOW_CHANGED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_window_change(_: libc::c_int) {
    WINDOW_CHANGED.store(true, Ordering::Relaxed);
}

pub fn run(cwd: Option<&Path>) -> Result<(), String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("终端要在交互式终端里打开".into());
    }
    if let Some(dir) = cwd {
        if !dir.is_dir() {
            return Err(format!("没有这个目录：{}", dir.display()));
        }
    }
    let (rows, cols) = window_size();
    let (master, slave) = open_pty(rows, cols)?;
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let mut child = spawn_on_pty(slave, &shell, &[], cwd)?;
    let _raw = RawMode::enable()?;
    let _window = WindowWatch::install()?;
    copy(master.as_raw_fd(), &mut child)?;
    let _ = child.wait();
    Ok(())
}

#[cfg(test)]
fn command_output(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let (master, slave) = open_pty(24, 80)?;
    let mut child = spawn_on_pty(slave, program, args, cwd)?;
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    let fd = master.as_raw_fd();
    let start = std::time::Instant::now();
    loop {
        if start.elapsed() > std::time::Duration::from_secs(2) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("命令没有在两秒内结束".into());
        }
        let mut fds = [poll_fd(fd, libc::POLLIN)];
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 1, 200) };
        if ready > 0 && fds[0].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            match read_fd(fd, &mut buf)? {
                Read::Bytes(chunk) => out.extend_from_slice(chunk),
                Read::End => break,
            }
        }
        if child
            .try_wait()
            .map_err(|error| format!("没有等到命令：{error}"))?
            .is_some()
        {
            while let Read::Bytes(chunk) = read_fd(fd, &mut buf)? {
                out.extend_from_slice(chunk);
            }
            break;
        }
    }
    let _ = child.wait();
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn open_pty(rows: u16, cols: u16) -> Result<(OwnedFd, OwnedFd), String> {
    let mut master = -1;
    let mut slave = -1;
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let opened = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        }
    };
    if opened != 0 {
        return Err(format!("终端没有打开：{}", io::Error::last_os_error()));
    }
    unsafe {
        libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
        let flags = libc::fcntl(master, libc::F_GETFL);
        libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
        Ok((OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)))
    }
}

fn spawn_on_pty(
    slave: OwnedFd,
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
) -> Result<Child, String> {
    let slave_fd = slave.as_raw_fd();
    let stdout = duplicate(slave_fd)?;
    let stderr = duplicate(slave_fd)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY.into(), 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
        .spawn()
        .map_err(|error| format!("壳子没有启动：{error}"))
}

fn duplicate(fd: i32) -> Result<OwnedFd, String> {
    let copy = unsafe { libc::dup(fd) };
    if copy < 0 {
        return Err(format!("终端没有接上：{}", io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

fn copy(master: i32, child: &mut Child) -> Result<(), String> {
    let mut buf = [0u8; 4096];
    let mut stdout = io::stdout();
    loop {
        if WINDOW_CHANGED.swap(false, Ordering::Relaxed) {
            let (rows, cols) = window_size();
            set_window(master, rows, cols);
        }
        let mut fds = [
            poll_fd(libc::STDIN_FILENO, libc::POLLIN),
            poll_fd(master, libc::POLLIN),
        ];
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 200) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("终端中断了：{error}"));
        }
        if fds[1].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            match read_fd(master, &mut buf)? {
                Read::Bytes(chunk) => {
                    stdout
                        .write_all(chunk)
                        .map_err(|error| format!("写屏幕失败：{error}"))?;
                    stdout.flush().ok();
                }
                Read::End => break,
            }
        }
        if fds[0].revents & libc::POLLIN != 0 {
            match read_fd(libc::STDIN_FILENO, &mut buf)? {
                Read::Bytes(chunk) => write_all_fd(master, chunk)?,
                Read::End => break,
            }
        }
        if child
            .try_wait()
            .map_err(|error| format!("没有等到壳子：{error}"))?
            .is_some()
        {
            break;
        }
    }
    Ok(())
}

enum Read<'a> {
    Bytes(&'a [u8]),
    End,
}

fn read_fd<'a>(fd: i32, buf: &'a mut [u8]) -> Result<Read<'a>, String> {
    let size = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if size > 0 {
        return Ok(Read::Bytes(&buf[..size as usize]));
    }
    if size == 0 {
        return Ok(Read::End);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted || error.raw_os_error() == Some(libc::EAGAIN) {
        return Ok(Read::Bytes(&[]));
    }
    if error.raw_os_error() == Some(libc::EIO) {
        return Ok(Read::End);
    }
    Err(format!("读终端失败：{error}"))
}

fn write_all_fd(fd: i32, mut data: &[u8]) -> Result<(), String> {
    while !data.is_empty() {
        let size = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if size > 0 {
            data = &data[size as usize..];
            continue;
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted || error.raw_os_error() == Some(libc::EAGAIN)
        {
            let mut fds = [poll_fd(fd, libc::POLLOUT)];
            unsafe { libc::poll(fds.as_mut_ptr(), 1, 50) };
            continue;
        }
        return Err(format!("写终端失败：{error}"));
    }
    Ok(())
}

fn poll_fd(fd: i32, events: libc::c_short) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

fn window_size() -> (u16, u16) {
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0;
    if ok && size.ws_row > 0 && size.ws_col > 0 {
        (size.ws_row, size.ws_col)
    } else {
        (24, 80)
    }
}

fn set_window(fd: i32, rows: u16, cols: u16) {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ, &size);
    }
}

struct RawMode {
    original: libc::termios,
}

impl RawMode {
    fn enable() -> Result<Self, String> {
        unsafe {
            let mut original = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut original) != 0 {
                return Err(format!("读终端模式失败：{}", io::Error::last_os_error()));
            }
            let mut raw = original;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) != 0 {
                return Err(format!(
                    "终端没有切到原始模式：{}",
                    io::Error::last_os_error()
                ));
            }
            Ok(Self { original })
        }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original);
        }
    }
}

struct WindowWatch {
    previous: libc::sigaction,
}

impl WindowWatch {
    fn install() -> Result<Self, String> {
        unsafe {
            let mut previous = std::mem::zeroed();
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_window_change as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            if libc::sigaction(libc::SIGWINCH, &action, &mut previous) != 0 {
                return Err(format!("没有跟上窗口变化：{}", io::Error::last_os_error()));
            }
            Ok(Self { previous })
        }
    }
}

impl Drop for WindowWatch {
    fn drop(&mut self) {
        unsafe {
            libc::sigaction(libc::SIGWINCH, &self.previous, std::ptr::null_mut());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pty_runs_echo() {
        let output = command_output("/bin/echo", &["astmora-pty"], None).unwrap();
        assert!(output.contains("astmora-pty"), "{output}");
    }
}
