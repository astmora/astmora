use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_TEST_METHODS: usize = 6;
const MAX_TEST_FILE_BYTES: u64 = 256 * 1024;
const BUDGET_MS: u64 = 45;
const MAX_REVERSE_SCAN_FILES: usize = 80;

/// Deterministic 0-Token contract guardrail attached when `read` opens a source file:
/// locates corresponding sibling/mirror unit test file(s) — including Vue/JS/TS `?raw`
/// source-contract tests and cross-module Java integration tests — and lists key test
/// method names with line numbers so the agent sees existing contracts BEFORE editing.
pub fn find_related_tests_hint(file_path: &Path, cwd: &Path) -> Option<String> {
    let start = Instant::now();
    let ext = file_path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "java" | "kt" | "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" | "py" | "go"
    ) {
        return None;
    }

    let path_str = file_path.to_string_lossy().replace('\\', "/");
    // Skip files that are already tests or internal vault docs.
    if is_test_path(&path_str) || path_str.contains("/_ai/") {
        return None;
    }

    let candidates = candidate_test_paths(file_path, &ext);
    let mut found: Vec<(PathBuf, Vec<(usize, String)>, bool)> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

    for cand in candidates {
        if start.elapsed() > Duration::from_millis(BUDGET_MS) {
            break;
        }
        if !seen.insert(cand.clone()) {
            continue;
        }
        if let Some(hit) = inspect_test_candidate(&cand) {
            found.push(hit);
            if found.len() >= 2 {
                break;
            }
        }
    }

    // Bounded reverse-reference scan when direct mirror tests don't fill 2 slots:
    // discovers Vue/TS/JS `?raw` or `readFileSync` contract tests (e.g. `tests/*.test.mjs`,
    // `src/api/*.test.ts`) AND cross-module Java integration tests (e.g. `*-server/src/test/java/`).
    if found.len() < 2 && start.elapsed() < Duration::from_millis(BUDGET_MS) {
        let extra = discover_reverse_referenced_tests(file_path, &ext, &start, &mut seen, 2 - found.len());
        found.extend(extra);
    }

    if found.is_empty() {
        return None;
    }

    let mut out = String::from(
        "\n\n<related-tests>\nExisting contract tests (verify intent and re-run after editing):\n",
    );
    for (test_path, methods, is_source_contract) in found {
        let display_path = test_path
            .strip_prefix(cwd)
            .unwrap_or(&test_path)
            .to_string_lossy()
            .replace('\\', "/");
        if is_source_contract {
            out.push_str(&format!(
                "- {display_path} [source-contract: reads raw source — preserve existing literal identifiers/guards unless updating this test]:\n"
            ));
        } else {
            out.push_str(&format!("- {display_path}:\n"));
        }
        for (line_no, name) in methods {
            out.push_str(&format!("  - {name} (L{line_no})\n"));
        }
    }
    out.push_str("</related-tests>");
    Some(out)
}

fn inspect_test_candidate(cand: &Path) -> Option<(PathBuf, Vec<(usize, String)>, bool)> {
    let meta = fs::metadata(cand).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_TEST_FILE_BYTES {
        return None;
    }
    let raw = fs::read_to_string(cand).ok()?;
    let test_ext = cand
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let methods = extract_test_methods(&raw, &test_ext, MAX_TEST_METHODS);
    if methods.is_empty() {
        return None;
    }
    let is_source_contract = detects_raw_source_contract(&raw);
    Some((cand.to_path_buf(), methods, is_source_contract))
}

fn detects_raw_source_contract(raw: &str) -> bool {
    raw.contains("?raw")
        || (raw.contains("readFileSync") && (raw.contains("toContain(") || raw.contains("assert.match") || raw.contains("includes(")))
}

