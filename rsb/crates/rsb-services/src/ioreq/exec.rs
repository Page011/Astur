//! `rsb.exec.run` / `spawn`: programs started suspended, put in a job object
//! before they run (so killing a widget kills the whole tree), with only
//! their own output pipes inherited.
//!
//! An installed look's programs (`IoGrant.hardened`) also pass a block list
//! and a writable-file check here, where the resolved exe is known, and run
//! at Low integrity in a one-process job with no console.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rsb_core::element::InstanceId;
use rsb_core::io::{ExecResult, ExecSpec, IoError, IoEventKind, IoGrant, IoId, ProgramRef, limits, quote_arg};
use rsb_core::permissions::{Need, Permissions, listed_block, program_key};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::{
    CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE, PSID, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, WinLowLabelSid,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA, OPEN_EXISTING, ReadFile,
    WRITE_DAC, WRITE_OWNER,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_UILIMIT_DESKTOP,
    JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
    JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
    JOB_OBJECT_UILIMIT_WRITECLIPBOARD, JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, ResumeThread, STARTF_USESHOWWINDOW,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use super::send;
use crate::Sink;
use crate::win::{Owned, manual_event, signal, wide};

const RUNNING: u8 = 0;
/// Killed by `Cancel { id }`: the requester is told.
const CANCELLED: u8 = 1;
/// Killed by `CancelOwner` or shutdown: nobody is listening, no event.
const SILENT: u8 = 2;

/// After the program exits its output readers get this long to reach end of
/// file; a descendant still holding the pipe is then killed with the job.
const READER_GRACE: Duration = Duration::from_secs(2);

struct Proc {
    owner: InstanceId,
    cancel: Arc<Owned>,
    mode: Arc<AtomicU8>,
}

#[derive(Default)]
struct State {
    procs: HashMap<IoId, Proc>,
}

pub(crate) struct ExecManager {
    sink: Arc<Sink>,
    state: Arc<Mutex<State>>,
}

fn lock(s: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

impl ExecManager {
    pub(crate) fn new(sink: Arc<Sink>) -> ExecManager {
        ExecManager { sink, state: Arc::default() }
    }

    pub(crate) fn start(&self, id: IoId, owner: InstanceId, spec: ExecSpec, grant: Arc<IoGrant>, stream: bool) {
        let cancel = match manual_event() {
            Ok(e) => Arc::new(e),
            Err(e) => {
                send(&self.sink, id, owner, IoEventKind::ExecDone(Err(IoError::Spawn(e))));
                return;
            }
        };
        let mode = Arc::new(AtomicU8::new(RUNNING));
        {
            let mut st = lock(&self.state);
            let mine = st.procs.values().filter(|p| p.owner == owner).count();
            if mine >= limits::EXEC_MAX_PROCESSES_PER_INSTANCE || st.procs.len() >= limits::EXEC_MAX_PROCESSES_TOTAL {
                drop(st);
                send(&self.sink, id, owner, IoEventKind::ExecDone(Err(IoError::Busy)));
                return;
            }
            st.procs.insert(id, Proc { owner, cancel: cancel.clone(), mode: mode.clone() });
        }
        let sink = self.sink.clone();
        let state = self.state.clone();
        let spawned = std::thread::Builder::new().name("rsb-exec".into()).spawn(move || {
            let result = run_process(&sink, id, owner, &spec, &grant, stream, &cancel, &mode);
            lock(&state).procs.remove(&id);
            match mode.load(Ordering::Acquire) {
                SILENT => {}
                CANCELLED => send(&sink, id, owner, IoEventKind::ExecDone(Err(IoError::Cancelled))),
                _ => send(&sink, id, owner, IoEventKind::ExecDone(result)),
            }
        });
        if spawned.is_err() {
            lock(&self.state).procs.remove(&id);
            send(&self.sink, id, owner, IoEventKind::ExecDone(Err(IoError::Busy)));
        }
    }

    pub(crate) fn cancel(&self, id: IoId) {
        if let Some(p) = lock(&self.state).procs.get(&id) {
            let _ = p.mode.compare_exchange(RUNNING, CANCELLED, Ordering::AcqRel, Ordering::Acquire);
            signal(&p.cancel);
        }
    }

    pub(crate) fn cancel_owner(&self, owner: InstanceId) {
        for p in lock(&self.state).procs.values().filter(|p| p.owner == owner) {
            p.mode.store(SILENT, Ordering::Release);
            signal(&p.cancel);
        }
    }

    pub(crate) fn shutdown(&self) {
        for p in lock(&self.state).procs.values() {
            p.mode.store(SILENT, Ordering::Release);
            signal(&p.cancel);
        }
        super::wait_until(Duration::from_millis(800), || lock(&self.state).procs.is_empty());
    }
}

// ------------------------------------------------------------ command line

/// The program on PATH (absolute entries only, `.exe` only) or the absolute
/// path asked for. Never the current folder or the app folder.
pub(crate) fn resolve_program(program: &ProgramRef) -> Result<PathBuf, IoError> {
    match program {
        ProgramRef::Name(name) => {
            let file = format!("{}.exe", program_key(name));
            let path = std::env::var_os("PATH").unwrap_or_default();
            for dir in std::env::split_paths(&path) {
                if dir.is_absolute() {
                    let candidate = dir.join(&file);
                    if candidate.is_file() {
                        return Ok(candidate);
                    }
                }
            }
            Err(IoError::Spawn("the program was not found on PATH".into()))
        }
        ProgramRef::Path(p) => {
            let is_exe = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
            if !p.is_absolute() || !is_exe {
                return Err(IoError::BadRequest("a program path must be an absolute path to an .exe".into()));
            }
            if p.is_file() { Ok(p.clone()) } else { Err(IoError::Spawn("the program was not found".into())) }
        }
    }
}

fn command_line(exe: &Path, spec: &ExecSpec) -> String {
    let mut line = format!("\"{}\"", exe.to_string_lossy());
    match &spec.raw_tail {
        Some(tail) => {
            line.push_str(" /d /c ");
            line.push_str(tail);
        }
        None => {
            for a in &spec.args {
                line.push(' ');
                line.push_str(&quote_arg(a));
            }
        }
    }
    line
}

// -------------------------------------------------------------- the process

struct Pipes {
    read: Owned,
    write: Owned,
}

fn make_pipe() -> Result<Pipes, IoError> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: true.into(),
    };
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    // SAFETY: both out pointers are live; the attributes are fully initialised.
    unsafe { CreatePipe(&mut r, &mut w, Some(&sa), 0) }.map_err(|e| IoError::Spawn(format!("pipe: {e}")))?;
    let (read, write) = (Owned(r), Owned(w));
    // Our end is not inherited by anyone.
    // SAFETY: `read` is a live handle.
    unsafe { SetHandleInformation(read.get(), HANDLE_FLAG_INHERIT.0, Default::default()) }
        .map_err(|e| IoError::Spawn(format!("pipe: {e}")))?;
    Ok(Pipes { read, write })
}

