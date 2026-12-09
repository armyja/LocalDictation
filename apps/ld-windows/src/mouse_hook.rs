//! Low-level mouse hook (WH_MOUSE_LL) for the P2 push-to-talk client.
//!
//! Recognises XBUTTON2 (the OS mapping of MOUSE5 — see `win32.py::on_mouse`,
//! which reads the button index from `mouseData >> 16` and maps
//! `MOUSE{button + 3}`) down/up events and intercepts only those two
//! messages, so the browser back gesture never fires while the button stays
//! available to other applications. Every other mouse message is forwarded
//! with `CallNextHookEx`.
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
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_THREAD_ID, HWND, LPARAM, LRESULT, WAIT_OBJECT_0,
    WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT,
    MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PM_REMOVE, QS_ALLINPUT, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// `WM_XBUTTONDOWN` / `WM_XBUTTONUP` (kept local so classification is pure
/// logic that tests can exercise without any Win32 call).
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP: u32 = 0x020C;
/// XBUTTON index of MOUSE5, matching `win32.py`: `mouseData >> 16` with
/// `MOUSE{button + 3}` => button 2 is MOUSE5, button 1 is MOUSE4.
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

/// Pure classification of one low-level mouse message. Returns the hotkey
/// event only for MOUSE5 (XBUTTON2) down/up; everything else yields `None`
/// and must be forwarded unchanged. Repeated downs/up are passed through as
/// they arrive — deduplication belongs to `HoldHotkeyMachine`, not here.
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
    tx: Option<SyncSender<HotkeyEvent>>,
    thread_id: u32,
    /// Explicit cancel signal shared with the owning [`MouseHook`].
    failure: Arc<Mutex<Option<String>>>,
    /// XBUTTON index this hook intercepts (mouse bindings only).
    xbutton: u32,
    /// Virtual-key code this hook intercepts (keyboard bindings only; 0 for
    /// mouse bindings, which install [`WH_MOUSE_LL`] instead).
    expected_vk: u32,
    /// Auto-repeat suppression state for the keyboard binding.
    key_held: bool,
    /// Shared debug-only file logger (no-op in release builds).
    log: ld_core::debug_log::DebugLog,
}

