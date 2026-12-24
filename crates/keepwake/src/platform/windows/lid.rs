use std::cell::RefCell;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, TryLockError};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ACCESS_DISABLED_BY_POLICY, ERROR_ALREADY_EXISTS,
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, GetLastError, HANDLE_FLAG_INHERIT, HWND, LPARAM,
    LRESULT, STILL_ACTIVE, SetHandleInformation, WPARAM,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, QueryInformationJobObject,
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Power::{
    ACCESS_AC_POWER_SETTING_INDEX, ACCESS_DC_POWER_SETTING_INDEX, ACCESS_SCHEME, PowerEnumerate,
    PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex, PowerSetActiveScheme,
    PowerSettingAccessCheck, PowerWriteACValueIndex, PowerWriteDCValueIndex,
    RegisterPowerSettingNotification,
};
use windows_sys::Win32::System::SystemServices::{
    GUID_ACTIVE_POWERSCHEME, GUID_LIDCLOSE_ACTION, GUID_SYSTEM_BUTTON_SUBGROUP,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetExitCodeProcess, GetProcessId, OpenMutexW,
    SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GetMessageW,
    KillTimer, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, WM_APP, WM_CLOSE,
    WM_ENDSESSION, WM_POWERBROADCAST, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};
use windows_sys::core::{GUID, PCWSTR};
use windows_sys::w;

use super::marker::{self, Marker};
use super::process::spawn;
use super::pure::{Failure, Held, LidStore, Saved};
use super::security::{Local, check, check_code, own};
use crate::args::LID_GUARD;
use crate::platform::{GUARD_BUSY, GUARD_STOPPED, LID_NOT_BACK};

const READY: &str = "ready";
/// Instead of `READY` when the guard cannot rule out that it dies with another program.
const READY_IN_A_JOB: &str = "ready in a job";
/// The longest answer that the front process reads from the guard.
const MAX_ANSWER: u64 = 2048;
/// "Global" makes the name the same for every signed-in user.
const GUARD_LOCK: PCWSTR = w!("Global\\keepwake-lid-guard");
/// The number of `ExitCode::SUCCESS`.
const GUARD_RESTORED: u32 = 0;
const GUARD_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
const POST_RETRY: Duration = Duration::from_millis(100);
const RESTORE_RETRY: Duration = Duration::from_secs(2);
/// Windows ends a program that needs longer than about 5 seconds at sign-out.
const SIGN_OUT_TRIES: u32 = 15;
const SIGN_OUT_RETRY: Duration = Duration::from_millis(200);
/// Windows reports a plan switch at once. The timer covers a report that does not come.
const PLAN_CHECK: Duration = Duration::from_secs(60);
const TIMER: usize = 1;
const RETRY: u32 = WM_APP;

const MARKER_NOT_OPEN: &str = "The lid guard did not read its restore file first.";
const ENDS_WITH_CALLER: &str = "The program that started keepwake ends everything that it started when it closes. The lid \
     setting could then not be restored. Start keepwake from another terminal.";
const MAY_END_WITH_CALLER: &str = "Warning: keepwake runs in a group of programs (a Windows job), \
     and another program may end the whole group when it closes. keepwake cannot check that. The lid \
     setting would then stay changed, so this computer would stay awake with the lid closed. 'keepwake \
     stop' restores it.";
const NOT_FROM_PARENT: &str =
    "The background session did not receive the lid guard. Start keepwake again.";

/// Keeps the system awake with the lid closed. Drop restores the setting and waits for the guard.
pub struct LidBlock {
    /// `None` only after `release`, so that Drop then does nothing.
    guard: Option<Guard>,
}

struct Guard {
    /// The write end of the guard's stdin. The guard restores the setting when the last copy closes.
    stdin: OwnedHandle,
    process: OwnedHandle,
    /// The guard's stdout. `None` in the detached session.
    answers: Option<BufReader<File>>,
}

/// The next line from the guard, or an empty text at end of file.
fn next_answer(answers: &mut BufReader<File>) -> io::Result<String> {
    let mut line = String::new();
    answers.take(MAX_ANSWER).read_line(&mut line)?;
    Ok(line.trim_end().to_owned())
}