fn open_nul() -> Result<Owned, IoError> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: true.into(),
    };
    let name = wide("NUL");
    // SAFETY: `name` is NUL-terminated and outlives the call.
    unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&sa),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map(Owned)
    .map_err(|e| IoError::Spawn(format!("stdin: {e}")))
}

fn make_job(sandbox: Option<&Sandbox>) -> Result<Owned, IoError> {
    // SAFETY: no pointers are passed; the job handle is owned by the result.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
        .map(Owned)
        .map_err(|e| IoError::Spawn(format!("job: {e}")))?;
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if let Some(s) = sandbox {
        // One process: anything it tries to start fails, so nothing runs
        // outside these limits.
        info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = 1;
        if let Some(bytes) = s.memory {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            info.ProcessMemoryLimit = bytes;
        }
    }
    // SAFETY: `info` is a valid JOBOBJECT_EXTENDED_LIMIT_INFORMATION and the size passed is its size.
    unsafe {
        SetInformationJobObject(
            job.get(),
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(|e| IoError::Spawn(format!("job: {e}")))?;
    Ok(job)
}

struct Started {
    process: Owned,
    job: Owned,
    out: Owned,
    err: Owned,
}

/// What a hardened program runs inside, on top of the usual job.
struct Sandbox {
    /// The program as a refusal names it (`exec:tasklist`).
    need: String,
    /// A memory cap per process (`run_hardened`).
    memory: Option<usize>,
}

impl Sandbox {
    fn refuse(&self, why: &str) -> IoError {
        IoError::NotPermitted(format!("{} ({why})", self.need))
    }
}

/// Any step of the sandbox failing refuses the program: it never runs
/// unsandboxed instead.
const CANT_SANDBOX: &str = "can't sandbox programs here";

/// The program as a permission names it: `exec:tasklist`, `exec:C:/x/y.exe`.
fn need_of(program: &ProgramRef) -> String {
    let text = match program {
        ProgramRef::Name(n) => program_key(n),
        ProgramRef::Path(p) => p.to_string_lossy().replace('\\', "/"),
    };
    Need::Exec(text).to_string()
}

/// This process's token with every privilege but change-notify dropped and
/// a Low integrity label: what a hardened program runs as. Low integrity
/// stops it writing the user's files and HKCU and reaching other processes
/// and windows; it does not stop reads or the network.
fn low_token() -> windows::core::Result<Owned> {
    let mut own = HANDLE::default();
    // SAFETY: the pseudo handle is always valid; `own` receives a new handle.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
            &mut own,
        )
    }?;
    let own = Owned(own);
    let mut restricted = HANDLE::default();
    // SAFETY: `own` is a live token handle; `restricted` receives a new handle.
    unsafe { CreateRestrictedToken(own.get(), DISABLE_MAX_PRIVILEGE, None, None, None, &mut restricted) }?;
    let restricted = Owned(restricted);
    // u32 elements: a SID is 4-byte aligned.
    let mut sid = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
    let mut size = SECURITY_MAX_SID_SIZE;
    let psid = PSID(sid.as_mut_ptr().cast());
    // SAFETY: `sid` holds `size` bytes.
    unsafe { CreateWellKnownSid(WinLowLabelSid, None, Some(psid), &mut size) }?;
    let label =
        TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: psid, Attributes: SE_GROUP_INTEGRITY as u32 } };
    // SAFETY: `label` points at `sid`, which outlives the call; the length covers both.
    unsafe {
        SetTokenInformation(
            restricted.get(),
            TokenIntegrityLevel,
            (&raw const label).cast(),
            size_of::<TOKEN_MANDATORY_LABEL>() as u32 + size,
        )
    }?;
    Ok(restricted)
}

