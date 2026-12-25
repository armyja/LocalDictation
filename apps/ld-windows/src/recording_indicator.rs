//! Embedded Windows recording indicator. No runtime asset directory is required.

use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetCursorPos, ShowWindow, UpdateLayeredWindow,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const SIZE_PX: i32 = 72;
const PIXEL_BYTES: usize = (SIZE_PX * SIZE_PX * 4) as usize;
const FRAME_MS: u128 = 120;
const FRAMES: [&[u8]; 6] = [
    include_bytes!("../assets/recording_indicator/frame-00.png"),
    include_bytes!("../assets/recording_indicator/frame-01.png"),
    include_bytes!("../assets/recording_indicator/frame-02.png"),
    include_bytes!("../assets/recording_indicator/frame-03.png"),
    include_bytes!("../assets/recording_indicator/frame-04.png"),
    include_bytes!("../assets/recording_indicator/frame-05.png"),
];

pub(crate) struct RecordingIndicator {
    hwnd: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u8,
    frames: Vec<Vec<u8>>,
    opacity: u8,
    started: Instant,
    retry_at: Option<Instant>,
    presented: Option<(usize, i32, i32)>,
}

impl RecordingIndicator {
    pub(crate) fn show(enabled: bool, opacity: f64) -> Result<Option<Self>, String> {
        if !enabled {
            return Ok(None);
        }
        let mut indicator = Self::create((opacity * 255.0).round() as u8)?;
        if let Err(error) = indicator.update() {
            crate::app::note_error(&format!("录音提示首次更新失败，稍后重试：{error}"));
        }
        Ok(Some(indicator))
    }

    fn create(opacity: u8) -> Result<Self, String> {
        Self::allocate(
            opacity,
            #[cfg(test)]
            false,
        )
    }
    fn allocate(opacity: u8, #[cfg(test)] fail_after_bitmap: bool) -> Result<Self, String> {
        let frames = FRAMES
            .into_iter()
            .map(decode_frame)
            .collect::<Result<_, _>>()?;
        let mut this = Self {
            hwnd: null_mut(),
            dc: null_mut(),
            bitmap: null_mut(),
            previous: null_mut(),
            pixels: null_mut(),
            frames,
            opacity,
            started: Instant::now(),
            retry_at: None,
            presented: None,
        };
        unsafe {
            let window_title = windows_sys::w!("LocalDictation Recording Indicator");
            this.hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_TRANSPARENT,
                windows_sys::w!("STATIC"),
                window_title,
                WS_POPUP,
                0,
                0,
                SIZE_PX,
                SIZE_PX,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            if this.hwnd.is_null() {
                return Err(last_error("CreateWindowExW"));
            }
            this.dc = CreateCompatibleDC(null_mut());
            if this.dc.is_null() {
                return Err(last_error("CreateCompatibleDC"));
            }
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = SIZE_PX;
            info.bmiHeader.biHeight = -SIZE_PX;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut pixels = null_mut();
            this.bitmap =
                CreateDIBSection(this.dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if this.bitmap.is_null() || pixels.is_null() {
                return Err(last_error("CreateDIBSection"));
            }
            #[cfg(test)]
            if fail_after_bitmap {
                return Err("injected bitmap failure".to_string());
            }
            this.pixels = pixels.cast();
            let previous = SelectObject(this.dc, this.bitmap);
            if previous.is_null() {
                return Err(last_error("SelectObject"));
            }
            this.previous = previous;
        }
        Ok(this)
    }

    pub(crate) fn update(&mut self) -> Result<(), String> {
        if self.retry_at.is_some_and(|when| Instant::now() < when) {
            return Ok(());
        }
        let result = self.present();
        self.retry_at = result
            .is_err()
            .then(|| Instant::now() + std::time::Duration::from_secs(1));
        result
    }
    fn present(&mut self) -> Result<(), String> {
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) } == 0 {
            return Ok(());
        }
        let position = indicator_position(cursor);
        let frame = (self.started.elapsed().as_millis() / FRAME_MS % FRAMES.len() as u128) as usize;
        if self.presented == Some((frame, position.x, position.y)) {
            return Ok(());
        }
        if self
            .presented
            .is_none_or(|(previous, _, _)| previous != frame)
        {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.frames[frame].as_ptr(),
                    self.pixels,
                    PIXEL_BYTES,
                );
            }
        }
        let size = SIZE {
            cx: SIZE_PX,
            cy: SIZE_PX,
        };
        let origin = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: self.opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            if UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &position,
                &size,
                self.dc,
                &origin,
                0,
                &blend,
                ULW_ALPHA,
            ) == 0
            {
                return Err(last_error("UpdateLayeredWindow"));
            }
            if self.presented.is_none() {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                crate::app::note("diag recording indicator shown");
            }
        }
        self.presented = Some((frame, position.x, position.y));
        Ok(())
    }
}

