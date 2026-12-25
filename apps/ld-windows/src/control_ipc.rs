//! Windows pipe plumbing for the Debug recording-control channel.
//!
//! The single resident Debug instance owns one named pipe
//! (`\\.\pipe\LocalDictation.Control.v1`) and writes a `<pid>.lock` file next
//! to the settings directory. A one-shot `--test-recording-start|stop` client
//! enumerates those locks, refuses unless exactly one live instance remains,
//! then sends one command line over the pipe and prints the reply. The server
//! injects `HotkeyEvent::TriggerDown`/`TriggerUp` into the same channel the
//! mouse hook uses, so the CLI follows the real hot-key path (state machine,
//! capture, ASR, commit) without synthesising input events.

use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use ld_core::hotkey::HotkeyEvent;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_TYPE_MESSAGE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::control::{
    client_exit_code, client_selection_message, format_control_response, parse_control_response,
    parse_lock_pids, select_instance, ControlCommand, ControlResponse, InstanceSelection,
    CONTROL_PIPE_NAME,
};

const STILL_ACTIVE: u32 = 259;
const PIPE_BUFFER: u32 = 4096;

/// `ConnectNamedPipe` reports 535 when the client already connected before
/// the call; that connection is valid and must be served, not discarded.
const ERROR_PIPE_CONNECTED: u32 = 535;

/// Bounded connect retry: a client launched in the same instant as the
/// resident instance can otherwise observe FILE_NOT_FOUND while the server
/// thread has not created the pipe yet. Retries are short and deadline-bound
/// so a genuinely absent server still fails loudly and quickly enough.
pub const CONTROL_CONNECT_RETRY_DEADLINE: std::time::Duration =
    std::time::Duration::from_millis(2000);
const CONTROL_CONNECT_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

fn wide(text: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Existence of this session-local kernel object guards both builds, before
/// hooks, capture, the tray or debug IPC start. The OS closes it on a crash.
pub struct ResidentGuard(windows_sys::Win32::Foundation::HANDLE);
impl Drop for ResidentGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl ResidentGuard {
    pub fn acquire() -> Result<Self, String> {
        Self::named(r"Local\LocalDictation.Resident.v1")
    }

    fn named(name: &str) -> Result<Self, String> {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
        let name = wide(name);
        unsafe {
            let handle = windows_sys::Win32::System::Threading::CreateMutexW(
                std::ptr::null(),
                0,
                name.as_ptr(),
            );
            let error = GetLastError();
            if handle.is_null() {
                return Err(if error == ERROR_ACCESS_DENIED {
                    "已有实例在运行或无权访问实例锁".into()
                } else {
                    format!("创建实例锁失败 ({error})")
                });
            }
            let guard = Self(handle);
            if error == ERROR_ALREADY_EXISTS {
                return Err("已有实例在运行".into());
            }
            Ok(guard)
        }
    }
}

pub fn restart_token() -> Result<String, String> {
    let pid = std::process::id();
    let created = creation_time(pid).ok_or("无法核验当前进程的启动时间")?;
    Ok(format!("{pid}@{created}"))
}

pub fn wait_for_restart(token: &str) -> Result<(), String> {
    // Accept a PID alone for old launchers. New launchers pin its creation
    // time so an unrelated process reusing the PID cannot delay handoff.
    let (pid, created) = match token.split_once('@') {
        Some((pid, created)) => (
            pid,
            Some(created.parse::<u64>().map_err(|_| "无效的启动时间")?),
        ),
        None => (token, None),
    };
    let pid = pid
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid != 0)
        .ok_or("无效的进程编号")?;
    wait_for_exit(pid, created, 15000)
}

