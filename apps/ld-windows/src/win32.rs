use ld_core::desktop_status::Status;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::app::UiEvent;
use ld_windows::tray_menu::{tray_command, tray_menu_event, tray_menu_items, TrayCommand};

type Hwnd = isize;
type Hicon = isize;
type Hmenu = isize;
type Hinstance = isize;
type Wparam = usize;
type Lparam = isize;
type Lresult = isize;

const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_QUIT: u32 = 0x0012;
const WM_COMMAND: u32 = 0x0111;
const WM_HOTKEY: u32 = 0x0312;
const CORRECT_ID: i32 = 0x434f;
const CORRECT_VK: u32 = 0x77; // F8
const CORRECT_MODS: u32 = 0x0001 | 0x0002; // Alt + Ctrl
const MOD_NOREPEAT: u32 = 0x4000;
const WM_TIMER: u32 = 0x0113;
const WM_APP: u32 = 0x8000;
const WM_TRAY: u32 = WM_APP + 17;
const WM_WAKE: u32 = WM_APP + 18;
const PM_REMOVE: u32 = 0x0001;
const GWL_STYLE: i32 = -16;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
const SMTO_ERRORONEXIT: u32 = 0x0020;
const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;
const INPUT_TAG: usize = 0x4C44_4943;
pub const INPUT_REJECTED: &str = "Windows rejected SendInput";
const GCS_COMPSTR: u32 = 0x0008;
const GCS_RESULTSTR: u32 = 0x0800;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x0001;
const NIF_ICON: u32 = 0x0002;
const NIF_TIP: u32 = 0x0004;
const NIF_INFO: u32 = 0x0010;
const NIIF_INFO: u32 = 1;

static EVENTS: OnceLock<Sender<UiEvent>> = OnceLock::new();
static APP_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: Wparam,
    l_param: Lparam,
    time: u32,
    point: Point,
    private: u32,
}

type WindowProc = unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult;

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: Option<WindowProc>,
    class_extra: i32,
    window_extra: i32,
    instance: Hinstance,
    icon: Hicon,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    window: Hwnd,
    identifier: u32,
    flags: u32,
    callback: u32,
    icon: Hicon,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    timeout_or_version: u32,
    title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon_icon: Hicon,
}

