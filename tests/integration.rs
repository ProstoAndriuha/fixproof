use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fixproof::{CheckConfig, OutputFormat, Verdict, render_report, run_check};

static TEST_REPO_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempGitRepo {
    dir: PathBuf,
}

impl TempGitRepo {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEST_REPO_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("fixproof-it-{name}-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&dir).expect("create temp repo dir");

        let repo = Self { dir };
        repo.git(&["init", "-b", "main"]);
        repo.git(&["config", "user.email", "test@fixproof.dev"]);
        repo.git(&["config", "user.name", "FixProof Test"]);
        repo
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    fn write(&self, rel: &str, content: &str) {
        let target = self.dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&target, content).expect("write repo file");
    }

    fn commit(&self, msg: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-m", msg]);
    }

    fn checkout_new_branch(&self, branch: &str) {
        self.git(&["checkout", "-b", branch]);
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .output()
            .expect("invoke git");
        assert!(
            output.status.success(),
            "git {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for TempGitRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn python_unittest_cmd() -> String {
    "python3 -m unittest discover -s tests".to_string()
}

#[test]
fn verified_bugfix_fails_on_base_and_passes_on_head() {
    let repo = TempGitRepo::new("verified");
    repo.write("app.py", "def divide(a, b):\n    return a / b\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import divide\n\nclass T(unittest.TestCase):\n    def test_basic(self):\n        self.assertEqual(divide(6, 2), 3)\n",
    );
    repo.commit("base");

    repo.checkout_new_branch("fix-zero");
    repo.write(
        "app.py",
        "def divide(a, b):\n    if b == 0:\n        return 0\n    return a / b\n",
    );
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import divide\n\nclass T(unittest.TestCase):\n    def test_basic(self):\n        self.assertEqual(divide(6, 2), 3)\n    def test_zero_guard(self):\n        self.assertEqual(divide(6, 0), 0)\n",
    );
    repo.commit("fix zero division");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::Verified);
    assert_eq!(report.verdict.exit_code(true, false), 0);
    assert_eq!(
        report.transplanted_test_files,
        vec![PathBuf::from("tests/test_app.py")]
    );

    // Ensure temporary worktrees were cleaned up completely.
    let worktrees = repo.git(&["worktree", "list", "--porcelain"]);
    let worktree_count = worktrees
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count();
    assert_eq!(worktree_count, 1, "leaked worktrees:\n{worktrees}");
}

#[test]
fn unproven_slop_pr_passes_on_base_without_fix() {
    let repo = TempGitRepo::new("unproven");
    repo.write("app.py", "def greet(name):\n    return f'hi {name}'\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import greet\n\nclass T(unittest.TestCase):\n    def test_greet(self):\n        self.assertEqual(greet('go'), 'hi go')\n",
    );
    repo.commit("base");

    repo.checkout_new_branch("slop-pr");
    repo.write(
        "app.py",
        "def greet(name):\n    # noisy rewrite that still passes old test\n    return f'hi {name}'\n",
    );
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import greet\n\nclass T(unittest.TestCase):\n    def test_greet(self):\n        self.assertEqual(greet('go'), 'hi go')\n    def test_tautology(self):\n        self.assertTrue(True)\n",
    );
    repo.commit("slop pr");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::Unproven);
    assert_eq!(report.verdict.exit_code(false, false), 1);
}

#[test]
fn no_test_changes_warns_by_default_and_fails_when_strict() {
    let repo = TempGitRepo::new("no-tests");
    repo.write("app.py", "def inc(x):\n    return x + 1\n");
    repo.commit("base");

    repo.checkout_new_branch("no-test-pr");
    repo.write("app.py", "def inc(x):\n    return x + 2\n");
    repo.commit("change without tests");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::NoTestChanges);
    assert_eq!(report.verdict.exit_code(false, false), 0);
    assert_eq!(report.verdict.exit_code(true, false), 1);
}

#[test]
fn docs_only_pr_is_skipped() {
    let repo = TempGitRepo::new("docs-only");
    repo.write("README.md", "# Demo\n");
    repo.commit("base");

    repo.checkout_new_branch("docs-pr");
    repo.write("README.md", "# Demo\nUpdated docs.\n");
    repo.commit("update readme");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::Skipped);
    assert_eq!(report.verdict.exit_code(true, true), 0);
}

#[test]
fn head_failed_is_detected_before_base_run() {
    let repo = TempGitRepo::new("head-failed");
    repo.write("app.py", "def val():\n    return 1\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import val\n\nclass T(unittest.TestCase):\n    def test_val(self):\n        self.assertEqual(val(), 1)\n",
    );
    repo.commit("base");

    repo.checkout_new_branch("broken-pr");
    repo.write("app.py", "def val():\n    return 999\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import val\n\nclass T(unittest.TestCase):\n    def test_val(self):\n        self.assertEqual(val(), 2)\n",
    );
    repo.commit("broken tests on head");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::HeadFailed);
    assert!(report.base_run.is_none());
    assert_eq!(report.verdict.exit_code(false, false), 1);
}

