//! Nhận biết người ngồi trước máy đang dùng chuột, phím, để máy chính luôn được ưu tiên.
use crate::remote::Stop;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Máy chính nghỉ tay chừng này thì bên điều khiển mới thao tác được.
const IDLE: Duration = Duration::from_secs(1);

static LAST: Mutex<Option<Instant>> = Mutex::new(None);
static WATCHING: AtomicBool = AtomicBool::new(false);

fn touched() {
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

fn within(d: Duration) -> bool {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < d)
}

pub fn busy() -> bool {
    within(IDLE)
}

/// Có người thật vừa chạm vào máy. Không theo dõi được thì coi như có.
pub fn present() -> bool {
    !WATCHING.load(Ordering::SeqCst) || within(Duration::from_secs(5))
}

/// Chuột quang hay tự nhích một hai điểm ảnh; phải đi một đoạn mới tính là có người dùng.
#[derive(Default)]
struct Drift {
    at: Option<Instant>,
    sum: i32,
}
impl Drift {
    fn moved(&mut self, now: Instant, d: i32) -> bool {
        if self.at.is_none_or(|t| now - t > Duration::from_millis(300)) {
            self.sum = 0;
        }
        self.at = Some(now);
        self.sum = self.sum.saturating_add(d);
        self.sum >= 5
    }
}

thread_local!(static DRIFT: RefCell<Drift> = RefCell::default());

// Thao tác do phần mềm tạo ra (Wool-Fi, Unikey...) có cờ "injected" nên không bị tính nhầm.
unsafe extern "system" fn on_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let e = &*(lp.0 as *const MSLLHOOKSTRUCT);
        if e.flags & LLMHF_INJECTED == 0 {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let d = (e.pt.x - p.x).abs() + (e.pt.y - p.y).abs();
            if wp.0 as u32 != WM_MOUSEMOVE || DRIFT.with(|s| s.borrow_mut().moved(Instant::now(), d)) {
                touched();
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && !(*(lp.0 as *const KBDLLHOOKSTRUCT)).flags.contains(LLKHF_INJECTED) {
        touched();
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Theo dõi cho tới khi phiên kết thúc. Chạy trên luồng riêng.
pub fn watch(stop: &Stop) {
    crate::screen::use_real_pixels();
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| m.into());
        let hooks = [
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0),
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0),
        ];
        WATCHING.store(hooks.iter().all(|h| h.is_ok()), Ordering::SeqCst);
        // Hook cần vòng lặp thông điệp; hẹn giờ để còn kịp thấy cờ dừng.
        let timer = SetTimer(None, 0, 200, None);
        let mut msg = MSG::default();
        while !stop.is_set() && GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        let _ = KillTimer(None, timer);
        for h in hooks.into_iter().flatten() {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuot_nhich_nhe_khong_tinh() {
        let (mut d, t) = (Drift::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        assert!(!d.moved(at(0), 2));
        assert!(!d.moved(at(1000), 2), "lâu lâu nhích một chút");
        assert!(!d.moved(at(2000), 1));
        assert!(!d.moved(at(2010), 1));
        assert!(d.moved(at(2020), 3), "đi liền một đoạn là có người dùng");
    }
}
