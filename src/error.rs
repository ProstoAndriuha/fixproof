use std::fmt;
use std::path::PathBuf;

#[derive(Debug)]
pub enum FixProofError {
    InvalidArgs(String),
    NotAGitRepo(PathBuf),
    GitCommand {
        args: String,
        stderr: String,
    },
    NoMergeBase {
        base: String,
        head: String,
    },
    NoTestCommand(PathBuf),
    CommandSpawn {
        cmd: String,
        source: std::io::Error,
    },
    Io {
        context: String,
        source: std::io::Error,
    },
}

impl FixProofError {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

impl fmt::Display for FixProofError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgs(msg) => write!(f, "invalid arguments: {msg}"),
            Self::NotAGitRepo(path) => {
                write!(f, "not inside a git repository: {}", path.display())
            }
            Self::GitCommand { args, stderr } => {
                let detail = stderr.trim();
                if detail.is_empty() {
                    write!(f, "git {args} failed")
                } else {
                    write!(f, "git {args} failed: {detail}")
                }
            }
            Self::NoMergeBase { base, head } => {
                write!(f, "cannot determine merge-base between '{base}' and '{head}'")
            }
            Self::NoTestCommand(repo) => write!(
                f,
                "could not auto-detect a test command in {}; pass --test-cmd explicitly",
                repo.display()
            ),
            Self::CommandSpawn { cmd, source } => {
                write!(f, "failed to run command '{cmd}': {source}")
            }
            Self::Io { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for FixProofError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::CommandSpawn { source, .. } | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
