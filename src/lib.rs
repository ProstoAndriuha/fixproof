pub mod classify;
pub mod engine;
pub mod error;
pub mod git;
pub mod report;
pub mod runner;

pub use engine::{CheckConfig, CheckReport, Stage, Verdict, run_check};
pub use error::FixProofError;
pub use report::{OutputFormat, render_report};
