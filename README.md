# HostileWin

**Does your program still work when its path has Turkish letters, apostrophes, spaces or 260
characters?** Most bugs of this kind never show up on the developer's machine. HostileWin runs your
command in each hostile-but-legal Windows situation, one at a time, and tells you which one breaks
it.

```console
> hostilewin -- npm test

baseline         pass     0.7s  the command as it is, no changes
fresh-profile    pass     1.6s  empty user profile: no config, no caches
unicode-profile  pass     1.6s  user profile named "Şükrü Işık 日本"
symbol-profile   pass     1.6s  user profile named "R&D (O'Brien) 100% #1!"
short-temp       pass     0.8s  TEMP in its 8.3 form, like C:\Users\RUNNER~1\...
long-temp        pass     0.8s  TEMP path 200 characters long
moved-project    pass     0.6s  project copied to another folder
unicode-project  FAIL     0.6s  project inside a folder named "Şükrü Işık 日本"
    exit code 1
    |       at Test.run (node:internal/test_runner/test:1402:25)
    ...
long-project     pass     0.6s  project path 200 characters long

hostilewin: breaks under unicode-project
```

A failure only counts against a condition when the run it is compared with passed. Every hostile
condition has a **control**: a plain profile, a plain copy of the project. If the control fails,
the conditions that depend on it are reported as not tested instead of blaming the wrong cause.

## Install

Windows 10 or 11, 64-bit. Download `hostilewin.exe` from the
[latest release](https://github.com/ironbabatekkral/hostilewin/releases/latest) and put it in a
folder on your `PATH`. It is a single file with nothing else to install. It is not code-signed, so
SmartScreen may warn on first start.

Or build it with [Rust](https://rustup.rs):

```powershell
cargo install --git https://github.com/ironbabatekkral/hostilewin
```

## Use

Run it from the folder that holds your project; the command runs there as usual.

```powershell
hostilewin -- npm test
hostilewin -- python -m pytest
hostilewin -- .\build.cmd
hostilewin --only unicode-project,long-temp -- npm test
hostilewin --skip moved-project -- npm test
hostilewin --exclude node_modules --exclude .git -- npm test
hostilewin --json results.json -- npm test
hostilewin --list
```

`--exclude` applies to project copies only and defaults to nothing, so pass your build and cache
folders (`target`, `node_modules`, `.venv`, ...) on large projects.

| Exit code | Meaning |
|---|---|
| 0 | Nothing broke, or only conditions this machine cannot produce were skipped. |
| 1 | The command broke under at least one condition. |
| 3 | No clear answer: the command already fails without changes, or gave mixed results. |
| 125 | hostilewin itself failed. |
| 130 | Stopped with Ctrl+C; temporary folders were removed. |

## Conditions

| Name | What changes | Control |
|---|---|---|
| `baseline` | Nothing. | - |
| `fresh-profile` | `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `HOMEDRIVE`, `HOMEPATH`, `HOME`, `TEMP`, `TMP` point to a new empty profile. | `baseline` |
| `unicode-profile` | The same profile, named `Şükrü Işık 日本`. | `fresh-profile` |
| `symbol-profile` | The same profile, named `R&D (O'Brien) 100% #1!`. | `fresh-profile` |
| `short-temp` | `TEMP` and `TMP` in their 8.3 form, like `C:\Users\RUNNER~1\...`. Skipped where 8.3 names are off. | `baseline` |
| `long-temp` | `TEMP` and `TMP` 200 characters long. | `baseline` |
| `moved-project` | The project is copied to another folder and the command runs inside the copy. | `baseline` |
| `unicode-project` | The copy is inside a folder named `Şükrü Işık 日本`. | `moved-project` |
| `symbol-project` | The copy is inside a folder named `R&D (O'Brien) 100% #1!`. | `moved-project` |
| `long-project` | The copy is 200 characters deep. | `moved-project` |

A failing run is repeated once in a fresh folder. Passing the second time makes it `flaky`, which
is not counted as a bug in the condition.

Renaming a path in place would mean copies and renames of your real project, and moving
`USERPROFILE` for the whole machine would need admin rights. So the profile and temp conditions
change variables only, and the project conditions use a copy. Tools that ignore those variables and
ask Windows for the profile, or that depend on where the project really is, are not exercised.

## Reading the result

| Verdict | Meaning |
|---|---|
| `pass` | The command exited with 0. |
| `FAIL` | It failed twice while its control passed. |
| `flaky` | It failed once and passed on the retry. |
| `-` | Not tested: its control did not pass, or it is skipped with `--skip`. |
| `n/a` | This machine cannot produce the condition. |

The output shown under a failure is the last 12 non-empty lines; the JSON file has all of it.

## Limits

- A failing command never gets a console (`stdin` is closed). Programs that need one should be
  run from a wrapper script.
- Changing the Windows *locale* (the Turkish `ı`/`İ` case bug) needs a user account or a system
  setting, not an environment variable, so it is not covered.
- Project copies follow links inside the project and keep them inside the copy. File symlinks
  become copies of their target when creating symlinks is not allowed.
- A `fresh-profile` run has no caches. Package managers that need one may fail there; that is the
  point.
- A path is 200 characters at the base, so files inside a deep project can pass 260. This PC
  itself decides how Windows treats that: Windows only allows long paths when
  `LongPathsEnabled` is on (off by default), and hostilewin says so when that is the case.
- Writes, temp files and the project copy live in `%TEMP%\hostilewin-<pid>` and are removed when
  the run ends. A killed run is cleaned up by the next one.

## Develop

```powershell
cargo test
```

The tests run real commands in real folders, including `cmd` bugs that only happen inside a copy
of the project, flaky commands, and a hanging command that has to be stopped with its children.

## License

[MIT](LICENSE)
