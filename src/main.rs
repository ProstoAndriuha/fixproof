use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use fixproof::{CheckConfig, FixProofError, OutputFormat, render_report, run_check};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const WORKFLOW_TEMPLATE: &str = r#"name: Proof-of-Fix Gate

on:
  pull_request:

jobs:
  fixproof:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - name: Run fixproof
        uses: ProstoAndriuha/fixproof@v0.2.0
        with:
          base: origin/${{ github.base_ref }}
          head: HEAD
          strict: "false"
"#;

enum CommandAction {
    Help,
    Version,
    Init {
        output: PathBuf,
        force: bool,
    },
    Check {
        config: CheckConfig,
        format: OutputFormat,
        github_summary: bool,
    },
}

fn main() -> ExitCode {
    match run_cli(env::args().skip(1)) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn run_cli<I: IntoIterator<Item = String>>(args: I) -> Result<i32, FixProofError> {
    match parse_args(args)? {
        CommandAction::Help => {
            print_help();
            Ok(0)
        }
        CommandAction::Version => {
            println!("fixproof {VERSION}");
            Ok(0)
        }
        CommandAction::Init { output, force } => {
            if output.exists() && !force {
                return Err(FixProofError::InvalidArgs(format!(
                    "{} already exists (pass --force to overwrite)",
                    output.display()
                )));
            }
            if let Some(parent) = output.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| {
                    FixProofError::io(format!("failed to create {}", parent.display()), e)
                })?;
            }
            fs::write(&output, WORKFLOW_TEMPLATE).map_err(|e| {
                FixProofError::io(format!("failed to write {}", output.display()), e)
            })?;
            println!("created {}", output.display());
            Ok(0)
        }
        CommandAction::Check {
            config,
            format,
            github_summary,
        } => {
            let report = run_check(&config)?;
            let rendered = render_report(&report, format);
            print!("{rendered}");

            if github_summary
                && let Ok(summary_path) = env::var("GITHUB_STEP_SUMMARY")
                && !summary_path.trim().is_empty()
            {
                let md = render_report(&report, OutputFormat::Markdown);
                let mut file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&summary_path)
                    .map_err(|e| {
                        FixProofError::io(format!("failed to open {summary_path}"), e)
                    })?;
                writeln!(file, "\n{md}").map_err(|e| {
                    FixProofError::io(format!("failed to write {summary_path}"), e)
                })?;
            }

            Ok(report
                .verdict
                .exit_code(config.strict, config.fail_on_compile_error))
        }
    }
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CommandAction, FixProofError> {
    let mut iter = args.into_iter().peekable();
    let Some(first) = iter.peek() else {
        return Ok(CommandAction::Help);
    };

    match first.as_str() {
        "-h" | "--help" | "help" => return Ok(CommandAction::Help),
        "-V" | "--version" | "version" => return Ok(CommandAction::Version),
        "init" => {
            iter.next();
            return parse_init_args(iter);
        }
        "check" => {
            iter.next();
        }
        _ => {}
    }

    let mut config = CheckConfig::new(
        PathBuf::from("."),
        "HEAD~1".to_string(),
        "HEAD".to_string(),
    );
    let mut format = OutputFormat::Text;
    let mut github_summary = false;

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "-h" | "--help" => return Ok(CommandAction::Help),
            "-V" | "--version" => return Ok(CommandAction::Version),
            "--repo" => {
                config.repo_path = PathBuf::from(next_value(&mut iter, "--repo")?);
            }
            "--base" => {
                config.base_ref = next_value(&mut iter, "--base")?;
            }
            "--head" => {
                config.head_ref = next_value(&mut iter, "--head")?;
            }
            "--test-cmd" => {
                config.test_cmd = Some(next_value(&mut iter, "--test-cmd")?);
            }
            "--build-cmd" => {
                config.build_cmd = Some(next_value(&mut iter, "--build-cmd")?);
            }
            "--test-glob" => {
                config
                    .extra_test_globs
                    .push(next_value(&mut iter, "--test-glob")?);
            }
            "--ignore-glob" => {
                config
                    .extra_ignore_globs
                    .push(next_value(&mut iter, "--ignore-glob")?);
            }
            "--timeout" => {
                let raw = next_value(&mut iter, "--timeout")?;
                let secs: u64 = raw.parse().map_err(|_| {
                    FixProofError::InvalidArgs(format!("--timeout expects integer seconds, got '{raw}'"))
                })?;
                if secs == 0 {
                    return Err(FixProofError::InvalidArgs(
                        "--timeout must be greater than 0".to_string(),
                    ));
                }
                config.timeout = Duration::from_secs(secs);
            }
            "--format" => {
                let raw = next_value(&mut iter, "--format")?;
                format = OutputFormat::parse(&raw).ok_or_else(|| {
                    FixProofError::InvalidArgs(format!(
                        "--format must be one of text|json|markdown, got '{raw}'"
                    ))
                })?;
            }
            "--strict" => {
                config.strict = true;
            }
            "--fail-on-compile-error" => {
                config.fail_on_compile_error = true;
            }
            "--github-summary" => {
                github_summary = true;
            }
            unknown => {
                return Err(FixProofError::InvalidArgs(format!(
                    "unknown option '{unknown}' (run with --help)"
                )));
            }
        }
    }

    Ok(CommandAction::Check {
        config,
        format,
        github_summary,
    })
}

fn parse_init_args<I: Iterator<Item = String>>(
    mut iter: I,
) -> Result<CommandAction, FixProofError> {
    let mut output = PathBuf::from(".github/workflows/fixproof.yml");
    let mut force = false;

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "-h" | "--help" => return Ok(CommandAction::Help),
            "--output" => {
                output = PathBuf::from(next_value(&mut iter, "--output")?);
            }
            "--force" => {
                force = true;
            }
            unknown => {
                return Err(FixProofError::InvalidArgs(format!(
                    "unknown option '{unknown}' for init"
                )));
            }
        }
    }

    Ok(CommandAction::Init { output, force })
}

fn next_value<I: Iterator<Item = String>>(
    iter: &mut I,
    flag: &str,
) -> Result<String, FixProofError> {
    iter.next()
        .ok_or_else(|| FixProofError::InvalidArgs(format!("missing value for {flag}")))
}

fn print_help() {
    println!(
        "\
fixproof {VERSION} — Proof-of-Fix gate for pull requests

USAGE:
  fixproof check [OPTIONS]
  fixproof init [--output <path>] [--force]

OPTIONS (check):
  --repo <path>              Path to git repository (default: .)
  --base <ref>               Base git ref to test against (default: HEAD~1)
  --head <ref>               Head git ref containing the PR (default: HEAD)
  --test-cmd <cmd>           Test command to run (auto-detected if omitted)
  --build-cmd <cmd>          Optional build command to separate compile errors from test failures
  --test-glob <glob>         Additional glob pattern treated as test file (repeatable)
  --ignore-glob <glob>       Additional glob pattern treated as docs/metadata (repeatable)
  --timeout <secs>           Command timeout in seconds (default: 300)
  --format <fmt>             Output format: text | json | markdown (default: text)
  --strict                   Exit non-zero when source changes have no isolated tests
  --fail-on-compile-error    Exit non-zero if PR tests fail to compile against base
  --github-summary           Append Markdown summary to $GITHUB_STEP_SUMMARY
  -h, --help                 Show this help
  -V, --version              Show version

EXIT CODES:
  0  VERIFIED, SKIPPED, or non-strict warning
  1  UNPROVEN (tests pass without fix), HEAD_FAILED, or strict failure
  2  CLI/git error or command timeout"
    );
}
