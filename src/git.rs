use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::classify::ChangeStatus;
use crate::error::FixProofError;

static WORKTREE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct GitRepo {
    root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChangedFile {
    pub status: ChangeStatus,
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
}

/// Isolated detached `git worktree` that always removes itself on drop.
pub struct TempWorktree {
    repo_root: PathBuf,
    path: PathBuf,
}

impl TempWorktree {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorktree {
    fn drop(&mut self) {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&self.repo_root)
            .args(["worktree", "remove", "--force"])
            .arg(&self.path)
            .output();

        if self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

impl GitRepo {
    pub fn discover(start_dir: &Path) -> Result<Self, FixProofError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(start_dir)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(|e| FixProofError::io("failed to invoke git", e))?;

        if !output.status.success() {
            return Err(FixProofError::NotAGitRepo(start_dir.to_path_buf()));
        }

        let root_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if root_str.is_empty() {
            return Err(FixProofError::NotAGitRepo(start_dir.to_path_buf()));
        }

        Ok(Self {
            root: PathBuf::from(root_str),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn rev_parse(&self, rev: &str) -> Result<String, FixProofError> {
        let stdout = self.git_stdout(&["rev-parse", "--verify", rev])?;
        Ok(stdout.trim().to_string())
    }

    pub fn merge_base(&self, base: &str, head: &str) -> Result<String, FixProofError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["merge-base", base, head])
            .output()
            .map_err(|e| FixProofError::io("failed to invoke git merge-base", e))?;

        if !output.status.success() {
            return Err(FixProofError::NoMergeBase {
                base: base.to_string(),
                head: head.to_string(),
            });
        }

        let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if sha.is_empty() {
            return Err(FixProofError::NoMergeBase {
                base: base.to_string(),
                head: head.to_string(),
            });
        }
        Ok(sha)
    }

    /// Returns files changed between `base_commit` and `head_commit` using NUL-delimited output.
    pub fn changed_files(
        &self,
        base_commit: &str,
        head_commit: &str,
    ) -> Result<Vec<RawChangedFile>, FixProofError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["diff", "--name-status", "-z", base_commit, head_commit])
            .output()
            .map_err(|e| FixProofError::io("failed to invoke git diff", e))?;

        if !output.status.success() {
            return Err(FixProofError::GitCommand {
                args: format!("diff --name-status -z {base_commit} {head_commit}"),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }

        parse_name_status_z(&output.stdout)
    }

    /// Reads file bytes at a specific git revision. Returns `Ok(None)` if the file does not exist at `rev`.
    pub fn show_file_optional(
        &self,
        rev: &str,
        rel_path: &Path,
    ) -> Result<Option<Vec<u8>>, FixProofError> {
        let spec = format!("{rev}:{}", rel_path.to_string_lossy().replace('\\', "/"));
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["show", &spec])
            .output()
            .map_err(|e| FixProofError::io(format!("failed to invoke git show {spec}"), e))?;

        if output.status.success() {
            Ok(Some(output.stdout))
        } else {
            Ok(None)
        }
    }

    /// Creates a detached temporary worktree checked out at `commit`.
    pub fn create_temp_worktree(
        &self,
        label: &str,
        commit: &str,
    ) -> Result<TempWorktree, FixProofError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = WORKTREE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();

        let dir = std::env::temp_dir().join(format!("fixproof-{label}-{pid}-{nanos}-{seq}"));
        let dir_str = dir.to_string_lossy().into_owned();

        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["worktree", "add", "--detach", &dir_str, commit])
            .output()
            .map_err(|e| FixProofError::io("failed to invoke git worktree add", e))?;

        if !output.status.success() {
            return Err(FixProofError::GitCommand {
                args: format!("worktree add --detach {dir_str} {commit}"),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }

        Ok(TempWorktree {
            repo_root: self.root.clone(),
            path: dir,
        })
    }

    fn git_stdout(&self, args: &[&str]) -> Result<String, FixProofError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .output()
            .map_err(|e| FixProofError::io(format!("failed to invoke git {}", args.join(" ")), e))?;

        if !output.status.success() {
            return Err(FixProofError::GitCommand {
                args: args.join(" "),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

fn parse_name_status_z(bytes: &[u8]) -> Result<Vec<RawChangedFile>, FixProofError> {
    let mut entries = Vec::new();
    let mut parts = bytes.split(|&b| b == 0).filter(|s| !s.is_empty());

    while let Some(status_raw) = parts.next() {
        let status_str = String::from_utf8_lossy(status_raw);
        let code = status_str.chars().next().ok_or_else(|| {
            FixProofError::GitCommand {
                args: "diff --name-status -z".to_string(),
                stderr: "empty status token in git diff output".to_string(),
            }
        })?;

        match code {
            'A' => {
                let path = next_path(&mut parts)?;
                entries.push(RawChangedFile {
                    status: ChangeStatus::Added,
                    path,
                    old_path: None,
                });
            }
            'D' => {
                let path = next_path(&mut parts)?;
                entries.push(RawChangedFile {
                    status: ChangeStatus::Deleted,
                    path,
                    old_path: None,
                });
            }
            'R' => {
                let old_path = next_path(&mut parts)?;
                let new_path = next_path(&mut parts)?;
                entries.push(RawChangedFile {
                    status: ChangeStatus::Renamed,
                    path: new_path,
                    old_path: Some(old_path),
                });
            }
            'C' => {
                let old_path = next_path(&mut parts)?;
                let new_path = next_path(&mut parts)?;
                entries.push(RawChangedFile {
                    status: ChangeStatus::Copied,
                    path: new_path,
                    old_path: Some(old_path),
                });
            }
            _ => {
                let path = next_path(&mut parts)?;
                entries.push(RawChangedFile {
                    status: ChangeStatus::Modified,
                    path,
                    old_path: None,
                });
            }
        }
    }

    Ok(entries)
}

fn next_path<'a, I: Iterator<Item = &'a [u8]>>(parts: &mut I) -> Result<PathBuf, FixProofError> {
    let raw = parts.next().ok_or_else(|| FixProofError::GitCommand {
        args: "diff --name-status -z".to_string(),
        stderr: "unexpected end of git diff --name-status -z output".to_string(),
    })?;
    Ok(PathBuf::from(String::from_utf8_lossy(raw).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nul_delimited_diff_statuses() {
        let raw = b"A\0tests/new_test.rs\0M\0src/lib.rs\0D\0tests/old_test.rs\0R100\0a.rs\0b.rs\0";
        let parsed = parse_name_status_z(raw).expect("valid diff output");
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].status, ChangeStatus::Added);
        assert_eq!(parsed[0].path, PathBuf::from("tests/new_test.rs"));
        assert_eq!(parsed[1].status, ChangeStatus::Modified);
        assert_eq!(parsed[2].status, ChangeStatus::Deleted);
        assert_eq!(parsed[3].status, ChangeStatus::Renamed);
        assert_eq!(parsed[3].old_path, Some(PathBuf::from("a.rs")));
        assert_eq!(parsed[3].path, PathBuf::from("b.rs"));
    }
}
