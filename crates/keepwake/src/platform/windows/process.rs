use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::ExitStatusExt;
use std::process::ExitStatus;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER,
    ERROR_NO_MORE_FILES, FILETIME, HANDLE, MAX_PATH, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, GetProcessId, INFINITE, InitializeProcThreadAttributeList, OpenProcess,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, PROCESS_NAME_NATIVE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

use super::marker::MAX_PATH_UNITS;
use super::pure::{command_line, name_matches};
use super::security::{check, own, wide};
use super::{LidBlock, ProcessTarget};
use crate::duration::show;

pub struct ProcessWatch {
    processes: Vec<OwnedHandle>,
    /// `None` for a PID, which is not looked up again.
    name: Option<String>,
}

impl ProcessWatch {
    pub fn new(target: &ProcessTarget) -> Result<Self, String> {
        match target {
            ProcessTarget::Pid(pid) => {
                if *pid == std::process::id() {
                    return Err(format!(
                        "The number {pid} is keepwake itself. Give another process."
                    ));
                }
                let process = open_process(*pid)
                    .map_err(|e| format!("Cannot watch process {pid}: {e}."))?
                    .ok_or_else(|| {
                        format!("No process has the number {pid}. Check it, then try again.")
                    })?;
                Ok(Self {
                    processes: vec![process],
                    name: None,
                })
            }
            ProcessTarget::Name(name) => {
                let processes = find_processes(name).map_err(|e| format!("{e}."))?;
                if processes.is_empty() {
                    return Err(format!(
                        "No process has the name '{}'. Check it, then try again.",
                        show(name)
                    ));
                }
                Ok(Self {
                    processes,
                    name: Some(name.clone()),
                })
            }
        }
    }

    /// A watched process that still runs. `None` when all have exited.
    pub fn running(&mut self) -> io::Result<Option<HANDLE>> {
        loop {
            while let Some(process) = self.processes.last() {
                if !has_exited(process) {
                    return Ok(Some(process.as_raw_handle()));
                }
                self.processes.pop();
            }
            let Some(name) = &self.name else {
                return Ok(None);
            };
            self.processes = find_processes(name)?;
            if self.processes.is_empty() {
                return Ok(None);
            }
        }
    }
}

fn has_exited(process: &OwnedHandle) -> bool {
    // SAFETY: the handle is open and has the right to wait.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_OBJECT_0 }
}

/// `None` when no process has this PID, or when it has exited.
fn open_process(pid: u32) -> io::Result<Option<OwnedHandle>> {
    // SAFETY: OpenProcess takes no pointers and returns a new handle or null.
    let process = match unsafe {
        own(OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        ))
    } {
        Ok(process) => process,
        Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => return Ok(None),
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            return Err(io::Error::new(
                e.kind(),
                "it belongs to another user or to Windows",
            ));
        }
        Err(e) => return Err(e),
    };
    // OpenProcess ignores the last two bits of a PID, so 5 would open process 4.
    // SAFETY: the handle is open and has the right to query.
    let same = unsafe { GetProcessId(process.as_raw_handle()) } == pid;
    Ok((same && !has_exited(&process)).then_some(process))
}

pub fn ticks(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

/// The native form keeps the name from the start of the process, as the snapshot does.
fn has_name(process: &OwnedHandle, name: &str) -> io::Result<bool> {
    let mut path = vec![0; MAX_PATH_UNITS];
    let mut length = path.len() as u32;
    // SAFETY: the handle is open with the right to query, and `length` is the size of `path`.
    check(unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_NATIVE,
            path.as_mut_ptr(),
            &mut length,
        )
    })?;
    let path = String::from_utf16_lossy(&path[..length as usize]);
    Ok(path
        .rsplit('\\')
        .next()
        .is_some_and(|file| name_matches(file, name)))
}

