//! Low-level Windows hooks for the dictation and voice-template bindings.
//!
//! Only the configured keys and XBUTTONs are intercepted.
//!
//! The hook lives on a dedicated thread that also runs the message pump the
//! low-level hook needs. Registration failure is returned explicitly; stop
//! and drop post `WM_QUIT`, unhook on the hook thread and join, so no hook
//! outlives the [`MouseHook`] value. Event delivery problems (queue full or
//! receiver dropped) are recorded as an explicit failure signal instead of
//! being silently dropped.
//!
//! Shutdown is race-proof: the hook thread creates its message queue (via
//! `PeekMessageW(PM_NOREMOVE)`) *before* reporting ready, and a manual-reset
//! shutdown event guarantees the thread wakes for the join even if
//! `PostThreadMessageW` ever fails, so `stop`/`Drop` can never hang.

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use ld_core::hotkey::HotkeyEvent;
use ld_core::hotkey_binding::DictationBinding;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_THREAD_ID, HWND, LPARAM, LRESULT, WAIT_OBJECT_0,
    WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetPropW, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PM_REMOVE,
    QS_ALLINPUT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// `WM_XBUTTONDOWN` / `WM_XBUTTONUP` (kept local so classification is pure
/// logic that tests can exercise without any Win32 call).
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP: u32 = 0x020C;
/// XBUTTON index of MOUSE5 for the classification tests.
#[cfg(test)]
const XBUTTON_MOUSE5: u32 = 2;
/// Bounded event queue. Key events arrive at human speed; capacity only
/// matters when the consumer stalls, and a stall must surface, not buffer.
const QUEUE_CAPACITY: usize = 64;

/// A Win32 `HANDLE` moved to the hook thread. Raw pointers are not `Send`,
/// but this process-owned event handle is only ever used through raw Win32
/// calls, one thread at a time (creator until the ready handshake, hook
/// thread afterwards, owner for the final `SetEvent`/`CloseHandle`).
struct SendHandle(windows_sys::Win32::Foundation::HANDLE);
// SAFETY: single-owner handoff described above; no concurrent Rust access.
unsafe impl Send for SendHandle {}

/// Classify a single bound XBUTTON edge. Pairing and repeat suppression
/// happen in the hook, before events reach the hotkey machine.
fn classify_mouse(message: u32, mouse_data: u32, xbutton: u32) -> Option<HotkeyEvent> {
    let button = mouse_data >> 16;
    match message {
        WM_XBUTTONDOWN if button == xbutton => Some(HotkeyEvent::TriggerDown),
        WM_XBUTTONUP if button == xbutton => Some(HotkeyEvent::TriggerUp),
        _ => None,
    }
}