#[repr(C)]
struct GuiThreadInfo {
    cb_size: u32,
    flags: u32,
    active: Hwnd,
    focus: Hwnd,
    capture: Hwnd,
    menu_owner: Hwnd,
    move_size: Hwnd,
    caret: Hwnd,
    caret_rect: Rect,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeyboardInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    data: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HardwareInput {
    message: u32,
    low: u16,
    high: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    keyboard: KeyboardInput,
    mouse: MouseInput,
    hardware: HardwareInput,
}

#[repr(C)]
struct Input {
    kind: u32,
    value: InputUnion,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Hwnd,
        menu: Hmenu,
        instance: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn PostQuitMessage(exit_code: i32);
    fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> Lresult;
    fn SetTimer(hwnd: Hwnd, id: usize, milliseconds: u32, callback: *const c_void) -> usize;
    fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
    fn PostMessageW(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn GetParent(hwnd: Hwnd) -> Hwnd;
    fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
    fn GetGUIThreadInfo(thread_id: u32, info: *mut GuiThreadInfo) -> i32;
    fn IsWindow(hwnd: Hwnd) -> i32;
    fn OpenThread(desired_access: u32, inherit_handle: i32, thread_id: u32) -> isize;
    fn GetExitCodeThread(thread: isize, exit_code: *mut u32) -> i32;
    fn GetWindowLongW(hwnd: Hwnd, index: i32) -> i32;
    fn GetClassNameW(hwnd: Hwnd, name: *mut u16, max: i32) -> i32;
    fn SendMessageTimeoutW(
        hwnd: Hwnd,
        msg: u32,
        w_param: Wparam,
        l_param: Lparam,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> Lresult;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    fn CreatePopupMenu() -> Hmenu;
    fn DestroyMenu(menu: Hmenu) -> i32;
    fn AppendMenuW(menu: Hmenu, flags: u32, item: usize, text: *const u16) -> i32;
    fn SetPropW(hwnd: Hwnd, key: *const u16, value: isize) -> i32;
    fn RemovePropW(hwnd: Hwnd, key: *const u16) -> isize;
    fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> i32;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn RegisterHotKey(hwnd: Hwnd, id: i32, modifiers: u32, key: u32) -> i32;
    fn UnregisterHotKey(hwnd: Hwnd, id: i32) -> i32;
    #[cfg(test)]
    fn ShowWindow(hwnd: Hwnd, show: i32) -> i32;
    #[cfg(test)]
    fn SetFocus(hwnd: Hwnd) -> Hwnd;
    fn TrackPopupMenu(
        menu: Hmenu,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: Hwnd,
        rect: *const Rect,
    ) -> u32;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: Hwnd) -> isize;
    fn ImmGetCompositionStringW(
        context: isize,
        index: u32,
        buffer: *mut c_void,
        length: u32,
    ) -> isize;
    fn ImmReleaseContext(hwnd: Hwnd, context: isize) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Hinstance;
    fn GetModuleFileNameW(instance: Hinstance, path: *mut u16, size: u32) -> u32;
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
    fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> isize;
    fn QueryFullProcessImageNameW(
        process: isize,
        flags: u32,
        executable_name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(message: u32, data: *const NotifyIconDataW) -> i32;
    fn ShellExecuteW(
        hwnd: Hwnd,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateIconFromResourceEx(
        resource: *const u8,
        size: u32,
        icon: i32,
        version: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> Hicon;
    fn DestroyIcon(icon: Hicon) -> i32;
}

pub fn set_event_sender(sender: Sender<UiEvent>) -> Result<(), String> {
    EVENTS
        .set(sender)
        .map_err(|_| "Windows UI event sender was already initialized".to_string())
}

fn post_event(event: UiEvent) {
    if let Some(sender) = EVENTS.get() {
        let _ = sender.send(event);
    }
    let hwnd = APP_HWND.load(Ordering::Acquire);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd, WM_WAKE, 0, 0) };
    }
}

thread_local! {
    static RESIDENT: std::cell::Cell<Option<ld_core::desktop_status::Status>> = const { std::cell::Cell::new(None) };
}

// The tray needs the latest local state even if the cross-process property
// could not be set. Only a successful write can suppress future publication.
#[derive(Default)]
struct Publication {
    published: Option<Status>,
    retry_at: Option<Instant>,
}

impl Publication {
    fn update(&mut self, status: Status, now: Instant, write: impl FnOnce() -> bool) {
        RESIDENT.set(Some(status));
        if self.published == Some(status) || self.retry_at.is_some_and(|due| now < due) {
            return;
        }
        if write() {
            self.published = Some(status);
            self.retry_at = None;
        } else {
            // The old property has been removed. Even a return to its value
            // must be published again. Bound retries on the message loop.
            self.published = None;
            self.retry_at = Some(now + Duration::from_secs(1));
        }
    }
}

#[test]
fn publication_retries_unchanged_state_and_never_loses_the_tray_state() {
    use ld_core::{
        desktop_status::Phase, hotkey_binding::DictationBinding, voice_settings::DictationMode,
    };
    let ready = Status {
        phase: Phase::Ready,
        binding: DictationBinding::Mouse5,
        mode: DictationMode::Hold,
        listening: None,
    };
    let recording = Status {
        phase: Phase::Recording,
        ..ready
    };
    let start = Instant::now();
    let mut p = Publication::default();
    p.update(ready, start, || false);
    assert_eq!(p.published, None);
    assert_eq!(RESIDENT.get(), Some(ready));
    p.update(ready, start + Duration::from_millis(999), || {
        panic!("busy retry")
    });
    let retry = start + Duration::from_secs(1);
    p.update(ready, retry, || true);
    assert_eq!(p.published, Some(ready));
    p.update(ready, retry, || panic!("duplicate publish"));
    p.update(recording, retry, || false);
    assert_eq!(p.published, None);
    assert_eq!(RESIDENT.get(), Some(recording));
    p.update(ready, retry, || panic!("retry during backoff"));
    assert_eq!(RESIDENT.get(), Some(ready));
    p.update(ready, retry + Duration::from_secs(1), || true);
    assert_eq!(p.published, Some(ready));
    assert!(p.retry_at.is_none());
    RESIDENT.set(None);
}

pub struct NativeWindow {
    publication: Publication,
    published_key: Option<Vec<u16>>,
    hwnd: Hwnd,
    data: NotifyIconDataW,
    idle_icon: Hicon,
    recording_icon: Hicon,
    listening: bool,
    correction_key: bool,
    word_keys: bool,
}

impl NativeWindow {
    pub fn create() -> Result<Self, String> {
        let class_name = wide(ld_core::desktop_status::WINDOW_CLASS);
        let instance = unsafe { GetModuleHandleW(null()) };
        if instance == 0 {
            return Err(last_error("GetModuleHandleW"));
        }
        let class = WndClassW {
            style: 0,
            wnd_proc: Some(window_proc),
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: null(),
            class_name: class_name.as_ptr(),
        };
        let registered = unsafe { RegisterClassW(&class) };
        if registered == 0 && unsafe { GetLastError() } != 1410 {
            return Err(last_error("RegisterClassW"));
        }
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                -32000,
                -32000,
                0,
                0,
                0,
                0,
                instance,
                std::ptr::null_mut(),
            )
        };
        if hwnd == 0 {
            return Err(last_error("CreateWindowExW"));
        }
        unsafe {
            windows_sys::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(hwnd as _, 0);
        }
        APP_HWND.store(hwnd, Ordering::Release);
        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        TASKBAR_CREATED.store(taskbar_created, Ordering::Release);
        if unsafe { SetTimer(hwnd, 1, 50, null()) } == 0 {
            unsafe { DestroyWindow(hwnd) };
            APP_HWND.store(0, Ordering::Release);
            return Err(last_error("SetTimer"));
        }
        let idle_icon = match create_mic_icon(false) {
            Ok(icon) => icon,
            Err(error) => {
                unsafe { DestroyWindow(hwnd) };
                APP_HWND.store(0, Ordering::Release);
                return Err(error);
            }
        };
        let recording_icon = match create_mic_icon(true) {
            Ok(icon) => icon,
            Err(error) => {
                unsafe {
                    DestroyIcon(idle_icon);
                    DestroyWindow(hwnd);
                }
                APP_HWND.store(0, Ordering::Release);
                return Err(error);
            }
        };
        let mut this = Self {
            hwnd,
            data: NotifyIconDataW {
                cb_size: size_of::<NotifyIconDataW>() as u32,
                window: hwnd,
                identifier: 1,
                flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                callback: WM_TRAY,
                icon: idle_icon,
                tip: tray_tip("待命"),
                state: 0,
                state_mask: 0,
                info: [0; 256],
                timeout_or_version: 0,
                title: [0; 64],
                info_flags: 0,
                guid: [0; 16],
                balloon_icon: 0,
            },
            idle_icon,
            recording_icon,
            publication: Publication::default(),
            published_key: None,
            listening: false,
            correction_key: false,
            word_keys: false,
        };
        if !this.add_tray_icon() {
            this.close();
            return Err(last_error("Shell_NotifyIconW(NIM_ADD)"));
        }
        Ok(this)
    }

