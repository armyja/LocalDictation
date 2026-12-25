#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
#[allow(dead_code)]
mod audio;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod recording_indicator;
#[cfg(windows)]
mod silence_stop;
#[cfg(windows)]
mod template_job;
#[cfg(windows)]
mod uia_metadata;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod ws_server;

#[cfg(not(windows))]
fn main() {
    eprintln!("ld-windows is a Windows-only push-to-talk client");
    std::process::exit(2);
}

#[cfg(windows)]
pub(crate) mod app;

#[cfg(windows)]
fn main() {
    let cli = std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--help" | "-h" | "--smoke-audio" | "--open-settings"
        ) || arg.starts_with("--test-")
    });
    if cli {
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(process: u32) -> i32;
        }
        // Explicit CLI commands can use an existing terminal, without opening one.
        unsafe { AttachConsole(u32::MAX) };
    }
    if let Err(error) = app::main() {
        app::note_error(&error);
        if !cli {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
            let message: Vec<u16> = error.encode_utf16().chain([0]).collect();
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    windows_sys::w!("LocalDictation 启动失败"),
                    MB_OK | MB_ICONERROR,
                )
            };
        }
        std::process::exit(2);
    }
}