/// Pure classification of one low-level keyboard message against the
/// binding's virtual-key code. Auto-repeat is suppressed here: repeated
/// downs while the key is held yield `None` (the OS repeats the message for
/// as long as the key stays down), and an up only fires for a held key.
fn classify_key(message: u32, vk_code: u32, expected: u32, held: &mut bool) -> Option<HotkeyEvent> {
    if vk_code != expected {
        return None;
    }
    match message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if *held {
                None
            } else {
                *held = true;
                Some(HotkeyEvent::TriggerDown)
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            if *held {
                *held = false;
                Some(HotkeyEvent::TriggerUp)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Per-hook-thread state reached from the raw callback. The callback only
/// ever runs on the thread that installed the hook, so thread-local storage
/// is safe and supports several independent hooks.
struct HookState {
    tx: SyncSender<HotkeyEvent>,
    request_quit: fn(),
    failure: Arc<Mutex<Option<String>>>,
    bindings: [Option<HookBinding>; 2],
    anomalies: Arc<MouseAnomalies>,
}

#[derive(Default)]
struct MouseAnomalies {
    reset: std::sync::atomic::AtomicBool,
    orphan_ups: AtomicU32,
    repeated_downs: AtomicU32,
}

#[derive(Clone, Copy)]
enum MouseOwner {
    Windows,
    Hotkey,
}

struct HookBinding {
    binding: DictationBinding,
    key_held: bool,
    mouse_owner: Option<MouseOwner>,
}

impl HookBinding {
    fn new(binding: DictationBinding) -> Self {
        Self {
            binding,
            key_held: false,
            mouse_owner: None,
        }
    }
}

enum Route {
    Forward,
    Suppress,
    Deliver(HotkeyEvent),
}

thread_local! {
    static HOOK_STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

fn detecting_hotkey() -> bool {
    unsafe {
        !GetPropW(
            GetForegroundWindow(),
            windows_sys::w!("LocalDictation.HotkeyDetection"),
        )
        .is_null()
    }
}

impl HookState {
    fn route(
        &mut self,
        mouse: bool,
        message: u32,
        code: u32,
        detecting: impl FnOnce() -> bool,
    ) -> Route {
        // A secure desktop may consume releases. Reset on this hook thread
        // before classifying the first subsequent event, never from the UI.
        if self.anomalies.reset.swap(false, Ordering::AcqRel) {
            for slot in self.bindings.iter_mut().flatten() {
                slot.key_held = false;
                slot.mouse_owner = None;
            }
        }
        let Some((index, slot)) = self
            .bindings
            .iter_mut()
            .enumerate()
            .filter_map(|(index, slot)| Some((index, slot.as_mut()?)))
            .find(|(_, slot)| {
                if mouse {
                    slot.binding.xbutton_code() == Some(code >> 16)
                } else {
                    slot.binding.vk_code() == Some(code)
                }
            })
        else {
            return Route::Forward;
        };
        let event = if mouse {
            // Only the first down consults the foreground window. Changing
            // owners halfway through can leave Windows with a stuck button
            // or the hotkey machine without its matching release.
            let Some(edge) = classify_mouse(message, code, code >> 16) else {
                return Route::Forward;
            };
            if edge == HotkeyEvent::TriggerDown {
                if let Some(owner) = slot.mouse_owner {
                    self.anomalies
                        .repeated_downs
                        .fetch_add(1, Ordering::Relaxed);
                    return match owner {
                        MouseOwner::Windows => Route::Forward,
                        MouseOwner::Hotkey => Route::Suppress,
                    };
                }
                if detecting() {
                    slot.mouse_owner = Some(MouseOwner::Windows);
                    return Route::Forward;
                }
                slot.mouse_owner = Some(MouseOwner::Hotkey);
            } else {
                match slot.mouse_owner.take() {
                    Some(MouseOwner::Hotkey) => {}
                    Some(MouseOwner::Windows) => return Route::Forward,
                    None => {
                        // A down before installation or in a rebind gap may
                        // already have reached Windows. Do not hide its up.
                        self.anomalies.orphan_ups.fetch_add(1, Ordering::Relaxed);
                        return Route::Forward;
                    }
                }
            }
            edge
        } else {
            if !matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) {
                return Route::Forward;
            }
            if detecting() {
                slot.key_held = false;
                return Route::Forward;
            }
            let Some(event) = classify_key(message, code, code, &mut slot.key_held) else {
                return Route::Suppress;
            };
            event
        };
        Route::Deliver(match (index, event) {
            (1, HotkeyEvent::TriggerDown) => HotkeyEvent::TemplateDown,
            (1, HotkeyEvent::TriggerUp) => HotkeyEvent::TemplateUp,
            (_, event) => event,
        })
    }

    fn dispatch(
        &mut self,
        mouse: bool,
        message: u32,
        code: u32,
        detecting: impl FnOnce() -> bool,
    ) -> bool {
        let event = match self.route(mouse, message, code, detecting) {
            Route::Forward => return false,
            Route::Suppress => return true,
            Route::Deliver(event) => event,
        };
        let source = if mouse { "mouse" } else { "keyboard" };
        let error = match self.tx.try_send(event) {
            Ok(()) => {
                return true;
            }
            Err(TrySendError::Full(_)) => {
                format!("{source} hook event queue full; consumer stalled")
            }
            Err(TrySendError::Disconnected(_)) => {
                format!("{source} hook receiver dropped; hook stopped itself")
            }
        };
        *self.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
        // Delivery failure stops this registration. Do not leak an owned
        // edge to the foreground application while the hook winds down.
        (self.request_quit)();
        true
    }
}

static EDIT_INPUT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// A physical edit or pointer press can move the caret within one HWND.
pub fn edit_input_generation() -> u64 {
    EDIT_INPUT_GENERATION.load(Ordering::Acquire)
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        let handled = HOOK_STATE.with(|state| {
            state.borrow_mut().as_mut().is_some_and(|state| {
                state.dispatch(true, wparam as u32, info.mouseData, detecting_hotkey)
            })
        });
        if handled {
            return 1;
        }
        if info.flags & LLMHF_INJECTED == 0
            && matches!(
                wparam as u32,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            )
        {
            EDIT_INPUT_GENERATION.fetch_add(1, Ordering::Release);
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn key_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        let handled = HOOK_STATE.with(|state| {
            state.borrow_mut().as_mut().is_some_and(|state| {
                state.dispatch(false, wparam as u32, info.vkCode, detecting_hotkey)
            })
        });
        if handled {
            return 1;
        }
        if info.flags & LLKHF_INJECTED == 0 && matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            EDIT_INPUT_GENERATION.fetch_add(1, Ordering::Release);
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

fn hook_thread(
    tx: SyncSender<HotkeyEvent>,
    result: mpsc::Sender<Result<u32, String>>,
    failure: Arc<Mutex<Option<String>>>,
    shutdown: SendHandle,
    bindings: [Option<DictationBinding>; 2],
    log: ld_core::debug_log::DebugLog,
    anomalies: Arc<MouseAnomalies>,
) {
    let shutdown = shutdown.0;
    let thread_id = unsafe { GetCurrentThreadId() };
    HOOK_STATE.with(|state| {
        *state.borrow_mut() = Some(HookState {
            tx,
            request_quit: || unsafe {
                PostThreadMessageW(GetCurrentThreadId(), WM_QUIT, 0, 0);
            },
            failure: Arc::clone(&failure),
            bindings: bindings.map(|binding| binding.map(HookBinding::new)),
            anomalies,
        })
    });

    // Watch both devices so a manual edit can end ownership of a preview,
    // including when only one device is configured as a dictation trigger.
    type HookProc = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;
    let devices: [(i32, HookProc, &str); 2] = [
        (WH_MOUSE_LL, mouse_ll_proc, "WH_MOUSE_LL"),
        (WH_KEYBOARD_LL, key_ll_proc, "WH_KEYBOARD_LL"),
    ];
    let mut hooks = Vec::with_capacity(devices.len());
    for (hook_id, hook_proc, hook_name) in devices {
        let hook = unsafe {
            SetWindowsHookExW(
                hook_id,
                Some(hook_proc),
                GetModuleHandleW(std::ptr::null()),
                0,
            )
        };
        if hook.is_null() {
            let error = unsafe { GetLastError() };
            for registered in hooks {
                unsafe { UnhookWindowsHookEx(registered) };
            }
            let message = crate::diag::hook_failed_line(
                hook_name,
                &format!("SetWindowsHookExW error {error}"),
            );
            eprintln!("{message}");
            log.log("ERROR", &message);
            HOOK_STATE.with(|state| *state.borrow_mut() = None);
            let _ = result.send(Err(format!(
                "SetWindowsHookExW({hook_name}) failed on thread {thread_id} (error {error})"
            )));
            return;
        }
        hooks.push(hook);
    }
    for binding in bindings.iter().flatten() {
        let installed = crate::diag::hook_installed_line(&binding.canonical(), thread_id);
        eprintln!("{installed}");
        log.log("INFO", &installed);
    }

    // Create this thread's message queue *before* announcing readiness: a
    // `PostThreadMessageW` from `stop()` must not be able to race the first
    // blocking wait and fail because no queue exists yet.
    let mut probe: MSG = unsafe { std::mem::zeroed() };
    let probe_result = unsafe { PeekMessageW(&mut probe, HWND::default(), 0, 0, PM_NOREMOVE) };
    if probe_result == -1 {
        let error = unsafe { GetLastError() };
        for hook in hooks {
            unsafe { UnhookWindowsHookEx(hook) };
        }
        HOOK_STATE.with(|state| *state.borrow_mut() = None);
        let _ = result.send(Err(format!(
            "PeekMessageW(PM_NOREMOVE) failed creating the hook queue on thread {thread_id} (error {error})"
        )));
        return;
    }
    let _ = result.send(Ok(thread_id));

    // Wait on the shutdown event or on queued input. The event is
    // manual-reset, so even a wait that starts after `SetEvent` observes it;
    // combined with the pre-created queue this makes the join unhangable.
    let handles = [shutdown];
    'wait: loop {
        let waited =
            unsafe { MsgWaitForMultipleObjectsEx(1, handles.as_ptr(), u32::MAX, QS_ALLINPUT, 0) };
        if waited == WAIT_OBJECT_0 {
            break 'wait; // shutdown event signalled
        }
        if waited != WAIT_OBJECT_0 + 1 {
            let error = unsafe { GetLastError() };
            *failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!(
                "message wait failed on hook thread {thread_id} (error {error})"
            ));
            break 'wait;
        }
        // Input available: drain the queue, treating pump errors explicitly
        // instead of mistaking them for a normal exit.
        let mut message: MSG = unsafe { std::mem::zeroed() };
        'drain: loop {
            let pumped = unsafe { PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE) };
            if pumped == -1 {
                let error = unsafe { GetLastError() };
                *failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!(
                    "message pump failed on hook thread {thread_id} (error {error})"
                ));
                break 'wait;
            }
            if pumped == 0 {
                break 'drain; // queue empty, wait again
            }
            if message.message == WM_QUIT {
                break 'wait;
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    for hook in hooks {
        unsafe { UnhookWindowsHookEx(hook) };
    }
    HOOK_STATE.with(|state| *state.borrow_mut() = None);
}

/// Owns one running mouse hook. Dropping the value (or calling
/// [`MouseHook::stop`]) posts `WM_QUIT` and signals the shutdown event, lets
/// the hook thread unhook and joins it, so the process is left without the
/// hook and the join can never hang.
pub struct MouseHook {
    thread_id: u32,
    join: Option<JoinHandle<()>>,
    failure: Arc<Mutex<Option<String>>>,
    anomalies: Arc<MouseAnomalies>,
    last_mouse_report: Option<Instant>,
    shutdown: Option<SendHandle>,
}

impl MouseHook {
    /// Start the hook on a dedicated thread. Returns the hook handle and the
    /// receiver for `TriggerDown`/`TriggerUp` events. Registration failure is
    /// returned as an `Err` carrying the Win32 error code; the thread is
    /// joined before returning.
    pub fn start() -> Result<(Self, Receiver<HotkeyEvent>), String> {
        let (hook, rx, _control_tx) = Self::start_with(
            &DictationBinding::default(),
            &ld_core::debug_log::DebugLog::disabled(),
        )?;
        Ok((hook, rx))
    }

    /// Start the hook for a specific dictation key binding. Mouse bindings
    /// (MOUSE4/MOUSE5) install the XBUTTON low-level mouse hook; keyboard
    /// bindings (F1–F12, right Ctrl) install the low-level keyboard hook.
    pub fn start_with(
        binding: &DictationBinding,
        log: &ld_core::debug_log::DebugLog,
    ) -> Result<(Self, Receiver<HotkeyEvent>, SyncSender<HotkeyEvent>), String> {
        Self::start_bindings(binding, None, log)
    }

    /// Listen for dictation and the optional hold-to-talk template key on
    /// the same hook thread. The returned sender remains available to debug
    /// controls for the lifetime of this registration.
    pub fn start_bindings(
        dictation: &DictationBinding,
        template: Option<&DictationBinding>,
        log: &ld_core::debug_log::DebugLog,
    ) -> Result<(Self, Receiver<HotkeyEvent>, SyncSender<HotkeyEvent>), String> {
        if template == Some(dictation) {
            return Err("模板快捷键不能与听写键相同。".into());
        }
        let bindings = [Some(*dictation), template.copied()];
        let (tx, rx) = mpsc::sync_channel::<HotkeyEvent>(QUEUE_CAPACITY);
        // Extra handle for the Debug control pipe so CLI triggers ride the
        // same event channel as the physical hook.
        let control_tx = tx.clone();
        let (result_tx, result_rx) = mpsc::channel();
        let failure = Arc::new(Mutex::new(None));
        let thread_failure = Arc::clone(&failure);
        let anomalies = Arc::new(MouseAnomalies::default());
        let thread_anomalies = Arc::clone(&anomalies);
        let log = log.clone();
        // Manual-reset shutdown event: guarantees the hook thread wakes for
        // the join even if `PostThreadMessageW` were to fail.
        let shutdown = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if shutdown.is_null() {
            return Err(format!(
                "CreateEventW for the mouse hook failed (error {})",
                unsafe { GetLastError() }
            ));
        }
        let shutdown_for_thread = SendHandle(shutdown);
        let join = std::thread::Builder::new()
            .name("ld-mouse-hook".to_string())
            .spawn(move || {
                hook_thread(
                    tx,
                    result_tx,
                    thread_failure,
                    shutdown_for_thread,
                    bindings,
                    log,
                    thread_anomalies,
                )
            })
            .map_err(|error| {
                unsafe { CloseHandle(shutdown) };
                format!("cannot spawn mouse hook thread: {error}")
            })?;
        match result_rx.recv() {
            Ok(Ok(thread_id)) => Ok((
                MouseHook {
                    thread_id,
                    join: Some(join),
                    failure,
                    anomalies,
                    last_mouse_report: None,
                    shutdown: Some(SendHandle(shutdown)),
                },
                rx,
                control_tx,
            )),
            Ok(Err(error)) => {
                let _ = join.join();
                unsafe { CloseHandle(shutdown) };
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                unsafe { CloseHandle(shutdown) };
                Err("mouse hook thread ended before registering".to_string())
            }
        }
    }

    /// The thread id the hook runs on (informational; mirrors the
    /// hook-thread bookkeeping in `win32.py`).
    pub fn reset_pressed(&self) {
        self.anomalies.reset.store(true, Ordering::Release);
    }

    pub fn thread_id(&self) -> u32 {
        self.thread_id
    }

    /// Called by the UI timer. Only counters cross the hook thread boundary.
    pub fn take_mouse_diagnostics(&mut self) -> Option<String> {
        if self
            .last_mouse_report
            .is_some_and(|last| last.elapsed() < Duration::from_secs(60))
        {
            return None;
        }
        let orphan = self.anomalies.orphan_ups.swap(0, Ordering::Relaxed);
        let repeats = self.anomalies.repeated_downs.swap(0, Ordering::Relaxed);
        if orphan == 0 && repeats == 0 {
            return None;
        }
        self.last_mouse_report = Some(Instant::now());
        Some(format!(
            "diag mouse hook orphan_ups_forwarded={orphan} repeated_downs={repeats}"
        ))
    }

    /// Take the explicit delivery-failure signal, if the hook stopped itself
    /// because the event queue filled or the receiver was dropped.
    pub fn take_failure(&mut self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Stop the hook: post `WM_QUIT`, signal the shutdown event, let the
    /// hook thread unhook, join it and close the event. Idempotent; also runs
    /// on drop. A failed `PostThreadMessageW` is recorded explicitly (unless
    /// the thread is already gone); the shutdown event still guarantees the
    /// join returns, so drop can never hang.
    pub fn stop(&mut self) {
        let Some(shutdown) = self.shutdown.take() else {
            return; // already stopped
        };
        let shutdown = shutdown.0;
        if self.thread_id != 0 {
            let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
            if posted == 0 {
                let error = unsafe { GetLastError() };
                if error != ERROR_INVALID_THREAD_ID {
                    // The thread is alive but did not accept the post: record
                    // it; SetEvent below still wakes the thread.
                    *self.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!(
                        "PostThreadMessageW(WM_QUIT) failed on thread {} (error {error})",
                        self.thread_id
                    ));
                }
                // ERROR_INVALID_THREAD_ID: the thread already exited on its
                // own (e.g. receiver dropped); nothing left to signal.
            }
        }
        unsafe { SetEvent(shutdown) };
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        unsafe { CloseHandle(shutdown) };
        self.thread_id = 0;
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ld_core::hotkey::{HoldHotkeyMachine, HotkeyAction};

    // Exercise dispatch, including the actual suppress/forward return value
    // and event channel. No installed hooks, window queries, or SendInput.
    mod routing {
        use super::*;
        use DictationBinding::{FunctionKey, Mouse4, Mouse5};
        use HotkeyEvent::{TemplateDown, TemplateUp, TriggerDown, TriggerUp};

        const X1: u32 = 1 << 16;
        const X2: u32 = XBUTTON_MOUSE5 << 16;
        const DOWN: u32 = WM_XBUTTONDOWN;
        const UP: u32 = WM_XBUTTONUP;

        fn setup(bindings: [Option<DictationBinding>; 2]) -> (HookState, Receiver<HotkeyEvent>) {
            let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
            (
                HookState {
                    tx,
                    request_quit: || panic!("unexpected hook shutdown"),
                    failure: Arc::default(),
                    bindings: bindings.map(|b| b.map(HookBinding::new)),
                    anomalies: Arc::default(),
                },
                rx,
            )
        }

        #[test]
        fn detection_cancelled_or_unfocused_while_held_forwards_the_whole_press() {
            let (mut hook, rx) = setup([Some(Mouse5), None]);
            assert!(!hook.dispatch(true, DOWN, X2, || true));
            assert!(!hook.dispatch(true, UP, X2, || false));
            assert!(rx.try_recv().is_err());
            assert!(hook.dispatch(true, DOWN, X2, || false));
            assert!(hook.dispatch(true, UP, X2, || false));
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), [TriggerDown, TriggerUp]);
        }

        #[test]
        fn desktop_switch_forgets_missing_mouse_and_keyboard_releases() {
            let (mut hook, rx) = setup([Some(Mouse5), Some(FunctionKey(9))]);
            let vk = FunctionKey(9).vk_code().unwrap();
            for _ in 0..2 {
                assert!(hook.dispatch(true, DOWN, X2, || false));
                assert!(hook.dispatch(false, WM_KEYDOWN, vk, || false));
                hook.anomalies.reset.store(true, Ordering::Release);
            }
            assert_eq!(
                rx.try_iter().collect::<Vec<_>>(),
                [TriggerDown, TemplateDown, TriggerDown, TemplateDown]
            );
        }

        #[test]
        fn entering_detection_does_not_steal_a_held_trigger_release() {
            let (mut hook, rx) = setup([Some(Mouse5), None]);
            assert!(hook.dispatch(true, DOWN, X2, || false));
            assert!(hook.dispatch(true, UP, X2, || true));
            assert!(!hook.dispatch(true, DOWN, X2, || true));
            assert!(!hook.dispatch(true, UP, X2, || true));
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), [TriggerDown, TriggerUp]);
        }

        #[test]
        fn orphan_and_repeated_releases_pass_through_even_after_reinstall() {
            let (mut old, _) = setup([Some(Mouse5), None]);
            assert!(!old.dispatch(true, DOWN, X2, || true));
            drop(old);
            let (mut hook, rx) = setup([Some(Mouse5), Some(Mouse4)]);
            assert!(!hook.dispatch(true, UP, X2, || false));
            assert!(!hook.dispatch(true, UP, X1, || false));
            assert!(hook.dispatch(true, DOWN, X1, || false));
            assert!(hook.dispatch(true, UP, X1, || false));
            assert!(!hook.dispatch(true, UP, X1, || false));
            assert_eq!(
                rx.try_iter().collect::<Vec<_>>(),
                [TemplateDown, TemplateUp]
            );
        }

        #[test]
        fn interleaved_side_buttons_keep_separate_owners_across_repeats() {
            let (mut hook, rx) = setup([Some(Mouse5), Some(Mouse4)]);
            assert!(!hook.dispatch(true, DOWN, X1, || true));
            assert!(hook.dispatch(true, DOWN, X2, || false));
            assert!(!hook.dispatch(true, DOWN, X1, || false));
            assert!(hook.dispatch(true, DOWN, X2, || true));
            assert!(!hook.dispatch(true, UP, X1, || false));
            assert!(hook.dispatch(true, UP, X2, || true));
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), [TriggerDown, TriggerUp]);
        }

        #[test]
        fn failed_queue_keeps_owned_edges_suppressed_and_signals_shutdown() {
            for disconnected in [false, true] {
                let (mut hook, rx) = setup([Some(Mouse5), None]);
                let (tx, limited) = mpsc::sync_channel(1);
                hook.tx = tx;
                drop(rx);
                assert!(hook.dispatch(true, DOWN, X2, || false));
                if disconnected {
                    drop(limited);
                }
                static QUITS: AtomicU32 = AtomicU32::new(0);
                hook.request_quit = || {
                    QUITS.fetch_add(1, Ordering::Relaxed);
                };
                assert!(hook.dispatch(true, UP, X2, || unreachable!()));
                assert_eq!(QUITS.swap(0, Ordering::Relaxed), 1);
                let expected = if disconnected {
                    "receiver dropped"
                } else {
                    "queue full"
                };
                assert!(hook
                    .failure
                    .lock()
                    .unwrap()
                    .as_deref()
                    .unwrap()
                    .contains(expected));
                assert!(!hook.dispatch(true, UP, X2, || unreachable!()));
            }
        }

        #[test]
        fn anomaly_reports_are_aggregated_and_rate_limited() {
            let (mut hook, rx) = setup([Some(Mouse5), None]);
            let mut handle = MouseHook {
                thread_id: 0,
                join: None,
                failure: Arc::clone(&hook.failure),
                anomalies: Arc::clone(&hook.anomalies),
                last_mouse_report: None,
                shutdown: None,
            };
            assert!(handle.take_mouse_diagnostics().is_none());
            assert!(!hook.dispatch(true, DOWN, X2, || true));
            assert!(!hook.dispatch(true, DOWN, X2, || unreachable!()));
            assert!(!hook.dispatch(true, UP, X2, || unreachable!()));
            assert!(!hook.dispatch(true, UP, X2, || unreachable!()));
            assert_eq!(
                handle.take_mouse_diagnostics().as_deref(),
                Some("diag mouse hook orphan_ups_forwarded=1 repeated_downs=1")
            );
            assert!(!hook.dispatch(true, UP, X2, || unreachable!()));
            assert!(handle.take_mouse_diagnostics().is_none());
            handle.last_mouse_report = None;
            assert_eq!(
                handle.take_mouse_diagnostics().as_deref(),
                Some("diag mouse hook orphan_ups_forwarded=1 repeated_downs=0")
            );
            assert!(rx.try_recv().is_err());
        }

        #[test]
        fn swapped_bindings_suppress_both_pairs_and_deduplicate_downs() {
            let (mut hook, rx) = setup([Some(Mouse4), Some(Mouse5)]);
            for (message, code) in [
                (DOWN, X2),
                (DOWN, X1),
                (DOWN, X1),
                (DOWN, X2),
                (UP, X2),
                (UP, X1),
            ] {
                assert!(hook.dispatch(true, message, code, || false));
            }
            assert_eq!(
                rx.try_iter().collect::<Vec<_>>(),
                [TemplateDown, TriggerDown, TemplateUp, TriggerUp]
            );
        }

        #[test]
        fn unrelated_input_leaves_the_pair_and_keyboard_semantics_intact() {
            let (mut hook, rx) = setup([Some(Mouse5), Some(FunctionKey(9))]);
            assert!(hook.dispatch(true, DOWN, X2, || false));
            for msg in [
                0x200, 0x201, 0x202, 0x204, 0x205, 0x207, 0x208, 0x20a, 0x20e,
            ] {
                for code in [0, X2] {
                    assert!(!hook.dispatch(true, msg, code, || unreachable!()));
                }
            }
            for code in [X1, 3 << 16] {
                assert!(!hook.dispatch(true, DOWN, code, || unreachable!()));
                assert!(!hook.dispatch(true, UP, code, || unreachable!()));
            }
            let vk = FunctionKey(9).vk_code().unwrap();
            assert!(hook.dispatch(false, WM_KEYDOWN, vk, || false));
            assert!(hook.dispatch(false, WM_KEYDOWN, vk, || false));
            assert!(hook.dispatch(false, WM_KEYUP, vk, || false));
            assert!(!hook.dispatch(false, WM_KEYDOWN, vk, || true));
            assert!(!hook.dispatch(false, WM_KEYUP, vk, || true));
            assert!(hook.dispatch(true, UP, X2, || false));
            assert_eq!(
                rx.try_iter().collect::<Vec<_>>(),
                [TriggerDown, TemplateDown, TemplateUp, TriggerUp]
            );
        }
    }

    #[test]
    fn xbutton2_down_and_up_become_trigger_events() {
        assert_eq!(
            classify_mouse(WM_XBUTTONDOWN, 2 << 16, 2),
            Some(HotkeyEvent::TriggerDown)
        );
        assert_eq!(
            classify_mouse(WM_XBUTTONUP, 2 << 16, 2),
            Some(HotkeyEvent::TriggerUp)
        );
    }

    #[test]
    fn mouse4_binding_intercepts_xbutton1_only() {
        assert_eq!(
            classify_mouse(WM_XBUTTONDOWN, 1 << 16, 1),
            Some(HotkeyEvent::TriggerDown)
        );
        assert_eq!(
            classify_mouse(WM_XBUTTONUP, 1 << 16, 1),
            Some(HotkeyEvent::TriggerUp)
        );
        // The other side button passes through for this binding.
        assert_eq!(classify_mouse(WM_XBUTTONDOWN, 2 << 16, 1), None);
    }

    #[test]
    fn keyboard_binding_down_up_with_auto_repeat_suppression() {
        // F9 = VK 0x79? No: VK_F9 = 0x78; use the binding's own code.
        let expected = DictationBinding::FunctionKey(9).vk_code().unwrap();
        let mut held = false;
        assert_eq!(
            classify_key(WM_KEYDOWN, expected, expected, &mut held),
            Some(HotkeyEvent::TriggerDown)
        );
        // OS auto-repeat while held is suppressed.
        assert_eq!(
            classify_key(WM_KEYDOWN, expected, expected, &mut held),
            None
        );
        assert_eq!(
            classify_key(WM_SYSKEYDOWN, expected, expected, &mut held),
            None
        );
        assert_eq!(
            classify_key(WM_KEYUP, expected, expected, &mut held),
            Some(HotkeyEvent::TriggerUp)
        );
        // A stray up after the release changes nothing.
        assert_eq!(classify_key(WM_KEYUP, expected, expected, &mut held), None);
        // Another key never classifies.
        assert_eq!(
            classify_key(WM_KEYDOWN, expected + 1, expected, &mut held),
            None
        );
        // Right Ctrl binding uses its own vk code.
        let ctrl = DictationBinding::RightCtrl.vk_code().unwrap();
        let mut held = false;
        assert_eq!(
            classify_key(WM_SYSKEYDOWN, ctrl, ctrl, &mut held),
            Some(HotkeyEvent::TriggerDown)
        );
        assert_eq!(
            classify_key(WM_SYSKEYUP, ctrl, ctrl, &mut held),
            Some(HotkeyEvent::TriggerUp)
        );
    }

    #[test]
    fn button_index_is_read_from_the_high_word_like_python() {
        // win32.py reads `event.data >> 16`; a low-word 2 with high-word 0 is
        // not MOUSE5 and must pass through.
        assert_eq!(
            classify_mouse(WM_XBUTTONDOWN, 0x0002_0000, 2),
            Some(HotkeyEvent::TriggerDown)
        );
        assert_eq!(classify_mouse(WM_XBUTTONDOWN, 0x0000_0002, 2), None);
        assert_eq!(classify_mouse(WM_XBUTTONUP, 0x0000_0002, 2), None);
    }

    #[test]
    fn xbutton1_and_other_messages_are_not_intercepted() {
        // MOUSE4 (XBUTTON1) is not captured by this hook.
        assert_eq!(classify_mouse(WM_XBUTTONDOWN, 1 << 16, 2), None);
        assert_eq!(classify_mouse(WM_XBUTTONUP, 1 << 16, 2), None);
        // Ordinary mouse messages never classify.
        for message in [0x0200u32, 0x0201, 0x0202, 0x0204, 0x0207, 0x020A] {
            assert_eq!(
                classify_mouse(message, 2 << 16, 2),
                None,
                "message {message:#x}"
            );
        }
        // Unknown XBUTTON indices pass through.
        assert_eq!(classify_mouse(WM_XBUTTONDOWN, 3 << 16, 2), None);
    }

    #[test]
    fn classifier_and_machine_handle_repeated_edges_independently() {
        // This tests the stateless classifier alone; the routing tests also
        // cover deduplication before events enter the queue.
        let mut machine = HoldHotkeyMachine::new();
        let first_down = classify_mouse(WM_XBUTTONDOWN, 2 << 16, 2);
        let second_down = classify_mouse(WM_XBUTTONDOWN, 2 << 16, 2);
        assert_eq!(first_down, Some(HotkeyEvent::TriggerDown));
        assert_eq!(second_down, Some(HotkeyEvent::TriggerDown));
        assert_eq!(
            machine.handle(first_down.unwrap()),
            Some(HotkeyAction::Start { session_id: 1 })
        );
        // The machine independently tolerates duplicate events.
        assert_eq!(machine.handle(second_down.unwrap()), None);
        assert_eq!(
            machine.handle(classify_mouse(WM_XBUTTONUP, 2 << 16, 2).unwrap()),
            Some(HotkeyAction::Finish { session_id: 1 })
        );
        // A stray up after finalizing is also machine-level inert.
        assert_eq!(
            machine.handle(classify_mouse(WM_XBUTTONUP, 2 << 16, 2).unwrap()),
            None
        );
    }

    /// Windows-only integration coverage for the shutdown race: dropping the
    /// hook immediately after `start` must not hang (the queue is pre-created
    /// before the ready handshake, and the manual-reset shutdown event wakes
    /// the thread even if the `WM_QUIT` post were to fail).
    #[cfg(windows)]
    #[test]
    fn immediate_drop_after_start_does_not_hang() {
        let (hook, rx) = MouseHook::start().expect("mouse hook start");
        drop(hook); // stop + join must return promptly
                    // No spurious failure: the receiver was alive and the queue fine.
        assert!(rx.try_recv().is_err());
    }

    /// Windows-only: `stop` is idempotent and records no failure on a clean
    /// shutdown.
    #[cfg(windows)]
    #[test]
    fn stop_is_idempotent_and_clean() {
        let (mut hook, _rx) = MouseHook::start().expect("mouse hook start");
        hook.stop();
        hook.stop(); // second call is a no-op
        assert!(hook.take_failure().is_none());
        drop(hook);
    }
}