/// Every running process with this name, except this process.
fn find_processes(name: &str) -> io::Result<Vec<OwnedHandle>> {
    // SAFETY: the call takes no pointers and returns a new handle or -1.
    let snapshot = unsafe { own(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)) }?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: the snapshot is open, and `entry` has its size set.
    let mut more = check(unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) });
    while more.is_ok() {
        let length = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let file_name = String::from_utf16_lossy(&entry.szExeFile[..length]);
        let pid = entry.th32ProcessID;
        if pid != std::process::id() && name_matches(&file_name, name) {
            let failed = |e: io::Error| {
                io::Error::new(
                    e.kind(),
                    format!("cannot watch '{}' (process {pid}): {e}", show(name)),
                )
            };
            if let Some(process) = open_process(pid).map_err(failed)? {
                // The PID can belong to another process since the snapshot.
                match has_name(&process, name) {
                    Ok(true) => found.push(process),
                    Ok(false) => {}
                    Err(_) if has_exited(&process) => {}
                    Err(e) => return Err(failed(e)),
                }
            }
        }
        // SAFETY: as for Process32FirstW.
        more = check(unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) });
    }
    match more {
        Err(e) if e.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) => Err(e),
        _ => Ok(found),
    }
}

/// The detached session. Stands in for `std::process::Child`, which cannot take a list of handles.
pub struct Child {
    process: OwnedHandle,
    pub stderr: Option<File>,
}

impl Child {
    pub fn id(&self) -> u32 {
        // SAFETY: the handle is open.
        unsafe { GetProcessId(self.process.as_raw_handle()) }
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if has_exited(&self.process) {
            self.wait().map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let mut code = 0;
        // SAFETY: the handle is open, and `code` is a valid out pointer.
        check(unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), INFINITE);
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code)
        })?;
        Ok(ExitStatus::from_raw(code))
    }

    pub fn kill(&mut self) -> io::Result<()> {
        // TerminateProcess fails for a process that has already exited.
        if has_exited(&self.process) {
            return Ok(());
        }
        // SAFETY: the handle is open and has full access, because CreateProcessW returned it.
        check(unsafe { TerminateProcess(self.process.as_raw_handle(), 1) })
    }
}

/// With a lid block, the session finds the guard's stdin as its stdin and the guard's process as its
/// stdout. `LidBlock::from_parent` takes both.
pub fn spawn_detached(args: &[OsString], lid: &mut Option<LidBlock>) -> io::Result<Child> {
    let (read, write) = io::pipe()?;
    let write = OwnedHandle::from(write);
    let guard = lid.as_ref().map(LidBlock::handles);
    let process = spawn(args, [guard.map(|g| g.0), guard.map(|g| g.1), Some(&write)])?;
    if let Some(lid) = lid.take() {
        lid.release();
    }
    Ok(Child {
        process,
        stderr: Some(File::from(OwnedHandle::from(read))),
    })
}

/// Starts this program again with no console. The child inherits the given stdin, stdout and stderr,
/// and nothing else.
pub fn spawn(args: &[OsString], stdio: [Option<&OwnedHandle>; 3]) -> io::Result<OwnedHandle> {
    let exe = std::env::current_exe()?;
    // CreateProcessW takes a path longer than MAX_PATH only in the canonical form, which starts with \\?\.
    let exe = if exe.as_os_str().encode_wide().count() < MAX_PATH as usize {
        exe
    } else {
        exe.canonicalize()?
    };
    // A process locks its current folder, so it must not keep the folder of the terminal.
    let mut folder = [0; MAX_PATH as usize];
    // SAFETY: the pointer and the length describe `folder`. The system folder always fits.
    if unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), MAX_PATH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let units: Vec<Vec<u16>> = std::iter::once(exe.as_os_str())
        .chain(args.iter().map(OsString::as_os_str))
        .map(|arg| arg.encode_wide().collect())
        .collect();
    let line = command_line(units.iter().map(Vec::as_slice));

    let copies = stdio
        .into_iter()
        .map(|handle| handle.map(inheritable_copy).transpose())
        .collect::<io::Result<Vec<_>>>()?;
    let raw = |i: usize| {
        copies[i]
            .as_ref()
            .map_or(null_mut(), AsRawHandle::as_raw_handle)
    };
    let list: Vec<RawHandle> = copies
        .iter()
        .flatten()
        .map(AsRawHandle::as_raw_handle)
        .collect();
    let attributes = HandleList::new(&list)?;

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = raw(0);
    startup.StartupInfo.hStdOutput = raw(1);
    startup.StartupInfo.hStdError = raw(2);
    startup.lpAttributeList = attributes.pointer();

    let start = |extra_flags| {
        let mut line = line.clone();
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: every string is NUL-terminated, `line` is writable, and `startup`, `attributes` and
        // the handles in the list outlive the call.
        check(unsafe {
            CreateProcessW(
                wide(&exe).as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                DETACHED_PROCESS
                    | CREATE_NEW_PROCESS_GROUP
                    | EXTENDED_STARTUPINFO_PRESENT
                    | extra_flags,
                null(),
                folder.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            )
        })?;
        // SAFETY: CreateProcessW succeeded, so both handles are new.
        unsafe {
            drop(own(process.hThread));
            own(process.hProcess)
        }
    };
    // A terminal may put its programs in a job that ends with the terminal. Not every job lets them out.
    match start(CREATE_BREAKAWAY_FROM_JOB) {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => start(0),
        result => result,
    }
}