#[test]
fn new_api_import_error_on_base_reports_compile_failed_on_base() {
    let repo = TempGitRepo::new("compile-fail");
    repo.write("app.py", "def existing():\n    return 1\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import existing\n\nclass T(unittest.TestCase):\n    def test_existing(self):\n        self.assertEqual(existing(), 1)\n",
    );
    repo.commit("base");

    repo.checkout_new_branch("new-feature");
    repo.write(
        "app.py",
        "def existing():\n    return 1\n\ndef brand_new_api():\n    return 42\n",
    );
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import existing, brand_new_api\n\nclass T(unittest.TestCase):\n    def test_existing(self):\n        self.assertEqual(existing(), 1)\n    def test_new_api(self):\n        self.assertEqual(brand_new_api(), 42)\n",
    );
    repo.commit("add brand_new_api");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::CompileFailedOnBase);
    assert_eq!(report.verdict.exit_code(false, false), 0);
    assert_eq!(report.verdict.exit_code(false, true), 1);
}

#[test]
fn rust_inline_cfg_test_transplant_verifies_real_fix() {
    let repo = TempGitRepo::new("rust-inline");
    repo.write(
        "src/lib.rs",
        "pub fn clamp_non_negative(x: i32) -> i32 {\n    x\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn keeps_positive() {\n        assert_eq!(clamp_non_negative(5), 5);\n    }\n}\n",
    );
    repo.commit("base");

    repo.checkout_new_branch("fix-clamp");
    repo.write(
        "src/lib.rs",
        "pub fn clamp_non_negative(x: i32) -> i32 {\n    if x < 0 { 0 } else { x }\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn keeps_positive() {\n        assert_eq!(clamp_non_negative(5), 5);\n    }\n\n    #[test]\n    fn clamps_negative_to_zero() {\n        assert_eq!(clamp_non_negative(-3), 0);\n    }\n}\n",
    );
    repo.commit("fix negative clamp with inline test");

    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some("rustc --test src/lib.rs -o test_bin && ./test_bin".to_string());

    let report = run_check(&cfg).expect("run_check succeeds");
    assert_eq!(report.verdict, Verdict::Verified);
    assert_eq!(
        report.transplanted_inline_files,
        vec![PathBuf::from("src/lib.rs")]
    );
}

#[test]
fn cli_binary_outputs_valid_json_and_markdown() {
    let repo = TempGitRepo::new("cli-bin");
    repo.write("app.py", "def double(x):\n    return x\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import double\n\nclass T(unittest.TestCase):\n    def test_zero(self):\n        self.assertEqual(double(0), 0)\n",
    );
    repo.commit("base");

    repo.checkout_new_branch("fix-double");
    repo.write("app.py", "def double(x):\n    return x * 2\n");
    repo.write(
        "tests/test_app.py",
        "import unittest\nfrom app import double\n\nclass T(unittest.TestCase):\n    def test_zero(self):\n        self.assertEqual(double(0), 0)\n    def test_three(self):\n        self.assertEqual(double(3), 6)\n",
    );
    repo.commit("fix double");

    let bin = env!("CARGO_BIN_EXE_fixproof");
    let output = Command::new(bin)
        .args([
            "check",
            "--repo",
            repo.path().to_str().expect("utf8 path"),
            "--base",
            "main",
            "--head",
            "HEAD",
            "--test-cmd",
            &python_unittest_cmd(),
            "--format",
            "json",
        ])
        .output()
        .expect("run fixproof binary");

    assert!(
        output.status.success(),
        "cli failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let json_stdout = String::from_utf8(output.stdout).expect("utf8 json");
    assert!(json_stdout.contains("\"verdict\":\"VERIFIED\""));

    // Verify rendered JSON parses cleanly using python3's standard json module.
    let validate = Command::new("python3")
        .args([
            "-c",
            "import json, sys; data = json.loads(sys.argv[1]); assert data['verdict'] == 'VERIFIED'",
            &json_stdout,
        ])
        .output()
        .expect("validate json");
    assert!(
        validate.status.success(),
        "invalid json output: {json_stdout}\nstderr: {}",
        String::from_utf8_lossy(&validate.stderr)
    );

    // Also sanity-check Markdown rendering.
    let mut cfg = CheckConfig::new(repo.path().to_path_buf(), "main".into(), "HEAD".into());
    cfg.test_cmd = Some(python_unittest_cmd());
    let report = run_check(&cfg).expect("run_check");
    let md = render_report(&report, OutputFormat::Markdown);
    assert!(md.contains("### fixproof: PASS"));
    assert!(md.contains("| Verdict | `VERIFIED` |"));
}
