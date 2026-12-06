//! Windows has the chat screen. The local pseudo-terminal stays on Unix.

use std::path::Path;

pub fn run(_cwd: Option<&Path>) -> Result<(), String> {
    Err("这台系统还没有本机壳子".into())
}