fn in_job(process: HANDLE) -> windows::core::Result<bool> {
    let mut inside = BOOL::default();
    // SAFETY: `process` is a live process handle and `inside` a live out pointer.
    unsafe { IsProcessInJob(process, None, &mut inside) }?;
    Ok(inside.as_bool())
}

/// Every UI limit on a job.
fn limit_ui(job: &Owned) -> windows::core::Result<()> {
    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    // SAFETY: `ui` is a valid JOBOBJECT_BASIC_UI_RESTRICTIONS and the size passed is its size.
    unsafe {
        SetInformationJobObject(
            job.get(),
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )
    }
}

fn create(exe: &Path, line: &str, cwd: &Path, sandbox: Option<&Sandbox>) -> Result<Started, IoError> {
    let out = make_pipe()?;
    let err = make_pipe()?;
    let nul = open_nul()?;
    let job = make_job(sandbox)?;
    let token = match sandbox {
        Some(s) => Some(low_token().map_err(|e| {
            log::warn!("no Low integrity token: {e}");
            s.refuse(CANT_SANDBOX)
        })?),
        None => None,
    };

    // Only these three handles are inherited by the child.
    let inherited = [nul.get(), out.write.get(), err.write.get()];
    let mut size = 0usize;
    // SAFETY: a size query; it fails with the needed length, which is the expected result.
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
    let mut attr_buf = vec![0usize; size.div_ceil(size_of::<usize>()).max(1)];
    let attrs = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr().cast());
    // SAFETY: `attr_buf` is at least `size` bytes, aligned for a pointer.
    unsafe { InitializeProcThreadAttributeList(Some(attrs), 1, None, &mut size) }
        .map_err(|e| IoError::Spawn(format!("attributes: {e}")))?;
    // SAFETY: `inherited` outlives CreateProcessW below; the list holds the pointer, not a copy.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attrs,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(inherited.as_ptr().cast()),
            size_of_val(&inherited),
            None,
            None,
        )
    };
    if let Err(e) = updated {
        // SAFETY: the list was initialised above.
        unsafe { DeleteProcThreadAttributeList(attrs) };
        return Err(IoError::Spawn(format!("attributes: {e}")));
    }

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    startup.StartupInfo.hStdInput = nul.get();
    startup.StartupInfo.hStdOutput = out.write.get();
    startup.StartupInfo.hStdError = err.write.get();
    startup.StartupInfo.wShowWindow = 0; // SW_HIDE
    startup.lpAttributeList = attrs;

    let app = wide(&exe.to_string_lossy());
    let dir = wide(&cwd.to_string_lossy());
    let launch = |flags: PROCESS_CREATION_FLAGS| {
        let mut cmd = wide(line);
        let mut info = PROCESS_INFORMATION::default();
        let si = &raw const startup.StartupInfo;
        // SAFETY: every buffer is NUL-terminated and outlives the call; `startup` is a valid STARTUPINFOEXW
        // (EXTENDED_STARTUPINFO_PRESENT) whose attribute list is initialised. A restricted copy of this
        // process's own token needs no extra privilege to start a process with.
        let created = unsafe {
            match &token {
                Some(t) => CreateProcessAsUserW(
                    Some(t.get()),
                    PCWSTR(app.as_ptr()),
                    Some(PWSTR(cmd.as_mut_ptr())),
                    None,
                    None,
                    true,
                    flags,
                    None,
                    PCWSTR(dir.as_ptr()),
                    si,
                    &mut info,
                ),
                None => CreateProcessW(
                    PCWSTR(app.as_ptr()),
                    Some(PWSTR(cmd.as_mut_ptr())),
                    None,
                    None,
                    true,
                    flags,
                    None,
                    PCWSTR(dir.as_ptr()),
                    si,
                    &mut info,
                ),
            }
        };
        created.map(|()| info)
    };
    let flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    let created = if token.is_some() {
        // No console.
        let flags = flags | DETACHED_PROCESS;
        // Out of rsb's own job when that job allows it, so the program's job
        // can take the UI limits.
        match launch(flags | CREATE_BREAKAWAY_FROM_JOB) {
            // The outer job forbids breaking away: the program stays in it.
            Err(e) if win32_code(&e) == ERROR_ACCESS_DENIED.0 => launch(flags),
            r => r,
        }
    } else {
        launch(flags | CREATE_NO_WINDOW)
    };
    // SAFETY: the list was initialised above and is no longer needed.
    unsafe { DeleteProcThreadAttributeList(attrs) };
    let info = created.map_err(|e| IoError::Spawn(spawn_reason(&e)))?;
    let process = Owned(info.hProcess);
    let thread = Owned(info.hThread);

    // Into the job before the first instruction runs, so nothing it starts can escape.
    let limited = match sandbox.map(|_| in_job(process.get())) {
        // A job with UI limits cannot nest, so a program left inside rsb's
        // own job (cargo's and some terminals' forbid breaking away) runs
        // without them.
        Some(Ok(true)) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                log::warn!("clipboard and window limits are off: rsb runs inside another job");
            }
            Ok(())
        }
        Some(Ok(false)) => limit_ui(&job),
        Some(Err(e)) => Err(e),
        None => Ok(()),
    };
    // SAFETY: both handles are live.
    let assigned = limited.and_then(|()| unsafe { AssignProcessToJobObject(job.get(), process.get()) });
    if let Err(e) = assigned {
        // SAFETY: terminates the suspended child we just made.
        let _ = unsafe { TerminateProcess(process.get(), 1) };
        return Err(match sandbox {
            Some(s) => {
                log::warn!("a hardened program could not be put in its job: {e}");
                s.refuse(CANT_SANDBOX)
            }
            None => IoError::Spawn(format!("job: {e}")),
        });
    }
    // SAFETY: `thread` is the suspended main thread of the new process.
    unsafe { ResumeThread(thread.get()) };
    // Our copies of the child's ends close here (the Pipes drop), so the
    // readers see end of file when the child side is gone.
    Ok(Started { process, job, out: out.read, err: err.read })
}