    fn add_tray_icon(&mut self) -> bool {
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) } != 0;
        if added {
            self.data.timeout_or_version = 4; // NOTIFYICON_VERSION_4
            unsafe { Shell_NotifyIconW(NIM_SETVERSION, &self.data) != 0 }
        } else {
            false
        }
    }

    /// Only reserve the opt-in shortcut while a verified suggestion exists.
    pub fn correction_key(&mut self, enabled: bool) -> bool {
        if self.correction_key != enabled {
            self.correction_key = if enabled {
                unsafe {
                    RegisterHotKey(
                        self.hwnd,
                        CORRECT_ID,
                        CORRECT_MODS | MOD_NOREPEAT,
                        CORRECT_VK,
                    ) != 0
                }
            } else {
                unsafe {
                    UnregisterHotKey(self.hwnd, CORRECT_ID);
                }
                false
            };
        }
        self.correction_key
    }

    pub fn word_keys(&mut self, enabled: bool) {
        if self.word_keys == enabled {
            return;
        }
        self.word_keys = enabled;
        let mut failed = false;
        for key in 0x74..=0x76 {
            let id = 0x5100 + key;
            if enabled {
                failed |= unsafe {
                    RegisterHotKey(self.hwnd, id, CORRECT_MODS | MOD_NOREPEAT, key as u32) == 0
                };
            } else {
                unsafe {
                    UnregisterHotKey(self.hwnd, id);
                }
            }
        }
        if failed {
            self.notify(
                "选词快捷键冲突",
                "有快捷键被占用。请释放 Ctrl+Alt+F5 至 F7 后重新开启选词。",
            );
        }
    }

    /// Only expose the typed summary. Diagnostics, recognition output and
    /// window titles must never become readable properties.
    pub fn publish(&mut self, key: &[u16], status: Status) {
        let first_attempt = self.publication.retry_at.is_none();
        self.publication.update(status, Instant::now(), || {
            if unsafe { SetPropW(self.hwnd, key.as_ptr(), status.pack() as isize) } != 0 {
                if self.published_key.is_none() {
                    self.published_key = Some(key.to_vec());
                }
                true
            } else {
                unsafe {
                    RemovePropW(self.hwnd, key.as_ptr());
                }
                if first_attempt {
                    crate::app::note_error("status property unavailable, retrying");
                }
                false
            }
        });
    }

    pub fn set_status(&mut self, text: &str, recording: bool) {
        // Log every transition: a failure status that never reaches the tray
        // must be visible in the log, not guessed from screenshots.
        crate::app::note(&format!("diag status set: {text} (recording={recording})"));
        self.data.tip = tray_tip(text);
        if self.listening != recording {
            self.listening = recording;
            self.data.icon = if recording {
                self.recording_icon
            } else {
                self.idle_icon
            };
            self.data.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        }
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data) };
    }

    pub fn notify(&mut self, title: &str, message: &str) {
        self.data.title = wide_array(title);
        self.data.info = wide_array(message);
        let old = self.data.flags;
        self.data.flags |= NIF_INFO;
        self.data.info_flags = NIIF_INFO;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data) };
        self.data.flags = old;
    }

    pub fn readd_after_explorer_restart(&mut self) -> Result<(), String> {
        if self.add_tray_icon() {
            Ok(())
        } else {
            Err(last_error("Shell_NotifyIconW after Explorer restart"))
        }
    }

    pub fn pump_messages(&self) -> Result<bool, String> {
        loop {
            let mut message = Msg {
                hwnd: 0,
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                point: Point { x: 0, y: 0 },
                private: 0,
            };
            let result = unsafe { PeekMessageW(&mut message, 0, 0, 0, PM_REMOVE) };
            if result == 0 {
                return Ok(true);
            }
            if message.message == WM_QUIT {
                return Ok(false);
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    pub fn quit_message_loop(&self) {
        unsafe { PostQuitMessage(0) };
    }

    pub fn close(&mut self) {
        if self.hwnd != 0 {
            self.word_keys(false);
            self.correction_key(false);
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &self.data);
                if let Some(key) = self.published_key.take() {
                    RemovePropW(self.hwnd, key.as_ptr());
                }
                RESIDENT.set(None);
                KillTimer(self.hwnd, 1);
                DestroyWindow(self.hwnd);
            }
            APP_HWND.store(0, Ordering::Release);
            self.hwnd = 0;
        }
        if self.idle_icon != 0 {
            unsafe { DestroyIcon(self.idle_icon) };
            self.idle_icon = 0;
        }
        if self.recording_icon != 0 {
            unsafe { DestroyIcon(self.recording_icon) };
            self.recording_icon = 0;
        }
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        self.close();
    }
}

fn restart_parameters(token: &str, model_dir: &Path) -> String {
    let path = model_dir.to_string_lossy();
    // The Windows parser halves backslashes preceding a closing quote.
    let extra = path.len() - path.trim_end_matches('\\').len();
    format!(
        "--wait-for-exit {token} --model-dir \"{path}{}\"",
        "\\".repeat(extra)
    )
}

