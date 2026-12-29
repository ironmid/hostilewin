//! Verdicts and how they are shown.

use std::fmt::Write;

use serde::Serialize;

use crate::conditions::Condition;
use crate::runner::{Exit, Run};

const TAIL_LINES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass,
    /// Failed twice, while its control passed.
    Fail,
    /// Failed, then passed when repeated.
    Flaky,
    /// Its control did not pass, so a failure would say nothing about the condition.
    Untested,
    /// This machine cannot produce the condition.
    Unavailable,
}

#[derive(Serialize)]
pub struct Outcome {
    pub id: &'static str,
    pub about: &'static str,
    pub control: Option<&'static str>,
    pub verdict: Verdict,
    /// Missing if the command did not run or was stopped at the time limit.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub seconds: Option<f64>,
    pub note: Option<String>,
    /// Combined stdout and stderr; for a flaky condition, of the failing run.
    pub output: Option<String>,
}

impl Outcome {
    pub fn not_run(condition: &Condition, verdict: Verdict, note: String) -> Self {
        Self {
            id: condition.id,
            about: condition.about,
            control: condition.control,
            verdict,
            exit_code: None,
            timed_out: false,
            seconds: None,
            note: Some(note),
            output: None,
        }
    }

    pub fn ran(condition: &Condition, verdict: Verdict, run: Run) -> Self {
        Self {
            exit_code: match run.exit {
                Exit::Code(code) => Some(code),
                _ => None,
            },
            timed_out: run.exit == Exit::TimedOut,
            seconds: Some((run.took.as_secs_f64() * 1000.0).round() / 1000.0),
            note: None,
            output: Some(run.output),
            ..Self::not_run(condition, verdict, String::new())
        }
    }

    pub fn text(&self) -> String {
        let label = match self.verdict {
            Verdict::Pass => "pass",
            Verdict::Fail => "FAIL",
            Verdict::Flaky => "flaky",
            Verdict::Untested => "-",
            Verdict::Unavailable => "n/a",
        };
        let mut out = format!("{label:<6}");
        if let Some(seconds) = self.seconds {
            let _ = write!(out, "{seconds:>6.1}s  ");
        } else {
            out += "         ";
        }
        out += self.note.as_deref().unwrap_or(self.about);
        out.push('\n');
        if matches!(self.verdict, Verdict::Fail | Verdict::Flaky) {
            let _ = match self.exit_code {
                Some(code) => writeln!(out, "    exit code {code}"),
                None => writeln!(out, "    stopped at the time limit"),
            };
            let output = self.output.as_deref().unwrap_or_default();
            let lines: Vec<_> = output.lines().filter(|l| !l.trim().is_empty()).collect();
            for line in &lines[lines.len().saturating_sub(TAIL_LINES)..] {
                let _ = writeln!(out, "    | {}", line.trim_end());
            }
        }
        out
    }
}

pub fn summary(outcomes: &[Outcome]) -> String {
    let named = |verdict: Verdict| -> Vec<&str> {
        outcomes
            .iter()
            .filter(|o| o.verdict == verdict)
            .map(|o| o.id)
            .collect()
    };
    let (failed, flaky) = (named(Verdict::Fail), named(Verdict::Flaky));
    let mut parts = Vec::new();
    if !failed.is_empty() {
        parts.push(format!("breaks under {}", failed.join(", ")));
    }
    if !flaky.is_empty() {
        parts.push(format!("gave mixed results under {}", flaky.join(", ")));
    }
    if parts.is_empty() {
        parts.push(format!("passed all {} runs", named(Verdict::Pass).len()));
    }
    let skipped = named(Verdict::Untested).len() + named(Verdict::Unavailable).len();
    if skipped > 0 {
        parts.push(format!("{skipped} not tested"));
    }
    parts.join("; ")
}
