//! Read-only, profile-scoped status. No control messages, microphone or sockets.
//! Probe off the UI thread and at most once every two seconds while visible.
use crate::{Page, SettingsApp};
use ld_core::desktop_status::Status;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Observation {
    Absent,
    Other,
    TimedOut,
    Active(Status),
}

#[cfg(windows)]
fn probe(property: &[u16]) -> Observation {
    #[link(name = "user32")]
    extern "system" {
        fn FindWindowExW(
            parent: isize,
            after: isize,
            class: *const u16,
            title: *const u16,
        ) -> isize;
        fn GetPropW(hwnd: isize, key: *const u16) -> isize;
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            w: usize,
            l: isize,
            flags: u32,
            ms: u32,
            out: *mut usize,
        ) -> isize;
    }
    let class: Vec<_> = ld_core::desktop_status::WINDOW_CLASS
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut previous = 0;
    for _ in 0..8 {
        // SAFETY: buffers are NUL terminated and live for these synchronous
        // calls. The property value is an integer, never followed as a pointer.
        let hwnd = unsafe { FindWindowExW(0, previous, class.as_ptr(), std::ptr::null()) };
        if hwnd == 0 {
            break;
        }
        previous = hwnd;
        let read = || Status::unpack(unsafe { GetPropW(hwnd, property.as_ptr()) } as usize);
        if read().is_none() {
            continue;
        }
        let mut result = 0;
        // WM_NULL does not trigger input or mutate the resident.
        if unsafe { SendMessageTimeoutW(hwnd, 0, 0, 0, 0x22, 180, &mut result) } == 0 {
            return Observation::TimedOut;
        }
        if let Some(status) = read() {
            return Observation::Active(status);
        }
    }
    if previous == 0 {
        Observation::Absent
    } else {
        Observation::Other
    }
}

#[cfg(not(windows))]
fn probe(_: &[u16]) -> Observation {
    Observation::Absent
}

pub(super) struct Monitor {
    request: mpsc::SyncSender<()>,
    results: mpsc::Receiver<Observation>,
    next: Instant,
    waiting: bool,
    latest: Option<Observation>,
}

impl SettingsApp {
    pub fn start_monitor(&mut self) {
        let Some(path) = self.settings_path.as_deref() else {
            return;
        };
        let key = ld_core::desktop_status::property_key(path);
        let (request, rx) = mpsc::sync_channel(1);
        let (tx, results) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("ld-status".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    if tx.send(probe(&key)).is_err() {
                        break;
                    }
                }
            })
            .is_ok()
        {
            self.monitor = Some(Monitor {
                request,
                results,
                next: Instant::now(),
                waiting: false,
                latest: None,
            });
        }
    }

    pub(super) fn update_status(&mut self, ui: &mut cpui::Ui<'_>, changed: bool) {
        let Some(m) = &mut self.monitor else { return };
        if !matches!(self.page, Page::Overview | Page::Server) {
            return;
        }
        let now = Instant::now();
        let mut refresh_saved = false;
        if m.waiting {
            match m.results.try_recv() {
                Ok(status) => {
                    // A tray change can arrive while the settings window stays open.
                    // Read the saved values independently of the observed state.
                    refresh_saved = matches!(status,Observation::Active(now)
                        if !matches!(m.latest,Some(Observation::Active(old)) if old.binding==now.binding && old.mode==now.mode));
                    m.latest = Some(status);
                    m.waiting = false;
                    m.next = now + Duration::from_secs(2);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.monitor = None;
                    return;
                }
            }
        }
        if !m.waiting && (changed || now >= m.next) {
            if m.request.try_send(()).is_err() {
                self.monitor = None;
                return;
            }
            m.waiting = true;
            if changed {
                m.latest = None;
            }
        }
        ui.request_repaint_after(if m.waiting {
            Duration::from_millis(75)
        } else {
            m.next.saturating_duration_since(now)
        });
        if refresh_saved {
            self.reload_voice();
        }
    }

    /// Never advertise the next configured port as an active endpoint.
    pub(super) fn active_port(&self) -> Option<u16> {
        match self.monitor.as_ref()?.latest? {
            Observation::Active(s) => s.listening,
            _ => None,
        }
    }

    pub(super) fn runtime_label(&self, server: bool) -> String {
        let Some(m) = self.monitor.as_ref() else {
            return "暂未连接常驻程序".into();
        };
        match m.latest {
            None => "正在读取运行状态…".into(),
            Some(Observation::Absent) => "未检测到常驻程序，请先启动 ld-windows.exe".into(),
            Some(Observation::TimedOut) => "常驻程序未响应，暂时无法判断运行状态".into(),
            Some(Observation::Other) => "未找到匹配的状态，可能是旧版本或其他配置".into(),
            Some(Observation::Active(s)) if server => match s.listening {
                Some(port) => format!("正在监听 127.0.0.1:{port}"),
                None => "当前没有监听端口".into(),
            },
            Some(Observation::Active(s)) => {
                let cfg = &self.voice.settings;
                if s.binding != cfg.hotkey || s.mode != cfg.mode {
                    format!(
                        "当前生效 · {}。与下方配置不同，请以当前状态为准。",
                        s.summary()
                    )
                } else {
                    format!("当前生效 · {}", s.summary())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ld_core::{
        desktop_status::Phase, hotkey_binding::DictationBinding, voice_settings::DictationMode,
    };
    #[test]
    fn runtime_is_independent_of_saved_configuration() {
        let dir = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
        let mut app = SettingsApp::open(dir.join("db.sqlite3"));
        let (request, _rx) = mpsc::sync_channel(1);
        let (_tx, results) = mpsc::sync_channel(1);
        let mut s = Status {
            phase: Phase::Ready,
            mode: DictationMode::Toggle,
            binding: DictationBinding::FunctionKey(10),
            listening: Some(23456),
        };
        app.monitor = Some(Monitor {
            request,
            results,
            waiting: false,
            next: Instant::now(),
            latest: Some(Observation::Active(s)),
        });
        assert!(app.runtime_label(false).contains("F10"));
        assert!(app.runtime_label(false).contains("不同"));
        assert_eq!(app.active_port(), Some(23456));
        assert!(app.runtime_label(true).contains("127.0.0.1:23456"));
        s.listening = None;
        for (item, text) in [
            (Observation::Active(s), "没有监听"),
            (Observation::TimedOut, "未响应"),
            (Observation::Absent, "未检测到"),
            (Observation::Other, "未找到匹配"),
        ] {
            app.monitor.as_mut().unwrap().latest = Some(item);
            assert!(app.runtime_label(true).contains(text));
            assert!(!app.runtime_label(true).contains("23456"));
            assert!(app.active_port().is_none());
        }
        assert!(!dir.exists());
    }
}
