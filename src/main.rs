#[cfg(not(windows))]
compile_error!("hostilewin only works on Windows");

mod conditions;
mod project;
mod report;
mod runner;
mod win;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use std::{env, fs, thread};

use clap::Parser;
use clap::builder::PossibleValuesParser;
use serde::Serialize;

use conditions::{ALL, BASELINE, Condition, Prepared};
use report::{Outcome, Verdict};
use runner::{Exit, Run};

const EXIT_BREAKS: u8 = 1;
/// The baseline failed or a condition was flaky: no clean answer either way.
const EXIT_UNCLEAR: u8 = 3;
const EXIT_INTERNAL: u8 = 125;
const EXIT_INTERRUPTED: u8 = 130;

const SCRATCH_PREFIX: &str = "hostilewin-";

/// Run a command under awkward but legal Windows paths and see which ones break it.
///
/// Exit codes: 0 nothing broke, 1 something broke, 3 no clear answer (the command already fails
/// normally, or gives mixed results), 125 hostilewin itself failed.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Only these conditions, plus the controls they need
    #[arg(long, value_name = "NAME", value_delimiter = ',', value_parser = condition_names())]
    only: Vec<String>,
    /// Leave out these conditions and the ones that use them as control
    #[arg(long, value_name = "NAME", value_delimiter = ',', value_parser = condition_names())]
    skip: Vec<String>,
    /// Leave files and folders with this name out of project copies
    #[arg(long, value_name = "NAME")]
    exclude: Vec<OsString>,
    /// Stop a run after this many seconds and count it as failed
    #[arg(long, value_name = "SECONDS", default_value_t = 900)]
    timeout: u64,
    /// Also write the results, with full output, as JSON to this file
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
    /// List the conditions and exit
    #[arg(long)]
    list: bool,
    /// The command and its arguments; it runs in the current folder
    #[arg(
        trailing_var_arg = true,
        required_unless_present = "list",
        value_name = "COMMAND"
    )]
    command: Vec<OsString>,
}

fn condition_names() -> PossibleValuesParser {
    PossibleValuesParser::new(ALL.iter().map(|c| c.id))
}

#[derive(Serialize)]
struct JsonReport<'a> {
    command: Vec<String>,
    long_paths_enabled: bool,
    conditions: &'a [Outcome],
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.list {
        for condition in ALL {
            println!("{:<17}{}", condition.id, condition.about);
        }
        return ExitCode::SUCCESS;
    }
    match test(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("hostilewin: {error}");
            ExitCode::from(EXIT_INTERNAL)
        }
    }
}

fn test(cli: &Cli) -> io::Result<u8> {
    let selected = select(&cli.only, &cli.skip);
    let project = env::current_dir()?;
    if selected.iter().any(|c| c.copies_project()) {
        refuse_huge_project(&project)?;
    }
    win::catch_interrupts();
    win::Job::contain_self()?;
    remove_leftovers();
    let scratch = Scratch::new()?;
    let timeout = Duration::from_secs(cli.timeout);

    let long_paths_enabled = win::long_paths_enabled();

    let mut outcomes: Vec<Outcome> = Vec::new();
    let mut passed_long = Vec::new();
    for condition in selected {
        print!("{:<17}", condition.id);
        io::stdout().flush()?;

        let blocked_by = condition.control.filter(|control| {
            outcomes
                .iter()
                .any(|o| o.id == *control && o.verdict != Verdict::Pass)
        });
        let outcome = if let Some(control) = blocked_by {
            let note = format!("not tested, {control} did not pass");
            Outcome::not_run(condition, Verdict::Untested, note)
        } else {
            let attempt = |name: &str| -> io::Result<Result<Run, &'static str>> {
                let dir = scratch.0.join(name);
                fs::create_dir(&dir)?;
                let place = match condition.prepare(&project, &cli.exclude, &dir)? {
                    Prepared::Ready(place) => place,
                    Prepared::Unavailable(why) => return Ok(Err(why)),
                };
                let run = runner::run(&cli.command, &place, timeout, &scratch.0.join("log"))?;
                remove(&dir);
                Ok(Ok(run))
            };
            match attempt("1")? {
                Err(why) => Outcome::not_run(condition, Verdict::Unavailable, why.to_owned()),
                Ok(run) if run.exit == Exit::Interrupted => return interrupted(),
                Ok(run) if run.exit == Exit::Code(0) => Outcome::ran(condition, Verdict::Pass, run),
                Ok(first) => match attempt("2")? {
                    Ok(run) if run.exit == Exit::Interrupted => return interrupted(),
                    Ok(run) if run.exit == Exit::Code(0) => {
                        Outcome::ran(condition, Verdict::Flaky, first)
                    }
                    _ => Outcome::ran(condition, Verdict::Fail, first),
                },
            }
        };
        print!("{}", outcome.text());
        if condition.is_long() && outcome.verdict == Verdict::Pass {
            passed_long.push(condition.id);
        }
        outcomes.push(outcome);
    }

    if let Some(path) = &cli.json {
        let command = cli
            .command
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let report = JsonReport {
            command,
            long_paths_enabled,
            conditions: &outcomes,
        };
        let text = serde_json::to_string_pretty(&report).expect("report is plain data");
        fs::write(path, text + "\n")
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    }

    let baseline = outcomes[0].verdict;
    if baseline != Verdict::Pass {
        let how = if baseline == Verdict::Flaky {
            "sometimes fails"
        } else {
            "fails"
        };
        println!("\nhostilewin: the command {how} without any changes, fix that first");
        return Ok(EXIT_UNCLEAR);
    }
    println!("\nhostilewin: {}", report::summary(&outcomes));
    if long_paths_enabled && !passed_long.is_empty() {
        println!(
            "note: long paths are switched on for this PC (LongPathsEnabled); {} may still fail \
             where they are off, which is the Windows default",
            passed_long.join(" and ")
        );
    }
    let any = |verdict| outcomes.iter().any(|o| o.verdict == verdict);
    Ok(if any(Verdict::Fail) {
        EXIT_BREAKS
    } else if any(Verdict::Flaky) {
        EXIT_UNCLEAR
    } else {
        0
    })
}