#[test]
fn restart_parameters_preserve_spaces_and_trailing_separator() {
    assert_eq!(
        restart_parameters("45@26", Path::new(r"models\带 空格\")),
        r#"--wait-for-exit 45@26 --model-dir "models\带 空格\\""#
    );
}

pub fn run_as_administrator(model_dir: &Path) -> Result<(), String> {
    let mut path = [0u16; 32_768];
    let length = unsafe { GetModuleFileNameW(0, path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 || length >= path.len() {
        return Err(last_error("GetModuleFileNameW"));
    }
    path[length] = 0;
    let verb = wide("runas");
    let token = ld_windows::control_ipc::restart_token()?;
    let params = wide(&restart_parameters(&token, model_dir));
    let result =
        unsafe { ShellExecuteW(0, verb.as_ptr(), path.as_ptr(), params.as_ptr(), null(), 1) };
    if result <= 32 {
        Err("Windows 无法启动管理员版本；请在 UAC 提示中确认或检查系统策略".into())
    } else {
        Ok(())
    }
}

pub fn launch_settings(settings_path: &Path) -> Result<Child, String> {
    let main_exe = std::env::current_exe()
        .map_err(|error| format!("无法定位 LocalDictation 主程序：{error}"))?;
    let settings_exe = resolve_settings_executable(&main_exe)?;
    spawn_settings_executable(&settings_exe, settings_path)
}

/// Resolve the sibling `ld-settings.exe` next to the running binary.
pub fn settings_executable() -> Result<PathBuf, String> {
    let main_exe = std::env::current_exe()
        .map_err(|error| format!("无法定位 LocalDictation 主程序：{error}"))?;
    settings_executable_path(&main_exe)
}

fn settings_executable_path(main_exe: &Path) -> Result<PathBuf, String> {
    let directory = main_exe
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .ok_or_else(|| format!("无法确定 LocalDictation 程序目录：{}", main_exe.display()))?;
    Ok(directory.join("ld-settings.exe"))
}

fn resolve_settings_executable(main_exe: &Path) -> Result<PathBuf, String> {
    let settings_exe = settings_executable_path(main_exe)?;
    if !settings_exe.is_file() {
        return Err(format!(
            "未找到设置程序：{}；请将 ld-settings.exe 放在 LocalDictation 同目录。",
            settings_exe.display()
        ));
    }
    Ok(settings_exe)
}

fn settings_launch_arguments(settings_path: &Path) -> [std::ffi::OsString; 2] {
    [
        "--settings".into(),
        settings_path.as_os_str().to_os_string(),
    ]
}

fn spawn_settings_executable(settings_exe: &Path, settings_path: &Path) -> Result<Child, String> {
    spawn_settings_with(settings_exe, settings_path, real_settings_spawner)
}

fn real_settings_spawner(exe: &Path, args: Vec<std::ffi::OsString>) -> std::io::Result<Child> {
    Command::new(exe).args(args).spawn()
}

/// gate27/gate28 follow-up: the spawner is injectable so the failure-branch
/// formatting test runs against a deterministic bounded mock instead of the
/// real `CreateProcessW` probe, which stalled over 60 s twice (gate27, gate28)
/// under 0.3-0.5 GB FreePhys while every other harness finished. The production
/// path above is unchanged; the mock replaces only the OS call, not the
/// message contract under test.
fn spawn_settings_with<R, F>(
    settings_exe: &Path,
    settings_path: &Path,
    spawner: F,
) -> Result<R, String>
where
    F: FnOnce(&Path, Vec<std::ffi::OsString>) -> std::io::Result<R>,
{
    spawner(
        settings_exe,
        settings_launch_arguments(settings_path).to_vec(),
    )
    .map_err(|error| format!("启动设置程序失败：{} ({error})", settings_exe.display()))
}

unsafe extern "system" fn window_proc(
    hwnd: Hwnd,
    message: u32,
    w_param: Wparam,
    l_param: Lparam,
) -> Lresult {
    unsafe {
        // WM_WTSSESSION_CHANGE: console / remote disconnect, session lock.
        if message == 0x02B1 && matches!(w_param, 2 | 4 | 7) {
            post_event(UiEvent::DesktopLost);
            return 0;
        }
        if message == WM_TIMER && w_param == 1 {
            post_event(UiEvent::Tick);
            return 0;
        }
        if message == WM_TRAY {
            let event = l_param as u32 & 0xFFFF;
            // One open per physical right-click (release only); see
            // `tray_menu::tray_menu_event` for why button-down is excluded.
            if tray_menu_event(event) {
                show_menu(hwnd);
            }
            return 0;
        }
        if message == WM_HOTKEY
            && (0x5174..=0x5176).contains(&w_param)
            && l_param as u32 == (((w_param as u32 - 0x5100) << 16) | CORRECT_MODS)
        {
            post_event(UiEvent::WordKey(match w_param {
                0x5174 => crate::app::words::Action::Forget,
                0x5175 => crate::app::words::Action::Temporary,
                _ => crate::app::words::Action::Remember,
            }));
            return 0;
        }
        if message == WM_HOTKEY
            && w_param == CORRECT_ID as usize
            && l_param as u32 == ((CORRECT_VK << 16) | CORRECT_MODS)
        {
            post_event(UiEvent::CorrectLast);
            return 0;
        }
        if message == WM_COMMAND {
            // The tray-menu specification (lib::tray_menu) owns the IDs and
            // their command mapping; this dispatch only binds commands to
            // UiEvents. The Mac-side regression tests pin both sides.
            match tray_command(w_param & 0xFFFF) {
                Some(TrayCommand::Cancel) => post_event(UiEvent::Cancel),
                Some(TrayCommand::Settings) => post_event(UiEvent::OpenSettings),
                // These new actions only accept a choice returned by TrackPopupMenu.
                Some(TrayCommand::SwitchMode | TrayCommand::DataFolder) => {}
                Some(TrayCommand::Admin) => post_event(UiEvent::Admin),
                Some(TrayCommand::Exit) => post_event(UiEvent::Exit),
                None => {}
            }
            return 0;
        }
        if message == WM_CLOSE {
            post_event(UiEvent::Exit);
            return 0;
        }
        if message == WM_DESTROY {
            windows_sys::Win32::System::RemoteDesktop::WTSUnRegisterSessionNotification(hwnd as _);
            PostQuitMessage(0);
            return 0;
        }
        if message == WM_WAKE {
            return 0;
        }
        if message == TASKBAR_CREATED.load(Ordering::Acquire) {
            post_event(UiEvent::ExplorerRestart);
            return 0;
        }
        DefWindowProcW(hwnd, message, w_param, l_param)
    }
}

/// Tray tooltip with the cargo profile tag of the running executable, so a
/// tester can identify which instance an icon belongs to when several are
/// alive (see `tray_menu::tray_profile_tag`).
fn tray_tip(state: &str) -> [u16; 128] {
    match std::env::current_exe()
        .ok()
        .and_then(|exe| ld_windows::tray_menu::tray_profile_tag(&exe))
    {
        Some(tag) => wide_array(&format!("LocalDictation · {state} · {tag}")),
        None => wide_array(&format!("LocalDictation · {state}")),
    }
}

unsafe fn show_menu(hwnd: Hwnd) {
    let menu = CreatePopupMenu();
    if menu == 0 {
        return;
    }
    let status = RESIDENT.get();
    if let Some(state) = status {
        let text = wide(&state.summary());
        AppendMenuW(menu, 1, 0, text.as_ptr()); // MF_GRAYED
        AppendMenuW(menu, 0x0800, 0, null());
    }
    let action = status.and_then(ld_windows::tray_menu::mode_action);
    for entry in tray_menu_items() {
        if entry.separator {
            AppendMenuW(menu, 0x0800, 0, null());
        } else {
            let is_mode = matches!(tray_command(entry.id), Some(TrayCommand::SwitchMode));
            let label = if is_mode {
                action.map_or(entry.text, |(_, label)| label)
            } else {
                entry.text
            };
            let text = wide(label);
            AppendMenuW(
                menu,
                u32::from(is_mode && action.is_none()),
                entry.id,
                text.as_ptr(),
            );
        }
    }
    let mut point = Point { x: 0, y: 0 };
    GetCursorPos(&mut point);
    SetForegroundWindow(hwnd);
    let command = TrackPopupMenu(menu, 0x0100 | 0x0002, point.x, point.y, 0, hwnd, null());
    match tray_command(command as usize) {
        Some(TrayCommand::SwitchMode) => {
            if let Some((mode, _)) = action {
                post_event(UiEvent::SwitchMode(mode));
            }
        }
        Some(TrayCommand::DataFolder) => post_event(UiEvent::DataFolder),
        Some(_) => {
            PostMessageW(hwnd, WM_COMMAND, command as usize, 0);
        }
        None => {}
    }
    PostMessageW(hwnd, 0, 0, 0); // WM_NULL lets the menu dismiss normally.
    DestroyMenu(menu);
}

const BITMAP_INFO_HEADER_SIZE: usize = 40;

fn bitmap_info_header(width: i32, height: i32, image_size: u32) -> [u8; BITMAP_INFO_HEADER_SIZE] {
    let mut header = [0u8; BITMAP_INFO_HEADER_SIZE];
    header[0..4].copy_from_slice(&(BITMAP_INFO_HEADER_SIZE as u32).to_le_bytes());
    header[4..8].copy_from_slice(&width.to_le_bytes());
    header[8..12].copy_from_slice(&height.to_le_bytes());
    header[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    header[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    header[16..20].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
    header[20..24].copy_from_slice(&image_size.to_le_bytes());
    header
}

fn create_mic_icon(recording: bool) -> Result<Hicon, String> {
    const SCALE: usize = 4;
    const SIZE: usize = 32;
    let side = SIZE * SCALE;
    let transparent = (0u8, 0u8, 0u8, 0u8);
    let mic = if recording {
        (55u8, 139u8, 255u8, 255u8) // BGRA teal-blue accent
    } else {
        (197u8, 174u8, 42u8, 255u8)
    };
    let detail = (250u8, 246u8, 220u8, 255u8);
    let accent = if recording {
        (226u8, 209u8, 55u8, 255u8)
    } else {
        mic
    };
    let mut pixels = vec![transparent; side * side];
    let mut paint = |x: usize, y: usize, color| pixels[y * side + x] = color;
    let round_rect = |x: f64, y: f64, x0: f64, y0: f64, x1: f64, y1: f64, radius: f64| {
        let cx = x.clamp(x0 + radius, x1 - radius);
        let cy = y.clamp(y0 + radius, y1 - radius);
        (x - cx).powi(2) + (y - cy).powi(2) <= radius.powi(2)
    };
    for y in 0..side {
        for x in 0..side {
            let px = (x as f64 + 0.5) / SCALE as f64;
            let py = (y as f64 + 0.5) / SCALE as f64;
            if round_rect(px, py, 11.0, 3.0, 21.0, 20.0, 4.0) {
                paint(x, y, mic);
            }
            let outer = ((px - 16.0) / 9.0).powi(2) + ((py - 13.0) / 11.0).powi(2);
            let inner = ((px - 16.0) / 7.0).powi(2) + ((py - 13.0) / 9.0).powi(2);
            if py >= 13.0 && outer <= 1.0 && inner >= 1.0 {
                paint(x, y, mic);
            }
            if (15.2..=16.8).contains(&px) && (21.0..=26.0).contains(&py) {
                paint(x, y, mic);
            }
            if (11.0..=21.0).contains(&px) && (25.0..=27.0).contains(&py) {
                paint(x, y, mic);
            }
            if [7.0, 10.0, 13.0, 16.0]
                .iter()
                .any(|line| (py - line).abs() <= 0.55)
                && (12.2..=19.8).contains(&px)
                && py <= 19.0
            {
                paint(x, y, detail);
            }
            if recording
                && (((4.0..=6.0).contains(&px) && (12.0..=20.0).contains(&py))
                    || ((7.0..=8.5).contains(&px) && (9.0..=23.0).contains(&py))
                    || ((26.0..=28.0).contains(&px) && (12.0..=20.0).contains(&py))
                    || ((23.5..=25.0).contains(&px) && (9.0..=23.0).contains(&py)))
            {
                paint(x, y, accent);
            }
        }
    }
    let mut xor = Vec::with_capacity(SIZE * SIZE * 4);
    for y in (0..SIZE).rev() {
        for x in 0..SIZE {
            let mut channels = [0u32; 4];
            for sy in 0..SCALE {
                for sx in 0..SCALE {
                    let (b, g, r, a) = pixels[(y * SCALE + sy) * side + x * SCALE + sx];
                    channels[0] += b as u32;
                    channels[1] += g as u32;
                    channels[2] += r as u32;
                    channels[3] += a as u32;
                }
            }
            xor.extend(channels.map(|c| (c / (SCALE * SCALE) as u32) as u8));
        }
    }
    let mut resource = Vec::with_capacity(BITMAP_INFO_HEADER_SIZE + xor.len() + SIZE * 4);
    resource.extend_from_slice(&bitmap_info_header(
        SIZE as i32,
        (SIZE * 2) as i32,
        xor.len() as u32,
    ));
    resource.extend_from_slice(&xor);
    resource.resize(resource.len() + SIZE * 4, 0);
    let icon = unsafe {
        SetLastError(0);
        CreateIconFromResourceEx(
            resource.as_ptr(),
            resource.len() as u32,
            1,
            0x0003_0000,
            0,
            0,
            0x40,
        )
    };
    if icon == 0 {
        Err(last_error("CreateIconFromResourceEx"))
    } else {
        Ok(icon)
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_array<const N: usize>(value: &str) -> [u16; N] {
    let mut result = [0u16; N];
    for (slot, unit) in result.iter_mut().zip(value.encode_utf16()) {
        *slot = unit;
    }
    result
}

fn last_error(operation: &str) -> String {
    format!("{operation} failed (Windows error {})", unsafe {
        GetLastError()
    })
}

pub fn foreground_window() -> Hwnd {
    unsafe { GetForegroundWindow() }
}

pub fn foreground_process_name(hwnd: Hwnd) -> Result<String, String> {
    if hwnd == 0 {
        return Err("当前前台窗口为空".into());
    }
    let mut process_id = 0u32;
    if unsafe { GetWindowThreadProcessId(hwnd, &mut process_id) } == 0 || process_id == 0 {
        return Err(last_error("GetWindowThreadProcessId"));
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process == 0 {
        return Err(last_error("OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)"));
    }

    let mut path = vec![0u16; 32_768];
    let mut length = path.len() as u32;
    let result = unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) };
    let error = (result == 0).then(|| last_error("QueryFullProcessImageNameW"));
    unsafe {
        CloseHandle(process);
    }
    if let Some(error) = error {
        return Err(error);
    }
    path.truncate(length as usize);
    let full_path = String::from_utf16_lossy(&path);
    process_name_from_path(&full_path)
        .ok_or_else(|| format!("无法从进程路径取得程序名：{full_path}"))
}

fn process_name_from_path(path: &str) -> Option<String> {
    path.rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Top-level ancestor of a window (the Edit child's owning top-level
/// window): `GetParent` returns the direct parent, which for a standard
/// Edit inside a dialog is already the top-level frame; walking up until
/// `GetParent == 0` keeps this correct for nested containers too.
pub fn top_level_root(hwnd: Hwnd) -> Hwnd {
    let mut current = hwnd;
    for _ in 0..16 {
        let parent = unsafe { GetParent(current) };
        if parent == 0 {
            break;
        }
        current = parent;
    }
    current
}

/// Replace the current selection of a standard Edit with `text` through
/// EM_REPLACESEL (gate26). Foreground-independent: the message travels the
/// target Edit's own input queue, so the correction bar (or an overlay)
/// holding the foreground no longer changes where the replacement lands -
/// the gate25 foreground-lock failure mode disappears. `wParam = 1` keeps
/// the replacement undoable. The wide string is a local null-terminated
/// buffer that outlives the synchronous call: SendMessageTimeout does not
/// return until the target thread has consumed `lParam`, the same
/// cross-process contract the existing WM_GETTEXT/WM_SETTEXT snapshots rely
/// on. Bounded by `SEND_MESSAGE_TIMEOUT_MS` with the existing loud timeout
/// diagnostic; UIPI and refusals fail loudly through the same channel.
pub fn replace_selection_em_replace(hwnd: Hwnd, text: &[u16]) -> Result<(), String> {
    let mut units: Vec<u16> = text.to_vec();
    units.push(0);
    // EM_REPLACESEL has no result value. The caller verifies the edited
    // document; SendMessageTimeoutW separately reports delivery failure.
    send_message(
        hwnd,
        ld_core::win32_ops::EM_REPLACESEL,
        1,
        units.as_ptr() as isize,
    )?;
    Ok(())
}

pub fn gui_thread_focus() -> Option<(Hwnd, Hwnd)> {
    foreground_info().map(|info| (info.active, info.focus))
}

fn foreground_info() -> Option<GuiThreadInfo> {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground == 0 {
        return None;
    }
    let thread_id = unsafe { GetWindowThreadProcessId(foreground, std::ptr::null_mut()) };
    if thread_id == 0 {
        return None;
    }
    let mut info = GuiThreadInfo {
        cb_size: size_of::<GuiThreadInfo>() as u32,
        flags: 0,
        active: 0,
        focus: 0,
        capture: 0,
        menu_owner: 0,
        move_size: 0,
        caret: 0,
        caret_rect: Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    };
    (unsafe { GetGUIThreadInfo(thread_id, &mut info) } != 0).then_some(info)
}

/// A placement hint only. Never use a rectangle to authorize a write.
pub fn correction_anchor(active: Hwnd, control: Hwnd) -> Option<[i32; 4]> {
    let info = foreground_info()?;
    if control == 0 || info.active != active || info.focus != control {
        return None;
    }
    let rc = info.caret_rect;
    if info.caret == control && rc.bottom > rc.top {
        let mut a = Point {
            x: rc.left,
            y: rc.top,
        };
        let mut b = Point {
            x: rc.right,
            y: rc.bottom,
        };
        if unsafe { ClientToScreen(control, &mut a) != 0 && ClientToScreen(control, &mut b) != 0 } {
            return Some([a.x, a.y, b.x, b.y]);
        }
    }
    let mut bounds = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(control, &mut bounds) } == 0 || bounds.bottom <= bounds.top {
        return None;
    }
    Some([bounds.left, bounds.top, bounds.right, bounds.bottom])
}

/// Process id owning `hwnd`, or `None` when the query fails.
pub fn window_process_id(hwnd: Hwnd) -> Option<u32> {
    if hwnd == 0 {
        return None;
    }
    let mut process_id = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut process_id) };
    (thread != 0 && process_id != 0).then_some(process_id)
}

pub fn window_class(hwnd: Hwnd) -> Result<String, String> {
    let mut name = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    if length == 0 {
        return Err(last_error("GetClassNameW"));
    }
    Ok(String::from_utf16_lossy(&name[..length as usize]))
}

pub fn window_style(hwnd: Hwnd) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 }
}

#[cfg(test)]
pub fn inject_test_mouse5(down: bool) -> Result<(), String> {
    const MOUSEEVENTF_XDOWN: u32 = 0x0080;
    const MOUSEEVENTF_XUP: u32 = 0x0100;
    let input = Input {
        kind: 0, // INPUT_MOUSE
        value: InputUnion {
            mouse: MouseInput {
                dx: 0,
                dy: 0,
                data: 2, // XBUTTON2 / MOUSE5
                flags: if down {
                    MOUSEEVENTF_XDOWN
                } else {
                    MOUSEEVENTF_XUP
                },
                time: 0,
                extra_info: 0,
            },
        },
    };
    if unsafe { SendInput(1, &input, size_of::<Input>() as i32) } == 1 {
        Ok(())
    } else {
        Err(last_error("SendInput test MOUSE5"))
    }
}

#[cfg(test)]
pub fn show_and_focus(hwnd: Hwnd) -> Result<(), String> {
    // SendInput delivers to the foreground window; a test Edit must own it.
    unsafe { ShowWindow(hwnd, 1) };
    let foregrounded = unsafe { SetForegroundWindow(hwnd) };
    if foregrounded == 0 {
        return Err(last_error("SetForegroundWindow for test Edit"));
    }
    unsafe { SetFocus(hwnd) };
    Ok(())
}

#[cfg(test)]
pub fn with_test_edit_control<T>(
    initial_text: &str,
    test: impl FnOnce(Hwnd) -> Result<T, String>,
) -> Result<T, String> {
    const WS_POPUP: u32 = 0x8000_0000;
    const ES_MULTILINE: u32 = 0x0004;
    const ES_AUTOHSCROLL: u32 = 0x0080;

    let class = wide("EDIT");
    let empty_title = wide("");
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance == 0 {
        return Err(last_error("GetModuleHandleW for test Edit"));
    }
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            empty_title.as_ptr(),
            WS_POPUP | ES_MULTILINE | ES_AUTOHSCROLL,
            0,
            0,
            320,
            120,
            0,
            0,
            instance,
            null_mut(),
        )
    };
    if hwnd == 0 {
        return Err(last_error("CreateWindowExW for test Edit"));
    }

    let result = (|| {
        let initial = wide(initial_text);
        if send_message(hwnd, 0x000C, 0, initial.as_ptr() as isize)? == 0 {
            return Err("WM_SETTEXT failed for test Edit".into());
        }
        test(hwnd)
    })();
    unsafe { DestroyWindow(hwnd) };
    result
}

/// gate18: the bounded budget every cross-process Edit message gets.
pub const SEND_MESSAGE_TIMEOUT_MS: u32 = 75;
/// `STILL_ACTIVE` from `GetExitCodeThread`.
const STILL_ACTIVE: u32 = 259;
/// `THREAD_QUERY_LIMITED_INFORMATION` for `OpenThread`.
const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;

pub fn send_message(
    hwnd: Hwnd,
    message: u32,
    w_param: usize,
    l_param: isize,
) -> Result<usize, String> {
    let started = Instant::now();
    let mut result = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            message,
            w_param,
            l_param,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            SEND_MESSAGE_TIMEOUT_MS,
            &mut result,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        let op = ld_core::win32_ops::send_message_op_name(message);
        // gate18: label the operation and record whether the target window
        // and its thread were still alive and foreground when it timed out.
        crate::app::note_error(&format!(
            "diag win32 message timeout: op={op} code={code} elapsed_ms={} window_alive={} foreground={} target_thread_alive={}",
            started.elapsed().as_millis(),
            unsafe { IsWindow(hwnd) } != 0,
            unsafe { GetForegroundWindow() } == hwnd,
            target_thread_alive(hwnd),
        ));
        Err(format!("目标输入框没有及时响应 Windows 消息 ({code})",))
    } else {
        Ok(result)
    }
}

/// gate18 liveness probe: is the target window's owning thread still running?
fn target_thread_alive(hwnd: Hwnd) -> bool {
    let mut process_id = 0u32;
    let thread_id = unsafe { GetWindowThreadProcessId(hwnd, &mut process_id) };
    if thread_id == 0 {
        return false;
    }
    let thread = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread_id) };
    if thread == 0 {
        return false;
    }
    let mut exit_code = 0u32;
    let ok = unsafe { GetExitCodeThread(thread, &mut exit_code) };
    unsafe { CloseHandle(thread) };
    ok != 0 && exit_code == STILL_ACTIVE
}