/// Like `next_answer`, but it never waits for the guard.
fn answer_so_far(answers: &mut BufReader<File>) -> Option<String> {
    let mut waiting = 0;
    // SAFETY: the pipe is open. Null means that no data is read, and `waiting` is a valid out pointer.
    unsafe {
        PeekNamedPipe(
            answers.get_ref().as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut waiting,
            null_mut(),
        )
    };
    if waiting == 0 && answers.buffer().is_empty() {
        return None;
    }
    next_answer(answers).ok()
}

impl LidBlock {
    pub fn take() -> Result<Self, String> {
        let (block, answer) = Self::start()?;
        if answer == READY_IN_A_JOB {
            let _ = writeln!(io::stderr(), "keepwake: {MAY_END_WITH_CALLER}");
        }
        Ok(block)
    }

    /// Also returns the answer of the guard.
    fn start() -> Result<(Self, String), String> {
        let failed = |e: io::Error| format!("Cannot start the lid guard: {e}. Try again.");
        let (guard_stdin, stdin) = io::pipe().map_err(failed)?;
        let (stdout, guard_stdout) = io::pipe().map_err(failed)?;
        let (guard_stdin, guard_stdout) = (guard_stdin.into(), OwnedHandle::from(guard_stdout));
        let stdio = [Some(&guard_stdin), Some(&guard_stdout), None];
        let process = spawn(&[OsString::from(LID_GUARD)], stdio).map_err(failed)?;
        // Without this, the read below would not end if the guard dies.
        drop(guard_stdout);
        let mut answers = BufReader::new(File::from(OwnedHandle::from(stdout)));
        let answer = next_answer(&mut answers);
        let block = Self {
            guard: Some(Guard {
                stdin: stdin.into(),
                process,
                answers: Some(answers),
            }),
        };
        let answer = answer.map_err(failed)?;
        match answer.as_str() {
            READY | READY_IN_A_JOB => Ok((block, answer)),
            "" => Err(GUARD_STOPPED.into()),
            // This guard changed nothing. The marker belongs to the other one.
            GUARD_BUSY => {
                block.release();
                Err(answer)
            }
            _ => Err(answer),
        }
    }

    pub fn from_parent() -> Result<Self, String> {
        let (Some(stdin), Some(process)) = (
            take_std_handle(STD_INPUT_HANDLE),
            take_std_handle(STD_OUTPUT_HANDLE),
        ) else {
            return Err(NOT_FROM_PARENT.into());
        };
        // SAFETY: both handles are open. A handle of another type makes these calls fail, not misbehave.
        let valid = unsafe {
            GetFileType(stdin.as_raw_handle()) == FILE_TYPE_PIPE
                && GetProcessId(process.as_raw_handle()) != 0
        };
        if !valid {
            return Err(NOT_FROM_PARENT.into());
        }
        Ok(Self {
            guard: Some(Guard {
                stdin,
                process,
                answers: None,
            }),
        })
    }

    /// For `Waiter`: signalled when the guard exits.
    pub fn guard_process(&self) -> io::Result<OwnedHandle> {
        self.handles().1.try_clone()
    }

    /// For `spawn_detached`: the guard's stdin and process.
    pub fn handles(&self) -> (&OwnedHandle, &OwnedHandle) {
        let guard = self
            .guard
            .as_ref()
            .expect("only `release` empties it, and that consumes the block");
        (&guard.stdin, &guard.process)
    }

    /// Closes this process's copies. The guard continues, because the detached session has its own.
    pub fn release(mut self) {
        self.guard = None;
    }

    pub fn restore(mut self) -> bool {
        self.end()
    }

    fn end(&mut self) -> bool {
        let Some(Guard {
            stdin,
            process,
            answers,
        }) = self.guard.take()
        else {
            return true;
        };
        drop(stdin);
        let mut code = STILL_ACTIVE as u32;
        // SAFETY: the process handle is open, and `code` is a valid out pointer.
        unsafe {
            WaitForSingleObject(
                process.as_raw_handle(),
                GUARD_EXIT_TIMEOUT.as_millis() as u32,
            );
            GetExitCodeProcess(process.as_raw_handle(), &mut code);
        }
        // The guard checks its marker before it lets another guard start. The marker that is there now can
        // belong to that other one.
        let restored = code == GUARD_RESTORED;
        // The last line is the present reason. A guard that restored the setting may have left one too.
        let reason = answers.and_then(|mut a| std::iter::from_fn(|| answer_so_far(&mut a)).last());
        // A guard that never changed the setting also exits with an error.
        if !restored && lid_changed() {
            let reason = reason.unwrap_or_default();
            let _ = writeln!(io::stderr(), "keepwake: {LID_NOT_BACK} {reason}");
        }
        restored
    }
}

