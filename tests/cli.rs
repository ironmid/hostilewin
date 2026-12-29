//! Runs the real binary on small projects that each contain one classic Windows bug.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

struct Project(PathBuf);

impl Project {
    /// `script` becomes `check.cmd`. The scratch folders go to a private TEMP.
    fn new(name: &str, script: &str) -> Self {
        let root = std::env::temp_dir().join(format!("hw-test-{}-{name}", std::process::id()));
        fs::create_dir_all(root.join("app")).unwrap();
        fs::create_dir_all(root.join("temp")).unwrap();
        let script = format!("@echo off\r\n{}\r\n", script.trim().replace('\n', "\r\n"));
        fs::write(root.join(r"app\check.cmd"), script).unwrap();
        Self(root)
    }
    fn app(&self) -> PathBuf {
        self.0.join("app")
    }
    fn temp(&self) -> PathBuf {
        self.0.join("temp")
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hostilewin"));
        command
            .args(args)
            .current_dir(self.app())
            .env("TEMP", self.temp())
            .env("TMP", self.temp());
        command
    }
    fn run(&self, args: &[&str]) -> (Output, BTreeMap<String, Value>) {
        let json = self.0.join("out.json");
        let mut all = vec!["--json", json.to_str().unwrap()];
        all.extend(args);
        let output = self.command(&all).output().unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
        assert!(
            fs::read_dir(self.temp()).unwrap().next().is_none(),
            "scratch left behind"
        );
        let report: Value = serde_json::from_slice(&fs::read(json).unwrap()).unwrap();
        let conditions = report["conditions"].as_array().unwrap().iter();
        (
            output,
            conditions
                .map(|c| (c["id"].as_str().unwrap().to_owned(), c.clone()))
                .collect(),
        )
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn with_verdict<'a>(results: &'a BTreeMap<String, Value>, verdict: &str) -> Vec<&'a str> {
    results
        .iter()
        .filter(|(_, c)| c["verdict"] == verdict)
        .map(|(id, _)| id.as_str())
        .collect()
}

#[test]
fn a_careful_program_passes_everything() {
    let script = r#"
if not exist "%~dp0data\input.txt" exit /b 11
echo x> "%TEMP%\t.txt" || exit /b 12
type "%TEMP%\t.txt" >nul || exit /b 13
echo x> "%USERPROFILE%\p.txt" || exit /b 14
echo x> "%HOMEDRIVE%%HOMEPATH%\h.txt" || exit /b 15
echo x> "%APPDATA%\a.txt" || exit /b 16
echo x> "%LOCALAPPDATA%\l.txt" || exit /b 17
"#;
    let project = Project::new("careful", script);
    fs::create_dir(project.app().join("data")).unwrap();
    fs::write(project.app().join(r"data\input.txt"), "x").unwrap();
    // The baseline really runs as is, so give it a profile of its own to write to.
    let home = project.0.join("home");
    fs::create_dir(&home).unwrap();
    let json = project.0.join("out.json");
    let output = project
        .command(&["--json", json.to_str().unwrap(), "--", r".\check.cmd"])
        .env("USERPROFILE", &home)
        .env("HOMEDRIVE", &home.to_str().unwrap()[..2])
        .env("HOMEPATH", &home.to_str().unwrap()[2..])
        .env("APPDATA", &home)
        .env("LOCALAPPDATA", &home)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(!text.contains("FAIL"), "{text}");
}

