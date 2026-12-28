use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::classify::{
    ChangeStatus, ChangedFile, Classifier, FileRole, contains_rust_inline_test_marker,
    detect_test_command, split_rust_inline_tests,
};
use crate::error::FixProofError;
use crate::git::GitRepo;
use crate::runner::{FailureKind, RunOutcome, run_shell_command};

#[derive(Debug, Clone)]
pub struct CheckConfig {
    pub repo_path: PathBuf,
    pub base_ref: String,
    pub head_ref: String,
    pub test_cmd: Option<String>,
    pub build_cmd: Option<String>,
    pub extra_test_globs: Vec<String>,
    pub extra_ignore_globs: Vec<String>,
    pub timeout: Duration,
    pub strict: bool,
    pub fail_on_compile_error: bool,
}

impl CheckConfig {
    pub fn new(repo_path: PathBuf, base_ref: String, head_ref: String) -> Self {
        Self {
            repo_path,
            base_ref,
            head_ref,
            test_cmd: None,
            build_cmd: None,
            extra_test_globs: Vec::new(),
            extra_ignore_globs: Vec::new(),
            timeout: Duration::from_secs(300),
            strict: false,
            fail_on_compile_error: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Head,
    BaseBuild,
    BaseWithPrTests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Tests pass on `head` AND fail at runtime when transplanted onto `base`.
    Verified,
    /// Tests pass on BOTH `head` and `base + PR tests` (tests do not prove the fix).
    Unproven,
    /// Tests fail on `head` itself.
    HeadFailed,
    /// PR tests fail to compile against `base` (likely new API/feature rather than a regression fix).
    CompileFailedOnBase,
    /// Production files changed, but no test changes were found.
    NoTestChanges,
    /// Inline tests changed inside source files, but could not be cleanly isolated onto `base`.
    InlineTestsUnisolated,
    /// Only docs, CI, or ignored metadata files changed.
    Skipped,
    /// Test or build command exceeded the configured timeout.
    TimedOut { stage: Stage },
}

impl Verdict {
    pub fn code_str(self) -> &'static str {
        match self {
            Self::Verified => "VERIFIED",
            Self::Unproven => "UNPROVEN",
            Self::HeadFailed => "HEAD_FAILED",
            Self::CompileFailedOnBase => "COMPILE_FAILED_ON_BASE",
            Self::NoTestChanges => "NO_TEST_CHANGES",
            Self::InlineTestsUnisolated => "INLINE_TESTS_UNISOLATED",
            Self::Skipped => "SKIPPED",
            Self::TimedOut { .. } => "TIMED_OUT",
        }
    }

    pub fn exit_code(self, strict: bool, fail_on_compile_error: bool) -> i32 {
        match self {
            Self::Verified | Self::Skipped => 0,
            Self::Unproven | Self::HeadFailed => 1,
            Self::CompileFailedOnBase => i32::from(fail_on_compile_error),
            Self::NoTestChanges | Self::InlineTestsUnisolated => i32::from(strict),
            Self::TimedOut { .. } => 2,
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Verified => {
                "PR tests fail on base without the fix and pass on head with the fix."
            }
            Self::Unproven => {
                "PR tests ALREADY PASS on base without the production changes. The tests do not reproduce the bug or prove the fix."
            }
            Self::HeadFailed => {
                "Test suite fails on head. Fix failing tests before running Proof-of-Fix."
            }
            Self::CompileFailedOnBase => {
                "PR tests do not compile against base. This typically indicates a new public API or feature rather than a bugfix to existing behavior."
            }
            Self::NoTestChanges => {
                "Production code changed without any added or modified tests."
            }
            Self::InlineTestsUnisolated => {
                "Inline tests were modified inside source files that could not be cleanly split onto base."
            }
            Self::Skipped => {
                "Only documentation or metadata files changed; Proof-of-Fix check skipped."
            }
            Self::TimedOut { stage } => match stage {
                Stage::Head => "Test command timed out while running on head.",
                Stage::BaseBuild => "Build command timed out while verifying base with PR tests.",
                Stage::BaseWithPrTests => {
                    "Test command timed out while running PR tests against base."
                }
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct CheckReport {
    pub base_ref: String,
    pub head_ref: String,
    pub merge_base: String,
    pub head_commit: String,
    pub test_cmd: String,
    pub changed_files: Vec<ChangedFile>,
    pub transplanted_test_files: Vec<PathBuf>,
    pub transplanted_inline_files: Vec<PathBuf>,
    pub unisolated_inline_files: Vec<PathBuf>,
    pub head_run: Option<RunOutcome>,
    pub base_run: Option<RunOutcome>,
    pub verdict: Verdict,
}

pub fn run_check(config: &CheckConfig) -> Result<CheckReport, FixProofError> {
    let repo = GitRepo::discover(&config.repo_path)?;
    let head_commit = repo.rev_parse(&config.head_ref)?;
    let merge_base = repo.merge_base(&config.base_ref, &head_commit)?;

    let test_cmd = match &config.test_cmd {
        Some(cmd) if !cmd.trim().is_empty() => cmd.clone(),
        _ => detect_test_command(repo.root())
            .ok_or_else(|| FixProofError::NoTestCommand(repo.root().to_path_buf()))?,
    };

    let classifier = Classifier::new(
        config.extra_test_globs.clone(),
        config.extra_ignore_globs.clone(),
    );

    let raw_changes = repo.changed_files(&merge_base, &head_commit)?;
    let changed_files: Vec<ChangedFile> = raw_changes
        .into_iter()
        .map(|raw| {
            let role = classifier.classify(&raw.path);
            ChangedFile {
                status: raw.status,
                path: raw.path,
                old_path: raw.old_path,
                role,
            }
        })
        .collect();

    let test_files: Vec<&ChangedFile> = changed_files
        .iter()
        .filter(|f| f.role == FileRole::Test)
        .collect();
    let source_files: Vec<&ChangedFile> = changed_files
        .iter()
        .filter(|f| f.role == FileRole::Source)
        .collect();

    // Docs/meta-only or empty diff -> gracefully skip.
    if test_files.is_empty() && source_files.is_empty() {
        return Ok(CheckReport {
            base_ref: config.base_ref.clone(),
            head_ref: config.head_ref.clone(),
            merge_base,
            head_commit,
            test_cmd,
            changed_files,
            transplanted_test_files: Vec::new(),
            transplanted_inline_files: Vec::new(),
            unisolated_inline_files: Vec::new(),
            head_run: None,
            base_run: None,
            verdict: Verdict::Skipped,
        });
    }

    // Inspect Rust source files for inline `#[cfg(test)]` tail-module changes.
    let inline_plan = plan_inline_rust_transplants(&repo, &merge_base, &head_commit, &source_files)?;

    // No test files AND no inline tests -> report NoTestChanges without wasting CI minutes.
    if test_files.is_empty()
        && inline_plan.transplants.is_empty()
        && inline_plan.unisolated.is_empty()
    {
        return Ok(CheckReport {
            base_ref: config.base_ref.clone(),
            head_ref: config.head_ref.clone(),
            merge_base,
            head_commit,
            test_cmd,
            changed_files,
            transplanted_test_files: Vec::new(),
            transplanted_inline_files: Vec::new(),
            unisolated_inline_files: Vec::new(),
            head_run: None,
            base_run: None,
            verdict: Verdict::NoTestChanges,
        });
    }

    if test_files.is_empty()
        && inline_plan.transplants.is_empty()
        && !inline_plan.unisolated.is_empty()
    {
        return Ok(CheckReport {
            base_ref: config.base_ref.clone(),
            head_ref: config.head_ref.clone(),
            merge_base,
            head_commit,
            test_cmd,
            changed_files,
            transplanted_test_files: Vec::new(),
            transplanted_inline_files: Vec::new(),
            unisolated_inline_files: inline_plan.unisolated,
            head_run: None,
            base_run: None,
            verdict: Verdict::InlineTestsUnisolated,
        });
    }

    let shared_cargo_target = if repo.root().join("Cargo.toml").is_file() {
        Some(repo.root().join("target"))
    } else {
        None
    };

    // Step 1: Run tests on clean detached `head` worktree.
    let head_wt = repo.create_temp_worktree("head", &head_commit)?;
    let head_run = run_shell_command(
        &test_cmd,
        head_wt.path(),
        config.timeout,
        shared_cargo_target.as_deref(),
    )?;
    drop(head_wt);

    match &head_run {
        RunOutcome::TimedOut { .. } => {
            return Ok(CheckReport {
                base_ref: config.base_ref.clone(),
                head_ref: config.head_ref.clone(),
                merge_base,
                head_commit,
                test_cmd,
                changed_files,
                transplanted_test_files: Vec::new(),
                transplanted_inline_files: Vec::new(),
                unisolated_inline_files: inline_plan.unisolated,
                head_run: Some(head_run),
                base_run: None,
                verdict: Verdict::TimedOut { stage: Stage::Head },
            });
        }
        RunOutcome::Failed { .. } => {
            return Ok(CheckReport {
                base_ref: config.base_ref.clone(),
                head_ref: config.head_ref.clone(),
                merge_base,
                head_commit,
                test_cmd,
                changed_files,
                transplanted_test_files: Vec::new(),
                transplanted_inline_files: Vec::new(),
                unisolated_inline_files: inline_plan.unisolated,
                head_run: Some(head_run),
                base_run: None,
                verdict: Verdict::HeadFailed,
            });
        }
        RunOutcome::Passed { .. } => {}
    }

    // Step 2: Create detached `base` worktree and transplant ONLY test changes from `head`.
    let base_wt = repo.create_temp_worktree("base", &merge_base)?;
    let transplanted_test_files =
        apply_test_files(&repo, &head_commit, base_wt.path(), &test_files)?;
    let transplanted_inline_files =
        apply_inline_transplants(base_wt.path(), &inline_plan.transplants)?;

    // Optional explicit build check for 100% deterministic compile-vs-test classification.
    if let Some(build_cmd) = &config.build_cmd {
        let build_run = run_shell_command(
            build_cmd,
            base_wt.path(),
            config.timeout,
            shared_cargo_target.as_deref(),
        )?;
        match build_run {
            RunOutcome::Passed { .. } => {}
            RunOutcome::TimedOut { .. } => {
                return Ok(CheckReport {
                    base_ref: config.base_ref.clone(),
                    head_ref: config.head_ref.clone(),
                    merge_base,
                    head_commit,
                    test_cmd,
                    changed_files,
                    transplanted_test_files,
                    transplanted_inline_files,
                    unisolated_inline_files: inline_plan.unisolated,
                    head_run: Some(head_run),
                    base_run: Some(build_run),
                    verdict: Verdict::TimedOut {
                        stage: Stage::BaseBuild,
                    },
                });
            }
            RunOutcome::Failed { .. } => {
                return Ok(CheckReport {
                    base_ref: config.base_ref.clone(),
                    head_ref: config.head_ref.clone(),
                    merge_base,
                    head_commit,
                    test_cmd,
                    changed_files,
                    transplanted_test_files,
                    transplanted_inline_files,
                    unisolated_inline_files: inline_plan.unisolated,
                    head_run: Some(head_run),
                    base_run: Some(build_run),
                    verdict: Verdict::CompileFailedOnBase,
                });
            }
        }
    }

    let base_run = run_shell_command(
        &test_cmd,
        base_wt.path(),
        config.timeout,
        shared_cargo_target.as_deref(),
    )?;
    drop(base_wt);

    let verdict = match &base_run {
        RunOutcome::Passed { .. } => Verdict::Unproven,
        RunOutcome::Failed { kind, .. } => match kind {
            FailureKind::TestFailure => Verdict::Verified,
            FailureKind::CompileError => Verdict::CompileFailedOnBase,
        },
        RunOutcome::TimedOut { .. } => Verdict::TimedOut {
            stage: Stage::BaseWithPrTests,
        },
    };

    Ok(CheckReport {
        base_ref: config.base_ref.clone(),
        head_ref: config.head_ref.clone(),
        merge_base,
        head_commit,
        test_cmd,
        changed_files,
        transplanted_test_files,
        transplanted_inline_files,
        unisolated_inline_files: inline_plan.unisolated,
        head_run: Some(head_run),
        base_run: Some(base_run),
        verdict,
    })
}

struct InlineTransplant {
    path: PathBuf,
    merged_content: String,
}

struct InlinePlan {
    transplants: Vec<InlineTransplant>,
    unisolated: Vec<PathBuf>,
}

fn plan_inline_rust_transplants(
    repo: &GitRepo,
    merge_base: &str,
    head_commit: &str,
    source_files: &[&ChangedFile],
) -> Result<InlinePlan, FixProofError> {
    let mut transplants = Vec::new();
    let mut unisolated = Vec::new();

    for file in source_files {
        if file.path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        if matches!(file.status, ChangeStatus::Deleted) {
            continue;
        }

        let Some(head_bytes) = repo.show_file_optional(head_commit, &file.path)? else {
            continue;
        };
        let Ok(head_text) = String::from_utf8(head_bytes) else {
            continue;
        };

        if !contains_rust_inline_test_marker(&head_text) {
            continue;
        }

        let base_bytes = repo.show_file_optional(merge_base, &file.path)?;
        let Some(base_bytes) = base_bytes else {
            // Brand-new Rust source file with inline tests cannot be transplanted onto base
            // without also bringing its new production code.
            unisolated.push(file.path.clone());
            continue;
        };
        let Ok(base_text) = String::from_utf8(base_bytes) else {
            continue;
        };

        let Some((_, head_tests)) = split_rust_inline_tests(&head_text) else {
            unisolated.push(file.path.clone());
            continue;
        };

        let (base_prod, base_tests_opt) = match split_rust_inline_tests(&base_text) {
            Some((bp, bt)) => (bp, Some(bt)),
            None if contains_rust_inline_test_marker(&base_text) => {
                unisolated.push(file.path.clone());
                continue;
            }
            None => (base_text.as_str(), None),
        };

        // Only transplant if the inline test section actually changed.
        if base_tests_opt == Some(head_tests) {
            continue;
        }

        let mut merged = String::with_capacity(base_prod.len() + head_tests.len() + 2);
        merged.push_str(base_prod);
        if !merged.ends_with('\n') && !merged.is_empty() {
            merged.push('\n');
        }
        merged.push_str(head_tests);

        transplants.push(InlineTransplant {
            path: file.path.clone(),
            merged_content: merged,
        });
    }

    Ok(InlinePlan {
        transplants,
        unisolated,
    })
}

fn apply_test_files(
    repo: &GitRepo,
    head_commit: &str,
    worktree_root: &Path,
    test_files: &[&ChangedFile],
) -> Result<Vec<PathBuf>, FixProofError> {
    let mut applied = Vec::new();

    for file in test_files {
        match file.status {
            ChangeStatus::Deleted => {
                let target = worktree_root.join(&file.path);
                if target.exists() {
                    fs::remove_file(&target).map_err(|e| {
                        FixProofError::io(
                            format!("failed to remove deleted test file {}", target.display()),
                            e,
                        )
                    })?;
                }
                applied.push(file.path.clone());
            }
            ChangeStatus::Renamed => {
                if let Some(old_path) = &file.old_path {
                    let old_target = worktree_root.join(old_path);
                    if old_target.exists() {
                        fs::remove_file(&old_target).map_err(|e| {
                            FixProofError::io(
                                format!("failed to remove renamed test file {}", old_target.display()),
                                e,
                            )
                        })?;
                    }
                }
                write_blob_from_head(repo, head_commit, worktree_root, &file.path)?;
                applied.push(file.path.clone());
            }
            ChangeStatus::Added | ChangeStatus::Modified | ChangeStatus::Copied => {
                write_blob_from_head(repo, head_commit, worktree_root, &file.path)?;
                applied.push(file.path.clone());
            }
        }
    }

    Ok(applied)
}

fn write_blob_from_head(
    repo: &GitRepo,
    head_commit: &str,
    worktree_root: &Path,
    rel_path: &Path,
) -> Result<(), FixProofError> {
    let Some(bytes) = repo.show_file_optional(head_commit, rel_path)? else {
        return Ok(());
    };
    let target = worktree_root.join(rel_path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            FixProofError::io(
                format!("failed to create directory {}", parent.display()),
                e,
            )
        })?;
    }
    fs::write(&target, bytes).map_err(|e| {
        FixProofError::io(
            format!("failed to write transplanted test file {}", target.display()),
            e,
        )
    })
}

fn apply_inline_transplants(
    worktree_root: &Path,
    transplants: &[InlineTransplant],
) -> Result<Vec<PathBuf>, FixProofError> {
    let mut applied = Vec::new();
    for item in transplants {
        let target = worktree_root.join(&item.path);
        fs::write(&target, &item.merged_content).map_err(|e| {
            FixProofError::io(
                format!("failed to write inline-test transplant {}", target.display()),
                e,
            )
        })?;
        applied.push(item.path.clone());
    }
    Ok(applied)
}
