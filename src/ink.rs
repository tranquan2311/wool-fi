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

const MAX_ITEMS: usize = 500;
const MAX_TEXT: usize = 500;
/// Tẩy chạm gần tới chừng này (điểm ảnh, màn hình cao 1080) là trúng.
const REACH: f32 = 12.0;
const MAX_POINTS: usize = 200_000;

pub enum Ink {
    /// Thêm điểm (x, y từ 0 tới 1); `new` là bắt đầu nét khác.
    Draw { new: bool, color: u32, size: f32, points: Vec<f32> },
    /// Viết chữ, góc trên trái ở (x, y).
    Text { x: f32, y: f32, color: u32, size: f32, text: String },
    /// Bỏ cả nét hoặc chữ mà đường tẩy chạm vào; `new` là bắt đầu lần tẩy khác.
    Erase { new: bool, points: Vec<f32> },
    Undo,
    Wipe,
}

enum Item {
    Line(Stroke),
    Text(Note),
}

/// Chữ đã dựng sẵn thành độ phủ từng điểm ảnh (0 tới 255).
struct Note {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u32,
    cover: Vec<u8>,
}

impl Note {
    unsafe fn new(text: &str, x: i32, y: i32, size: i32, color: u32, screen_w: i32) -> Option<Note> {
        let mut t: Vec<u16> = text.encode_utf16().collect();
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(
            -size, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, font.into());
        let mut r = RECT { left: 0, top: 0, right: (screen_w - x).max(size * 2), bottom: 0 };
        let style = DT_NOPREFIX | DT_WORDBREAK | DT_EDITCONTROL;
        DrawTextW(dc, &mut t, &mut r, style | DT_CALCRECT);
        // Nét nghiêng của chữ có thể lấn ra ngoài khung đo một chút.
        let (w, h) = (r.right + size / 4, r.bottom);
        let mut out = None;
        if w > 0 && h > 0 && h < 20_000 {
            let (info, mut bits) = (dib(w, h), std::ptr::null_mut());
            if let Ok(bmp) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                let old = SelectObject(dc, bmp.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                DrawTextW(dc, &mut t, &mut r, style);
                let _ = GdiFlush();
                // Chữ trắng trên nền đen: độ sáng chính là độ phủ.
                let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                let cover = px.chunks_exact(4).map(|p| p[1]).collect();
                out = Some(Note { x, y, w, h, color, cover });
                SelectObject(dc, old);
                let _ = DeleteObject(bmp.into());
            }
        }
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        out
    }
}

