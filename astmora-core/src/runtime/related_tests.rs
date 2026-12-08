use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_TEST_METHODS: usize = 6;
const MAX_TEST_FILE_BYTES: u64 = 256 * 1024;
const BUDGET_MS: u64 = 35;

/// Deterministic 0-Token contract guardrail attached when `read` opens a source file:
/// locates corresponding sibling/mirror unit test file(s) and lists key test method names
/// with line numbers so the agent sees existing contracts BEFORE proposing or applying edits.
pub fn find_related_tests_hint(file_path: &Path, cwd: &Path) -> Option<String> {
    let start = Instant::now();
    let ext = file_path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "java" | "kt" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go"
    ) {
        return None;
    }

    let path_str = file_path.to_string_lossy().replace('\\', "/");
    // Skip files that are already tests or internal vault docs.
    if is_test_path(&path_str) || path_str.contains("/_ai/") {
        return None;
    }

    let candidates = candidate_test_paths(file_path, &ext);
    if candidates.is_empty() {
        return None;
    }

    let mut found: Vec<(PathBuf, Vec<(usize, String)>)> = Vec::new();
    for cand in candidates {
        if start.elapsed() > Duration::from_millis(BUDGET_MS) {
            break;
        }
        let Ok(meta) = fs::metadata(&cand) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_TEST_FILE_BYTES {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&cand) else {
            continue;
        };
        let methods = extract_test_methods(&raw, &ext, MAX_TEST_METHODS);
        if !methods.is_empty() {
            found.push((cand, methods));
            if found.len() >= 2 {
                break;
            }
        }
    }

    if found.is_empty() {
        return None;
    }

    let mut out = String::from(
        "\n\n<related-tests>\nExisting contract tests (verify intent before changing behavior):\n",
    );
    for (test_path, methods) in found {
        let display_path = test_path
            .strip_prefix(cwd)
            .unwrap_or(&test_path)
            .to_string_lossy()
            .replace('\\', "/");
        out.push_str(&format!("- {display_path}:\n"));
        for (line_no, name) in methods {
            out.push_str(&format!("  - {name} (L{line_no})\n"));
        }
    }
    out.push_str("</related-tests>");
    Some(out)
}

fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or("");
    lower.contains("/src/test/")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || file_name.starts_with("test_")
        || file_name.ends_with("_test.go")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_test.py")
        || file_name.ends_with("test.java")
        || file_name.ends_with("tests.java")
        || file_name.ends_with("test.kt")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
}

fn candidate_test_paths(file_path: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Some(stem) = file_path.file_stem().and_then(|s| s.to_str()) else {
        return out;
    };
    let parent = file_path.parent().unwrap_or_else(|| Path::new("."));
    let raw = file_path.to_string_lossy().replace('\\', "/");

    match ext {
        "java" | "kt" => {
            if let Some(pos) = raw.find("/src/main/") {
                let test_base = format!(
                    "{}/src/test/{}",
                    &raw[..pos],
                    &raw[pos + "/src/main/".len()..]
                );
                let test_path = PathBuf::from(&test_base);
                if let Some(tp) = test_path.parent() {
                    out.push(tp.join(format!("{stem}Test.{ext}")));
                    out.push(tp.join(format!("{stem}Tests.{ext}")));
                    if let Some(base_stem) = stem.strip_suffix("Impl") {
                        out.push(tp.join(format!("{base_stem}Test.{ext}")));
                    }
                }
            }
            out.push(parent.join(format!("{stem}Test.{ext}")));
        }
        "ts" | "tsx" | "js" | "jsx" => {
            out.push(parent.join(format!("{stem}.test.{ext}")));
            out.push(parent.join(format!("{stem}.spec.{ext}")));
            out.push(parent.join("__tests__").join(format!("{stem}.test.{ext}")));
            out.push(parent.join("__tests__").join(format!("{stem}.spec.{ext}")));
            if ext == "tsx" {
                out.push(parent.join(format!("{stem}.test.ts")));
            }
        }
        "py" => {
            out.push(parent.join(format!("test_{stem}.py")));
            out.push(parent.join("tests").join(format!("test_{stem}.py")));
            if let Some(grand) = parent.parent() {
                out.push(grand.join("tests").join(format!("test_{stem}.py")));
            }
            if let Some(pos) = raw.find("/src/") {
                let repo_root = PathBuf::from(&raw[..pos]);
                out.push(repo_root.join("tests").join(format!("test_{stem}.py")));
            }
        }
        "go" => {
            out.push(parent.join(format!("{stem}_test.go")));
        }
        "rs" => {
            out.push(parent.join(format!("{stem}_test.rs")));
            if let Some(pos) = raw.find("/src/") {
                let crate_root = PathBuf::from(&raw[..pos]);
                out.push(crate_root.join("tests").join(format!("{stem}.rs")));
                out.push(crate_root.join("tests").join(format!("{stem}_test.rs")));
                out.push(crate_root.join("tests").join(format!("{stem}_e2e.rs")));
            }
        }
        _ => {}
    }

    out
}