#[test]
fn unquoted_temp_breaks_on_spaces_and_symbols() {
    let project = Project::new(
        "unquoted",
        r#"
echo x> "%TEMP%\t.txt"
type %TEMP%\t.txt || exit /b 7
del "%TEMP%\t.txt"
"#,
    );
    let (output, results) = project.run(&["--skip", "short-temp", "--", "check"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        with_verdict(&results, "fail"),
        ["symbol-profile", "unicode-profile"]
    );
    assert_eq!(results["fresh-profile"]["verdict"], "pass");
}

#[test]
fn short_temp_really_is_short() {
    let project = Project::new(
        "short",
        "echo %TEMP%| findstr \"~\" >nul && exit /b 5\nexit /b 0",
    );
    let (_, results) = project.run(&["--only", "short-temp", "--", "check"]);
    let short = &results["short-temp"];
    // Drives without 8.3 names cannot produce it.
    assert!(
        short["verdict"] == "unavailable" || short["exit_code"] == 5,
        "{short}"
    );
}

#[test]
fn long_project_runs_in_an_independent_copy() {
    let script = "echo x> made-here.txt\nif not \"%CD:~199,1%\"==\"\" exit /b 4\nexit /b 0";
    let project = Project::new("long", script);
    fs::create_dir(project.app().join("node_modules")).unwrap();
    let args = [
        "--only",
        "unicode-project,long-project",
        "--exclude",
        "node_modules",
    ];
    let (output, results) = project.run(&[&args[..], &["--", "check"]].concat());
    assert_eq!(with_verdict(&results, "fail"), ["long-project"]);
    assert_eq!(results["long-project"]["exit_code"], 4);
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn a_failing_control_is_blamed_instead_of_its_dependents() {
    let project = Project::new("absolute", "");
    let script = format!(
        "@if /i not \"%CD%\"==\"{}\" exit /b 6\r\n",
        project.app().display()
    );
    fs::write(project.app().join("check.cmd"), script).unwrap();
    let (output, results) = project.run(&["--", "check"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(with_verdict(&results, "fail"), ["moved-project"]);
    assert_eq!(
        with_verdict(&results, "untested"),
        ["long-project", "symbol-project", "unicode-project"]
    );
}

#[test]
fn a_broken_baseline_is_not_a_finding() {
    let project = Project::new("broken", "echo tests failed: ışık\nexit /b 2");
    let (output, results) = project.run(&["--", "check"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(results["baseline"]["exit_code"], 2);
    assert_eq!(with_verdict(&results, "untested").len(), results.len() - 1);
}

#[test]
fn mixed_results_are_flaky_not_broken() {
    // Fails the first time it sees a TEMP other than the original one.
    let project = Project::new("flaky", "");
    let marker = project.0.join("marker");
    let script = format!(
        "@if \"%TEMP%\"==\"{}\" exit /b 0\r\n@if exist \"{m}\" exit /b 0\r\n@echo x> \"{m}\"\r\n@exit /b 1\r\n",
        project.temp().display(),
        m = marker.display()
    );
    fs::write(project.app().join("check.cmd"), script).unwrap();
    let (output, results) = project.run(&["--only", "long-temp", "--", "check"]);
    assert_eq!(results["long-temp"]["verdict"], "flaky");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn a_hang_is_stopped_with_its_children() {
    let script = "if \"%TEMP:~150,1%\"==\"\" exit /b 0\ncmd /c ping -n 60 127.0.0.1";
    let project = Project::new("hang", script);
    let started = Instant::now();
    let (_, results) = project.run(&["--only", "long-temp", "--timeout", "1", "--", "check"]);
    assert_eq!(results["long-temp"]["verdict"], "fail");
    assert_eq!(results["long-temp"]["timed_out"], true);
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn background_processes_do_not_outlive_a_run() {
    let project = Project::new("stray", "start /b ping -n 60 127.0.0.1 >nul");
    let started = Instant::now();
    // `run` checks that the scratch folder, the stray's current folder, is gone.
    let (output, _) = project.run(&["--only", "unicode-project", "--", "check"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn leftovers_of_a_killed_run_are_removed_next_time() {
    let project = Project::new("killed", "ping -n 60 127.0.0.1 >nul");
    let mut child = project
        .command(&["--", "check"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let scratch = project.temp().join(format!("hostilewin-{}", child.id()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !scratch.join("log").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(scratch.exists());
    fs::write(project.app().join("check.cmd"), "@exit /b 0\r\n").unwrap();
    project.run(&["--only", "baseline", "--", "check"]);
    assert!(!scratch.exists());
}

#[test]
fn unknown_commands_and_drive_roots_are_refused() {
    let project = Project::new("refuse", "exit /b 0");
    let output = project
        .command(&["--", "hostilewin-no-such-command"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&output.stderr).contains("command not found"));
    let root = project
        .app()
        .ancestors()
        .last()
        .map(Path::to_owned)
        .unwrap();
    let output = project
        .command(&["--", "cmd", "/c", "exit"])
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(125));
}