pub fn get_selection(hwnd: Hwnd) -> Result<(usize, usize), String> {
    // Use EM_GETSEL's packed return value. Passing pointers to EM_GETSEL
    // across process boundaries is not safe; standard Edit controls return
    // 16-bit positions in LRESULT for text below 64K characters.
    let packed = send_message(hwnd, 0x00B0, 0, 0)? as u32;
    if packed == u32::MAX {
        return Err("输入框选区超出安全支持范围".into());
    }
    Ok(((packed & 0xFFFF) as usize, (packed >> 16) as usize))
}

pub fn set_selection(hwnd: Hwnd, start: usize, end: usize) -> Result<(), String> {
    send_message(hwnd, 0x00B1, start, end as isize)?; // EM_SETSEL
    Ok(())
}

pub fn pointer_button_down() -> bool {
    [0x01, 0x02, 0x04]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(*key) } as u16 & 0x8000 != 0)
}

pub fn modifier_key_down() -> bool {
    [0x10, 0x11, 0x12, 0x5B, 0x5C]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(*key) } as u16 & 0x8000 != 0)
}

pub fn ime_composition_active(hwnd: Hwnd) -> Result<bool, String> {
    let context = unsafe { ImmGetContext(hwnd) };
    if context == 0 {
        return Ok(false);
    }
    let composition = unsafe { ImmGetCompositionStringW(context, GCS_COMPSTR, null_mut(), 0) };
    let result = unsafe { ImmGetCompositionStringW(context, GCS_RESULTSTR, null_mut(), 0) };
    let released = unsafe { ImmReleaseContext(hwnd, context) };
    // IMM_ERROR_NODATA (-1) is the normal result when the requested string is
    // absent; other negative return values mean the query failed.
    if composition < -1 || result < -1 || released == 0 {
        return Err("无法确认输入法组合状态；已停止上屏".into());
    }
    Ok(composition > 0 || result > 0)
}

