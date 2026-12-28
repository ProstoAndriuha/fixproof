use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::FixProofError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    TestFailure,
    CompileError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    Passed {
        duration_ms: u64,
        stdout: String,
        stderr: String,
    },
    Failed {
        exit_code: Option<i32>,
        kind: FailureKind,
        duration_ms: u64,
        stdout: String,
        stderr: String,
    },
    TimedOut {
        timeout_secs: u64,
        stdout: String,
        stderr: String,
    },
}

impl RunOutcome {
    pub fn duration_ms(&self) -> u64 {
        match self {
            Self::Passed { duration_ms, .. } | Self::Failed { duration_ms, .. } => *duration_ms,
            Self::TimedOut { timeout_secs, .. } => timeout_secs.saturating_mul(1000),
        }
    }

    pub fn combined_excerpt(&self, max_lines: usize) -> String {
        let (stdout, stderr) = match self {
            Self::Passed { stdout, stderr, .. }
            | Self::Failed { stdout, stderr, .. }
            | Self::TimedOut { stdout, stderr, .. } => (stdout, stderr),
        };

        let mut lines: Vec<&str> = Vec::new();
        for line in stderr.lines() {
            if !line.trim().is_empty() {
                lines.push(line);
            }
        }
        for line in stdout.lines() {
            if !line.trim().is_empty() {
                lines.push(line);
            }
        }

        if lines.len() <= max_lines {
            lines.join("\n")
        } else {
            lines[lines.len() - max_lines..].join("\n")
        }
    }
}

pub fn run_shell_command(
    cmd: &str,
    workdir: &Path,
    timeout: Duration,
    shared_cargo_target: Option<&Path>,
) -> Result<RunOutcome, FixProofError> {
    let mut command = build_shell_command(cmd);
    command
        .current_dir(workdir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(target_dir) = shared_cargo_target
        && std::env::var_os("CARGO_TARGET_DIR").is_none()
    {
        command.env("CARGO_TARGET_DIR", target_dir);
    }

    let start = Instant::now();
    let mut child = command.spawn().map_err(|source| FixProofError::CommandSpawn {
        cmd: cmd.to_string(),
        source,
    })?;

    let stdout_handle = child.stdout.take().map(spawn_reader);
    let stderr_handle = child.stderr.take().map(spawn_reader);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(source) => {
                let _ = child.kill();
                return Err(FixProofError::io("failed waiting for child process", source));
            }
        }
    };

    let stdout = join_reader(stdout_handle);
    let stderr = join_reader(stderr_handle);
    let duration_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    let Some(status) = status else {
        return Ok(RunOutcome::TimedOut {
            timeout_secs: timeout.as_secs(),
            stdout,
            stderr,
        });
    };

    if status.success() {
        return Ok(RunOutcome::Passed {
            duration_ms,
            stdout,
            stderr,
        });
    }

    let kind = classify_failure(&stdout, &stderr);
    Ok(RunOutcome::Failed {
        exit_code: status.code(),
        kind,
        duration_ms,
        stdout,
        stderr,
    })
}

#[cfg(not(windows))]
fn build_shell_command(cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", cmd]);
    c
}

#[cfg(windows)]
fn build_shell_command(cmd: &str) -> Command {
    let mut c = Command::new("cmd");
    c.args(["/C", cmd]);
    c
}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn join_reader(handle: Option<thread::JoinHandle<String>>) -> String {
    handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default()
}

/// Heuristic classifier separating compile/import errors from runtime test assertion failures.
pub fn classify_failure(stdout: &str, stderr: &str) -> FailureKind {
    let combined = format!("{stderr}\n{stdout}");

    // Unambiguous runtime assertion / test execution markers.
    let runtime_test_markers = [
        "test result: FAILED",
        "--- FAIL:",
        "AssertionError",
        "assertion `left == right` failed",
        "assertion failed:",
        "panicked at",
    ];
    if runtime_test_markers.iter().any(|m| combined.contains(m)) {
        return FailureKind::TestFailure;
    }

    // Strong indicators of compile / link / import failure (e.g., testing a brand-new API).
    let compile_markers = [
        "could not compile",
        "error[E",
        "[build failed]",
        "[setup failed]",
        "undefined:",
        "SyntaxError:",
        "ImportError:",
        "ModuleNotFoundError:",
        "cannot find symbol",
        "error TS",
        "Cannot find module",
        "compilation failed",
    ];
    if compile_markers.iter().any(|m| combined.contains(m)) {
        return FailureKind::CompileError;
    }

    FailureKind::TestFailure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_compile_error_from_test_failure() {
        let cases = [
            (
                "test result: FAILED. 0 passed; 1 failed;",
                "",
                FailureKind::TestFailure,
            ),
            (
                "",
                "error[E0425]: cannot find function `new_api` in this scope\nerror: could not compile `demo`",
                FailureKind::CompileError,
            ),
            (
                "--- FAIL: TestParser (0.00s)",
                "",
                FailureKind::TestFailure,
            ),
            (
                "# example.com/pkg [example.com/pkg.test]\n./foo_test.go:12:5: undefined: NewHelper\nFAIL\texample.com/pkg [build failed]",
                "",
                FailureKind::CompileError,
            ),
            (
                "ERROR collecting tests/test_new.py\nImportError: cannot import name 'Widget' from 'app'",
                "",
                FailureKind::CompileError,
            ),
            (
                "E   AssertionError: assert 4 == 5",
                "",
                FailureKind::TestFailure,
            ),
        ];

        for (stdout, stderr, expected) in cases {
            assert_eq!(
                classify_failure(stdout, stderr),
                expected,
                "stdout={stdout:?} stderr={stderr:?}"
            );
        }
    }
}
