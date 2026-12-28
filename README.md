# fixproof

**Proof-of-Fix gate for pull requests.** Zero external dependencies, zero LLM tokens, zero guesswork.

## Why

In December 2026 the Go team reported that AI-assisted casual pull requests tripled while their acceptance rate halved to 30%. The bottleneck in open source and engineering teams is no longer writing plausible diffs — it is verifying that a PR actually fixes a real bug instead of shipping tautological or no-op tests.

`fixproof` runs before human code review and checks one deterministic question:

> **Do the PR's tests fail on `base` without the fix, and pass on `head` with the fix?**

## How it works

1. Resolves `merge-base(base, head)` and classifies changed files into **test**, **source**, and **docs/meta** (docs-only PRs are skipped with exit `0`).
2. Runs the test suite in an isolated detached `git worktree` at `head` (never touches your working tree).
3. Creates a second isolated `git worktree` at `merge-base` and transplants **only** the PR's test changes onto `base`:
   - Added, modified, deleted, and renamed test files (Rust, Go, JS/TS, Python, Java/Kotlin, C/C++, Ruby, PHP, C#, plus custom `--test-glob`).
   - Rust inline `#[cfg(test)]` tail modules inside `src/*.rs`.
4. Runs the test suite on `base + PR tests`:
   - **Fails at runtime** → `VERIFIED` (exit `0`). The tests reproduce the bug and prove the fix.
   - **Already passes on `base`** → `UNPROVEN` (exit `1`). The tests do not catch the bug.
   - **Fails to compile on `base`** → `COMPILE_FAILED_ON_BASE` (warning, exit `0` by default; likely a new API/feature rather than a regression fix).

## Quickstart

```bash
cargo install --path .

# Check the latest commit against its parent
fixproof check --base HEAD~1 --head HEAD

# Check a PR branch against main with an explicit command and Markdown output
fixproof check \
  --base origin/main \
  --head HEAD \
  --test-cmd "go test ./..." \
  --format markdown

# Scaffold a GitHub Actions workflow in your repo
fixproof init
```

## GitHub Actions

```yaml
name: Proof-of-Fix Gate
on: [pull_request]

jobs:
  fixproof:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: ProstoAndriuha/fixproof@v0.2.0
        with:
          base: origin/${{ github.base_ref }}
          head: HEAD
          strict: "false"
```

The GitHub Action automatically downloads a SHA-256 verified prebuilt binary for Linux (`x86_64`) and macOS (`arm64`) and falls back to `cargo build --release` on other platforms.

## Verdicts & exit codes

| Verdict | Meaning | Default exit | `--strict` exit |
| :--- | :--- | :---: | :---: |
| `VERIFIED` | Fails on `base + PR tests`, passes on `head` | `0` | `0` |
| `SKIPPED` | Docs/metadata-only PR | `0` | `0` |
| `UNPROVEN` | Passes on `base` even without the production fix | `1` | `1` |
| `HEAD_FAILED` | Tests fail on `head` | `1` | `1` |
| `COMPILE_FAILED_ON_BASE` | PR tests do not compile against `base` (new API) | `0` | `0` (`1` with `--fail-on-compile-error`) |
| `NO_TEST_CHANGES` | Production code changed without tests | `0` | `1` |
| `INLINE_TESTS_UNISOLATED` | Inline tests changed in non-splittable source file | `0` | `1` |
| `TIMED_OUT` | Test/build command exceeded `--timeout` | `2` | `2` |

## Real-world validation

Tested against real pull requests across Rust and JavaScript repositories:

| Repository & PR | Type | Verdict | Head run | Base + PR tests |
| :--- | :--- | :--- | :---: | :---: |
| `codesnap #283` | Bugfix (JS) | `VERIFIED` | `PASSED` (6.2s) | `FAILED` (`TestFailure`, 8.6s) |
| `codesnap #284` | Bugfix (JS) | `VERIFIED` | `PASSED` (6.5s) | `FAILED` (`TestFailure`, 7.1s) |
| `mcpscope #7` | New API (Rust + 3 inline `#[cfg(test)]`) | `COMPILE_FAILED_ON_BASE` | `PASSED` (23.6s) | `FAILED` (`CompileError`, 3.8s) |
| `mcpscope #8` | New API (Rust) | `COMPILE_FAILED_ON_BASE` | `PASSED` (9.3s) | `FAILED` (`CompileError`, 5.7s) |
| `harflow #27` | New field (Rust workspace + inline) | `COMPILE_FAILED_ON_BASE` | `PASSED` (18.9s) | `FAILED` (`CompileError`, 2.8s) |
| `safechunk #15` | Benchmarks (no tests) | `NO_TEST_CHANGES` | — | — |

## Roadmap (modular layers)

- **Layer 1 (shipped):** Deterministic Proof-of-Fix Gate (`fixproof check`) — zero LLM cost.
- **Layer 2 (planned):** Metadata Slop Triage (risk scoring & quarantine labels).
- **Layer 3 (planned):** Targeted author verification questions for high-risk PRs only.
- **Layer 4 (planned):** Repo-specific architectural invariant rules.