impl Drop for RecordingIndicator {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
        if self.presented.is_some() {
            crate::app::note("diag recording indicator closed");
        }
    }
}

fn decode_frame(png: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .map_err(|error| error.to_string())?;
    let mut pixels = vec![0; PIXEL_BYTES];
    let info = reader
        .next_frame(&mut pixels)
        .map_err(|error| error.to_string())?;
    if info.width != SIZE_PX as u32
        || info.height != SIZE_PX as u32
        || info.bit_depth != png::BitDepth::Eight
        || info.color_type != png::ColorType::Rgba
    {
        return Err("录音提示资源必须为 72×72 的 8 位 RGBA 图像".into());
    }
    // UpdateLayeredWindow requires premultiplied BGRA.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
    Ok(pixels)
}

fn indicator_position(cursor: POINT) -> POINT {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let mut position = POINT {
        x: cursor.x + 24,
        y: cursor.y + 20,
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
        let RECT {
            left,
            top,
            right,
            bottom,
        } = info.rcMonitor;
        if position.x + SIZE_PX > right {
            position.x = cursor.x - SIZE_PX - 10;
        }
        if position.y + SIZE_PX > bottom {
            position.y = cursor.y - SIZE_PX - 10;
        }
        position.x = position.x.clamp(left, (right - SIZE_PX).max(left));
        position.y = position.y.clamp(top, (bottom - SIZE_PX).max(top));
    }
    position
}

fn last_error(operation: &str) -> String {
    format!("{operation}: {}", std::io::Error::last_os_error())
}

#[test]
fn embedded_recording_frames_decode_to_the_original_pulse() {
    let mut frames = Vec::new();
    for png in FRAMES {
        let bitmap = decode_frame(png).unwrap();
        assert_eq!(bitmap.len(), PIXEL_BYTES);
        assert!(bitmap.chunks_exact(4).any(|px| px[3] != 0));
        assert!(bitmap.chunks_exact(4).any(|px| px[3] == 0));
        frames.push(bitmap);
    }
    assert!(frames.windows(2).all(|pair| pair[0] != pair[1]));
    assert_eq!(frames[1], frames[5]);
    assert_eq!(frames[2], frames[4]);
}

#[test]
#[ignore = "isolated per-process USER/GDI counters, hidden windows only"]
fn hidden_indicator_releases_windows_and_bitmaps_even_after_allocation_failure() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
    };
    let counts = || unsafe {
        (
            GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
            GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
        )
    };
    drop(RecordingIndicator::create(128).unwrap());
    let before = counts();
    for _ in 0..64 {
        let held = RecordingIndicator::create(128).unwrap();
        let active = counts();
        assert!(active.0 > before.0 && active.1 > before.1);
        drop(held);
        assert_eq!(
            RecordingIndicator::allocate(128, true).err().as_deref(),
            Some("injected bitmap failure")
        );
    }
    let after = counts();
    eprintln!("hidden indicator: 64 normal + 64 partial allocation failures, (GDI, USER) before={before:?} after={after:?}");
    assert_eq!(before, after);
}