fn wait_for_exit(pid: u32, created: Option<u64>, timeout: u32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let access = if created.is_some() {
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION
        } else {
            PROCESS_SYNCHRONIZE
        };
        let handle = OpenProcess(access, 0, pid);
        if handle.is_null() {
            return if GetLastError() == ERROR_INVALID_PARAMETER {
                Ok(())
            } else {
                Err("无法等待原实例退出".into())
            };
        }
        if let Some(expected) = created {
            let mut start = Default::default();
            if windows_sys::Win32::System::Threading::GetProcessTimes(
                handle,
                &mut start,
                &mut Default::default(),
                &mut Default::default(),
                &mut Default::default(),
            ) == 0
            {
                CloseHandle(handle);
                return Err("无法核验原进程".into());
            }
            if (u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime)) != expected
            {
                CloseHandle(handle);
                return Ok(());
            }
        }
        let result = WaitForSingleObject(handle, timeout);
        CloseHandle(handle);
        if result != WAIT_OBJECT_0 {
            return Err("原实例未及时退出，已取消第二次启动".into());
        }
    }
    Ok(())
}

pub(crate) fn creation_time(pid: u32) -> Option<u64> {
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut start = Default::default();
        let mut code = 0;
        let ok = GetProcessTimes(
            handle,
            &mut start,
            &mut Default::default(),
            &mut Default::default(),
            &mut Default::default(),
        ) != 0
            && GetExitCodeProcess(handle, &mut code) != 0
            && code == STILL_ACTIVE;
        CloseHandle(handle);
        ok.then_some((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
    }
}

fn matches_instance(dir: &std::path::Path, pid: u32) -> bool {
    let file = dir.join(format!("{pid}.lock"));
    let Some(start) = creation_time(pid) else {
        return false;
    };
    std::fs::read_to_string(file).is_ok_and(|s| s.trim() == format!("{pid} {start}"))
}

/// Only called after acquiring the resident guard, never by a probing client.
pub fn prune_stale(dir: &std::path::Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for pid in parse_lock_pids(
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned()),
        ) {
            if !matches_instance(dir, pid) {
                let _ = std::fs::remove_file(dir.join(format!("{pid}.lock")));
            }
        }
    }
}

/// Resident-instance enumeration: parse the lock directory and classify.
pub fn select_resident_instance(instances_dir: &std::path::Path) -> InstanceSelection {
    let pids: Vec<u32> = match std::fs::read_dir(instances_dir) {
        Ok(entries) => parse_lock_pids(
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned()),
        ),
        Err(_) => Vec::new(),
    };
    select_instance(|pid| matches_instance(instances_dir, pid), &pids)
}

fn connect_pipe_over(pipe_name: &str) -> Option<isize> {
    let name = wide(pipe_name);
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(handle as isize)
    }
}

fn write_all(handle: isize, bytes: &[u8]) -> bool {
    let mut written = 0u32;
    let ok = unsafe {
        WriteFile(
            handle as _,
            bytes.as_ptr(),
            bytes.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        )
    };
    ok != 0
}

fn read_line(handle: isize) -> Option<String> {
    let mut buffer = vec![0u8; PIPE_BUFFER as usize];
    let mut collected = Vec::new();
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle as _,
                buffer.as_mut_ptr(),
                PIPE_BUFFER,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            break;
        }
        collected.extend_from_slice(&buffer[..read as usize]);
        if collected.last() == Some(&b'\n') {
            break;
        }
    }
    if collected.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&collected).trim().to_string())
}

/// Sends one command over the production pipe and maps the reply to an exit code.
/// gate35: the expected target identity travels on the wire after the
/// command word (`corr <pid> <class> [automation_id]`); `None` entries are
/// omitted (gate50 adds the optional child-focus AutomationId).
pub type TargetExpectation = (Option<u32>, Option<String>, Option<String>);

pub fn send_to_pipe(
    command: ControlCommand,
    expectation: Option<TargetExpectation>,
) -> (i32, String) {
    send_over(CONTROL_PIPE_NAME, command, expectation)
}

/// gate54: serialization shared by the client and the end-to-end tests.
pub fn wire_payload(command: &ControlCommand, expectation: Option<&TargetExpectation>) -> String {
    let mut line = String::from(command.as_text());
    if let Some((pid, class, focus_id)) = expectation {
        match pid {
            Some(pid) => {
                line.push(' ');
                line.push_str(&pid.to_string());
            }
            None => line.push_str(" -"),
        }
        if let Some(class) = class {
            line.push(' ');
            line.push_str(class);
        }
        if let Some(focus_id) = focus_id {
            line.push(' ');
            line.push_str(focus_id);
        }
    }
    line
}