/// Mô tả ảnh BGRA, dòng đầu ở trên cùng.
fn dib(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

type Point = (f32, f32);

/// Khoảng cách từ điểm `p` tới đoạn `a`-`b`.
fn away(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy, px, py) = (b.0 - a.0, b.1 - a.1, p.0 - a.0, p.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { ((px * dx + py * dy) / len).clamp(0.0, 1.0) };
    ((px - t * dx).powi(2) + (py - t * dy).powi(2)).sqrt()
}

fn cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let side = |p: Point, q: Point, r: Point| (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
    side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
}

/// Từng đoạn của một đường; đường một điểm cho một đoạn dài bằng 0.
fn legs(p: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    (0..p.len()).filter(|i| *i > 0 || p.len() == 1).map(|i| (p[i.saturating_sub(1)], p[i]))
}

impl Item {
    /// Đường tẩy (điểm ảnh) có chạm vào món này không.
    fn hit(&self, path: &[Point], w: f32, h: f32) -> bool {
        let k = h / 1080.0;
        match self {
            Item::Line(s) => {
                let near = (s.size / 2.0 + REACH) * k;
                let own: Vec<Point> = s.points.iter().map(|p| (p.0 * w, p.1 * h)).collect();
                legs(path).any(|(a, b)| {
                    legs(&own).any(|(c, d)| {
                        cross(a, b, c, d)
                            || away(a, c, d).min(away(b, c, d)).min(away(c, a, b)).min(away(d, a, b)) <= near
                    })
                })
            }
            Item::Text(n) => {
                let (x0, y0) = (n.x as f32, n.y as f32);
                let (x1, y1) = (x0 + n.w as f32, y0 + n.h as f32);
                let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
                legs(path).any(|(a, b)| {
                    let inside = |p: Point| (x0..=x1).contains(&p.0) && (y0..=y1).contains(&p.1);
                    inside(a) || inside(b) || (0..4).any(|i| cross(a, b, corners[i], corners[(i + 1) % 4]))
                })
            }
        }
    }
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
                self.blend(x, y, bgr, cover);
            }
        }
    }

    fn blend(&mut self, x: i32, y: i32, bgr: [u32; 3], cover: u32) {
        let p = &mut self.px[((y * self.w + x) * 4) as usize..][..4];
        for (c, v) in p.iter_mut().zip([bgr[0], bgr[1], bgr[2], 255]) {
            *c = ((v * cover + *c as u32 * (255 - cover) + 127) / 255) as u8;
        }
    }

    fn note(&mut self, n: &Note) {
        let bgr = [n.color & 255, n.color >> 8 & 255, n.color >> 16 & 255];
        for y in n.y.max(0)..(n.y + n.h).min(self.h) {
            for x in n.x.max(0)..(n.x + n.w).min(self.w) {
                let cover = n.cover[((y - n.y) * n.w + x - n.x) as usize] as u32;
                if cover > 0 {
                    self.blend(x, y, bgr, cover);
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
        let info = dib(mon.w, mon.h);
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

/// Các nét, chữ đang hiện và lịch sử để hoàn tác.
#[derive(Default)]
struct Board {
    items: Vec<Item>,
    history: Vec<Op>,
    points: usize,
}

enum Op {
    Add,
    /// Những thứ một lần tẩy đã bỏ đi, kèm chỗ cũ
    Erase(Vec<(usize, Item)>),
}

/// Việc cần làm để hình khớp với bảng.
#[derive(PartialEq, Debug)]
enum Paint {
    Nothing,
    /// Vẽ thêm từ món thứ mấy, điểm thứ mấy
    From(usize, usize),
    All,
}

impl Board {
    fn clear(&mut self) {
        *self = Board::default();
    }

    fn add(&mut self, item: Item) -> Paint {
        self.items.push(item);
        self.history.push(Op::Add);
        Paint::From(self.items.len() - 1, 0)
    }

    /// `w`, `h` là cỡ màn hình đang vẽ.
    fn apply(&mut self, m: Ink, w: i32, h: i32) -> Paint {
        match m {
            Ink::Draw { new, color, size, points } => {
                if new {
                    if self.items.len() >= MAX_ITEMS {
                        return Paint::Nothing;
                    }
                    let size = if size.is_finite() { size.clamp(1.0, 60.0) } else { 4.0 };
                    self.add(Item::Line(Stroke { color: color & 0xFF_FFFF, size, points: vec![] }));
                }
                let last = self.items.len().wrapping_sub(1);
                let Some(Item::Line(s)) = self.items.last_mut() else { return Paint::Nothing };
                let from = s.points.len();
                for p in pairs(&points) {
                    if self.points < MAX_POINTS {
                        s.points.push(p);
                        self.points += 1;
                    }
                }
                Paint::From(last, from)
            }
            Ink::Text { x, y, color, size, text } => {
                let Some(at) = pairs(&[x, y]).next() else { return Paint::Nothing };
                if self.items.len() >= MAX_ITEMS || text.trim().is_empty() {
                    return Paint::Nothing;
                }
                let text: String = text.chars().take(MAX_TEXT).collect();
                let size = if size.is_finite() { size.clamp(12.0, 200.0) } else { 36.0 };
                let (px, py) = ((at.0 * w as f32) as i32, (at.1 * h as f32) as i32);
                let px_size = (size * h as f32 / 1080.0) as i32;
                match unsafe { Note::new(&text, px, py, px_size, color & 0xFF_FFFF, w) } {
                    Some(n) => self.add(Item::Text(n)),
                    None => Paint::Nothing,
                }
            }
            Ink::Erase { new, points } => {
                if new || !matches!(self.history.last(), Some(Op::Erase(_))) {
                    // Lần tẩy trước không trúng gì thì bỏ khỏi lịch sử.
                    if matches!(self.history.last(), Some(Op::Erase(v)) if v.is_empty()) {
                        self.history.pop();
                    }
                    self.history.push(Op::Erase(vec![]));
                }
                let Some(Op::Erase(gone)) = self.history.last_mut() else { return Paint::Nothing };
                let before = gone.len();
                let path: Vec<_> = pairs(&points).map(|p| (p.0 * w as f32, p.1 * h as f32)).collect();
                let mut i = self.items.len();
                while i > 0 {
                    i -= 1;
                    if self.items[i].hit(&path, w as f32, h as f32) {
                        gone.push((i, self.items.remove(i)));
                    }
                }
                if gone.len() == before { Paint::Nothing } else { Paint::All }
            }
            Ink::Undo => loop {
                match self.history.pop() {
                    None => return Paint::Nothing,
                    Some(Op::Erase(gone)) if gone.is_empty() => {}
                    Some(Op::Erase(gone)) => {
                        for (i, item) in gone.into_iter().rev() {
                            self.items.insert(i.min(self.items.len()), item);
                        }
                        return Paint::All;
                    }
                    Some(Op::Add) => {
                        if let Some(Item::Line(s)) = self.items.pop() {
                            self.points -= s.points.len();
                        }
                        return Paint::All;
                    }
                }
            },
            Ink::Wipe => {
                self.clear();
                Paint::All
            }
        }
    }
}

/// Các cặp x, y hợp lệ, giữ trong màn hình.
fn pairs(v: &[f32]) -> impl Iterator<Item = (f32, f32)> + '_ {
    v.chunks_exact(2)
        .filter(|p| p.iter().all(|v| v.is_finite()))
        .map(|p| (p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)))
}

/// Chạy tới khi phiên kết thúc; lớp vẽ chỉ tồn tại khi đang có gì để hiện.
pub fn run(rx: Receiver<Ink>, stop: &Stop, shown: Shared, perms: Arc<Mutex<Perms>>) {
    screen::use_real_pixels();
    let mut board = Board::default();
    let mut layer: Option<Layer> = None;
    // Màn hình mà bảng hiện tại thuộc về.
    let mut on: Option<Monitor> = None;
    while !stop.is_set() {
        let first = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(_) => break,
        };
        let began = Instant::now();
        let mon = shown.lock().unwrap().clone();
        let allowed = perms.lock().unwrap().draw;
        // Mất quyền vẽ hoặc chuyển sang màn hình khác: xoá hết.
        if !allowed || on != mon {
            board.clear();
            layer = None;
            on = mon;
        }
        let mut paint = Paint::Nothing;
        for m in first.into_iter().chain(rx.try_iter()) {
            let Some(o) = on.as_ref().filter(|_| allowed) else { continue };
            paint = match (paint, board.apply(m, o.w, o.h)) {
                (Paint::All, _) | (_, Paint::All) => Paint::All,
                (p, Paint::Nothing) => p,
                (Paint::Nothing, p) => p,
                (p, _) => p, // vẽ từ chỗ sớm nhất là đủ
            };
        }
        if board.items.is_empty() {
            layer = None;
        } else if paint != Paint::Nothing {
            if layer.is_none() {
                layer = on.as_ref().and_then(|m| unsafe { Layer::open(m) }.ok());
                paint = Paint::All;
            }
            if let Some(l) = &mut layer {
                let mut c = l.canvas();
                let (from, mut point) = match paint {
                    Paint::From(i, p) => (i, p),
                    _ => {
                        c.px.fill(0);
                        (0, 0)
                    }
                };
                for item in board.items.iter().skip(from) {
                    match item {
                        Item::Line(s) => c.stroke(s, point),
                        Item::Text(n) => c.note(n),
                    }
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

    fn line(points: &[f32]) -> Ink {
        Ink::Draw { new: true, color: 0xFF0000, size: 5.0, points: points.to_vec() }
    }

    #[test]
    fn tay_dung_net_va_hoan_tac_duoc() {
        let (mut b, w, h) = (Board::default(), 1920, 1080);
        b.apply(line(&[0.1, 0.1, 0.9, 0.1]), w, h);
        b.apply(line(&[0.1, 0.5, 0.9, 0.5]), w, h);
        b.apply(line(&[0.1, 0.9, 0.9, 0.9]), w, h);
        let rub = |p: &[f32]| Ink::Erase { new: true, points: p.to_vec() };
        assert_eq!(b.apply(rub(&[0.5, 0.3]), w, h), Paint::Nothing, "chạm chỗ trống");
        // Quệt nhanh ngang qua nét giữa, không điểm nào nằm trên nét.
        assert_eq!(b.apply(rub(&[0.5, 0.4, 0.5, 0.6]), w, h), Paint::All);
        assert_eq!(b.items.len(), 2);
        assert_eq!(b.apply(Ink::Undo, w, h), Paint::All);
        assert_eq!(b.items.len(), 3);
        let Item::Line(s) = &b.items[1] else { panic!() };
        assert_eq!(s.points[0].1, 0.5, "về đúng lớp cũ");
        // Hoàn tác tiếp bỏ nét vẽ cuối, không vướng lần tẩy hụt.
        b.apply(Ink::Undo, w, h);
        assert_eq!(b.items.len(), 2);
        assert_eq!(b.points, 4);
    }

    #[test]
    fn viet_chu_co_dau_va_tay_duoc() {
        let (mut b, w, h) = (Board::default(), 1920, 1080);
        let note = |text: &str| Ink::Text { x: 0.5, y: 0.5, color: 0xFFCC00, size: 36.0, text: text.into() };
        assert_eq!(b.apply(note("   "), w, h), Paint::Nothing);
        assert_eq!(b.apply(note("Bấm vào đây nhé"), w, h), Paint::From(0, 0));
        let Item::Text(n) = &b.items[0] else { panic!() };
        assert!(n.w > 150 && n.h > 30, "{}x{}", n.w, n.h);
        assert!(n.cover.iter().any(|c| *c > 200) && n.cover[0] == 0);
        b.apply(note(&"dài ".repeat(200)), w, h);
        let Item::Text(n) = &b.items[1] else { panic!() };
        assert!(n.x + n.w <= w + 36 && n.h > 200, "chữ dài phải xuống dòng: {}x{}", n.w, n.h);
        b.apply(Ink::Undo, w, h);
        b.apply(Ink::Erase { new: true, points: vec![0.52, 0.52] }, w, h);
        assert!(b.items.is_empty());
    }
}
