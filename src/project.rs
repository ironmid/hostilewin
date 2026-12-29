//! Copies a project tree, keeping links that point inside the project inside the copy.

use std::ffi::OsString;
use std::io;
use std::os::windows::fs::{FileTypeExt, symlink_file};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, thread};

use crate::win;

/// `skip` is left out even if it lies inside the project; so is anything named in `exclude`.
pub fn copy(from: &Path, to: &Path, exclude: &[OsString], skip: &Path) -> io::Result<()> {
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        fs::create_dir_all(to.join(&dir))?;
        let source = from.join(&dir);
        for entry in fs::read_dir(&source).map_err(|e| at(&source, e))? {
            let entry = entry?;
            let name = entry.file_name();
            if entry.path() == skip || exclude.iter().any(|e| e.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let relative = dir.join(name);
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                copy_link(from, to, &relative, kind.is_symlink_dir())
                    .map_err(|e| at(&entry.path(), e))?;
            } else if kind.is_dir() {
                dirs.push(relative);
            } else {
                files.push(relative);
            }
        }
    }

    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(files.len());
    thread::scope(|scope| {
        let copy_files = || {
            while let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                let source = from.join(file);
                fs::copy(&source, to.join(file)).map_err(|e| at(&source, e))?;
            }
            Ok(())
        };
        let handles: Vec<_> = (0..workers).map(|_| scope.spawn(copy_files)).collect();
        handles
            .into_iter()
            .try_for_each(|h| h.join().expect("copying does not panic"))
    })
}

fn at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// Directory links become junctions, which need no privilege. pnpm's `node_modules` is full of them.
fn copy_link(from: &Path, to: &Path, relative: &Path, is_dir: bool) -> io::Result<()> {
    let link = from.join(relative);
    let raw = fs::read_link(&link)?;
    let parent = link.parent().unwrap_or(from);
    let target = std::path::absolute(parent.join(win::without_verbatim(&raw)))?;
    let target = match target.strip_prefix(from) {
        Ok(inside) => to.join(inside),
        Err(_) => target,
    };
    let copy = to.join(relative);
    if is_dir {
        return win::create_junction(&copy, &target);
    }
    // Symlinks need developer mode; the content is the next best thing.
    symlink_file(&target, &copy).or_else(|_| fs::copy(&link, &copy).map(drop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_long_paths_and_keeps_inner_links_inside() {
        let root = std::env::temp_dir().join(format!("hostilewin-copy-{}", std::process::id()));
        let from = root.join("from");
        let deep = "d".repeat(100);
        let deep = Path::new(&deep).join(&deep).join("ş.txt");
        fs::create_dir_all(from.join(&deep).parent().unwrap()).unwrap();
        fs::write(from.join(&deep), "deep").unwrap();
        fs::create_dir_all(from.join("store")).unwrap();
        fs::write(from.join(r"store\pkg.js"), "original").unwrap();
        fs::create_dir_all(from.join("Target")).unwrap();
        win::create_junction(&from.join("link"), &from.join("store")).unwrap();
        fs::create_dir_all(root.join("outside")).unwrap();
        win::create_junction(&from.join("out"), &root.join("outside")).unwrap();

        // Copying into the project itself must not recurse.
        let scratch = from.join("scratch");
        let to = scratch.join("日本");
        copy(&from, &to, &["target".into()], &scratch).unwrap();

        assert_eq!(fs::read_to_string(to.join(&deep)).unwrap(), "deep");
        assert!(!to.join("Target").exists() && !to.join("scratch").exists());
        fs::write(from.join(r"store\pkg.js"), "changed").unwrap();
        assert_eq!(
            fs::read_to_string(to.join(r"link\pkg.js")).unwrap(),
            "original"
        );
        assert_eq!(
            fs::canonicalize(to.join("out")).unwrap(),
            fs::canonicalize(root.join("outside")).unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }
}
