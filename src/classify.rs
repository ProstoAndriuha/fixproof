use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRole {
    Test,
    Source,
    DocsOrMeta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub status: ChangeStatus,
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub role: FileRole,
}

#[derive(Debug, Clone)]
pub struct Classifier {
    extra_test_globs: Vec<String>,
    extra_ignore_globs: Vec<String>,
}

const DEFAULT_TEST_GLOBS: &[&str] = &[
    // Rust
    "tests/**/*.rs",
    "**/tests/**/*.rs",
    "**/*_test.rs",
    "**/*_tests.rs",
    // Go
    "**/*_test.go",
    // JavaScript / TypeScript
    "**/*.test.js",
    "**/*.test.jsx",
    "**/*.test.ts",
    "**/*.test.tsx",
    "**/*.test.mjs",
    "**/*.test.cjs",
    "**/*.spec.js",
    "**/*.spec.jsx",
    "**/*.spec.ts",
    "**/*.spec.tsx",
    "**/__tests__/**",
    // Python
    "**/test_*.py",
    "**/*_test.py",
    "tests/**/*.py",
    "**/tests/**/*.py",
    // Java / Kotlin
    "**/src/test/**",
    "**/*Test.java",
    "**/*Tests.java",
    "**/*IT.java",
    "**/*Test.kt",
    "**/*Tests.kt",
    // C / C++
    "**/*_test.c",
    "**/*_test.cc",
    "**/*_test.cpp",
    "**/*_unittest.cc",
    "**/*_unittest.cpp",
    "tests/**/*.c",
    "tests/**/*.cc",
    "tests/**/*.cpp",
    // Ruby / PHP / C#
    "spec/**/*_spec.rb",
    "test/**/*_test.rb",
    "**/*Test.php",
    "**/*Tests.cs",
];

const DEFAULT_DOCS_META_GLOBS: &[&str] = &[
    "**/*.md",
    "**/*.mdx",
    "**/*.rst",
    "**/*.txt",
    "docs/**",
    "doc/**",
    ".github/**",
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".fixproof.toml",
    "LICENSE",
    "LICENSE*",
    "COPYING*",
    "NOTICE*",
    "CHANGELOG*",
    "AUTHORS*",
    "CODEOWNERS",
];

impl Classifier {
    pub fn new(extra_test_globs: Vec<String>, extra_ignore_globs: Vec<String>) -> Self {
        Self {
            extra_test_globs,
            extra_ignore_globs,
        }
    }

    pub fn classify(&self, path: &Path) -> FileRole {
        let normalized = normalize_path(path);

        if self
            .extra_test_globs
            .iter()
            .any(|pat| glob_match(pat, &normalized))
        {
            return FileRole::Test;
        }

        if self
            .extra_ignore_globs
            .iter()
            .any(|pat| glob_match(pat, &normalized))
        {
            return FileRole::DocsOrMeta;
        }

        if DEFAULT_TEST_GLOBS
            .iter()
            .any(|pat| glob_match(pat, &normalized))
        {
            return FileRole::Test;
        }

        if DEFAULT_DOCS_META_GLOBS
            .iter()
            .any(|pat| glob_match(pat, &normalized))
        {
            return FileRole::DocsOrMeta;
        }

        FileRole::Source
    }
}

/// Auto-detects a default test command based on standard repository manifest files.
pub fn detect_test_command(repo_root: &Path) -> Option<String> {
    if repo_root.join("Cargo.toml").is_file() {
        return Some("cargo test".to_string());
    }
    if repo_root.join("go.mod").is_file() {
        return Some("go test ./...".to_string());
    }
    if repo_root.join("pyproject.toml").is_file()
        || repo_root.join("pytest.ini").is_file()
        || repo_root.join("setup.cfg").is_file()
        || repo_root.join("requirements.txt").is_file()
    {
        return Some("pytest".to_string());
    }
    if repo_root.join("package.json").is_file() {
        return Some("npm test".to_string());
    }
    None
}

/// Attempts to split a Rust source file into `(production_part, inline_test_tail)`
/// when a top-level `#[cfg(test)]` block appears cleanly at the end of the file.
///
/// Returns `None` if no top-level `#[cfg(test)]` is present or if multiple top-level
/// `#[cfg(test)]` blocks exist (so we never silently mis-split complex files).
pub fn split_rust_inline_tests(content: &str) -> Option<(&str, &str)> {
    let mut cfg_test_offsets = Vec::new();
    let mut offset = 0usize;

    for line in content.split_inclusive('\n') {
        let trimmed = line.trim();
        if line.starts_with("#[cfg(test)]")
            || (trimmed == "#[cfg(test)]" && !line.starts_with([' ', '\t']))
        {
            cfg_test_offsets.push(offset);
        }
        offset += line.len();
    }

    if cfg_test_offsets.len() != 1 {
        return None;
    }

    let split_at = cfg_test_offsets[0];
    let (prod, tests) = content.split_at(split_at);
    // Verify the tail block actually contains a `mod` or `fn` so we don't match an empty attribute.
    if tests.contains("mod ") || tests.contains("fn ") {
        Some((prod, tests))
    } else {
        None
    }
}