fn inheritable_copy(handle: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut copy = null_mut();
    // SAFETY: both pseudo handles are always valid, `handle` is open, and `copy` is a valid out pointer.
    check(unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(
            this,
            handle.as_raw_handle(),
            this,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    // SAFETY: DuplicateHandle succeeded, so `copy` is a new handle.
    unsafe { own(copy) }
}

/// The only handles that a new process inherits. The list borrows the array.
struct HandleList<'a> {
    buffer: Vec<usize>,
    _handles: &'a [RawHandle],
}

impl<'a> HandleList<'a> {
    fn new(handles: &'a [RawHandle]) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: a null list asks for the size. This call always reports an error.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: `buffer` has the size that Windows asked for.
        check(unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), 1, 0, &mut size)
        })?;
        let list = Self {
            buffer,
            _handles: handles,
        };
        // SAFETY: the list is initialized, and the lifetime keeps `handles` alive as long as the list.
        check(unsafe {
            UpdateProcThreadAttribute(
                list.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        })?;
        Ok(list)
    }

    fn pointer(&self) -> *mut c_void {
        self.buffer.as_ptr().cast_mut().cast()
    }
}

impl Drop for HandleList<'_> {
    fn drop(&mut self) {
        // SAFETY: `new` initialized the list.
        unsafe { DeleteProcThreadAttributeList(self.pointer()) };
    }
}

/// What a test program prints if exactly one test ran. With no match for its filter, it also succeeds.
#[cfg(test)]
pub(super) const ONE_PASSED: &str = "1 passed";

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    const SLEEPER: &str = "platform::windows::process::tests::sleeper";
    const SLEEP: Duration = Duration::from_secs(5);

    #[test]
    #[ignore = "other tests start it in a new process"]
    fn sleeper() {
        std::thread::sleep(SLEEP);
    }

    #[test]
    fn detached_child_reports_its_error() {
        let mut child = spawn_detached(&["--zz-no-such-option".into()], &mut None).unwrap();
        let mut text = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert!(text.contains("zz-no-such-option"), "{text}");
        assert!(!child.wait().unwrap().success());
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn detached_child_inherits_only_the_list() {
        let (mut read, write) = io::pipe().unwrap();
        let leaked = inheritable_copy(&write.into()).unwrap();
        let start = Instant::now();
        let args = ["--ignored".into(), "--exact".into(), SLEEPER.into()];
        let mut child = spawn_detached(&args, &mut None).unwrap();
        drop(leaked);
        read.read_to_end(&mut Vec::new()).unwrap();
        assert!(
            start.elapsed() < SLEEP / 2,
            "the child holds a copy of the pipe"
        );
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn the_name_comes_from_the_open_process() {
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_stem().unwrap().to_str().unwrap();
        let process = open_process(std::process::id()).unwrap().unwrap();
        assert!(has_name(&process, name).unwrap());
        assert!(!has_name(&process, "zz-another-name").unwrap());
        assert!(!has_name(&process, &name[1..]).unwrap());
    }

    #[test]
    fn watch_refuses_what_it_cannot_watch() {
        let refused = |target| ProcessWatch::new(&target).is_err();
        assert!(refused(ProcessTarget::Pid(0)));
        assert!(refused(ProcessTarget::Pid(std::process::id())));
        // OpenProcess would round this down to this process.
        assert!(refused(ProcessTarget::Pid(std::process::id() + 1)));
        assert!(refused(ProcessTarget::Name("zz-no-such-process".into())));
    }
}