fn interrupted() -> io::Result<u8> {
    println!("stopped");
    Ok(EXIT_INTERRUPTED)
}

/// Conditions to run, in order, always including the baseline and every needed control.
fn select(only: &[String], skip: &[String]) -> Vec<&'static Condition> {
    let by_id = |id: &str| ALL.iter().find(|c| c.id == id).expect("controls exist");
    let with_controls = |condition: &'static Condition| {
        std::iter::successors(Some(condition), |c| c.control.map(by_id))
    };
    let wanted = |c: &Condition| only.is_empty() || only.iter().any(|name| name == c.id);
    let skipped = |c: &Condition| c.id != BASELINE && skip.iter().any(|name| name == c.id);

    let chosen: Vec<_> = ALL
        .iter()
        .filter(|c| wanted(c) && !with_controls(c).any(skipped))
        .flat_map(with_controls)
        .map(|c| c.id)
        .collect();
    ALL.iter()
        .filter(|c| c.id == BASELINE || chosen.contains(&c.id))
        .collect()
}

fn refuse_huge_project(project: &Path) -> io::Result<()> {
    let is_home = env::var_os("USERPROFILE").is_some_and(|home| project == Path::new(&home));
    if project.parent().is_none() || is_home {
        return Err(io::Error::other(format!(
            "{} is not a project folder, refusing to copy all of it; \
             start in the project or use --skip moved-project",
            project.display()
        )));
    }
    Ok(())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        let dir = env::temp_dir().join(format!("{SCRATCH_PREFIX}{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// Scanners and just-killed processes can hold files for a moment.
fn remove(dir: &Path) {
    for _ in 0..20 {
        match fs::remove_dir_all(dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                thread::sleep(Duration::from_millis(100));
            }
            _ => return,
        }
    }
    eprintln!("hostilewin: could not remove {}", dir.display());
}

/// A killed hostilewin leaves its folder behind; the next run cleans up.
fn remove_leftovers() {
    let Ok(entries) = fs::read_dir(env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(SCRATCH_PREFIX)?.parse().ok());
        if pid.is_some_and(|pid| !win::process_alive(pid)) {
            remove(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(only: &[&str], skip: &[&str]) -> Vec<&'static str> {
        let own = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        select(&own(only), &own(skip))
            .iter()
            .map(|c| c.id)
            .collect()
    }

    #[test]
    fn selection_keeps_controls_and_order() {
        assert_eq!(ids(&[], &[]).len(), ALL.len());
        assert_eq!(
            ids(&["long-project", "long-temp"], &[]),
            ["baseline", "long-temp", "moved-project", "long-project"]
        );
        let kept = ids(&[], &["moved-project", "baseline"]);
        assert!(kept.contains(&"baseline") && !kept.iter().any(|id| id.ends_with("project")));
        assert_eq!(ids(&["unicode-profile"], &["fresh-profile"]), ["baseline"]);
    }
}