/// Returns true if a file contains any `#[cfg(test)]` marker (even if not cleanly splittable).
pub fn contains_rust_inline_test_marker(content: &str) -> bool {
    content.contains("#[cfg(test)]")
}

fn normalize_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    raw.strip_prefix("./").unwrap_or(&raw).to_string()
}

/// Matches a relative forward-slash path against a glob pattern supporting `*`, `**`, and `?`.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern_parts: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let target_parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pattern_parts, &target_parts)
}

fn match_segments(pat: &[&str], path: &[&str]) -> bool {
    match (pat.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            // `**` matches zero or more path segments.
            match_segments(&pat[1..], path)
                || (!path.is_empty() && match_segments(pat, &path[1..]))
        }
        (Some(p), Some(s)) => {
            segment_match(p.as_bytes(), s.as_bytes()) && match_segments(&pat[1..], &path[1..])
        }
        _ => false,
    }
}

fn segment_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut p_idx, mut t_idx) = (0usize, 0usize);
    let mut wildcard_pat: Option<usize> = None;
    let mut wildcard_text: usize = 0;

    while t_idx < text.len() {
        if p_idx < pat.len() && (pat[p_idx] == b'?' || pat[p_idx] == text[t_idx]) {
            p_idx += 1;
            t_idx += 1;
        } else if p_idx < pat.len() && pat[p_idx] == b'*' {
            wildcard_pat = Some(p_idx);
            p_idx += 1;
            wildcard_text = t_idx;
        } else if let Some(wp) = wildcard_pat {
            p_idx = wp + 1;
            wildcard_text += 1;
            t_idx = wildcard_text;
        } else {
            return false;
        }
    }

    while p_idx < pat.len() && pat[p_idx] == b'*' {
        p_idx += 1;
    }

    p_idx == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_common_patterns() {
        let cases = [
            ("**/*_test.go", "pkg/http/server_test.go", true),
            ("**/*_test.go", "server_test.go", true),
            ("**/*_test.go", "pkg/http/server.go", false),
            ("tests/**/*.rs", "tests/integration.rs", true),
            ("tests/**/*.rs", "tests/sub/mod.rs", true),
            ("tests/**/*.rs", "src/lib.rs", false),
            ("**/__tests__/**", "web/src/__tests__/app.tsx", true),
            ("**/test_*.py", "test_parser.py", true),
            ("**/test_*.py", "pkg/test_parser.py", true),
            ("*.md", "README.md", true),
            ("*.md", "docs/guide.md", false),
            ("**/*.md", "docs/guide.md", true),
            ("a?c.rs", "abc.rs", true),
            ("a?c.rs", "ac.rs", false),
        ];

        for (pattern, path, expected) in cases {
            assert_eq!(
                glob_match(pattern, path),
                expected,
                "pattern={pattern:?} path={path:?}"
            );
        }
    }

    #[test]
    fn classifies_test_source_and_docs() {
        let c = Classifier::new(vec!["e2e/**".to_string()], vec!["vendor/**".to_string()]);
        let cases = [
            ("src/engine.rs", FileRole::Source),
            ("tests/integration.rs", FileRole::Test),
            ("pkg/router_test.go", FileRole::Test),
            ("app/utils.spec.ts", FileRole::Test),
            ("README.md", FileRole::DocsOrMeta),
            (".github/workflows/ci.yml", FileRole::DocsOrMeta),
            ("e2e/smoke.sh", FileRole::Test),
            ("vendor/lib.go", FileRole::DocsOrMeta),
        ];

        for (path, expected) in cases {
            assert_eq!(c.classify(Path::new(path)), expected, "path={path:?}");
        }
    }

    #[test]
    fn splits_single_top_level_rust_cfg_test() {
        let src = "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() {}\n}\n";
        let (prod, tests) = split_rust_inline_tests(src).expect("should split tail cfg(test)");
        assert!(prod.contains("pub fn add"));
        assert!(!prod.contains("#[cfg(test)]"));
        assert!(tests.starts_with("#[cfg(test)]"));
        assert!(tests.contains("fn works()"));
    }

    #[test]
    fn refuses_ambiguous_multiple_cfg_test_blocks() {
        let src = "#[cfg(test)]\nmod a {}\npub fn f() {}\n#[cfg(test)]\nmod b {}\n";
        assert!(split_rust_inline_tests(src).is_none());
    }
}
