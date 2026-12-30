//! Small safe wrappers around the Win32 calls the rest of the program needs.

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetShortPathNameW,
};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenThread, PROCESS_SYNCHRONIZE, ResumeThread,
    THREAD_SUSPEND_RESUME, WaitForSingleObject,
};
use windows_sys::core::BOOL;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// The 8.3 form of `path`, if it has one.
pub fn short_path(path: &Path) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: the buffer length is passed along.
    let n = unsafe {
        GetShortPathNameW(
            wide(path.as_os_str()).as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
        )
    } as usize;
    let short = PathBuf::from(OsString::from_wide(buffer.get(..n)?));
    short
        .file_name()?
        .to_string_lossy()
        .contains('~')
        .then_some(short)
}

/// Whether programs that opt in may use paths over 260 characters. Off by default in Windows.
pub fn long_paths_enabled() -> bool {
    let key = wide(OsStr::new(r"SYSTEM\CurrentControlSet\Control\FileSystem"));
    let name = wide(OsStr::new("LongPathsEnabled"));
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    // SAFETY: `value` is a DWORD and `size` says so.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    code == 0 && value == 1
}

pub fn without_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path.to_owned(),
    }
}

pub fn create_junction(link: &Path, target: &Path) -> io::Result<()> {
    let print: Vec<u16> = target.as_os_str().encode_wide().collect();
    let substitute: Vec<u16> = r"\??\"
        .encode_utf16()
        .chain(print.iter().copied())
        .collect();
    let (sub_len, print_len) = (substitute.len() * 2, print.len() * 2);

    // REPARSE_DATA_BUFFER: tag, data length, reserved, four name offsets/lengths, both names.
    let mut data = Vec::with_capacity(20 + sub_len + print_len);
    data.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    let too_long = |_| io::Error::from(io::ErrorKind::InvalidFilename);
    for value in [
        8 + sub_len + 2 + print_len + 2,
        0,
        0,
        sub_len,
        sub_len + 2,
        print_len,
    ] {
        data.extend(u16::try_from(value).map_err(too_long)?.to_le_bytes());
    }
    let names = substitute.iter().chain(&[0]).chain(&print).chain(&[0]);
    data.extend(names.flat_map(|c| c.to_le_bytes()));

    fs::create_dir(link)?;
    let dir = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link)?;
    let mut returned = 0;
    // SAFETY: `data` is a complete reparse buffer and `dir` is an open handle.
    let ok = unsafe {
        DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Kills everything still running inside it when dropped.
pub struct Job(OwnedHandle);

impl Job {
    pub fn new() -> io::Result<Self> {
        // SAFETY: the handle is checked, then owned; the struct is plain C data.
        unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(OwnedHandle::from_raw_handle(handle));
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            );
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(job)
            }
        }
    }

    pub fn add(&self, child: &Child) -> io::Result<()> {
        self.add_handle(child.as_raw_handle())
    }

    /// Puts this process into a job of its own that lasts until it ends. Children are born into
    /// it, so none survives a hostilewin that is killed before it could `add` them.
    pub fn contain_self() -> io::Result<()> {
        let job = Self::new()?;
        // SAFETY: returns a constant that always means the current process.
        job.add_handle(unsafe { GetCurrentProcess() })?;
        // Closing the handle would end this process.
        std::mem::forget(job);
        Ok(())
    }

    fn add_handle(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: both handles are open.
        let ok = unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

/// Starts a child created with `CREATE_SUSPENDED`. The standard library does not hand out its
/// main thread, so find it: a process that never ran has only that one.
pub fn resume(child: &Child) -> io::Result<()> {
    // SAFETY: `dwSize` is set as the API requires; handles are checked, then owned.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snapshot.as_raw_handle(), &mut entry);
        while more != 0 && entry.th32OwnerProcessID != child.id() {
            more = Thread32Next(snapshot.as_raw_handle(), &mut entry);
        }
        if more == 0 {
            return Err(io::Error::last_os_error());
        }
        let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
        if thread.is_null() {
            return Err(io::Error::last_os_error());
        }
        let thread = OwnedHandle::from_raw_handle(thread);
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// True once the child has exited.
pub fn wait(child: &Child, milliseconds: u32) -> bool {
    // SAFETY: the child owns an open process handle.
    unsafe { WaitForSingleObject(child.as_raw_handle(), milliseconds) != WAIT_TIMEOUT }
}

pub fn process_alive(pid: u32) -> bool {
    // SAFETY: the handle is checked, then owned.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT
    }
}

/// Console programs write UTF-8 or the OEM code page; nothing in the output says which.
pub fn decode_output(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let Ok(len) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    // Every supported OEM code page yields at most one UTF-16 unit per byte.
    let mut buffer = vec![0u16; bytes.len()];
    // SAFETY: both lengths match their buffers.
    let n =
        unsafe { MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), len, buffer.as_mut_ptr(), len) };
    String::from_utf16_lossy(&buffer[..n as usize])
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Ctrl+C only sets a flag, so the temporary folders still get removed.
pub fn catch_interrupts() {
    unsafe extern "system" fn handler(_: u32) -> BOOL {
        INTERRUPTED.store(true, Ordering::Relaxed);
        1
    }
    // SAFETY: the handler is a static function.
    unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
}