/// gate54: server-side parse shared by the pipe server and the end-to-end
/// tests. A malformed expectation line yields `None` so the server can refuse
/// loudly instead of injecting with lost expectations.
pub fn parse_wire_line(line: &str) -> Option<(ControlCommand, Option<TargetExpectation>)> {
    let mut words = line.split_whitespace();
    let command = match words.next()? {
        "corr" => ControlCommand::CorrFixture,
        "corr-apply" => ControlCommand::CorrApplyFixture,
        "insert" => ControlCommand::InsertFixture,
        "dry" => ControlCommand::InsertDry,
        _ => return None,
    };
    // gate61: the deterministic fixture-apply verb carries no payload by
    // design - any trailing token refuses the whole line, so the server
    // replies malformed and dispatches nothing.
    if command == ControlCommand::CorrApplyFixture {
        return match words.next() {
            None => Some((command, None)),
            Some(_) => None,
        };
    }
    // gate54: a bare command word means "no expectation"; a malformed pid
    // token still refuses the whole line.
    let pid = match words.next() {
        None => return Some((command, None)),
        Some("-") => None,
        Some(value) => Some(value.parse::<u32>().ok()?),
    };
    let class = match words.next() {
        None | Some("-") => None,
        Some(value) => Some(value.to_string()),
    };
    let focus_id = match words.next() {
        None | Some("-") => None,
        Some(value) => Some(value.to_string()),
    };
    Some((command, Some((pid, class, focus_id))))
}

fn hotkey_event_for(
    command: &ControlCommand,
    expectation: Option<TargetExpectation>,
) -> HotkeyEvent {
    let (pid, class, focus_id) = match expectation {
        Some(expectation) => expectation,
        None => (None, None, None),
    };
    match command {
        ControlCommand::CorrFixture => HotkeyEvent::CorrFixture(pid, class, focus_id),
        ControlCommand::CorrApplyFixture => HotkeyEvent::CorrApplyFixture,
        ControlCommand::InsertFixture => HotkeyEvent::InsertFixture(pid, class, focus_id),
        ControlCommand::InsertDry => HotkeyEvent::InsertDry(pid, class, focus_id),
        _ => HotkeyEvent::TriggerDown,
    }
}

/// Sends one command over `pipe_name` with a bounded connect retry.
pub fn send_over(
    pipe_name: &str,
    command: ControlCommand,
    expectation: Option<TargetExpectation>,
) -> (i32, String) {
    let deadline = std::time::Instant::now() + CONTROL_CONNECT_RETRY_DEADLINE;
    let handle = loop {
        if let Some(handle) = connect_pipe_over(pipe_name) {
            break handle;
        }
        if std::time::Instant::now() >= deadline {
            return (
                1,
                format!("控制命令 {} 失败：无法连接控制管道", command.as_text()),
            );
        }
        std::thread::sleep(CONTROL_CONNECT_RETRY_INTERVAL);
    };
    let response = {
        let mut line = wire_payload(&command, expectation.as_ref());
        line.push('\n');
        if !write_all(handle, line.as_bytes()) {
            ControlResponse::Err("写入控制管道失败".to_string())
        } else {
            match read_line(handle) {
                Some(line) => parse_control_response(&line),
                None => ControlResponse::Err("控制管道未返回响应".to_string()),
            }
        }
    };
    unsafe { CloseHandle(handle as _) };
    client_exit_code(command, &response)
}

/// One-shot client: unique-instance selection, then one pipe round trip.
pub fn run_client(
    command: ControlCommand,
    instances_dir: &std::path::Path,
    expectation: Option<TargetExpectation>,
) -> (i32, String) {
    match select_resident_instance(instances_dir) {
        InstanceSelection::Unique(_) => send_to_pipe(command, expectation),
        selection => {
            let message = client_selection_message(&selection);
            (1, format!("控制命令 {} 失败：{message}", command.as_text()))
        }
    }
}

/// Resident pipe server: one named pipe, one command per connection, replied
/// to and disconnected so the next client can connect. Runs until the process
/// exits; the instances lock file is the uniqueness gate on the client side.
pub fn spawn_control_server(
    senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>>,
) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
    spawn_control_server_over(senders, CONTROL_PIPE_NAME)
}

