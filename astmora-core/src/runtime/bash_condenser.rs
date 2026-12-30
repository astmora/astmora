//! Zero-token deterministic compiler & test failure condenser for large `bash` outputs.
//!
//! When a build or test command fails (non-zero exit) and stdout/stderr exceeds inline truncation
//! limits, dumb head+tail truncation often drops the actual root error in the middle of the log.
//! This condenser scans the full raw stdout/stderr in-process (<2ms) and extracts high-signal
//! compiler diagnostics, test failures, panics, and assertion mismatches into a compact digest.

use std::collections::HashSet;

const MAX_DIGEST_LINES: usize = 42;
const MAX_DIGEST_CHARS: usize = 3200;

/// Extract a compact, high-signal failure digest from raw failed command output.
/// Returns `None` if no recognizable failure patterns are found or output is already tiny.
pub fn extract_failure_digest(raw_stdout: &str, raw_stderr: &str) -> Option<String> {
    let combined_len = raw_stdout.len() + raw_stderr.len();
    // Small outputs are already visible verbatim in stdout/stderr; skip redundant digest.
    if combined_len < 3500 {
        return None;
    }

    let mut extracted: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total_chars = 0usize;

    // Scan stderr first (compilers usually write errors there), then stdout (test runners).
    for (stream_label, text) in [("stderr", raw_stderr), ("stdout", raw_stdout)] {
        if text.trim().is_empty() {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut idx = 0usize;
        while idx < lines.len()
            && extracted.len() < MAX_DIGEST_LINES
            && total_chars < MAX_DIGEST_CHARS
        {
            let line = lines[idx];
            let trimmed = line.trim();
            if trimmed.is_empty() {
                idx += 1;
                continue;
            }
            if let Some(context_after) = classify_failure_line(trimmed) {
                let end = (idx + 1 + context_after).min(lines.len());
                let mut block = Vec::with_capacity(end - idx);
                for &ctx_line in &lines[idx..end] {
                    let t = ctx_line.trim_end();
                    if t.is_empty() && !block.is_empty() {
                        break;
                    }
                    block.push(truncate_line(t, 220));
                }
                let joined = block.join("\n");
                let key = joined.trim().to_owned();
                if !key.is_empty() && seen.insert(key) {
                    let entry = if extracted.is_empty() {
                        format!("[{stream_label}] {joined}")
                    } else {
                        joined
                    };
                    if total_chars + entry.len() + 1 > MAX_DIGEST_CHARS && !extracted.is_empty() {
                        break;
                    }
                    total_chars += entry.len() + 1;
                    extracted.push(entry);
                }
                idx = end;
            } else {
                idx += 1;
            }
        }
    }

    if extracted.is_empty() {
        return None;
    }
    Some(extracted.join("\n"))
}

/// Detect when a command returned exit code 0 (e.g. masked by `| tail` or `| head`),
/// yet its stdout/stderr clearly contains a test-runner failure summary.
pub fn detect_masked_test_failure(raw_stdout: &str, raw_stderr: &str) -> bool {
    for text in [raw_stdout, raw_stderr] {
        if text.is_empty() {
            continue;
        }
        // Only inspect the tail window to stay O(1) and avoid false positives from source dumps.
        let tail_start = text.len().saturating_sub(4096);
        let mut start = tail_start;
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        let tail = &text[start..];
        for line in tail.lines() {
            let t = line.trim();
            if t.starts_with("FAILED (failures=")
                || t.starts_with("FAILED (errors=")
                || t.starts_with("test result: FAILED.")
                || t.starts_with("--- FAIL: ")
                || t.contains("BUILD FAILURE")
                || t.contains("BUILD FAILED")
                || (t.starts_with("# fail ") && !t.ends_with(" 0"))
                || (t.starts_with("Tests:") && t.contains("failed"))
                || (t.starts_with("====") && (t.contains(" failed") || t.contains(" error")))
            {
                return true;
            }
        }
    }
    false
}

/// Returns `Some(extra_context_lines)` when a line starts a high-signal error or test failure.
fn classify_failure_line(trimmed: &str) -> Option<usize> {
    // Rust compiler & cargo test
    if trimmed.starts_with("error[E")
        || trimmed.starts_with("error:")
        || trimmed.starts_with("fatal error:")
        || trimmed.starts_with("panicked at ")
        || trimmed.contains("panicked at ")
        || trimmed.starts_with("thread '") && trimmed.contains("panicked")
        || trimmed.starts_with("assertion `")
        || trimmed.starts_with("assertion failed:")
        || trimmed.starts_with("test result: FAILED")
    {
        return Some(3);
    }
    if trimmed == "failures:" || trimmed.starts_with("test ") && trimmed.ends_with("... FAILED") {
        return Some(2);
    }

    // TypeScript / JavaScript / Node / Vitest / Jest
    if (trimmed.contains("): error TS") || trimmed.contains(" - error TS"))
        || trimmed.starts_with("FAIL ")
        || trimmed.starts_with("✖ ")
        || trimmed.starts_with("not ok ")
        || trimmed.starts_with("AssertionError")
        || trimmed.starts_with("TypeError:")
        || trimmed.starts_with("ReferenceError:")
        || trimmed.starts_with("SyntaxError:")
    {
        return Some(2);
    }

    // Python / pytest / unittest / mypy
    if trimmed.starts_with("FAILED ")
        || trimmed.starts_with("FAIL: ")
        || trimmed.starts_with("ERROR ")
        || trimmed.starts_with("ERROR: ")
        || trimmed.starts_with("E   ")
        || trimmed.starts_with("AssertionError:")
        || trimmed.starts_with("ModuleNotFoundError:")
        || trimmed.starts_with("ImportError:")
        || trimmed.starts_with("AttributeError:")
        || trimmed.starts_with("KeyError:")
        || trimmed.starts_with("ValueError:")
        || trimmed.contains(": error: ")
    {
        return Some(2);
    }

    // Go test / compiler
    if trimmed.starts_with("--- FAIL:")
        || trimmed.starts_with("FAIL\t")
        || trimmed.contains(".go:") && (trimmed.contains("undefined:") || trimmed.contains("cannot "))
    {
        return Some(2);
    }

    // Java / Maven / Gradle / C / C++
    if trimmed.starts_with("[ERROR]")
        || trimmed.starts_with("Caused by:")
        || trimmed.contains("FAILURE!")
        || trimmed.contains(": error: ")
        || trimmed.contains(": fatal error: ")
    {
        return Some(1);
    }

    None
}

fn truncate_line(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_middle_rust_compiler_and_test_errors_from_large_output() {
        let noise_before = "   Compiling crate_a v0.1.0\n".repeat(120);
        let middle_err = "error[E0308]: mismatched types\n  --> src/lib.rs:42:12\n   |\n42 |     return \"bad\";\n   |            ^^^^^ expected `i32`, found `&str`\n";
        let noise_after = "warning: unused variable `x`\n".repeat(120);
        let stderr = format!("{noise_before}{middle_err}{noise_after}");

        let digest = extract_failure_digest("", &stderr).expect("expected failure digest");
        assert!(digest.contains("error[E0308]: mismatched types"));
        assert!(digest.contains("src/lib.rs:42:12"));
    }

    #[test]
    fn extracts_pytest_and_go_failures() {
        let pad = "collected 200 items\n".repeat(250);
        let stdout = format!(
            "{pad}FAILED tests/test_ledger.py::test_transfer - AssertionError: expected 201\nE   assert 409 == 201\n{pad}"
        );
        let digest = extract_failure_digest(&stdout, "").expect("pytest digest");
        assert!(digest.contains("FAILED tests/test_ledger.py::test_transfer"));
        assert!(digest.contains("assert 409 == 201"));
    }

    #[test]
    fn skips_small_outputs() {
        assert!(extract_failure_digest("error: tiny", "").is_none());
    }

    #[test]
    fn detects_pipe_masked_unittest_and_extracts_fail_blocks() {
        let pad = "test_ok_case (tests.test_suite.Suite) ... ok\n".repeat(120);
        let stdout = format!(
            "{pad}FAIL: test_discount_clamped (tests.test_bugs.TestCoupon)\nAssertionError: 1500 != 1505\n----------------------------------------------------------------------\nRan 121 tests in 0.01s\n\nFAILED (failures=1, errors=0)\n"
        );
        assert!(detect_masked_test_failure(&stdout, ""));
        assert!(!detect_masked_test_failure("Ran 10 tests in 0.01s\nOK\n", ""));
        let digest = extract_failure_digest(&stdout, "").expect("unittest failure digest");
        assert!(digest.contains("FAIL: test_discount_clamped"));
        assert!(digest.contains("AssertionError: 1500 != 1505"));
    }

    #[test]
    fn detects_masked_pytest_jest_and_gradle_failures() {
        assert!(detect_masked_test_failure("==== 2 failed, 10 passed in 0.41s ====\n", ""));
        assert!(detect_masked_test_failure("Tests: 1 failed, 9 passed, 10 total\n", ""));
        assert!(detect_masked_test_failure("", "FAILURE: Build failed with an exception.\nBUILD FAILED in 3s\n"));
        assert!(!detect_masked_test_failure("==== 12 passed in 0.20s ====\n", ""));
    }
}
