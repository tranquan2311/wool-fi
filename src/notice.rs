//! Hộp hỏi cho phép và nhãn "đang bị điều khiển" luôn nổi trên màn hình.
use crate::remote::Stop;
use std::sync::Arc;
use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Hỏi người đang ngồi trước máy. Không trả lời trong 30 giây thì coi như từ chối.
pub fn ask(name: &str) -> bool {
    type MessageBoxTimeout =
        unsafe extern "system" fn(HWND, PCWSTR, PCWSTR, u32, u16, u32) -> i32;
    let text = wide(&format!(
        "\"{name}\" muốn xem màn hình và điều khiển máy này.\n\nChỉ bấm Yes nếu bạn biết đó là ai. Cho phép?"
    ));
    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND;
    unsafe {
        let f = GetModuleHandleW(w!("user32.dll"))
            .ok()
            .and_then(|m| GetProcAddress(m, s!("MessageBoxTimeoutW")));
        let title = w!("Wool-Fi");
        let answer = match f {
            Some(f) => {
                let f: MessageBoxTimeout = std::mem::transmute(f);
                f(HWND::default(), PCWSTR(text.as_ptr()), title, style.0, 0, 30_000)
            }
            None => MessageBoxW(None, PCWSTR(text.as_ptr()), title, style).0,
        };
        answer == IDYES.0
    }
}

struct Data {
    text: Vec<u16>,
    stop: Arc<Stop>,
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let data = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Data;
    if !data.is_null() {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                let bg = CreateSolidBrush(COLORREF(0x00506B0B));
                FillRect(dc, &r, bg);
                let _ = DeleteObject(bg.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FFFFFF));
                let font = CreateFontW(
                    -(r.bottom * 2 / 5), 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"),
                );
                let old = SelectObject(dc, font.into());
                let n = (*data).text.len() - 1;
                DrawTextW(
                    dc,
                    &mut (&mut (*data).text)[..n],
                    &mut r,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(dc, old);
                let _ = DeleteObject(font.into());
                let _ = EndPaint(h, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                (*data).stop.set();
                return LRESULT(0);
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_TIMER => {
                if (*data).stop.is_set() {
                    let _ = DestroyWindow(h);
                } else {
                    // Cửa sổ luôn-nổi khác có thể che mất nhãn, nên đưa nó lên lại.
                    let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                    let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, keep);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(h, msg, wp, lp)
}

/// Hiện nhãn cho tới khi phiên kết thúc; bấm vào nhãn là ngắt. Chạy trên luồng riêng.
pub fn banner(name: &str, stop: Arc<Stop>) {
    crate::screen::use_real_pixels();
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: w!("Wool-FiBanner"),
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut area as *mut _ as _), Default::default());
        let dc = GetDC(None);
        let dpi = GetDeviceCaps(Some(dc), LOGPIXELSX).max(96);
        ReleaseDC(None, dc);
        let (w, h) = (400 * dpi / 96, 34 * dpi / 96);
        let data = Box::into_raw(Box::new(Data {
            text: wide(&format!("{name} đang điều khiển. Bấm để ngắt")),
            stop,
        }));
        if let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("Wool-FiBanner"),
            w!("Wool-Fi"),
            WS_POPUP,
            area.right - w - 12,
            area.bottom - h - 12,
            w,
            h,
            None,
            None,
            Some(module.into()),
            None,
        ) {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, data as isize);
            SetTimer(Some(hwnd), 1, 200, None);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        drop(Box::from_raw(data));
    }
}