fn find_nearest_manifest_dir(file_path: &Path, manifest: &str) -> Option<PathBuf> {
    let mut cur = file_path.parent()?;
    for _ in 0..10 {
        if cur.join(manifest).is_file() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

fn collect_test_files_bounded(
    root: &Path,
    max_depth: usize,
    start: &Instant,
    out: &mut Vec<PathBuf>,
) {
    if out.len() >= MAX_REVERSE_SCAN_FILES || start.elapsed() > Duration::from_millis(BUDGET_MS) {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_REVERSE_SCAN_FILES || start.elapsed() > Duration::from_millis(BUDGET_MS) {
            break;
        }
        let p = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "node_modules" | ".git" | "target" | "dist" | "build" | ".venv" | "out"
        ) {
            continue;
        }
        if p.is_dir() {
            if max_depth > 0 {
                collect_test_files_bounded(&p, max_depth - 1, start, out);
            }
        } else if p.is_file() {
            let ps = p.to_string_lossy().replace('\\', "/");
            if is_test_path(&ps) {
                out.push(p);
            }
        }
    }
}

fn discover_reverse_referenced_tests(
    file_path: &Path,
    ext: &str,
    start: &Instant,
    seen: &mut std::collections::HashSet<PathBuf>,
    need: usize,
) -> Vec<(PathBuf, Vec<(usize, String)>, bool)> {
    let mut out = Vec::new();
    if need == 0 {
        return out;
    }
    let stem = match file_path.file_stem().and_then(|s| s.to_str()) {
        Some(s) if !s.is_empty() => s,
        _ => return out,
    };

    // Build high-signal needles identifying this source file (avoid matching generic `index` alone!)
    let mut needles: Vec<String> = Vec::new();
    let norm = file_path.to_string_lossy().replace('\\', "/");
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        needles.push(format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]));
    }
    if parts.len() >= 3 && matches!(stem, "index" | "mod" | "main" | "detail" | "list") {
        needles.push(format!(
            "{}/{}/{}",
            parts[parts.len() - 3],
            parts[parts.len() - 2],
            parts[parts.len() - 1]
        ));
    }
    if !matches!(stem, "index" | "mod" | "main" | "app" | "utils" | "types" | "detail" | "list")
        && stem.len() >= 4
    {
        needles.push(stem.to_owned());
    }
    if needles.is_empty() {
        return out;
    }

    let mut search_roots: Vec<(PathBuf, usize)> = Vec::new();
    match ext {
        "vue" | "svelte" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            if let Some(pkg_root) = find_nearest_manifest_dir(file_path, "package.json") {
                if pkg_root.join("tests").is_dir() {
                    search_roots.push((pkg_root.join("tests"), 3));
                }
                if pkg_root.join("__tests__").is_dir() {
                    search_roots.push((pkg_root.join("__tests__"), 3));
                }
                if pkg_root.join("src").is_dir() {
                    search_roots.push((pkg_root.join("src"), 4));
                }
            }
        }
        "java" | "kt" => {
            // Look for sibling multi-module Maven test roots (e.g. `myo-service` -> `myo-server/src/test/java`)
            if let Some(mod_root) = find_nearest_manifest_dir(file_path, "pom.xml") {
                if let Some(parent_root) = mod_root.parent() {
                    if let Ok(entries) = fs::read_dir(parent_root) {
                        for entry in entries.flatten() {
                            let p = entry.path();
                            if p == mod_root || !p.is_dir() {
                                continue;
                            }
                            let test_java = p.join("src/test/java");
                            if test_java.is_dir() {
                                search_roots.push((test_java, 7));
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    let mut test_files = Vec::new();
    for (root, depth) in search_roots {
        collect_test_files_bounded(&root, depth, start, &mut test_files);
    }

    for tf in test_files {
        if out.len() >= need || start.elapsed() > Duration::from_millis(BUDGET_MS) {
            break;
        }
        if !seen.insert(tf.clone()) {
            continue;
        }
        let Ok(meta) = fs::metadata(&tf) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_TEST_FILE_BYTES {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&tf) else {
            continue;
        };
        if !needles.iter().any(|n| raw.contains(n.as_str())) {
            continue;
        }
        let test_ext = tf
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let methods = extract_test_methods(&raw, &test_ext, MAX_TEST_METHODS);
        if !methods.is_empty() {
            let is_source_contract = detects_raw_source_contract(&raw);
            out.push((tf, methods, is_source_contract));
        }
    }

    out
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
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => {
            out.push(parent.join(format!("{stem}.test.ts")));
            out.push(parent.join(format!("{stem}.test.mjs")));
            out.push(parent.join(format!("{stem}.test.js")));
            out.push(parent.join(format!("{stem}.spec.ts")));
            out.push(parent.join("__tests__").join(format!("{stem}.test.ts")));
            out.push(parent.join("__tests__").join(format!("{stem}.test.mjs")));
            if matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs") {
                out.push(parent.join(format!("{stem}.test.{ext}")));
                out.push(parent.join(format!("{stem}.spec.{ext}")));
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
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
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

    #[test]
    fn finds_vue_raw_source_contract_test_via_reverse_scan() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("myo-frontend/myo-admin-vue");
        let vue_file = pkg.join("src/views/mall/product/spu/index.vue");
        let test_file = pkg.join("src/api/similar-bugs-sweep.test.ts");
        fs::create_dir_all(vue_file.parent().unwrap()).unwrap();
        fs::create_dir_all(test_file.parent().unwrap()).unwrap();
        fs::write(pkg.join("package.json"), r#"{"name":"myo-admin-vue"}"#).unwrap();
        fs::write(&vue_file, "<template><div/></template>\n").unwrap();
        fs::write(
            &test_file,
            "import spuRaw from '../views/mall/product/spu/index.vue?raw'\n\
             it('preserves active category type tab on resetQuery', () => {\n\
               expect(spuRaw).toContain('activeCategoryType')\n\
             })\n",
        )
        .unwrap();

        let hint = find_related_tests_hint(&vue_file, dir.path())
            .expect("should reverse-discover Vue ?raw contract test");
        assert!(hint.contains("similar-bugs-sweep.test.ts"));
        assert!(hint.contains("[source-contract:"));
        assert!(hint.contains("preserves active category type tab on resetQuery (L2)"));
    }

    #[test]
    fn finds_cross_module_java_integration_test_in_sibling_server_module() {
        let dir = tempfile::tempdir().unwrap();
        let backend = dir.path().join("myo-backend");
        let svc_file = backend.join("myo-service/src/main/java/tech/acme/AuthService.java");
        let srv_test = backend.join("myo-server/src/test/java/tech/acme/LoginAuditAndSmsGuardTest.java");
        fs::create_dir_all(svc_file.parent().unwrap()).unwrap();
        fs::create_dir_all(srv_test.parent().unwrap()).unwrap();
        fs::write(backend.join("pom.xml"), "<project><modules><module>myo-service</module><module>myo-server</module></modules></project>").unwrap();
        fs::write(backend.join("myo-service/pom.xml"), "<project/>").unwrap();
        fs::write(&svc_file, "public class AuthService {}\n").unwrap();
        fs::write(
            &srv_test,
            "class LoginAuditAndSmsGuardTest {\n\
             @Test\n\
             void mockSmsReturnsDevCodeAndTip() { new AuthService(); }\n\
             }\n",
        )
        .unwrap();

        let hint = find_related_tests_hint(&svc_file, dir.path())
            .expect("should locate sibling module Java integration test");
        assert!(hint.contains("LoginAuditAndSmsGuardTest.java"));
        assert!(hint.contains("mockSmsReturnsDevCodeAndTip (L3)"));
    }
}