/// The Windows error code inside an `HRESULT` made from one.
fn win32_code(e: &windows::core::Error) -> u32 {
    (e.code().0 & 0xFFFF) as u32
}

/// A readable reason that never names a path.
fn spawn_reason(e: &windows::core::Error) -> String {
    let code = win32_code(e);
    match code {
        2 | 3 => "the program or its folder was not found".into(),
        5 => "access to the program was denied".into(),
        193 => "the file is not a valid program".into(),
        267 => "the working folder is not valid".into(),
        _ => format!("Windows error {code}"),
    }
}

// ------------------------------------------------------------------ readers

struct Limiter {
    window: Instant,
    count: u32,
    dropped: u64,
}

struct Stream {
    sink: Arc<Sink>,
    id: IoId,
    owner: InstanceId,
    mode: Arc<AtomicU8>,
    limiter: Arc<Mutex<Limiter>>,
}

impl Stream {
    fn line(&self, stderr: bool, bytes: &[u8], cut: bool) {
        if self.mode.load(Ordering::Acquire) != RUNNING {
            return;
        }
        {
            let mut l = self.limiter.lock().unwrap_or_else(|e| e.into_inner());
            if l.window.elapsed() >= Duration::from_secs(1) {
                l.window = Instant::now();
                l.count = 0;
            }
            if l.count >= limits::EXEC_MAX_LINES_PER_SEC {
                l.dropped += 1;
                return;
            }
            l.count += 1;
        }
        let mut text = String::from_utf8_lossy(bytes).into_owned();
        if cut {
            text.push_str(" [cut]");
        }
        send(&self.sink, self.id, self.owner, IoEventKind::ExecLine { stderr, line: text });
    }
}

