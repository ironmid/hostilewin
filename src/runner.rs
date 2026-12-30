//! Runs the command once in a prepared place.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

use crate::conditions::Place;
use crate::win::{self, Job};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    TimedOut,
    Interrupted,
}

pub struct Run {
    pub exit: Exit,
    pub took: Duration,
    /// stdout and stderr, interleaved as written.
    pub output: String,
}

pub fn run(command: &[OsString], place: &Place, timeout: Duration, log: &Path) -> io::Result<Run> {
    let program = find_program(&command[0], &place.cwd).ok_or_else(|| {
        let message = format!("command not found: {}", command[0].display());
        io::Error::new(io::ErrorKind::NotFound, message)
    })?;
    let out = File::create(log)?;
    let job = Job::new()?;
    let started = Instant::now();
    let mut child = Command::new(program)
        .args(&command[1..])
        .current_dir(&place.cwd)
        .envs(place.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        // Nothing it starts may slip out before it is in the job.
        .creation_flags(CREATE_SUSPENDED)
        .spawn()?;
    if let Err(error) = job.add(&child).and_then(|()| win::resume(&child)) {
        child.kill()?;
        return Err(error);
    }

    let exit = loop {
        if win::wait(&child, 100) {
            break Exit::Code(child.wait()?.code().unwrap_or(-1));
        }
        if win::interrupted() {
            break Exit::Interrupted;
        }
        if started.elapsed() > timeout {
            break Exit::TimedOut;
        }
    };
    let took = started.elapsed();
    // Ends whatever is left, so nothing keeps the scratch folder busy.
    drop(job);
    child.wait()?;
    Ok(Run {
        exit,
        took,
        output: win::decode_output(&fs::read(log)?),
    })
}

/// `Command` only finds `.exe` files by bare name; `npm`, `yarn` and friends are `.cmd`.
/// Names with a folder in them, such as `.\build.cmd`, belong to the project being run.
fn find_program(name: &OsString, cwd: &Path) -> Option<PathBuf> {
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let candidate = |dir: &Path| {
        let base = dir.join(name);
        let exact = base.extension().is_some().then(|| base.clone());
        let extended = extensions
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|extension| {
                let mut path = base.clone().into_os_string();
                path.push(extension);
                PathBuf::from(path)
            });
        exact.into_iter().chain(extended).find(|p| p.is_file())
    };
    if let Some(found) = candidate(cwd) {
        return std::path::absolute(found).ok();
    }
    if Path::new(name).components().count() > 1 {
        return None;
    }
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| candidate(&dir))
}
