//! Đưa chuột, phím và chữ từ thiết bị điều khiển vào Windows.
use crate::screen::Monitor;
use std::collections::HashSet;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Tên phím theo chuẩn trình duyệt (KeyboardEvent.code) -> (scancode, phím mở rộng).
pub fn scancode(code: &str) -> Option<(u16, bool)> {
    const ROWS: [(&str, u16); 3] = [("QWERTYUIOP", 0x10), ("ASDFGHJKL", 0x1E), ("ZXCVBNM", 0x2C)];
    if let Some(c) = code.strip_prefix("Key") {
        return ROWS.iter().find_map(|(row, base)| {
            (c.len() == 1).then(|| row.find(c)).flatten().map(|i| (base + i as u16, false))
        });
    }
    if let Some(d) = code.strip_prefix("Digit").and_then(|d| d.parse::<u16>().ok()) {
        return (d < 10).then_some((if d == 0 { 0x0B } else { d + 1 }, false));
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return match n {
            1..=10 => Some((0x3A + n, false)),
            11 | 12 => Some((0x57 + n - 11, false)),
            _ => None,
        };
    }
    let plain = |s| Some((s, false));
    let ext = |s| Some((s, true));
    match code {
        "Escape" => plain(0x01),
        "Minus" => plain(0x0C),
        "Equal" => plain(0x0D),
        "Backspace" => plain(0x0E),
        "Tab" => plain(0x0F),
        "BracketLeft" => plain(0x1A),
        "BracketRight" => plain(0x1B),
        "Enter" => plain(0x1C),
        "ControlLeft" => plain(0x1D),
        "Semicolon" => plain(0x27),
        "Quote" => plain(0x28),
        "Backquote" => plain(0x29),
        "ShiftLeft" => plain(0x2A),
        "Backslash" => plain(0x2B),
        "Comma" => plain(0x33),
        "Period" => plain(0x34),
        "Slash" => plain(0x35),
        "ShiftRight" => plain(0x36),
        "NumpadMultiply" => plain(0x37),
        "AltLeft" => plain(0x38),
        "Space" => plain(0x39),
        "CapsLock" => plain(0x3A),
        "ScrollLock" => plain(0x46),
        "Numpad7" => plain(0x47),
        "Numpad8" => plain(0x48),
        "Numpad9" => plain(0x49),
        "NumpadSubtract" => plain(0x4A),
        "Numpad4" => plain(0x4B),
        "Numpad5" => plain(0x4C),
        "Numpad6" => plain(0x4D),
        "NumpadAdd" => plain(0x4E),
        "Numpad1" => plain(0x4F),
        "Numpad2" => plain(0x50),
        "Numpad3" => plain(0x51),
        "Numpad0" => plain(0x52),
        "NumpadDecimal" => plain(0x53),
        "IntlBackslash" => plain(0x56),
        "NumLock" => ext(0x45),
        "NumpadEnter" => ext(0x1C),
        "ControlRight" => ext(0x1D),
        "NumpadDivide" => ext(0x35),
        "PrintScreen" => ext(0x37),
        "AltRight" => ext(0x38),
        "Home" => ext(0x47),
        "ArrowUp" => ext(0x48),
        "PageUp" => ext(0x49),
        "ArrowLeft" => ext(0x4B),
        "ArrowRight" => ext(0x4D),
        "End" => ext(0x4F),
        "ArrowDown" => ext(0x50),
        "PageDown" => ext(0x51),
        "Insert" => ext(0x52),
        "Delete" => ext(0x53),
        "MetaLeft" => ext(0x5B),
        "MetaRight" => ext(0x5C),
        "ContextMenu" => ext(0x5D),
        _ => None,
    }
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, size_of::<INPUT>() as i32);
    }
}

fn key_input(scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }]);
}

/// Nhớ các phím/nút đang giữ để luôn nhả ra khi phiên kết thúc.
#[derive(Default)]
pub struct Injector {
    keys: HashSet<(u16, bool)>,
    buttons: HashSet<u8>,
    wheel: (f64, f64),
}