enum Sinkmode {
    Collect { max: usize },
    Lines(Stream),
}

struct Collected {
    bytes: Vec<u8>,
    truncated: bool,
}

/// Reads until the pipe closes. `Collect` keeps up to `max` bytes and drains
/// the rest; `Lines` emits whole lines.
fn read_pipe(pipe: Owned, stderr: bool, mode: Sinkmode) -> Collected {
    let mut buf = vec![0u8; 8192];
    let mut collected = Collected { bytes: Vec::new(), truncated: false };
    let mut pending: Vec<u8> = Vec::new();
    let mut discarding = false;
    loop {
        let mut n = 0u32;
        // SAFETY: `buf` is a writable slice and `n` a live out pointer; the handle is the pipe's read end.
        let r = unsafe { ReadFile(pipe.get(), Some(&mut buf), Some(&mut n), None) };
        if r.is_err() || n == 0 {
            break;
        }
        let chunk = &buf[..n as usize];
        match &mode {
            Sinkmode::Collect { max } => {
                let room = max.saturating_sub(collected.bytes.len());
                if chunk.len() > room {
                    collected.truncated = true;
                }
                collected.bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
            }
            Sinkmode::Lines(stream) => {
                for &b in chunk {
                    if b == b'\n' {
                        if !discarding {
                            if pending.last() == Some(&b'\r') {
                                pending.pop();
                            }
                            stream.line(stderr, &pending, false);
                        }
                        pending.clear();
                        discarding = false;
                    } else if !discarding {
                        pending.push(b);
                        if pending.len() >= limits::EXEC_MAX_LINE {
                            stream.line(stderr, &pending, true);
                            pending.clear();
                            // The rest of an over-long line is dropped.
                            discarding = true;
                        }
                    }
                }
            }
        }
    }
    if let Sinkmode::Lines(stream) = &mode
        && !pending.is_empty()
        && !discarding
    {
        if pending.last() == Some(&b'\r') {
            pending.pop();
        }
        stream.line(stderr, &pending, false);
    }
    collected
}

// ----------------------------------------------------------------- the run