impl Drop for LidBlock {
    fn drop(&mut self) {
        self.end();
    }
}

/// True while the lid setting is changed: a marker exists, with or without a guard.
pub fn lid_changed() -> bool {
    // A folder that this user cannot read counts too, because the setting may be changed.
    marker::path().is_ok_and(|marker| marker.try_exists().unwrap_or(true))
}

/// True if an earlier session left the lid setting changed: a marker exists and no guard runs.
pub fn lid_left_changed() -> bool {
    // The second look covers a guard that ended, and deleted its marker, after the first one.
    lid_changed() && !guard_runs() && lid_changed()
}

fn guard_runs() -> bool {
    // SAFETY: the name is NUL-terminated, and the result is a new handle or null.
    match unsafe { own(OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, GUARD_LOCK)) } {
        Ok(_) => true,
        // Any other error, such as access denied, means that the mutex exists.
        Err(e) => e.raw_os_error() != Some(ERROR_FILE_NOT_FOUND as i32),
    }
}

/// A new guard first restores what a dead guard left. Then the drop ends it.
pub fn restore_lid() -> Result<(), String> {
    let result = LidBlock::start().map(drop);
    // A guard that may not stay, because a job would end it, has still restored the setting.
    if !lid_changed() {
        return Ok(());
    }
    result.and(Err(
        "The lid guard did not restore the lid setting. Check it in the Windows power options."
            .into(),
    ))
}

/// Takes a standard handle away from this process, so that no other code reads, writes or passes it on.
fn take_std_handle(which: STD_HANDLE) -> Option<OwnedHandle> {
    // SAFETY: the calls take no pointers. After SetStdHandle, the new owner is the only user.
    unsafe {
        let handle = own(GetStdHandle(which)).ok()?;
        check(SetStdHandle(which, null_mut())).ok()?;
        check(SetHandleInformation(
            handle.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            0,
        ))
        .ok()?;
        Some(handle)
    }
}

/// The real power settings.
#[derive(Default)]
struct PowerPlans {
    /// Open while a guard uses it.
    marker: RefCell<Option<Marker>>,
}

fn explain(e: io::Error) -> Failure {
    let code = e.raw_os_error().map(|code| code as u32);
    let text = match code {
        Some(ERROR_ACCESS_DENIED) => "Windows does not let this account change the lid setting. \
             Ask an administrator, or start keepwake from a terminal that runs as administrator."
            .into(),
        Some(ERROR_ACCESS_DISABLED_BY_POLICY) => {
            "A group policy controls the lid setting on this computer. Ask an administrator.".into()
        }
        _ => format!("Windows could not read or change the lid setting: {e}. Try again."),
    };
    Failure {
        text,
        policy: code == Some(ERROR_ACCESS_DISABLED_BY_POLICY),
    }
}

fn to_number(guid: &GUID) -> u128 {
    u128::from(guid.data1) << 96
        | u128::from(guid.data2) << 80
        | u128::from(guid.data3) << 64
        | u128::from(u64::from_be_bytes(guid.data4))
}

/// Every power plan of the computer. An incomplete list is an error.
fn all_plans() -> Result<Vec<u128>, Failure> {
    let mut plans = Vec::new();
    loop {
        let mut guid = GUID::from_u128(0);
        let mut size = size_of::<GUID>() as u32;
        // SAFETY: null means every plan. The pointer and the size describe `guid`.
        let code = unsafe {
            PowerEnumerate(
                null_mut(),
                null(),
                null(),
                ACCESS_SCHEME,
                plans.len() as u32,
                (&raw mut guid).cast(),
                &mut size,
            )
        };
        if code == ERROR_NO_MORE_ITEMS {
            break;
        }
        check_code(code).map_err(explain)?;
        plans.push(to_number(&guid));
    }
    // Microsoft does not name the code that ends the list, so check that the list makes sense.
    if plans.contains(&active_plan()?) {
        Ok(plans)
    } else {
        Err("Windows did not list its power plans. Try again.".into())
    }
}