fn extract_test_methods(source: &str, ext: &str, limit: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = source.lines().collect();

    match ext {
        "java" | "kt" => {
            let mut expect_method_within = 0usize;
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("@Test")
                    || trimmed.starts_with("@ParameterizedTest")
                    || trimmed.starts_with("@RepeatedTest")
                {
                    expect_method_within = 5;
                    continue;
                }
                if expect_method_within > 0 {
                    expect_method_within -= 1;
                    if trimmed.starts_with('@') || trimmed.is_empty() || trimmed.starts_with("//") {
                        continue;
                    }
                    if let Some(name) = extract_java_or_kt_method_name(trimmed) {
                        out.push((idx + 1, name));
                        expect_method_within = 0;
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
        "rs" => {
            let mut expect_fn_within = 0usize;
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if trimmed.contains("#[test]") || trimmed.contains("::test]") {
                    expect_fn_within = 4;
                    continue;
                }
                if expect_fn_within > 0 {
                    expect_fn_within -= 1;
                    if let Some(pos) = trimmed.find("fn ") {
                        let rest = &trimmed[pos + 3..];
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .collect();
                        if !name.is_empty() {
                            out.push((idx + 1, name));
                            expect_fn_within = 0;
                            if out.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
        }
        "py" => {
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed
                    .strip_prefix("def test_")
                    .or_else(|| trimmed.strip_prefix("async def test_"))
                {
                    let suffix: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !suffix.is_empty() {
                        out.push((idx + 1, format!("test_{suffix}")));
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
        "go" => {
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("func Test") {
                    let suffix: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !suffix.is_empty() {
                        out.push((idx + 1, format!("Test{suffix}")));
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
        "ts" | "tsx" | "js" | "jsx" => {
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                for prefix in ["it(", "test(", "it.only(", "test.only("] {
                    if let Some(rest) = trimmed.strip_prefix(prefix) {
                        if let Some(label) = extract_quoted_string(rest) {
                            out.push((idx + 1, label));
                            break;
                        }
                    }
                }
                if out.len() >= limit {
                    break;
                }
            }
        }
        _ => {}
    }

    out
}

fn extract_java_or_kt_method_name(line: &str) -> Option<String> {
    let paren = line.find('(')?;
    let before = line[..paren].trim();
    if let Some(rest) = before
        .strip_prefix("fun ")
        .or_else(|| before.split(" fun ").nth(1))
    {
        let name = rest.trim().trim_matches('`');
        if !name.is_empty() {
            return Some(name.to_owned());
        }
    }
    let token = before.split_whitespace().last()?;
    let clean: String = token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    if clean.is_empty() || matches!(clean.as_str(), "if" | "for" | "while" | "switch" | "catch") {
        None
    } else {
        Some(clean)
    }
}

fn extract_quoted_string(rest: &str) -> Option<String> {
    let trimmed = rest.trim_start();
    let quote = trimmed.chars().next()?;
    if quote != '\'' && quote != '"' && quote != '`' {
        return None;
    }
    let body = &trimmed[quote.len_utf8()..];
    let end = body.find(quote)?;
    let s = body[..end].trim();
    if s.is_empty() {
        None
    } else {
        Some(s.chars().take(80).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_java_mirror_test_methods_with_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let main_file = dir
            .path()
            .join("src/main/java/com/acme/OrderBookingServiceImpl.java");
        let test_file = dir
            .path()
            .join("src/test/java/com/acme/OrderBookingServiceImplTest.java");
        fs::create_dir_all(main_file.parent().unwrap()).unwrap();
        fs::create_dir_all(test_file.parent().unwrap()).unwrap();
        fs::write(&main_file, "public class OrderBookingServiceImpl {}").unwrap();
        fs::write(
            &test_file,
            "class OrderBookingServiceImplTest {\n\
             \n\
             @Test\n\
             void reserveOrderStock_shouldDecrementInventory() {}\n\
             \n\
             @Test\n\
             public void cancelOrder_shouldRestoreInventory() {}\n\
             }\n",
        )
        .unwrap();

        let hint = find_related_tests_hint(&main_file, dir.path())
            .expect("should locate Java mirror test");
        assert!(hint.contains("<related-tests>"));
        assert!(hint.contains("OrderBookingServiceImplTest.java"));
        assert!(hint.contains("reserveOrderStock_shouldDecrementInventory (L4)"));
        assert!(hint.contains("cancelOrder_shouldRestoreInventory (L7)"));

        // Reading the test file itself must NOT attach a recursive hint
        assert!(find_related_tests_hint(&test_file, dir.path()).is_none());
    }

    #[test]
    fn finds_python_src_layout_mirror_test() {
        let dir = tempfile::tempdir().unwrap();
        let main_file = dir.path().join("src/click/formatting.py");
        let test_file = dir.path().join("tests/test_formatting.py");
        fs::create_dir_all(main_file.parent().unwrap()).unwrap();
        fs::create_dir_all(test_file.parent().unwrap()).unwrap();
        fs::write(&main_file, "def wrap_text(text): pass\n").unwrap();
        fs::write(&test_file, "def test_basic_functionality():\n    pass\n").unwrap();

        let hint = find_related_tests_hint(&main_file, dir.path())
            .expect("should locate Python src-layout mirror test");
        assert!(hint.contains("tests/test_formatting.py"));
        assert!(hint.contains("test_basic_functionality (L1)"));
    }
}