#[allow(clippy::too_many_arguments)]
fn run_process(
    sink: &Arc<Sink>,
    id: IoId,
    owner: InstanceId,
    spec: &ExecSpec,
    grant: &IoGrant,
    stream: bool,
    cancel: &Owned,
    mode: &Arc<AtomicU8>,
) -> Result<ExecResult, IoError> {
    // The runtime checked this already; checking again costs nothing.
    let raw = spec.raw_tail.is_some();
    let allows = |p: &Permissions| p.check_exec_args(&spec.program, (!raw).then_some(&spec.args[..]));
    if let Err(need) = allows(&grant.permissions) {
        return Err(IoError::NotPermitted(need.to_string()));
    }
    // Developer mode frees the command it approved, never the widget's other programs.
    let sandboxed = grant.hardened && allows(&grant.permissions.approved_only(&grant.developer)).is_err();
    let sandbox = sandboxed.then(|| Sandbox { need: need_of(&spec.program), memory: None });
    if let Some(s) = &sandbox
        && raw
    {
        return Err(s.refuse("installed looks can't run shell lines"));
    }
    let exe = resolve_program(&spec.program)?;
    if let Some(s) = &sandbox
        && let Some(why) = hardened_refusal(&exe)
    {
        return Err(s.refuse(why));
    }
    let line = command_line(&exe, spec);
    // Windows looks for DLLs, and many programs look for their config and
    // modules, in the working folder. A widget's own folder is the one place
    // its author (or a package) controls, so the default is the program's own
    // folder, which Windows searches first anyway. A widget that wants its own
    // folder says so: `cwd = "."`. An installed look's program always starts
    // in its own folder.
    let cwd = match &spec.cwd {
        Some(c) if sandbox.is_none() => c.clone(),
        _ => exe.parent().map_or_else(|| grant.env.temp.clone(), Path::to_path_buf),
    };
    let started = create(&exe, &line, &cwd, sandbox.as_ref())?;

    let max = spec.max_output.clamp(1, limits::EXEC_MAX_OUTPUT);
    let limiter = Arc::new(Mutex::new(Limiter { window: Instant::now(), count: 0, dropped: 0 }));
    let make_mode = |_: bool| {
        if stream {
            Sinkmode::Lines(Stream { sink: sink.clone(), id, owner, mode: mode.clone(), limiter: limiter.clone() })
        } else {
            Sinkmode::Collect { max }
        }
    };
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let reader = |pipe: Owned, stderr: bool| {
        let m = make_mode(stderr);
        let done = done_tx.clone();
        std::thread::Builder::new().name("rsb-exec-read".into()).spawn(move || {
            let c = read_pipe(pipe, stderr, m);
            let _ = done.send(());
            c
        })
    };
    let r_out = reader(started.out, false).map_err(|e| IoError::Spawn(format!("reader: {e}")))?;
    let r_err = reader(started.err, true).map_err(|e| IoError::Spawn(format!("reader: {e}")))?;
    drop(done_tx);

    let timeout = match spec.timeout {
        Some(t) => Some(t.min(limits::EXEC_MAX_TIMEOUT)),
        None if stream => None,
        None => Some(limits::EXEC_DEFAULT_TIMEOUT),
    };
    let wait_ms = timeout.map_or(u32::MAX, |t| t.as_millis().min(u128::from(u32::MAX - 1)) as u32);
    // SAFETY: both handles are live: the process handle and the cancel event.
    let waited = unsafe { WaitForMultipleObjects(&[started.process.get(), cancel.get()], false, wait_ms) };
    let exited = waited == WAIT_OBJECT_0;
    let timed_out = waited == WAIT_TIMEOUT;
    if !exited {
        // SAFETY: the job is live; killing it ends the program and everything it started.
        let _ = unsafe { TerminateJobObject(started.job.get(), 1) };
    } else {
        // Let the readers reach end of file; a descendant that kept the pipe open is killed.
        let mut finished = 0;
        let end = Instant::now() + READER_GRACE;
        while finished < 2 {
            match done_rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(()) => finished += 1,
                Err(_) => break,
            }
        }
        if finished < 2 {
            // SAFETY: as above.
            let _ = unsafe { TerminateJobObject(started.job.get(), 1) };
        }
    }
    let out = r_out.join().unwrap_or(Collected { bytes: Vec::new(), truncated: false });
    let err = r_err.join().unwrap_or(Collected { bytes: Vec::new(), truncated: false });

    let code = if exited {
        let mut code = 0u32;
        // SAFETY: the process handle is live and `code` a live out pointer.
        unsafe { GetExitCodeProcess(started.process.get(), &mut code) }.ok().map(|()| code as i32)
    } else {
        None
    };
    let dropped = limiter.lock().unwrap_or_else(|e| e.into_inner()).dropped;
    if dropped > 0 {
        log::warn!("{}: dropped {dropped} output lines over {} a second", grant.widget, limits::EXEC_MAX_LINES_PER_SEC);
    }
    Ok(ExecResult {
        code,
        stdout: String::from_utf8_lossy(&out.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&err.bytes).into_owned(),
        timed_out,
        truncated: out.truncated || err.truncated,
    })
}