/// Spawns the resident pipe server on `pipe_name`. The returned receiver fires
/// once the first `CreateNamedPipeW` succeeds, so tests can wait for a
/// server-ready handshake instead of racing the server thread.
pub fn spawn_control_server_over(
    senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>>,
    pipe_name: &str,
) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let pipe_name = pipe_name.to_string();
    let handle = std::thread::Builder::new()
        .name("ld-control-server".to_string())
        .spawn(move || {
            // One pipe instance for the lifetime of the server: recreating it
            // per connection left a window in which a client could connect
            // before `ConnectNamedPipe` ran (ERROR_PIPE_CONNECTED) and have
            // its connection discarded, losing the command with no reply
            // (gate19b stop round-trip failure). The handle simply returns to
            // the listening state after `DisconnectNamedPipe`.
            let pipe = {
                let name = wide(&pipe_name);
                let pipe = unsafe {
                    CreateNamedPipeW(
                        name.as_ptr(),
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                        1,
                        PIPE_BUFFER,
                        PIPE_BUFFER,
                        0,
                        std::ptr::null(),
                    )
                };
                if pipe == INVALID_HANDLE_VALUE {
                    return;
                }
                pipe
            };
            let _ = ready_tx.send(());
            loop {
                let connected = unsafe { ConnectNamedPipe(pipe as _, std::ptr::null_mut()) };
                let last_error = unsafe { GetLastError() };
                if connected == 0 && last_error != ERROR_PIPE_CONNECTED {
                    // The client vanished before the connection completed or
                    // the pipe was interrupted; keep the handle listening and
                    // retry instead of destroying the instance.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                if let Some(line) = read_line(pipe as isize) {
                    // gate35: `corr [pid] [class]` carries the fixture's
                    // intended-target expectation; `-` means "no pid".
                    let response = {
                        let mut words = line.split_whitespace();
                        match words.next() {
                            Some("start") => dispatch(&senders, HotkeyEvent::TriggerDown),
                            Some("stop") => dispatch(&senders, HotkeyEvent::TriggerUp),
                            Some("corr" | "corr-apply" | "insert" | "dry") => {
                                // gate54: the shared parse refuses malformed
                                // expectation lines instead of dropping them.
                                match parse_wire_line(&line) {
                                    Some((command, expectation)) => {
                                        dispatch(&senders, hotkey_event_for(&command, expectation))
                                    }
                                    None => {
                                        ControlResponse::Err("控制命令期望字段格式错误".to_string())
                                    }
                                }
                            }
                            other => ControlResponse::Err(format!(
                                "unknown command: {}",
                                other.unwrap_or("<empty>")
                            )),
                        }
                    };
                    write_all(pipe as isize, format_control_response(&response).as_bytes());
                    unsafe {
                        FlushFileBuffers(pipe as _);
                    }
                }
                unsafe {
                    DisconnectNamedPipe(pipe as _);
                }
            }
        })
        .expect("cannot spawn the control pipe server thread");
    (handle, ready_rx)
}