fn active_plan() -> Result<u128, Failure> {
    let mut scheme = null_mut();
    // SAFETY: the first argument must be null, and `scheme` is a valid out pointer.
    check_code(unsafe { PowerGetActiveScheme(null_mut(), &mut scheme) }).map_err(explain)?;
    let _free = Local(scheme.cast());
    // SAFETY: the call succeeded, so `scheme` points to a GUID until `_free` drops.
    Ok(to_number(unsafe { &*scheme }))
}

impl LidStore for PowerPlans {
    fn active(&self) -> Result<u128, Failure> {
        active_plan()
    }

    fn read(&self, scheme: u128) -> Result<Option<Saved>, Failure> {
        let guid = GUID::from_u128(scheme);
        let (group, setting) = (&GUID_SYSTEM_BUTTON_SUBGROUP, &GUID_LIDCLOSE_ACTION);
        let (mut ac, mut dc) = (0, 0);
        // SAFETY: the first argument must be null, and every other pointer is valid.
        let codes = unsafe {
            [
                PowerReadACValueIndex(null_mut(), &guid, group, setting, &mut ac),
                PowerReadDCValueIndex(null_mut(), &guid, group, setting, &mut dc),
            ]
        };
        match codes.into_iter().try_for_each(check_code) {
            Ok(()) => Ok(Some(Saved { scheme, ac, dc })),
            // Microsoft names no error code for a deleted plan, so the list of plans decides.
            Err(_) if !all_plans()?.contains(&scheme) => Ok(None),
            Err(e) => Err(explain(e)),
        }
    }

    fn write(&self, values: Saved) -> Result<(), Failure> {
        let guid = GUID::from_u128(values.scheme);
        let (group, setting) = (&GUID_SYSTEM_BUTTON_SUBGROUP, &GUID_LIDCLOSE_ACTION);
        // SAFETY: the first argument must be null, and every other pointer is valid.
        check_code(unsafe { PowerWriteACValueIndex(null_mut(), &guid, group, setting, values.ac) })
            .map_err(explain)?;
        // SAFETY: as above.
        check_code(unsafe { PowerWriteDCValueIndex(null_mut(), &guid, group, setting, values.dc) })
            .map_err(explain)?;
        Ok(())
    }

    fn activate(&self, scheme: u128) -> Result<(), Failure> {
        let guid = GUID::from_u128(scheme);
        // SAFETY: the first argument must be null, and `guid` is valid.
        check_code(unsafe { PowerSetActiveScheme(null_mut(), &guid) }).map_err(explain)
    }

    fn left_over(&self) -> Result<Vec<Saved>, Failure> {
        let (marker, plans) = Marker::open(marker::path()?)?;
        *self.marker.borrow_mut() = Some(marker);
        Ok(plans)
    }

    fn mark(&self, saved: Saved) -> Result<(), Failure> {
        match &mut *self.marker.borrow_mut() {
            Some(marker) => Ok(marker.add(saved)?),
            None => Err(MARKER_NOT_OPEN.into()),
        }
    }

    fn delete_marker(&self) -> Result<(), Failure> {
        match &mut *self.marker.borrow_mut() {
            Some(marker) => Ok(marker.delete()?),
            None => Err(MARKER_NOT_OPEN.into()),
        }
    }
}

/// Windows accepts values that a group policy overrides, so they would have no effect.
fn check_policy() -> Result<(), Failure> {
    for access in [ACCESS_AC_POWER_SETTING_INDEX, ACCESS_DC_POWER_SETTING_INDEX] {
        // SAFETY: the GUID is a constant.
        check_code(unsafe { PowerSettingAccessCheck(access, &GUID_LIDCLOSE_ACTION) })
            .map_err(explain)?;
    }
    Ok(())
}

/// What the guard holds, and must put back.
static HELD: Mutex<Option<(PowerPlans, Held)>> = Mutex::new(None);
/// The guard only restores from now on.
static ENDING: AtomicBool = AtomicBool::new(false);
/// The setting is restored, or a policy forbids that.
static SETTLED: AtomicBool = AtomicBool::new(false);

