//! Position only our own non-activating window. Use its measured outer size
//! and the target monitor's work area, including displays left of the primary.
#[cfg(any(windows, test))]
fn place(anchor: [i32; 4], work: [i32; 4], size: [i32; 2]) -> Option<(i32, i32)> {
    let [x, y, r, b] = anchor;
    let [left, top, right, bottom] = work;
    let [w, h] = size;
    if r < x || b <= y || left >= right || top >= bottom || w <= 0 || h <= 0 {
        return None;
    }
    let xmax = right.saturating_sub(w).max(left);
    let ymax = bottom.saturating_sub(h).max(top);
    let below = b.saturating_add(8);
    let above = y.saturating_sub(h).saturating_sub(8);
    let y = if below <= ymax {
        below
    } else if above >= top {
        above
    } else {
        ymax
    };
    Some((x.clamp(left, xmax), y.clamp(top, ymax)))
}

#[cfg(windows)]
pub(super) fn move_bar(anchor: [i32; 4]) -> bool {
    #[repr(C)]
    struct Info {
        size: u32,
        monitor: [i32; 4],
        work: [i32; 4],
        flags: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn EnumThreadWindows(
            tid: u32,
            cb: unsafe extern "system" fn(isize, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut [i32; 4]) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn MonitorFromRect(rect: *const [i32; 4], flags: u32) -> isize;
        fn GetMonitorInfoW(hmon: isize, info: *mut Info) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            flags: u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    // The correction process has one application window. Exclude invisible
    // message helpers and IME windows by matching the exact title as well.
    unsafe extern "system" fn find(h: isize, param: isize) -> i32 {
        #[link(name = "user32")]
        extern "system" {
            fn GetWindowTextW(h: isize, buf: *mut u16, n: i32) -> i32;
        }
        let mut text = [0u16; 32];
        if IsWindowVisible(h) != 0 {
            let n = GetWindowTextW(h, text.as_mut_ptr(), 32);
            if n > 0
                && text[..n as usize]
                    .iter()
                    .copied()
                    .eq("纠正上一句".encode_utf16())
            {
                *(param as *mut isize) = h;
                return 0;
            }
        }
        1
    }
    // SAFETY: synchronous enumeration on this thread. All RECTs use the
    // same screen coordinate space, and no other window receives input.
    unsafe {
        let mut window = 0isize;
        EnumThreadWindows(
            GetCurrentThreadId(),
            find,
            (&mut window as *mut isize) as isize,
        );
        let mut rc = [0; 4];
        if window == 0 || GetWindowRect(window, &mut rc) == 0 {
            return false;
        }
        let monitor = MonitorFromRect(&anchor, 2);
        let mut info = Info {
            size: std::mem::size_of::<Info>() as u32,
            monitor: [0; 4],
            work: [0; 4],
            flags: 0,
        };
        if monitor == 0 || GetMonitorInfoW(monitor, &mut info) == 0 {
            return false;
        }
        let Some((x, y)) = place(anchor, info.work, [rc[2] - rc[0], rc[3] - rc[1]]) else {
            return false;
        };
        // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
        SetWindowPos(window, 0, x, y, 0, 0, 0x15) != 0
    }
}

#[cfg(not(windows))]
pub(super) fn move_bar(_: [i32; 4]) -> bool {
    true
}

#[test]
fn places_below_or_above_and_clamps_to_work_area() {
    assert_eq!(
        place([50, 100, 51, 125], [0, 0, 1280, 720], [450, 200]),
        Some((50, 133))
    );
    assert_eq!(
        place([-10, 860, -9, 901], [-1600, 0, 0, 920], [480, 210]),
        Some((-480, 642))
    );
    assert_eq!(
        place([900, 30, 910, 350], [0, 0, 320, 270], [500, 310]),
        Some((0, 0))
    );
    assert_eq!(place([0, 1, 2, 0], [0, 0, 800, 600], [450, 200]), None);
}