/// gate31 follow-up: keyboard-tier span deletion when the captured control
/// HWND is dead: N backspace events carry the delete, the Unicode run types.
pub fn send_unicode_backspaces_then(backspaces: usize, text: &[u16]) -> Result<(), String> {
    send_unicode_events(backspaces, text)
}

/// gate40: move the caret with LEFT, select with Shift+LEFT, delete the
/// selection with one Backspace, then type the replacement. Backspacing toward
/// an interior span deletes instead of moving (gate39 W3 evidence).
pub fn send_caret_plan_then_text(
    left_moves: usize,
    shift_lefts: usize,
    delete_key: usize,
    text: &[u16],
) -> Result<(), String> {
    const VK_LEFT: u16 = 0x25;
    const VK_SHIFT: u16 = 0x10;
    const VK_BACK: u16 = 0x08;
    let mut events =
        Vec::with_capacity((left_moves + shift_lefts + delete_key) * 2 + text.len() * 2);
    for _ in 0..left_moves {
        events.push(key_input(VK_LEFT, 0, 0));
        events.push(key_input(VK_LEFT, 0, KEYEVENTF_KEYUP));
    }
    for _ in 0..shift_lefts {
        events.push(key_input(VK_SHIFT, 0, 0));
        events.push(key_input(VK_LEFT, 0, 0));
        events.push(key_input(VK_LEFT, 0, KEYEVENTF_KEYUP));
        events.push(key_input(VK_SHIFT, 0, KEYEVENTF_KEYUP));
    }
    for _ in 0..delete_key {
        events.push(key_input(VK_BACK, 0, 0));
        events.push(key_input(VK_BACK, 0, KEYEVENTF_KEYUP));
    }
    for unit in text {
        events.push(key_input(0, *unit, KEYEVENTF_UNICODE));
        events.push(key_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    if events.is_empty() {
        return Ok(());
    }
    let accepted = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<Input>() as i32,
        )
    };
    if accepted as usize != events.len() {
        return Err(last_error("SendInput caret plan"));
    }
    Ok(())
}