impl Injector {
    /// x, y từ 0 tới 1 trong phạm vi màn hình đang xem.
    pub fn move_to(&self, mon: &Monitor, x: f64, y: f64) {
        let px = mon.x + ((x.clamp(0.0, 1.0) * mon.w as f64) as i32).min(mon.w - 1);
        let py = mon.y + ((y.clamp(0.0, 1.0) * mon.h as f64) as i32).min(mon.h - 1);
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        // Lấy giữa điểm ảnh để Windows làm tròn về đúng chỗ.
        let norm = |p: i32, o: i32, n: i32| {
            (((p - o) as f64 + 0.5) * 65536.0 / n.max(1) as f64) as i32
        };
        mouse(
            norm(px, vx, vw),
            norm(py, vy, vh),
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
    }

    /// 0 trái, 1 giữa, 2 phải, 3 lùi, 4 tiến (như trình duyệt).
    pub fn button(&mut self, b: u8, down: bool) {
        let changed = if down { self.buttons.insert(b) } else { self.buttons.remove(&b) };
        if !changed {
            return;
        }
        let (d, u, data) = match b {
            0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
            1 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
            2 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            3 | 4 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, b as i32 - 2),
            _ => return,
        };
        mouse(0, 0, data, if down { d } else { u });
    }

    /// Đơn vị: 120 là một nấc lăn. Phần lẻ được cộng dồn cho cuộn mượt.
    pub fn wheel(&mut self, dx: f64, dy: f64) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.wheel.0 += dx.clamp(-2400.0, 2400.0);
        self.wheel.1 += dy.clamp(-2400.0, 2400.0);
        let (ix, iy) = (self.wheel.0.trunc(), self.wheel.1.trunc());
        self.wheel.0 -= ix;
        self.wheel.1 -= iy;
        if iy != 0.0 {
            mouse(0, 0, -iy as i32, MOUSEEVENTF_WHEEL);
        }
        if ix != 0.0 {
            mouse(0, 0, ix as i32, MOUSEEVENTF_HWHEEL);
        }
    }

    pub fn key(&mut self, code: &str, down: bool) {
        let Some(k) = scancode(code) else { return };
        if down {
            self.keys.insert(k);
        } else if !self.keys.remove(&k) {
            return;
        }
        Self::raw_key(k, down);
    }

    fn raw_key((scan, ext): (u16, bool), down: bool) {
        let mut f = KEYEVENTF_SCANCODE;
        if ext {
            f |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            f |= KEYEVENTF_KEYUP;
        }
        send(&[key_input(scan, f)]);
    }

    pub fn tap(&mut self, code: &str) {
        self.key(code, true);
        self.key(code, false);
    }

    /// Gõ chữ bất kỳ, kể cả tiếng Việt và emoji, không phụ thuộc bộ gõ của máy.
    pub fn text(&mut self, s: &str) {
        for c in s.chars() {
            match c {
                '\n' => self.tap("Enter"),
                '\t' => self.tap("Tab"),
                '\r' => {}
                c => {
                    for u in c.encode_utf16(&mut [0; 2]) {
                        send(&[
                            key_input(*u, KEYEVENTF_UNICODE),
                            key_input(*u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
                        ]);
                    }
                }
            }
        }
    }

    pub fn release_all(&mut self) {
        for k in std::mem::take(&mut self.keys) {
            Self::raw_key(k, false);
        }
        for b in self.buttons.clone() {
            self.button(b, false);
        }
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::scancode;

    #[test]
    fn keys() {
        assert_eq!(scancode("KeyQ"), Some((0x10, false)));
        assert_eq!(scancode("KeyA"), Some((0x1E, false)));
        assert_eq!(scancode("KeyM"), Some((0x32, false)));
        assert_eq!(scancode("Digit1"), Some((0x02, false)));
        assert_eq!(scancode("Digit0"), Some((0x0B, false)));
        assert_eq!(scancode("F1"), Some((0x3B, false)));
        assert_eq!(scancode("F10"), Some((0x44, false)));
        assert_eq!(scancode("F12"), Some((0x58, false)));
        assert_eq!(scancode("ArrowLeft"), Some((0x4B, true)));
        for bad in ["", "Key", "KeyQW", "KeyÁ", "Digit12", "F13", "F0", "Bậy"] {
            assert_eq!(scancode(bad), None, "{bad}");
        }
    }
}