/// `None` = the guard is in the middle of a change, and Windows called the window again. Waiting would
/// then never end.
fn with_held(
    action: fn(&mut Held, &PowerPlans) -> Result<(), Failure>,
) -> Option<Result<(), Failure>> {
    let mut held = match HELD.try_lock() {
        Ok(held) => held,
        Err(TryLockError::WouldBlock) => return None,
        Err(TryLockError::Poisoned(held)) => held.into_inner(),
    };
    let (plans, held) = held.as_mut()?;
    Some(action(held, plans))
}

fn restore_held() -> Result<(), Failure> {
    with_held(Held::restore).unwrap_or_else(|| Err("The lid guard is busy.".into()))
}

/// Restores the setting and ends the message loop. After a failure, only the timer calls this again, for
/// as long as it takes. Meanwhile the loop goes on, because Windows and other programs wait for the window.
fn finish(window: HWND) {
    let first = !ENDING.swap(true, Ordering::Relaxed);
    match restore_held() {
        Ok(()) => settle(),
        Err(e) => {
            if first || e.policy {
                answer(&e.text);
            }
            if e.policy {
                // The marker stays, so `status` and `stop` still warn.
                settle();
            } else {
                retry_later(window);
            }
        }
    }
}

fn settle() {
    SETTLED.store(true, Ordering::Relaxed);
    // SAFETY: the call takes no pointers.
    unsafe { PostQuitMessage(0) };
}

fn retry_later(window: HWND) {
    // SAFETY: a window of this thread. The same number replaces the timer that already runs.
    if unsafe { SetTimer(window, TIMER, RESTORE_RETRY.as_millis() as u32, None) } != 0 {
        return;
    }
    // SAFETY: as above. Two sources of retries would come faster than the pause.
    unsafe { KillTimer(window, TIMER) };
    // HWND is a pointer, which a thread cannot take.
    let window = window as usize;
    let wait_and_post = move || {
        std::thread::sleep(RESTORE_RETRY);
        post(window, RETRY);
    };
    if std::thread::Builder::new().spawn(wait_and_post).is_err() {
        wait_and_post();
    }
}

/// Posts a message to the window of the guard, and tries until Windows takes it.
fn post(window: usize, message: u32) {
    // SAFETY: a window of this process. If it no longer exists, the call fails and nothing else happens.
    while unsafe { PostMessageW(window as HWND, message, 0, 0) } == 0 {
        std::thread::sleep(POST_RETRY);
    }
}

#[derive(Debug, PartialEq)]
enum Job {
    None,
    /// Windows ends everything in it when the last handle to it closes.
    Kills,
    /// It does not, but it can be inside other jobs, and Windows shows only the innermost one.
    MayKill,
}

/// The job of this process. `spawn` already left every job that lets its programs out.
fn job() -> io::Result<Job> {
    let mut in_job = 0;
    // SAFETY: the pseudo handle is always valid, null means any job, and `in_job` is a valid out pointer.
    check(unsafe { IsProcessInJob(GetCurrentProcess(), null_mut(), &mut in_job) })?;
    if in_job == 0 {
        return Ok(Job::None);
    }
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: null means the job of this process. The pointer and the size describe `limits`.
    check(unsafe {
        QueryInformationJobObject(
            null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of_val(&limits) as u32,
            null_mut(),
        )
    })?;
    let kills = limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0;
    Ok(if kills { Job::Kills } else { Job::MayKill })
}

fn answer(line: &str) {
    // If the front process is gone, stdin is at its end too, and the guard restores the setting.
    let _ = writeln!(io::stdout(), "{}", line.replace(['\r', '\n'], " "));
}

/// Entry of the hidden `__lid-guard` command. It holds the setting until its stdin closes.
pub fn run_lid_guard() -> ExitCode {
    match guard() {
        Ok(code) => code,
        Err(e) => {
            answer(&e.text);
            ExitCode::FAILURE
        }
    }
}

