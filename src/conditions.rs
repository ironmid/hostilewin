//! The hostile conditions, and the control each one is measured against.

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use crate::{project, win};

/// `ş` and `ı` exist only in some ANSI code pages; `日本` never shares one with them.
const UNICODE: &str = "Şükrü Işık 日本";
/// All legal in file names, all special to some shell.
const SYMBOLS: &str = "R&D (O'Brien) 100% #1!";
const PLAIN: &str = "plain";
/// Leaves room under MAX_PATH (260) for the folder itself but not for much inside it.
const LONG: usize = 200;

pub struct Condition {
    pub id: &'static str,
    pub about: &'static str,
    /// Must pass first; it differs from this condition only in the hostile part.
    pub control: Option<&'static str>,
    setup: Setup,
}

enum Setup {
    AsIs,
    Profile(&'static str),
    ShortTemp,
    LongTemp,
    Project(&'static str),
    LongProject,
}

pub const BASELINE: &str = "baseline";

pub const ALL: &[Condition] = &[
    Condition {
        id: BASELINE,
        about: "the command as it is, no changes",
        control: None,
        setup: Setup::AsIs,
    },
    Condition {
        id: "fresh-profile",
        about: "empty user profile: no config, no caches",
        control: Some(BASELINE),
        setup: Setup::Profile(PLAIN),
    },
    Condition {
        id: "unicode-profile",
        about: "user profile named \"Şükrü Işık 日本\"",
        control: Some("fresh-profile"),
        setup: Setup::Profile(UNICODE),
    },
    Condition {
        id: "symbol-profile",
        about: "user profile named \"R&D (O'Brien) 100% #1!\"",
        control: Some("fresh-profile"),
        setup: Setup::Profile(SYMBOLS),
    },
    Condition {
        id: "short-temp",
        about: "TEMP in its 8.3 form, like C:\\Users\\RUNNER~1\\...",
        control: Some(BASELINE),
        setup: Setup::ShortTemp,
    },
    Condition {
        id: "long-temp",
        about: "TEMP path 200 characters long",
        control: Some(BASELINE),
        setup: Setup::LongTemp,
    },
    Condition {
        id: "moved-project",
        about: "project copied to another folder",
        control: Some(BASELINE),
        setup: Setup::Project(PLAIN),
    },
    Condition {
        id: "unicode-project",
        about: "project inside a folder named \"Şükrü Işık 日本\"",
        control: Some("moved-project"),
        setup: Setup::Project(UNICODE),
    },
    Condition {
        id: "symbol-project",
        about: "project inside a folder named \"R&D (O'Brien) 100% #1!\"",
        control: Some("moved-project"),
        setup: Setup::Project(SYMBOLS),
    },
    Condition {
        id: "long-project",
        about: "project path 200 characters long",
        control: Some("moved-project"),
        setup: Setup::LongProject,
    },
];

/// Where and with which variables to start the command.
pub struct Place {
    pub cwd: PathBuf,
    pub env: Vec<(&'static str, OsString)>,
}

pub enum Prepared {
    Ready(Place),
    /// This machine cannot produce the condition.
    Unavailable(&'static str),
}

impl Condition {
    pub fn copies_project(&self) -> bool {
        matches!(self.setup, Setup::Project(_) | Setup::LongProject)
    }

    pub fn is_long(&self) -> bool {
        matches!(self.setup, Setup::LongTemp | Setup::LongProject)
    }

    /// Builds the condition inside `scratch`, an empty folder used for nothing else.
    pub fn prepare(
        &self,
        project: &Path,
        exclude: &[OsString],
        scratch: &Path,
    ) -> io::Result<Prepared> {
        let mut place = Place {
            cwd: project.to_owned(),
            env: Vec::new(),
        };
        match self.setup {
            Setup::AsIs => {}
            Setup::Profile(name) => place.env = profile_env(&scratch.join(name))?,
            Setup::ShortTemp => {
                let long = scratch.join("temporary files");
                fs::create_dir_all(&long)?;
                match win::short_path(&long) {
                    Some(short) => place.env = temp_env(&short),
                    None => return Ok(Prepared::Unavailable("8.3 names are off on this drive")),
                }
            }
            Setup::LongTemp => {
                let temp = long_dir(scratch);
                fs::create_dir_all(&temp)?;
                place.env = temp_env(&temp);
            }
            Setup::Project(name) => {
                place.cwd = scratch.join(name).join(project_name(project));
                project::copy(project, &place.cwd, exclude, scratch)?;
            }
            Setup::LongProject => {
                place.cwd = long_dir(scratch);
                project::copy(project, &place.cwd, exclude, scratch)?;
            }
        }
        Ok(Prepared::Ready(place))
    }
}

fn project_name(project: &Path) -> &std::ffi::OsStr {
    project.file_name().unwrap_or("project".as_ref())
}

fn temp_env(dir: &Path) -> Vec<(&'static str, OsString)> {
    vec![("TEMP", dir.into()), ("TMP", dir.into())]
}

fn profile_env(root: &Path) -> io::Result<Vec<(&'static str, OsString)>> {
    let roaming = root.join(r"AppData\Roaming");
    let local = root.join(r"AppData\Local");
    let temp = local.join("Temp");
    fs::create_dir_all(&roaming)?;
    fs::create_dir_all(&temp)?;

    let mut vars = temp_env(&temp);
    vars.push(("USERPROFILE", root.into()));
    vars.push(("APPDATA", roaming.into()));
    vars.push(("LOCALAPPDATA", local.into()));
    let full = root.to_string_lossy();
    if let Some((drive, rest)) = full.split_once(':') {
        vars.push(("HOMEDRIVE", format!("{drive}:").into()));
        vars.push(("HOMEPATH", rest.into()));
    }
    // Not a Windows variable, but it outranks USERPROFILE for Git and many ported tools.
    if env::var_os("HOME").is_some() {
        vars.push(("HOME", root.into()));
    }
    // rustup's `cargo` cannot start without its toolchains, whatever the project does.
    if env::var_os("RUSTUP_HOME").is_none()
        && let Some(real) = env::var_os("USERPROFILE")
    {
        let rustup = Path::new(&real).join(".rustup");
        if rustup.is_dir() {
            vars.push(("RUSTUP_HOME", rustup.into()));
        }
    }
    Ok(vars)
}

/// A path below `base` that is `LONG` characters, or `base` plus one folder if that is longer.
fn long_dir(base: &Path) -> PathBuf {
    let mut dir = base.to_owned();
    loop {
        let used = dir.as_os_str().encode_wide().count();
        // Folder names of at most 50 characters, never leaving a remainder too small to fill.
        let name = match LONG.saturating_sub(used + 1) {
            left @ 0..=50 => left.max(1),
            left @ 51..=52 => left - 10,
            _ => 50,
        };
        dir.push("long".repeat(13).split_at(name).0);
        if used + 1 + name >= LONG {
            return dir;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_come_before_the_conditions_they_explain() {
        for (i, condition) in ALL.iter().enumerate() {
            if let Some(control) = condition.control {
                assert!(ALL[..i].iter().any(|c| c.id == control), "{}", condition.id);
            } else {
                assert_eq!(condition.id, BASELINE);
            }
        }
    }

    #[test]
    fn long_paths_have_the_advertised_length() {
        for base in 4..198 {
            let base = format!(r"C:\{}", "b".repeat(base - 3));
            let dir = long_dir(Path::new(&base));
            assert_eq!(dir.as_os_str().len(), LONG, "from {}", base.len());
        }
        let long_base = format!(r"C:\{}", "b".repeat(240));
        assert_eq!(long_dir(Path::new(&long_base)).as_os_str().len(), 245);
    }
}
