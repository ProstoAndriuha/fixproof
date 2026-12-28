use std::fmt::Write as _;

use crate::classify::FileRole;
use crate::engine::{CheckReport, Verdict};
use crate::runner::RunOutcome;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
    Markdown,
}

impl OutputFormat {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            "markdown" | "md" => Some(Self::Markdown),
            _ => None,
        }
    }
}

pub fn render_report(report: &CheckReport, format: OutputFormat) -> String {
    match format {
        OutputFormat::Text => render_text(report),
        OutputFormat::Json => render_json(report),
        OutputFormat::Markdown => render_markdown(report),
    }
}

fn render_text(report: &CheckReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "fixproof: {}", report.verdict.code_str());
    let _ = writeln!(out, "  reason:     {}", report.verdict.explanation());
    let _ = writeln!(
        out,
        "  range:      {} ({}) .. {} ({})",
        report.base_ref,
        short_sha(&report.merge_base),
        report.head_ref,
        short_sha(&report.head_commit)
    );
    let _ = writeln!(out, "  test cmd:   {}", report.test_cmd);

    let source_count = report
        .changed_files
        .iter()
        .filter(|f| f.role == FileRole::Source)
        .count();
    let test_count = report
        .changed_files
        .iter()
        .filter(|f| f.role == FileRole::Test)
        .count();
    let docs_count = report
        .changed_files
        .iter()
        .filter(|f| f.role == FileRole::DocsOrMeta)
        .count();

    let _ = writeln!(
        out,
        "  changed:    {source_count} source, {test_count} test, {docs_count} docs/meta"
    );

    if !report.transplanted_test_files.is_empty() {
        let joined = report
            .transplanted_test_files
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  test files: {joined}");
    }

    if !report.transplanted_inline_files.is_empty() {
        let joined = report
            .transplanted_inline_files
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  inline:     {joined}");
    }

    if let Some(head) = &report.head_run {
        let _ = writeln!(out, "  head run:   {}", outcome_summary(head));
    }
    if let Some(base) = &report.base_run {
        let _ = writeln!(out, "  base+tests: {}", outcome_summary(base));
    }

    if matches!(
        report.verdict,
        Verdict::HeadFailed | Verdict::CompileFailedOnBase
    ) {
        let failing = if report.verdict == Verdict::HeadFailed {
            report.head_run.as_ref()
        } else {
            report.base_run.as_ref()
        };
        if let Some(run) = failing {
            let excerpt = run.combined_excerpt(12);
            if !excerpt.is_empty() {
                let _ = writeln!(out, "\n--- output excerpt ---\n{excerpt}");
            }
        }
    }

    out
}