fn guard() -> Result<ExitCode, Failure> {
    // SAFETY: the calls take no pointers. An invalid handle gives another type.
    if unsafe { GetFileType(GetStdHandle(STD_INPUT_HANDLE)) } != FILE_TYPE_PIPE {
        return Err(
            "Only keepwake itself can start the lid guard. Use: keepwake start --lid".into(),
        );
    }
    let _only_guard = take_guard_lock()?;
    let failed = |e: io::Error| format!("Cannot start the lid guard: {e}. Try again.");
    // Windows ends a process without a window at sign-out, with no chance to restore the setting.
    let window = create_window().map_err(failed)?;
    check_policy()?;
    let plans = PowerPlans::default();
    // This also restores what a dead guard left. It needs no guard that lives long, so it comes first.
    let mut held = Held::new(&plans)?;
    let ready = match job().map_err(failed)? {
        Job::None => READY,
        Job::MayKill => READY_IN_A_JOB,
        Job::Kills => return Err(ENDS_WITH_CALLER.into()),
    };
    let result = held.follow(&plans);
    *HELD.lock().unwrap_or_else(PoisonError::into_inner) = Some((plans, held));
    let code = match result {
        Ok(()) => {
            answer(ready);
            watch_session_and_plan(window);
            ExitCode::SUCCESS
        }
        Err(e) => {
            answer(&e.text);
            finish(window);
            ExitCode::FAILURE
        }
    };
    run_until_settled(window);
    Ok(if lid_changed() {
        ExitCode::FAILURE
    } else {
        code
    })
}

fn watch_session_and_plan(window: HWND) {
    // SAFETY: a window of this thread, and a constant GUID. The timer needs no function.
    unsafe {
        // Without this registration, the timer still finds a plan switch.
        RegisterPowerSettingNotification(
            window,
            &GUID_ACTIVE_POWERSCHEME,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        );
        SetTimer(window, TIMER, PLAN_CHECK.as_millis() as u32, None);
    }
    // HWND is a pointer, which a thread cannot take.
    let window = window as usize;
    std::thread::spawn(move || {
        // Any input is ignored. Only the end of the pipe counts.
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        post(window, WM_CLOSE);
    });
}

/// Another program can end the message loop with WM_QUIT. The setting must be restored then too.
fn run_until_settled(window: HWND) {
    while !SETTLED.load(Ordering::Relaxed) {
        run_messages();
        if !ENDING.load(Ordering::Relaxed) {
            finish(window);
        }
    }
}