fn dispatch(
    senders: &Arc<Mutex<Option<SyncSender<HotkeyEvent>>>>,
    event: HotkeyEvent,
) -> ControlResponse {
    let sender = senders.lock().ok().and_then(|guard| guard.clone());
    match sender {
        Some(sender) => match sender.try_send(event) {
            Ok(()) => ControlResponse::Ok,
            Err(error) => ControlResponse::Err(format!("控制事件通道满或已关闭：{error}")),
        },
        None => ControlResponse::Err("主实例尚未建立按键事件通道".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        hotkey_event_for, parse_wire_line, wire_payload, ControlCommand, TargetExpectation,
    };
    use crate::control::parse_test_target_expectation_strict;

    #[test]
    fn wire_round_trips_every_command_and_expectation() {
        for command in [
            ControlCommand::CorrFixture,
            ControlCommand::InsertFixture,
            ControlCommand::InsertDry,
        ] {
            for expectation in [
                Some((
                    Some(42),
                    Some("Chrome_WidgetWin_1".to_string()),
                    Some("ld-ce-1".to_string()),
                )),
                Some((Some(42), Some("Chrome_WidgetWin_1".to_string()), None)),
                Some((None, Some("Notepad".to_string()), None)),
                Some((None, None, None)),
                None,
            ] {
                let line = wire_payload(&command, expectation.as_ref());
                let parsed = parse_wire_line(&line);
                let expected_word = command.as_text().to_string();
                let got = parsed
                    .map(|(command, expectation)| (command.as_text().to_string(), expectation));
                match expectation {
                    None => assert_eq!(got, Some((expected_word, None))),
                    Some(expectation) => assert_eq!(got, Some((expected_word, Some(expectation)))),
                }
            }
        }
        // gate61: corr-apply round-trips bare only; any payload line is
        // refused by the shared parser (the server then dispatches nothing).
        let line = wire_payload(&ControlCommand::CorrApplyFixture, None);
        assert_eq!(
            parse_wire_line(&line),
            Some((ControlCommand::CorrApplyFixture, None))
        );
        for payload in ["corr-apply 42", "corr-apply 42 Notepad", "corr-apply -"] {
            assert_eq!(parse_wire_line(payload), None, "{payload}");
        }
    }

    #[test]
    fn end_to_end_cli_serialization_server_parse_and_preflight() {
        // Official CLI arguments -> strict parse -> wire -> server parse ->
        // the same preflight verdict the server would compute.
        let args = vec![
            "--test-target-class=Chrome_WidgetWin_1".to_string(),
            "--test-target-pid=42".to_string(),
            "--test-fixture-focus-id=ld-ce-1".to_string(),
        ];
        let (class, pid, focus_id, any) = parse_test_target_expectation_strict(&args)
            .expect("strict parse accepts the official arguments");
        assert!(any);
        let expectation: TargetExpectation = (pid, class.clone(), focus_id.clone());
        let line = wire_payload(&ControlCommand::InsertFixture, Some(&expectation));
        let (command, parsed) = parse_wire_line(&line).expect("server parse accepts the line");
        assert!(matches!(command, ControlCommand::InsertFixture));
        let parsed = parsed.expect("expectation survived the wire");
        assert_eq!(
            parsed,
            (
                Some(42),
                Some("Chrome_WidgetWin_1".to_string()),
                Some("ld-ce-1".to_string()),
            )
        );
        // Correct id proceeds; a wrong id refuses; a lost id is an explicit
        // Skip, never a silent proceed.
        assert_eq!(
            ld_core::text_commit_plan::child_focus_verdict(parsed.2.as_deref(), Some("ld-ce-1")),
            ld_core::text_commit_plan::ChildFocusVerdict::Proceed
        );
        assert_eq!(
            ld_core::text_commit_plan::child_focus_verdict(parsed.2.as_deref(), Some("ld-input-1")),
            ld_core::text_commit_plan::ChildFocusVerdict::Mismatch
        );
        assert_eq!(
            ld_core::text_commit_plan::child_focus_verdict(None, Some("ld-ce-1")),
            ld_core::text_commit_plan::ChildFocusVerdict::Skip
        );
        // Malformed or empty explicit restrictions error instead of
        // degrading to no-expectation injection.
        assert!(
            parse_test_target_expectation_strict(&["--test-target-pid=abc".to_string()]).is_err()
        );
        assert!(
            parse_test_target_expectation_strict(&["--test-target-class=".to_string()]).is_err()
        );
        assert!(
            parse_test_target_expectation_strict(&["--test-fixture-focus-id=".to_string()])
                .is_err()
        );
        // The hotkey event carries the parsed expectation end to end.
        let event = hotkey_event_for(&ControlCommand::InsertFixture, Some(parsed));
        assert!(matches!(
            event,
            ld_core::hotkey::HotkeyEvent::InsertFixture(Some(42), _, Some(_))
        ));
    }
    use super::*;

    const RT_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.RoundTrip";
    const NS_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.NoServer";
    const LS_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.LateServer";
    // gate20: every test owns a distinct pipe name, and every name uses the
    // canonical `\\.\pipe\` prefix. Two faults caused the gate20 ready-handshake
    // timeouts: (a) the cross-talk servers used `\ .\pipe\` (missing the
    // leading double backslash), which CreateNamedPipeW rejects, so the
    // create-retry loop never succeeded and ready never fired; (b) two tests
    // shared RT_PIPE, and under parallel scheduling the winner's resident
    // server holds the single instance for the process lifetime while the
    // loser retries CreateNamedPipeW forever until its ready times out.
    const RT2_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.RoundTrip2";
    const CORR_APPLY_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.CorrApply";
    const CROSS_A_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.CrossA";
    const CROSS_B_PIPE: &str = r"\\.\pipe\LocalDictation.ControlTest.CrossB";

    #[test]
    fn control_pipe_round_trip_accepts_start_and_stop() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<HotkeyEvent>(8);
        let senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> = Arc::new(Mutex::new(Some(tx)));
        let (_server, ready) = spawn_control_server_over(Arc::clone(&senders), RT_PIPE);
        // Server-ready handshake removes the gate13 startup race: the client
        // never connects before the first CreateNamedPipeW succeeded.
        ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server ready handshake");
        let (code, message) = send_over(RT_PIPE, ControlCommand::Start, None);
        assert_eq!(code, 0, "start round trip failed: {message}");
        assert!(matches!(rx.recv(), Ok(HotkeyEvent::TriggerDown)));
        let (code, message) = send_over(RT_PIPE, ControlCommand::Stop, None);
        assert_eq!(code, 0, "stop round trip failed: {message}");
        assert!(matches!(rx.recv(), Ok(HotkeyEvent::TriggerUp)));
    }

    #[test]
    fn consecutive_round_trips_on_one_pipe_never_lose_a_reply() {
        // gate19b regression: the resident server must recycle connections
        // without dropping commands, so three back-to-back start/stop pairs
        // on the same pipe name all reply in order.
        let (tx, rx) = std::sync::mpsc::sync_channel::<HotkeyEvent>(8);
        let senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> = Arc::new(Mutex::new(Some(tx)));
        let (_server, ready) = spawn_control_server_over(Arc::clone(&senders), RT2_PIPE);
        ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server ready handshake");
        for round in 0..3 {
            let (code, message) = send_over(RT2_PIPE, ControlCommand::Start, None);
            assert_eq!(code, 0, "round {round} start failed: {message}");
            assert!(matches!(rx.recv(), Ok(HotkeyEvent::TriggerDown)));
            let (code, message) = send_over(RT2_PIPE, ControlCommand::Stop, None);
            assert_eq!(code, 0, "round {round} stop failed: {message}");
            assert!(matches!(rx.recv(), Ok(HotkeyEvent::TriggerUp)));
        }
    }

    #[test]
    fn servers_on_distinct_names_do_not_cross_talk() {
        // Two resident servers with test-only pipe names must not answer each
        // other's clients: every event lands on the channel of its own pipe.
        let (tx_a, rx_a) = std::sync::mpsc::sync_channel::<HotkeyEvent>(8);
        let (tx_b, rx_b) = std::sync::mpsc::sync_channel::<HotkeyEvent>(8);
        let senders_a: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> =
            Arc::new(Mutex::new(Some(tx_a)));
        let senders_b: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> =
            Arc::new(Mutex::new(Some(tx_b)));
        let (_server_a, ready_a) = spawn_control_server_over(Arc::clone(&senders_a), CROSS_A_PIPE);
        let (_server_b, ready_b) = spawn_control_server_over(Arc::clone(&senders_b), CROSS_B_PIPE);
        ready_a
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server A ready");
        ready_b
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server B ready");
        for pipe in [CROSS_A_PIPE, CROSS_B_PIPE, CROSS_A_PIPE] {
            let (code, message) = send_over(pipe, ControlCommand::Start, None);
            assert_eq!(code, 0, "cross talk failed on {pipe}: {message}");
        }
        assert!(matches!(rx_a.recv(), Ok(HotkeyEvent::TriggerDown)));
        assert!(matches!(rx_b.recv(), Ok(HotkeyEvent::TriggerDown)));
        assert!(matches!(rx_a.recv(), Ok(HotkeyEvent::TriggerDown)));
        assert_eq!(
            rx_b.try_recv().unwrap_err(),
            std::sync::mpsc::TryRecvError::Empty
        );
    }

    #[test]
    fn connect_retry_is_bounded_and_fails_loudly_without_a_server() {
        let start = std::time::Instant::now();
        let (code, message) = send_over(NS_PIPE, ControlCommand::Start, None);
        let elapsed = start.elapsed();
        assert_eq!(code, 1, "expected loud failure: {message}");
        assert!(
            message.contains("无法连接"),
            "unexpected message: {message}"
        );
        assert!(
            elapsed >= CONTROL_CONNECT_RETRY_DEADLINE,
            "retry gave up too early: {elapsed:?}"
        );
        assert!(
            elapsed < CONTROL_CONNECT_RETRY_DEADLINE + std::time::Duration::from_millis(500),
            "retry hung past its deadline: {elapsed:?}"
        );
    }

    #[test]
    fn corr_apply_round_trips_through_server_and_payload_is_refused() {
        // gate61 regression: the resident server's outer dispatch must route
        // corr-apply through the shared parser like corr/insert/dry - a
        // verb-only match there silently dropped the deterministic apply
        // as "unknown command" and no event ever reached the main loop.
        let (tx, rx) = std::sync::mpsc::sync_channel::<HotkeyEvent>(8);
        let senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> = Arc::new(Mutex::new(Some(tx)));
        let (_server, ready) = spawn_control_server_over(Arc::clone(&senders), CORR_APPLY_PIPE);
        ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("server ready handshake");
        let (code, message) = send_over(CORR_APPLY_PIPE, ControlCommand::CorrApplyFixture, None);
        assert_eq!(code, 0, "corr-apply round trip failed: {message}");
        assert!(matches!(rx.recv(), Ok(HotkeyEvent::CorrApplyFixture)));
        // Any payload on the corr-apply verb is refused and not delivered.
        let (code, message) = send_over(
            CORR_APPLY_PIPE,
            ControlCommand::CorrApplyFixture,
            Some((Some(42), Some("Notepad".to_string()), None)),
        );
        assert_eq!(code, 1, "corr-apply payload must refuse: {message}");
        assert_eq!(
            rx.try_recv().unwrap_err(),
            std::sync::mpsc::TryRecvError::Empty
        );
    }

    #[test]
    fn late_server_is_absorbed_by_the_bounded_connect_retry() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<HotkeyEvent>(8);
        let senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> = Arc::new(Mutex::new(Some(tx)));
        // The server appears 200 ms after the client connects, reproducing
        // the gate13 race deterministically inside the retry window.
        std::thread::spawn({
            let senders = Arc::clone(&senders);
            move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let (_server, _ready) = spawn_control_server_over(senders, LS_PIPE);
            }
        });
        let (code, message) = send_over(LS_PIPE, ControlCommand::Start, None);
        assert_eq!(code, 0, "late-server round trip failed: {message}");
        assert!(matches!(rx.recv(), Ok(HotkeyEvent::TriggerDown)));
    }
}