fn render_markdown(report: &CheckReport) -> String {
    let mut out = String::new();
    let label = match report.verdict {
        Verdict::Verified => "PASS — Proof-of-Fix Verified",
        Verdict::Skipped => "SKIP — Docs/Metadata Only",
        Verdict::Unproven => "FAIL — Unproven Fix (Tests Pass Without Fix)",
        Verdict::HeadFailed => "FAIL — Tests Fail on Head",
        Verdict::CompileFailedOnBase => "WARN — Tests Do Not Compile on Base (New API?)",
        Verdict::NoTestChanges => "WARN — No Test Changes",
        Verdict::InlineTestsUnisolated => "WARN — Inline Tests Could Not Be Isolated",
        Verdict::TimedOut { .. } => "ERROR — Command Timed Out",
    };

    let _ = writeln!(out, "### fixproof: {label}\n");
    let _ = writeln!(out, "{}\n", report.verdict.explanation());
    let _ = writeln!(out, "| Check | Result |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(out, "| Verdict | `{}` |", report.verdict.code_str());
    let _ = writeln!(
        out,
        "| Range | `{}` (`{}`) .. `{}` (`{}`) |",
        report.base_ref,
        short_sha(&report.merge_base),
        report.head_ref,
        short_sha(&report.head_commit)
    );
    let _ = writeln!(out, "| Command | `{}` |", report.test_cmd);

    if let Some(head) = &report.head_run {
        let _ = writeln!(out, "| Head (`PR`) | {} |", outcome_summary(head));
    }
    if let Some(base) = &report.base_run {
        let _ = writeln!(out, "| Base + PR tests | {} |", outcome_summary(base));
    }

    if !report.transplanted_test_files.is_empty() || !report.transplanted_inline_files.is_empty() {
        let mut all: Vec<String> = report
            .transplanted_test_files
            .iter()
            .map(|p| format!("`{}`", p.display()))
            .collect();
        for p in &report.transplanted_inline_files {
            all.push(format!("`{}` (inline)", p.display()));
        }
        let _ = writeln!(out, "| Transplanted tests | {} |", all.join(", "));
    }

    if let Some(run) = match report.verdict {
        Verdict::HeadFailed => report.head_run.as_ref(),
        Verdict::CompileFailedOnBase | Verdict::Verified => report.base_run.as_ref(),
        _ => None,
    } {
        let excerpt = run.combined_excerpt(20);
        if !excerpt.is_empty() {
            let _ = writeln!(out, "\n<details>\n<summary>Output excerpt</summary>\n");
            let _ = writeln!(out, "```text\n{excerpt}\n```");
            let _ = writeln!(out, "</details>");
        }
    }

    out
}

fn render_json(report: &CheckReport) -> String {
    let mut out = String::new();
    out.push('{');
    push_json_kv(&mut out, "verdict", report.verdict.code_str(), true);
    push_json_kv(&mut out, "reason", report.verdict.explanation(), false);
    push_json_kv(&mut out, "base_ref", &report.base_ref, false);
    push_json_kv(&mut out, "head_ref", &report.head_ref, false);
    push_json_kv(&mut out, "merge_base", &report.merge_base, false);
    push_json_kv(&mut out, "head_commit", &report.head_commit, false);
    push_json_kv(&mut out, "test_cmd", &report.test_cmd, false);

    out.push_str(",\"transplanted_test_files\":[");
    for (idx, path) in report.transplanted_test_files.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_string(&mut out, &path.to_string_lossy());
    }
    out.push(']');

    out.push_str(",\"transplanted_inline_files\":[");
    for (idx, path) in report.transplanted_inline_files.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_string(&mut out, &path.to_string_lossy());
    }
    out.push(']');

    out.push_str(",\"head_run\":");
    push_run_json(&mut out, report.head_run.as_ref());

    out.push_str(",\"base_run\":");
    push_run_json(&mut out, report.base_run.as_ref());

    out.push_str("}\n");
    out
}

fn push_run_json(out: &mut String, run: Option<&RunOutcome>) {
    let Some(run) = run else {
        out.push_str("null");
        return;
    };
    out.push('{');
    match run {
        RunOutcome::Passed { duration_ms, .. } => {
            push_json_kv(out, "status", "passed", true);
            let _ = write!(out, ",\"duration_ms\":{duration_ms}");
        }
        RunOutcome::Failed {
            exit_code,
            kind,
            duration_ms,
            ..
        } => {
            push_json_kv(out, "status", "failed", true);
            push_json_kv(out, "failure_kind", format!("{kind:?}").as_str(), false);
            if let Some(code) = exit_code {
                let _ = write!(out, ",\"exit_code\":{code}");
            } else {
                out.push_str(",\"exit_code\":null");
            }
            let _ = write!(out, ",\"duration_ms\":{duration_ms}");
        }
        RunOutcome::TimedOut { timeout_secs, .. } => {
            push_json_kv(out, "status", "timed_out", true);
            let _ = write!(out, ",\"timeout_secs\":{timeout_secs}");
        }
    }
    out.push('}');
}

fn push_json_kv(out: &mut String, key: &str, val: &str, first: bool) {
    if !first {
        out.push(',');
    }
    push_json_string(out, key);
    out.push(':');
    push_json_string(out, val);
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn outcome_summary(outcome: &RunOutcome) -> String {
    match outcome {
        RunOutcome::Passed { duration_ms, .. } => format!("PASSED ({duration_ms}ms)"),
        RunOutcome::Failed {
            exit_code,
            kind,
            duration_ms,
            ..
        } => {
            let code = exit_code.map_or_else(|| "signal".to_string(), |c| c.to_string());
            format!("FAILED ({kind:?}, exit {code}, {duration_ms}ms)")
        }
        RunOutcome::TimedOut { timeout_secs, .. } => format!("TIMED OUT ({timeout_secs}s)"),
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..8).unwrap_or(sha)
}