/// Liveness of a captured HWND (IsWindow); false means messages cannot be sent
/// and window-message readback/selection must not be forced.
/// gate35: raw SetForegroundWindow for the correction-apply focus restore;
/// the caller verifies the result against GetForegroundWindow.
pub fn set_foreground_window(hwnd: Hwnd) -> bool {
    (unsafe { SetForegroundWindow(hwnd) }) != 0
}

pub fn is_window(hwnd: Hwnd) -> bool {
    (unsafe { IsWindow(hwnd) }) != 0
}

/// Stable focus identity: the foreground top-level window plus its owning
/// process and thread. W3 gate31: the focused child HWND (console-host /
/// Store input-site) is transient; the triple is not.
pub fn focus_identity() -> Option<(Hwnd, u32, u32)> {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground == 0 {
        return None;
    }
    let mut pid = 0u32;
    let thread = unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
    if thread == 0 {
        return None;
    }
    Some((foreground, pid, thread))
}

/// gate36: the target-derived identity. The correction bar legitimately takes
/// the foreground while open, so the identity pins the target's own top-level
/// window, process and UI thread instead of whatever holds the foreground.
pub fn target_identity(active: Hwnd) -> Option<(Hwnd, u32, u32)> {
    if active == 0 {
        return None;
    }
    let mut pid = 0u32;
    let thread = unsafe { GetWindowThreadProcessId(active, &mut pid) };
    if thread == 0 || pid == 0 {
        return None;
    }
    Some((active, pid, thread))
}

/// gate36: the target thread still owns a focus window. Per-thread focus is
/// independent of the foreground, so this survives the bar taking over.
pub fn thread_focus_exists(thread: u32) -> bool {
    let mut info = GuiThreadInfo {
        cb_size: size_of::<GuiThreadInfo>() as u32,
        flags: 0,
        active: 0,
        focus: 0,
        capture: 0,
        menu_owner: 0,
        move_size: 0,
        caret: 0,
        caret_rect: Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    };
    if unsafe { GetGUIThreadInfo(thread, &mut info) } == 0 {
        return false;
    }
    info.focus != 0 && (unsafe { IsWindow(info.focus) } != 0)
}