fn run_messages() {
    let mut message = MSG::default();
    // SAFETY: `message` is valid for each call. The result is 0 for WM_QUIT and -1 for an error.
    unsafe {
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

/// The mutex exists while a guard runs, in any Windows session. Windows removes it when the guard dies.
fn take_guard_lock() -> Result<OwnedHandle, String> {
    // SAFETY: the name is NUL-terminated, and GetLastError runs right after the call that sets it.
    let (mutex, code) = unsafe {
        let mutex = CreateMutexW(null(), 0, GUARD_LOCK);
        (mutex, GetLastError())
    };
    // SAFETY: CreateMutexW returned a new handle or null.
    let mutex = unsafe { own(mutex) };
    match (mutex, code) {
        // Access denied: the mutex belongs to another user.
        (_, ERROR_ALREADY_EXISTS | ERROR_ACCESS_DENIED) => Err(GUARD_BUSY.into()),
        (Ok(mutex), _) => Ok(mutex),
        (Err(_), code) => Err(format!(
            "Cannot start the lid guard: {}. Try again.",
            io::Error::from_raw_os_error(code as i32)
        )),
    }
}

/// A hidden top-level window. A message-only window would not get WM_ENDSESSION.
fn create_window() -> io::Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        lpszClassName: w!("keepwake-lid-guard"),
        ..Default::default()
    };
    // SAFETY: the class and the names live through the calls. Null means no parent, menu or module.
    unsafe {
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        let window = CreateWindowExW(
            0,
            class.lpszClassName,
            w!("keepwake lid guard"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if window.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(window)
        }
    }
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_ENDSESSION if w != 0 => {
            // Windows may end the process right after this returns. On failure the marker stays.
            for _ in 0..SIGN_OUT_TRIES {
                if restore_held().is_ok() {
                    settle();
                    return 0;
                }
                std::thread::sleep(SIGN_OUT_RETRY);
            }
            if !ENDING.load(Ordering::Relaxed) {
                finish(window);
            }
            0
        }
        WM_TIMER | RETRY if ENDING.load(Ordering::Relaxed) => {
            if !SETTLED.load(Ordering::Relaxed) {
                finish(window);
            }
            0
        }
        // A restore can cause a power event itself, so an event must not start the next try.
        WM_POWERBROADCAST if ENDING.load(Ordering::Relaxed) => 1,
        // Any power event counts, because some programs switch the plan when the charger goes.
        WM_TIMER | WM_POWERBROADCAST => {
            // After a failed switch, the lid is not held in the new plan. The end of the guard then ends
            // the session.
            if with_held(Held::follow).is_some_and(|result| result.is_err()) {
                finish(window);
            }
            1
        }
        WM_CLOSE => {
            if !ENDING.load(Ordering::Relaxed) {
                finish(window);
            }
            0
        }
        // SAFETY: these are the arguments that Windows passed in.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock;
    use crate::platform::{Event, Waiter, spawn_detached, windows::process::ONE_PASSED};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, PostThreadMessageW, SMTO_NORMAL, SendMessageTimeoutW, WM_NULL,
        WM_QUIT,
    };

    // No test here writes a power setting.
    #[test]
    fn the_active_scheme_has_lid_values() {
        let scheme = PowerPlans::default().active().unwrap();
        println!(
            "scheme {scheme:032x}: {:?}",
            PowerPlans::default().read(scheme)
        );
    }

    #[test]
    fn a_plan_that_is_not_in_the_list_does_not_exist() {
        assert!(all_plans().unwrap().contains(&active_plan().unwrap()));
        assert_eq!(PowerPlans::default().read(1), Ok(None));
    }

    const EXPECTED_JOB: &str = "KEEPWAKE_TEST_JOB";

    #[test]
    #[ignore = "another test starts it in a new process"]
    fn see_the_job() {
        // The other test closes stdin after it has put this process into the job.
        io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
        let expected = std::env::var(EXPECTED_JOB).unwrap();
        assert_eq!(format!("{:?}", job().unwrap()), expected);
    }

    fn new_job(kills: bool) -> OwnedHandle {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        if kills {
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        // SAFETY: null means default security and no name. The result is a new handle or null.
        let job = unsafe { own(CreateJobObjectW(null(), null())) }.unwrap();
        // SAFETY: the handle is open, and the pointer and the size describe `limits`.
        check(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })
        .unwrap();
        job
    }

    #[test]
    fn the_guard_sees_a_job_that_would_or_could_end_it() {
        // Each list starts with the outer job.
        for (kills, expected) in [
            (&[true][..], Job::Kills),
            (&[false], Job::MayKill),
            (&[false, true], Job::Kills),
            (&[true, false], Job::MayKill),
        ] {
            let jobs: Vec<_> = kills.iter().map(|&kills| new_job(kills)).collect();
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "platform::windows::lid::tests::see_the_job",
                ])
                .env(EXPECTED_JOB, format!("{expected:?}"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            for job in &jobs {
                // SAFETY: both handles are open.
                check(unsafe {
                    AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle())
                })
                .unwrap();
            }
            // This closes stdin first.
            let out = child.wait_with_output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && text.contains(ONE_PASSED),
                "{kills:?}, {out:?}"
            );
        }
    }

    #[test]
    fn the_window_answers_while_a_restore_fails() {
        let dir = std::env::temp_dir().join(format!("keepwake-{}-window", std::process::id()));
        // While this test holds the lock, every restore fails. With no plan held, it changes no setting.
        let mut held = HELD.lock().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let guard = std::thread::spawn(move || {
            let window = create_window().unwrap();
            finish(window);
            sender.send(window as usize).unwrap();
            run_until_settled(window);
        });
        let window = receiver.recv().unwrap() as HWND;
        let answers = || {
            let mut result = 0;
            // SAFETY: the window lives until `guard` ends, and `result` is a valid out pointer.
            unsafe {
                SendMessageTimeoutW(window, WM_NULL, 0, 0, SMTO_NORMAL, 1000, &mut result) != 0
            }
        };
        assert!(answers());
        // A program that ends the loop, and the power event of the restore itself.
        // SAFETY: null means that the process number is not wanted.
        let posted = unsafe {
            let thread = GetWindowThreadProcessId(window, null_mut());
            PostThreadMessageW(thread, WM_QUIT, 0, 0) != 0
                && PostMessageW(window, WM_POWERBROADCAST, 0, 0) != 0
        };
        assert!(posted && answers());
        std::thread::sleep(RESTORE_RETRY + POST_RETRY);
        assert!(!guard.is_finished());
        let (marker, _) = Marker::open(dir.join("lid-restore")).unwrap();
        let plans = PowerPlans {
            marker: RefCell::new(Some(marker)),
        };
        *held = Some((plans, Held::default()));
        drop(held);
        guard.join().unwrap();
    }

    #[test]
    fn guid_and_number_match() {
        let number = 0x5ca83367_6e45_459f_a27b_476b1d01c936;
        assert_eq!(to_number(&GUID_LIDCLOSE_ACTION), number);
        assert_eq!(to_number(&GUID::from_u128(number)), number);
    }

    #[test]
    fn only_one_guard_lock_exists() {
        let first = take_guard_lock().unwrap();
        assert!(take_guard_lock().is_err());
        assert!(guard_runs());
        drop(first);
        assert!(!guard_runs());
        assert!(take_guard_lock().is_ok());
    }

    const ADOPT: &str = "platform::windows::lid::tests::adopt";
    /// Goes to stderr, because the stdout of that process is the guard.
    const ADOPTED: &str = "adopted";

    /// A stand-in for the guard: a program that exits when its stdin closes. It changes no setting.
    fn stand_in() -> LidBlock {
        let (read, write) = io::pipe().unwrap();
        let program =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\sort.exe");
        let guard = Command::new(program)
            .stdin(read)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        LidBlock {
            guard: Some(Guard {
                stdin: write.into(),
                process: guard.into(),
                answers: None,
            }),
        }
    }

    #[test]
    fn only_a_guard_that_exits_with_success_has_restored_the_setting() {
        for (code, restored) in [(0, true), (1, false)] {
            let guard = Command::new("cmd")
                .args(["/c", "exit", &code.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let block = LidBlock {
                guard: Some(Guard {
                    stdin: io::pipe().unwrap().1.into(),
                    process: guard.into(),
                    answers: None,
                }),
            };
            assert_eq!(block.restore(), restored, "{code}");
        }
    }

    fn exits_within(process: &OwnedHandle, milliseconds: u32) -> bool {
        // SAFETY: the process handle is open.
        unsafe { WaitForSingleObject(process.as_raw_handle(), milliseconds) == WAIT_OBJECT_0 }
    }

    #[test]
    #[ignore = "another test starts it in a new process"]
    fn adopt() {
        let block = LidBlock::from_parent().unwrap();
        assert!(LidBlock::from_parent().is_err());
        std::thread::sleep(Duration::from_secs(1));
        drop(block);
        write!(io::stderr(), "{ADOPTED}").unwrap();
    }

    #[test]
    fn guard_lives_until_the_detached_session_ends() {
        let block = stand_in();
        let guard = block.guard_process().unwrap();
        let args = ["--ignored".into(), "--exact".into(), ADOPT.into()];
        let mut child = spawn_detached(&args, &mut Some(block)).unwrap();
        assert!(!exits_within(&guard, 300));
        let text = io::read_to_string(child.stderr.take().unwrap()).unwrap();
        assert!(
            child.wait().unwrap().success() && text.contains(ADOPTED),
            "{text}"
        );
        assert!(exits_within(&guard, 5000));
    }

    #[test]
    fn waiter_sees_the_guard_exit() {
        let dir = std::env::temp_dir().join(format!("keepwake-{}-guard", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut block = stand_in();
        let mut waiter = Waiter::bind(&dir, None, Some(&block)).unwrap();
        assert!(matches!(
            waiter
                .wait(clock::after(Duration::from_millis(100)))
                .unwrap(),
            Event::Timeout
        ));
        // Replacing the pipe closes the only write end, so the stand-in exits.
        block.guard.as_mut().unwrap().stdin = io::pipe().unwrap().1.into();
        assert!(matches!(
            waiter.wait(clock::after(Duration::from_secs(5))).unwrap(),
            Event::GuardExited
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