#[test]
fn single_resident_survives_duplicate_attempts_and_releases() {
    let name = format!(r"Local\LD.Test.{}", std::process::id());
    let first = ResidentGuard::named(&name).unwrap();
    assert!(ResidentGuard::named(&name).is_err());
    assert!(ResidentGuard::named(&name).is_err());
    drop(first);
    assert!(ResidentGuard::named(&name).is_ok());
}
#[test]
fn resident_guard_recovers_when_own_test_child_is_terminated() {
    const CHILD: &str = "LD_TEST_RESIDENT_CHILD";
    if let Ok(key) = std::env::var(CHILD) {
        let _guard = ResidentGuard::named(&format!(r"Local\LD.Guard.{key}")).unwrap();
        let dir = std::env::temp_dir().join(&key);
        let _lock = crate::control::InstanceLock::acquire(&dir, std::process::id()).unwrap();
        std::fs::write(dir.join("ready"), b"1").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(30));
        return;
    }
    let key = format!("guard-{}", ld_core::utterance_store::next_uuid_hex());
    let dir = std::env::temp_dir().join(&key);
    std::fs::create_dir(&dir).unwrap();
    let name = format!(r"Local\LD.Guard.{key}");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("resident_guard_recovers_when_own_test_child_is_terminated")
        .env(CHILD, &key)
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = std::time::Instant::now();
    while !dir.join("ready").is_file() && start.elapsed() < std::time::Duration::from_secs(15) {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let ready = dir.join("ready").is_file();
    let blocked = ResidentGuard::named(&name).is_err();
    let detected = select_resident_instance(&dir);
    let _ = child.kill();
    child.wait().unwrap();
    assert!(ready && blocked);
    assert_eq!(detected, InstanceSelection::Unique(pid));
    wait_for_restart(&pid.to_string()).unwrap();
    let _replacement = ResidentGuard::named(&name).unwrap();
    assert!(dir.join(format!("{pid}.lock")).is_file());
    prune_stale(&dir);
    assert!(!dir.join(format!("{pid}.lock")).exists());
    std::fs::remove_file(dir.join("ready")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn stale_pid_even_if_live_is_not_the_same_resident() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("ld-stale-{pid}"));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{pid}.lock"));
    std::fs::write(&file, format!("{pid} 1")).unwrap();
    assert_eq!(select_resident_instance(&dir), InstanceSelection::None);
    prune_stale(&dir);
    assert!(!file.exists());
    let lock = crate::control::InstanceLock::acquire(&dir, pid).unwrap();
    assert_eq!(
        select_resident_instance(&dir),
        InstanceSelection::Unique(pid)
    );
    drop(lock);
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn handoff_child_cannot_enter_before_the_matching_owner_exits() {
    use std::time::{Duration, Instant};
    const CHILD: &str = "LD_TEST_HANDOFF_CHILD";
    let wait = |path: &std::path::Path| {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !path.is_file() {
            assert!(Instant::now() < deadline, "handoff marker timeout");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    if let Ok(key) = std::env::var(CHILD) {
        let dir = std::env::temp_dir().join(&key);
        let name = format!(r"Local\LD.Handoff.{key}");
        if std::env::var_os("LD_TEST_SUCCESSOR").is_some() {
            let token = std::fs::read_to_string(dir.join("owner")).unwrap();
            let (pid, time) = token.split_once('@').unwrap();
            let pid = pid.parse().unwrap();
            assert!(ResidentGuard::named(&name)
                .err()
                .unwrap()
                .contains("已有实例"));
            assert!(wait_for_exit(pid, Some(time.parse().unwrap()), 50).is_err());
            wait_for_exit(pid, Some(1), 50).unwrap();
            std::fs::write(dir.join("waiting"), "1").unwrap();
            wait_for_restart(&token).unwrap();
            let _guard = ResidentGuard::named(&name).unwrap();
            std::fs::write(dir.join("entered"), "1").unwrap();
        } else {
            let _guard = ResidentGuard::named(&name).unwrap();
            std::fs::write(dir.join("owner"), restart_token().unwrap()).unwrap();
            wait(&dir.join("release"));
        }
        return;
    }
    assert!(wait_for_restart("0").is_err());
    assert!(wait_for_restart("123@invalid").is_err());
    let key = format!("ld-handoff-{}", ld_core::utterance_store::next_uuid_hex());
    let dir = std::env::temp_dir().join(&key);
    std::fs::create_dir(&dir).unwrap();
    let start = |successor: bool| {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.arg("handoff_child_cannot_enter_before_the_matching_owner_exits")
            .stdout(std::process::Stdio::null())
            .env(CHILD, &key);
        if successor {
            cmd.env("LD_TEST_SUCCESSOR", "1");
        }
        cmd.spawn().unwrap()
    };
    let mut owner = start(false);
    wait(&dir.join("owner"));
    let mut successor = start(true);
    wait(&dir.join("waiting"));
    assert!(!dir.join("entered").exists());
    assert!(owner.try_wait().unwrap().is_none() && successor.try_wait().unwrap().is_none());
    std::fs::write(dir.join("release"), "1").unwrap();
    assert!(owner.wait().unwrap().success());
    assert!(successor.wait().unwrap().success());
    assert!(dir.join("entered").exists());
    for file in ["owner", "waiting", "release", "entered"] {
        std::fs::remove_file(dir.join(file)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}
