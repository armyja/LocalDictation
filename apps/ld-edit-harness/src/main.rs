//! Minimal standard-Edit test target for dictation acceptance.
//!
//! The shipped slice only commits into standard Win32 `Edit` controls
//! (`ld_windows::input::edit_class_rejection`), so acceptance needs a target
//! whose focused control class is literally `EDIT`. This window creates one
//! multiline Edit child and focuses it at startup: a Tester can click into it,
//! type, then hold the dictation key and watch the transcript commit inside
//! the same control. No dependencies beyond windows-sys; on non-Windows hosts
//! it compiles to a stub so Mac gates stay green.

#[cfg(windows)]
fn main() {
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }

    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class_name: Vec<u16> = "LDEditHarnessWindow"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let title: Vec<u16> = "LD Edit Harness (standard Edit target)"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            eprintln!("ld-edit-harness: RegisterClassW failed");
            return;
        }
        let window = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0x10CF0000, // WS_VISIBLE | WS_OVERLAPPEDWINDOW
            200,
            150,
            900,
            600,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            eprintln!(
                "ld-edit-harness: CreateWindowExW failed (error {})",
                windows_sys::Win32::Foundation::GetLastError()
            );
            return;
        }
        // WS_VISIBLE covers the normal path; ShowWindow makes the guarantee
        // explicit so a Tester can never see a live process with no window
        // (gate10 fact ②: MainWindowHandle=0 meant a hidden top-level window).
        ShowWindow(window, 0x0001); // SW_SHOWNORMAL
        eprintln!("ld-edit-harness: main window created (hwnd={window:?})");
        // The standard multiline Edit control: class "EDIT", the exact class
        // the safe-slice gate accepts. Styles: WS_CHILD|WS_VISIBLE|WS_VSCROLL
        // | ES_MULTILINE|ES_AUTOVSCROLL|ES_WANTRETURN.
        let edit_class: Vec<u16> = "EDIT".encode_utf16().chain(std::iter::once(0)).collect();
        const WS_CHILD: u32 = 0x4000_0000;
        const WS_VISIBLE: u32 = 0x1000_0000;
        const WS_VSCROLL: u32 = 0x0020_0000;
        const ES_MULTILINE: u32 = 0x0004;
        const ES_AUTOVSCROLL: u32 = 0x0040;
        const ES_WANTRETURN: u32 = 0x1000;
        // gate53: optional single-line mode for the legacy Notepad-class
        // regression; the default stays multiline.
        let single_line = std::env::args().any(|a| a == "--single-line");
        let edit_styles = if single_line {
            WS_CHILD | WS_VISIBLE
        } else {
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN
        };
        let edit = CreateWindowExW(
            0x0000_0200, // WS_EX_CLIENTEDGE
            edit_class.as_ptr(),
            std::ptr::null(),
            edit_styles,
            20,
            50,
            860,
            500,
            window,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        SetForegroundWindow(window);
        if !edit.is_null() {
            SetFocus(edit);
            eprintln!("ld-edit-harness: standard Edit child focused (hwnd={edit:?})");
        } else {
            eprintln!(
                "ld-edit-harness: Edit child creation failed (error {})",
                windows_sys::Win32::Foundation::GetLastError()
            );
        }
        let mut message = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    println!("ld-edit-harness: Windows-only standard-Edit test target; run it on Windows.");
}