// ------------------------------------------------------------ sandboxed run

/// Why an installed look's program may not run, judged on the file its name
/// resolved to: a block list, or an exe or folder the user can change (so a
/// look's own download, or anything running as the user, could have put it
/// there or swap it later). Refusing rather than trying the next PATH entry
/// keeps the answer the same as what the user approved.
fn hardened_refusal(exe: &Path) -> Option<&'static str> {
    if let Some(why) = listed_block(&exe.to_string_lossy()) {
        return Some(why);
    }
    // Writing (in a folder: adding a file), or giving oneself that right, as an owner always can.
    let can_change = |path: &Path, flags| {
        [FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER].into_iter().any(|access| writable(try_open(path, access, flags)))
    };
    if exe.parent().is_none_or(|folder| can_change(folder, FILE_FLAG_BACKUP_SEMANTICS)) {
        return Some("in a folder any app can change");
    }
    if can_change(exe, FILE_ATTRIBUTE_NORMAL) {
        return Some("any app can change it");
    }
    None
}

/// Opens `path` for `access` and closes it again. `Err` is the Windows error.
fn try_open(path: &Path, access: FILE_ACCESS_RIGHTS, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Result<(), u32> {
    let name = wide(&path.to_string_lossy());
    // SAFETY: `name` is NUL-terminated and outlives the call; the handle is closed at once.
    unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map(|h| drop(Owned(h)))
    .map_err(|e| win32_code(&e))
}

/// Whether an open for writing means the user can write. Only "access
/// denied" says no. Every other failure counts as writable: a sharing
/// violation (a running copy of the exe) comes after the access check
/// passed, and an error nobody expected must not let a program through.
fn writable(open: Result<(), u32>) -> bool {
    open != Err(ERROR_ACCESS_DENIED.0)
}

/// The `--check` child's memory cap.
const HARDENED_MEMORY: usize = 1 << 30;

/// Runs `exe` with `args` sandboxed (Low integrity, one process, no console,
/// 1 GiB of memory) and returns its stdout, at most `max_out` bytes; stderr
/// is dropped and the process is killed at `limit`. For `rsb install
/// --check`, which runs `rsb.exe` itself, so no PATH lookup, block list or
/// writable check applies. Over `limit` or over `max_out` is an error.
pub fn run_hardened(exe: &Path, args: &[String], limit: Duration, max_out: usize) -> Result<Vec<u8>, String> {
    let mut line = format!("\"{}\"", exe.to_string_lossy());
    for a in args {
        line.push(' ');
        line.push_str(&quote_arg(a));
    }
    let sandbox = Sandbox { need: need_of(&ProgramRef::Path(exe.to_path_buf())), memory: Some(HARDENED_MEMORY) };
    let cwd = exe.parent().ok_or("the program has no folder")?;
    let started = create(exe, &line, cwd, Some(&sandbox)).map_err(|e| e.to_string())?;
    let read = |pipe: Owned, max: usize| {
        std::thread::Builder::new()
            .name("rsb-hardened-read".into())
            .spawn(move || read_pipe(pipe, false, Sinkmode::Collect { max }))
            .map_err(|e| format!("reader: {e}"))
    };
    let out = read(started.out, max_out)?;
    // Drained and dropped, so a chatty program never blocks on it.
    let err = read(started.err, 0)?;
    let wait_ms = limit.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: the process handle is live.
    let waited = unsafe { WaitForSingleObject(started.process.get(), wait_ms) };
    // On a time out this ends the program; after an exit nothing is left in
    // the job (one process). Either way the pipes close and the readers end.
    // SAFETY: the job is live.
    let _ = unsafe { TerminateJobObject(started.job.get(), 1) };
    let out = out.join().map_err(|_| "the reader stopped".to_string())?;
    let _ = err.join();
    if waited != WAIT_OBJECT_0 {
        return Err(format!("it ran over {} ms", limit.as_millis()));
    }
    if out.truncated {
        return Err(format!("it printed over {max_out} bytes"));
    }
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_access_denied_means_not_writable() {
        assert!(!writable(Err(ERROR_ACCESS_DENIED.0)));
        assert!(writable(Ok(())));
        // A sharing violation: a running copy, and the access check passed.
        assert!(writable(Err(32)));
        for other in [2, 3, 87, 1920] {
            assert!(writable(Err(other)), "{other}");
        }
    }

    #[test]
    fn an_owner_who_may_not_write_can_still_change_it() {
        let icacls = |path: &Path, args: &[&str]| {
            let out = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        let dir = std::env::temp_dir().join(format!("rsb-owner-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("tool.exe");
        std::fs::write(&exe, "x").unwrap();
        // Everyone may read and run it, nobody may write; it is still this user's own.
        icacls(&dir, &["/inheritance:r", "/grant:r", "*S-1-1-0:(OI)(CI)(RX)"]);
        let write = try_open(&exe, FILE_WRITE_DATA, FILE_ATTRIBUTE_NORMAL);
        let why = hardened_refusal(&exe);
        icacls(&dir, &["/reset", "/t"]);
        std::fs::remove_dir_all(&dir).unwrap();
        // GitHub's runners are administrators, who may write to it all the same.
        let admin = std::env::var_os("RSB_TESTS_IGNORE_ELEVATION").is_some();
        assert!(admin || !writable(write), "{write:?}");
        assert_eq!(why, Some("in a folder any app can change"));
    }

    #[test]
    fn a_hardened_job_carries_every_limit() {
        use windows::Win32::System::JobObjects::QueryInformationJobObject;
        let job = make_job(Some(&Sandbox { need: String::new(), memory: Some(1 << 30) })).unwrap();
        limit_ui(&job).unwrap();
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let mut ui = JOBOBJECT_BASIC_UI_RESTRICTIONS::default();
        for (class, out, size) in [
            (JobObjectExtendedLimitInformation, (&raw mut info).cast(), size_of_val(&info)),
            (JobObjectBasicUIRestrictions, (&raw mut ui).cast(), size_of_val(&ui)),
        ] {
            // SAFETY: `out` is a live buffer of the size passed and the job handle is live.
            unsafe { QueryInformationJobObject(Some(job.get()), class, out, size as u32, None) }.unwrap();
        }
        let basic = info.BasicLimitInformation;
        for flag in
            [JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_PROCESS_MEMORY]
        {
            assert!(basic.LimitFlags.contains(flag), "{flag:?} is not in {:?}", basic.LimitFlags);
        }
        assert_eq!((basic.ActiveProcessLimit, info.ProcessMemoryLimit), (1, 1 << 30));
        assert_eq!(ui.UIRestrictionsClass.0, 0xFF, "handles, clipboard, settings, atoms, desktop and sign-out");
    }

    #[test]
    fn a_name_is_looked_up_on_path_only() {
        assert!(matches!(
            resolve_program(&ProgramRef::Name("definitely-not-a-program-xyz".into())),
            Err(IoError::Spawn(_))
        ));
        assert!(matches!(resolve_program(&ProgramRef::Path("relative.exe".into())), Err(IoError::BadRequest(_))));
        assert!(matches!(resolve_program(&ProgramRef::Path("C:\\x\\y.bat".into())), Err(IoError::BadRequest(_))));
    }
}
