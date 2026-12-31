//! Nét vẽ của bên điều khiển, hiện trên một lớp trong suốt phủ màn hình họ đang xem.
//! Chuột bấm xuyên qua lớp này nên người ngồi trước máy vẫn làm việc bình thường.
use crate::remote::{Shared, Stop};
use crate::screen::{self, Monitor};
use crate::state::Perms;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const MAX_STROKES: usize = 500;
const MAX_POINTS: usize = 200_000;

pub enum Ink {
    /// Thêm điểm (x, y từ 0 tới 1); `new` là bắt đầu nét khác.
    Draw { new: bool, color: u32, size: f32, points: Vec<f32> },
    Undo,
    Wipe,
}

struct Stroke {
    color: u32,
    size: f32,
    points: Vec<(f32, f32)>,
}

/// Ảnh BGRA đã nhân sẵn độ trong suốt.
struct Canvas<'a> {
    px: &'a mut [u8],
    w: i32,
    h: i32,
}

impl Canvas<'_> {
    /// Vẽ đoạn thẳng đầu tròn, mép mịn.
    fn line(&mut self, a: (f32, f32), b: (f32, f32), size: f32, color: u32) {
        let r = size / 2.0;
        let (x0, x1) = ((a.0.min(b.0) - r - 1.0).floor() as i32, (a.0.max(b.0) + r + 1.0).ceil() as i32);
        let (y0, y1) = ((a.1.min(b.1) - r - 1.0).floor() as i32, (a.1.max(b.1) + r + 1.0).ceil() as i32);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx * dx + dy * dy;
        let bgr = [color & 255, color >> 8 & 255, color >> 16 & 255];
        for y in y0.max(0)..=y1.min(self.h - 1) {
            for x in x0.max(0)..=x1.min(self.w - 1) {
                let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                let t = if len == 0.0 { 0.0 } else { ((px * dx + py * dy) / len).clamp(0.0, 1.0) };
                let d = ((px - t * dx).powi(2) + (py - t * dy).powi(2)).sqrt();
                let cover = ((r + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u32;
                if cover == 0 {
                    continue;
                }
                let p = &mut self.px[((y * self.w + x) * 4) as usize..][..4];
                for (c, v) in p.iter_mut().zip([bgr[0], bgr[1], bgr[2], 255]) {
                    *c = ((v * cover + *c as u32 * (255 - cover) + 127) / 255) as u8;
                }
            }
        }
    }

    /// Vẽ nét từ điểm thứ `from`. Cỡ nét tính theo màn hình cao 1080.
    fn stroke(&mut self, s: &Stroke, from: usize) {
        let (w, h) = (self.w as f32, self.h as f32);
        let at = |p: (f32, f32)| (p.0 * w, p.1 * h);
        let size = (s.size * h / 1080.0).max(1.5);
        for i in from..s.points.len() {
            let (a, b) = (at(s.points[i.saturating_sub(1)]), at(s.points[i]));
            self.line(a, b, size, s.color);
        }
    }
}

struct Layer {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    mon: Monitor,
}

impl Layer {
    unsafe fn open(mon: &Monitor) -> windows::core::Result<Layer> {
        let module = GetModuleHandleW(None)?;
        unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(plain),
            hInstance: module.into(),
            lpszClassName: w!("Wool-FiInk"),
            ..Default::default()
        });
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: mon.w,
                biHeight: -mon.h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("Wool-FiInk"),
            w!("Wool-Fi"),
            WS_POPUP,
            mon.x,
            mon.y,
            mon.w,
            mon.h,
            None,
            None,
            Some(module.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = DeleteObject(bmp.into());
                return Err(e);
            }
        };
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bmp.into());
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(Layer { hwnd, dc, bmp, old, bits: bits as *mut u8, mon: mon.clone() })
    }

    fn canvas(&mut self) -> Canvas<'_> {
        let (w, h) = (self.mon.w, self.mon.h);
        // Vùng nhớ của ảnh sống cùng `Layer`.
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits, (w * h * 4) as usize) };
        Canvas { px, w, h }
    }

    unsafe fn show(&self) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (at, size, zero) =
            (POINT { x: self.mon.x, y: self.mon.y }, SIZE { cx: self.mon.w, cy: self.mon.h }, POINT::default());
        let _ = UpdateLayeredWindow(
            self.hwnd,
            None,
            Some(&at),
            Some(&size),
            Some(self.dc),
            Some(&zero),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

/// Chạy tới khi phiên kết thúc; lớp vẽ chỉ tồn tại khi đang có nét.
pub fn run(rx: Receiver<Ink>, stop: &Stop, shown: Shared, perms: Arc<Mutex<Perms>>) {
    screen::use_real_pixels();
    let mut strokes: Vec<Stroke> = vec![];
    let mut total = 0;
    let mut layer: Option<Layer> = None;
    while !stop.is_set() {
        let first = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(_) => break,
        };
        let began = Instant::now();
        let mon = shown.lock().unwrap().clone();
        // Mất quyền vẽ hoặc chuyển sang màn hình khác: xoá hết.
        if !perms.lock().unwrap().draw || layer.as_ref().is_some_and(|l| Some(&l.mon) != mon.as_ref()) {
            strokes.clear();
            layer = None;
        }
        let allowed = perms.lock().unwrap().draw;
        // Nét và điểm đầu tiên chưa vẽ; None là không có gì mới.
        let mut fresh: Option<(usize, usize)> = None;
        let mut redraw = false;
        for m in first.into_iter().chain(rx.try_iter()).filter(|_| allowed) {
            match m {
                Ink::Draw { new, color, size, points } => {
                    if new && strokes.len() < MAX_STROKES {
                        let size = if size.is_finite() { size.clamp(1.0, 60.0) } else { 4.0 };
                        strokes.push(Stroke { color: color & 0xFF_FFFF, size, points: vec![] });
                    }
                    let last = strokes.len().wrapping_sub(1);
                    let Some(s) = strokes.last_mut() else { continue };
                    fresh.get_or_insert((last, s.points.len()));
                    for p in points.chunks_exact(2).filter(|p| p.iter().all(|v| v.is_finite())) {
                        if total < MAX_POINTS {
                            s.points.push((p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)));
                            total += 1;
                        }
                    }
                }
                Ink::Undo => {
                    strokes.pop();
                    redraw = true;
                }
                Ink::Wipe => {
                    strokes.clear();
                    redraw = true;
                }
            }
        }
        if redraw || strokes.is_empty() {
            total = strokes.iter().map(|s| s.points.len()).sum();
        }
        if strokes.is_empty() {
            layer = None;
        } else if redraw || fresh.is_some() {
            if layer.is_none() {
                layer = mon.and_then(|m| unsafe { Layer::open(&m) }.ok());
                redraw = true;
            }
            if let Some(l) = &mut layer {
                let mut c = l.canvas();
                let (from, mut point) = if redraw {
                    c.px.fill(0);
                    (0, 0)
                } else {
                    fresh.unwrap_or_default()
                };
                for s in &strokes[from..] {
                    c.stroke(s, point);
                    point = 0;
                }
                unsafe { l.show() };
            }
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        if layer.is_some() {
            // Gộp các điểm tới dồn dập, tối đa khoảng 60 lần vẽ mỗi giây.
            std::thread::sleep(Duration::from_millis(15).saturating_sub(began.elapsed()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_ve_dung_cho_va_dung_mau() {
        let (w, h) = (100, 1080);
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut c = Canvas { px: &mut px, w, h };
        let s = Stroke { color: 0xFF8000, size: 6.0, points: vec![(0.2, 0.5), (0.8, 0.5)] };
        c.stroke(&s, 0);
        let at = |x: i32, y: i32| px[((y * w + x) * 4) as usize..][..4].to_vec();
        assert_eq!(at(50, 540), [0, 0x80, 0xFF, 255], "BGRA");
        assert_eq!(at(50, 550), [0; 4]);
        assert_eq!(at(5, 540), [0; 4]);
        // Đã nhân sẵn: màu không bao giờ lớn hơn độ đục.
        assert!(px.chunks(4).all(|p| p[..3].iter().all(|c| *c <= p[3])));
    }

    #[test]
    fn mot_cham_thanh_mot_diem_va_ra_ngoai_khong_loi() {
        let mut px = vec![0u8; 50 * 50 * 4];
        let mut c = Canvas { px: &mut px, w: 50, h: 50 };
        c.line((25.0, 25.0), (25.0, 25.0), 6.0, 0xFFFFFF);
        c.line((-20.0, -20.0), (80.0, 0.0), 9.0, 0xFFFFFF);
        assert_eq!(px[(25 * 50 + 25) * 4 + 3], 255);
    }
}