fn send_unicode_events(delete_events: usize, text: &[u16]) -> Result<(), String> {
    let mut events = Vec::with_capacity(text.len() * 2 + delete_events * 2);
    for _ in 0..delete_events {
        events.push(key_input(0x08, 0, 0));
        events.push(key_input(0x08, 0, KEYEVENTF_KEYUP));
    }
    for unit in text {
        events.push(key_input(0, *unit, KEYEVENTF_UNICODE));
        events.push(key_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    if events.is_empty() {
        return Ok(());
    }
    let accepted = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<Input>() as i32,
        )
    };
    if accepted == events.len() as u32 {
        return Ok(());
    }
    if accepted % 2 == 1 && (accepted as usize) < events.len() {
        unsafe {
            SendInput(
                1,
                events.as_ptr().add(accepted as usize),
                size_of::<Input>() as i32,
            )
        };
    }
    if accepted == 0 {
        Err(INPUT_REJECTED.into())
    } else {
        Err("Windows 未接受完整键盘输入；为避免重复写入，未重试".into())
    }
}

pub fn send_unicode_replacement(delete_selected: bool, text: &[u16]) -> Result<(), String> {
    send_unicode_events(if delete_selected { 1 } else { 0 }, text)
}

fn key_input(vk: u16, scan: u16, flags: u32) -> Input {
    Input {
        kind: INPUT_KEYBOARD,
        value: InputUnion {
            keyboard: KeyboardInput {
                vk,
                scan,
                flags,
                time: 0,
                extra_info: INPUT_TAG,
            },
        },
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn bitmap_info_header_uses_the_40_byte_windows_layout() {
        let header = bitmap_info_header(32, 64, 4096);
        assert_eq!(header.len(), 40);
        assert_eq!(u32::from_le_bytes(header[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(header[4..8].try_into().unwrap()), 32);
        assert_eq!(i32::from_le_bytes(header[8..12].try_into().unwrap()), 64);
        assert_eq!(&header[12..14], &1u16.to_le_bytes());
        assert_eq!(&header[14..16], &32u16.to_le_bytes());
        assert_eq!(u32::from_le_bytes(header[16..20].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(header[20..24].try_into().unwrap()), 4096);
        assert_eq!(&header[24..40], &[0; 16]);
    }

    #[test]
    fn create_icon_from_resource_ex_returns_valid_hicons_for_both_states() {
        let idle = create_mic_icon(false).expect("idle icon resource becomes an HICON");
        let recording = match create_mic_icon(true) {
            Ok(icon) => icon,
            Err(error) => {
                unsafe { DestroyIcon(idle) };
                panic!("recording icon resource becomes an HICON: {error}");
            }
        };

        assert_ne!(idle, 0);
        assert_ne!(recording, 0);
        unsafe {
            assert_ne!(DestroyIcon(idle), 0);
            assert_ne!(DestroyIcon(recording), 0);
        }
    }
}

#[cfg(test)]
mod settings_launch_tests {
    use super::*;
    use std::fs;

    fn isolated_temp_dir(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "localdictation-settings-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("create isolated settings test directory");
        directory
    }

    #[test]
    fn settings_binary_is_resolved_beside_the_main_executable() {
        let directory = isolated_temp_dir("sibling");
        let main_exe = directory.join("ld-windows.exe");
        let settings_exe = directory.join("ld-settings.exe");
        fs::write(&settings_exe, b"test executable placeholder").unwrap();

        assert_eq!(
            resolve_settings_executable(&main_exe).unwrap(),
            settings_exe
        );

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn missing_settings_binary_reports_its_expected_path() {
        let directory = isolated_temp_dir("missing");
        let main_exe = directory.join("ld-windows.exe");
        let expected = directory.join("ld-settings.exe");

        let error = resolve_settings_executable(&main_exe).unwrap_err();
        assert!(error.contains(expected.to_string_lossy().as_ref()));
        assert!(error.contains("ld-settings.exe"));

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn settings_process_start_failure_reports_path_and_os_error() {
        // Deterministic bounded mock: the failure-branch contract (path +
        // fixed message + OS error) is spawner independent. The real
        // CreateProcessW probe of a non-PE file is covered by the ignored
        // test below for manual Windows runs when memory is healthy.
        let directory = isolated_temp_dir("invalid-mock");
        let settings_exe = directory.join("ld-settings.exe");
        let settings_path = directory.join("settings.toml");
        fs::write(&settings_exe, b"not a Windows executable").unwrap();

        let error = spawn_settings_with(&settings_exe, &settings_path, |_, _| {
            Err::<std::process::Child, std::io::Error>(std::io::Error::from_raw_os_error(193))
        })
        .unwrap_err();
        assert!(error.contains(settings_exe.to_string_lossy().as_ref()));
        assert!(error.contains("启动设置程序失败"));
        assert!(error.contains("193"));

        fs::remove_dir_all(directory).unwrap();
    }

    #[ignore = "real CreateProcessW probe; manual Windows run only (gate27/28 stall under low FreePhys)"]
    #[test]
    fn settings_process_start_failure_real_spawn_probe() {
        let directory = isolated_temp_dir("invalid-real");
        let settings_exe = directory.join("ld-settings.exe");
        let settings_path = directory.join("settings.toml");
        fs::write(&settings_exe, b"not a Windows executable").unwrap();

        let error = spawn_settings_executable(&settings_exe, &settings_path).unwrap_err();
        assert!(error.contains(settings_exe.to_string_lossy().as_ref()));
        assert!(error.contains("启动设置程序失败"));

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn settings_launcher_passes_runtime_settings_toml_path() {
        let path = PathBuf::from(r"C:\Users\test\AppData\Local\LocalDictation\settings.toml");
        assert_eq!(
            settings_launch_arguments(&path),
            ["--settings".into(), path.into_os_string()]
        );
    }

    #[test]
    fn foreground_executable_name_is_extracted_without_path_prefix() {
        assert_eq!(
            process_name_from_path(r"C:\Program Files\Editor\code.exe"),
            Some("code.exe".to_string())
        );
        assert_eq!(
            process_name_from_path("/usr/bin/editor"),
            Some("editor".into())
        );
        assert_eq!(process_name_from_path(""), None);
    }
}

// A UAC desktop switch does not generate a WTS lock event. Query access
// only; never switch desktops or try to read input from the secure desktop.
pub fn input_desktop_available() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> isize;
        fn CloseDesktop(desktop: isize) -> i32;
    }
    unsafe {
        let desktop = OpenInputDesktop(0, 0, 1); // DESKTOP_READOBJECTS
        if desktop == 0 {
            return false;
        }
        CloseDesktop(desktop);
        true
    }
}