thread_local! {
    static HOOK_STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

/// Record a delivery failure and ask the hook thread to stop pumping. The
/// failing event is not retried; the caller learns about it through
/// [`MouseHook::take_failure`] instead of a silent drop.
unsafe fn report_delivery_failure(state: &HookState, error: String) {
    *state.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
    if state.thread_id != 0 {
        PostThreadMessageW(state.thread_id, WM_QUIT, 0, 0);
    }
}

/// The WH_MOUSE_LL callback. `code < 0` and null payloads are forwarded
/// untouched, mirroring `win32.py::on_mouse`.
unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let info = &*(lparam as *const MSLLHOOKSTRUCT);
        let xbutton = HOOK_STATE.with(|state| {
            state
                .borrow()
                .as_ref()
                .map(|state| state.xbutton)
                .unwrap_or(XBUTTON_MOUSE5)
        });
        if let Some(event) = classify_mouse(wparam as u32, info.mouseData, xbutton) {
            let matched = crate::diag::mouse_match_line(
                matches!(event, HotkeyEvent::TriggerDown),
                info.mouseData,
            );
            eprintln!("{matched}");
            HOOK_STATE
                .with(|state| state.borrow().as_ref().map(|state| state.log.clone()))
                .map(|log| log.log("INFO", &matched));
            let handled = HOOK_STATE.with(|state| {
                state.borrow().as_ref().and_then(|state| match state.tx {
                    Some(ref tx) => Some(match tx.try_send(event) {
                        // Intercepted: blocks browser back / OS defaults.
                        Ok(()) => 1,
                        Err(TrySendError::Full(_)) => {
                            report_delivery_failure(
                                state,
                                "mouse hook event queue full; consumer stalled".to_string(),
                            );
                            1
                        }
                        Err(TrySendError::Disconnected(_)) => {
                            report_delivery_failure(
                                state,
                                "mouse hook receiver dropped; hook stopped itself".to_string(),
                            );
                            1
                        }
                    }),
                    // Not initialised yet: fall through to forwarding.
                    None => None,
                })
            });
            if let Some(result) = handled {
                return result;
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// The WH_KEYBOARD_LL callback for keyboard bindings (F1–F12, right Ctrl).
/// Mirrors `mouse_ll_proc`: forwarded messages pass through with
/// `CallNextHookEx`, and delivery problems surface via [`report_delivery_failure`].
unsafe extern "system" fn key_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        let handled = HOOK_STATE.with(|state| {
            let mut borrowed = state.borrow_mut();
            let state = borrowed.as_mut()?;
            let event = classify_key(
                wparam as u32,
                info.vkCode,
                state.expected_vk,
                &mut state.key_held,
            )?;
            let matched =
                crate::diag::key_match_line(matches!(event, HotkeyEvent::TriggerDown), info.vkCode);
            eprintln!("{matched}");
            state.log.log("INFO", &matched);
            match state.tx {
                Some(ref tx) => Some(match tx.try_send(event) {
                    // Intercepted: blocks the system default for the key.
                    Ok(()) => {
                        state.log.log("INFO", "diag hook send ok");
                        1
                    }
                    Err(TrySendError::Full(_)) => {
                        state
                            .log
                            .log("ERROR", "diag hook send full; consumer stalled");
                        report_delivery_failure(
                            state,
                            "keyboard hook event queue full; consumer stalled".to_string(),
                        );
                        1
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        state
                            .log
                            .log("ERROR", "diag hook send disconnected; receiver dropped");
                        report_delivery_failure(
                            state,
                            "keyboard hook receiver dropped; hook stopped itself".to_string(),
                        );
                        1
                    }
                }),
                // Not initialised yet: fall through to forwarding.
                None => None,
            }
        });
        if let Some(result) = handled {
            return result;
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// Hook thread: install on this thread, create the message queue, report the
/// registration result and thread id, then pump messages until the shutdown
/// event is signalled or a `WM_QUIT` arrives (or a pump error occurs) and
/// unhook before exit.
fn binding_name(xbutton: u32, expected_vk: u32) -> String {
    if expected_vk != 0 {
        if expected_vk == 0xA3 {
            "right ctrl".to_string()
        } else if (0x70..=0x7B).contains(&expected_vk) {
            format!("F{}", expected_vk - 0x6F)
        } else {
            format!("vk={expected_vk:#x}")
        }
    } else if xbutton == 1 {
        "MOUSE4".to_string()
    } else {
        "MOUSE5".to_string()
    }
}

fn hook_thread(
    tx: SyncSender<HotkeyEvent>,
    result: mpsc::Sender<Result<u32, String>>,
    failure: Arc<Mutex<Option<String>>>,
    shutdown: SendHandle,
    xbutton: u32,
    expected_vk: u32,
    log: ld_core::debug_log::DebugLog,
) {
    let shutdown = shutdown.0;
    let thread_id = unsafe { GetCurrentThreadId() };
    HOOK_STATE.with(|state| {
        *state.borrow_mut() = Some(HookState {
            tx: Some(tx),
            thread_id,
            failure: Arc::clone(&failure),
            xbutton,
            expected_vk,
            key_held: false,
            log: log.clone(),
        })
    });

    // Mouse bindings install WH_MOUSE_LL (XBUTTON interception); keyboard
    // bindings install WH_KEYBOARD_LL. Both are global low-level hooks on
    // this thread's pump, mirroring `win32.py::_install_hook` (dwThreadId 0,
    // hMod = main module); the callback still executes on this hook thread,
    // which is why the pump below is mandatory.
    type HookProc = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;
    let (hook_id, hook_proc, hook_name): (i32, HookProc, &str) = if expected_vk == 0 {
        (WH_MOUSE_LL, mouse_ll_proc, "WH_MOUSE_LL")
    } else {
        (WH_KEYBOARD_LL, key_ll_proc, "WH_KEYBOARD_LL")
    };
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
        eprintln!(
            "{}",
            crate::diag::hook_failed_line(hook_name, &format!("SetWindowsHookExW error {error}"))
        );
        log.log(
            "ERROR",
            &crate::diag::hook_failed_line(hook_name, &format!("SetWindowsHookExW error {error}")),
        );
        HOOK_STATE.with(|state| *state.borrow_mut() = None);
        let _ = result.send(Err(format!(
            "SetWindowsHookExW({hook_name}) failed on thread {thread_id} (error {error})"
        )));
        return;
    }
    let installed =
        crate::diag::hook_installed_line(&binding_name(xbutton, expected_vk), thread_id);
    eprintln!("{installed}");
    log.log("INFO", &installed);

    // Create this thread's message queue *before* announcing readiness: a
    // `PostThreadMessageW` from `stop()` must not be able to race the first
    // blocking wait and fail because no queue exists yet.
    let mut probe: MSG = unsafe { std::mem::zeroed() };
    let probe_result = unsafe { PeekMessageW(&mut probe, HWND::default(), 0, 0, PM_NOREMOVE) };
    if probe_result == -1 {
        let error = unsafe { GetLastError() };
        unsafe { UnhookWindowsHookEx(hook) };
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

    unsafe { UnhookWindowsHookEx(hook) };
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
        let xbutton = binding.xbutton_code().unwrap_or(0);
        let expected_vk = binding.vk_code().unwrap_or(0);
        let (tx, rx) = mpsc::sync_channel::<HotkeyEvent>(QUEUE_CAPACITY);
        // Extra handle for the Debug control pipe so CLI triggers ride the
        // same event channel as the physical hook.
        let control_tx = tx.clone();
        let (result_tx, result_rx) = mpsc::channel();
        let failure = Arc::new(Mutex::new(None));
        let thread_failure = Arc::clone(&failure);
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
                    xbutton,
                    expected_vk,
                    log.clone(),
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
    pub fn thread_id(&self) -> u32 {
        self.thread_id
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
    fn repeated_downs_and_ups_are_passed_through_for_the_state_machine() {
        // The hook is stateless: every down/up is delivered as-is, and
        // HoldHotkeyMachine decides what to do with duplicates.
        let mut machine = HoldHotkeyMachine::new();
        let first_down = classify_mouse(WM_XBUTTONDOWN, 2 << 16, 2);
        let second_down = classify_mouse(WM_XBUTTONDOWN, 2 << 16, 2);
        assert_eq!(first_down, Some(HotkeyEvent::TriggerDown));
        assert_eq!(second_down, Some(HotkeyEvent::TriggerDown));
        assert_eq!(
            machine.handle(first_down.unwrap()),
            Some(HotkeyAction::Start { session_id: 1 })
        );
        // Duplicate down is ignored by the machine, not by the hook.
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
