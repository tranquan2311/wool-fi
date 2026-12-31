//! Việc với hệ điều hành: tự chạy cùng Windows, giữ máy thức, địa chỉ MAC, biểu tượng khay.

#[cfg(not(windows))]
mod other {
    use std::net::Ipv4Addr;
    pub fn autostart_on() -> bool {
        false
    }
    pub fn set_autostart(_: bool) -> bool {
        false
    }
    pub fn repair_autostart() {}
    pub fn keep_awake() {}
    pub fn macs(_: &[Ipv4Addr]) -> Vec<String> {
        vec![]
    }
    pub fn attach_console() {}
    pub fn remove_tray() {}
    pub fn show_error(msg: &str) {
        eprintln!("\nLỗi: {msg}");
    }
}
#[cfg(not(windows))]
pub use other::*;

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use crate::remote::Stop;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_SYSTEM_REQUIRED};
    use windows::Win32::System::Registry::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    // Giữ tên cũ để người đã bật tự chạy không bị chạy hai lần.
    const RUN_NAME: &str = "KetNoi";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    // ---------- Tự chạy cùng Windows (chỉ cho người dùng hiện tại) ----------

    fn run_get(name: &str) -> Option<String> {
        let name = wide(name);
        let mut buf = [0u16; 2048];
        let mut bytes = size_of_val(&buf) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as _),
                Some(&mut bytes),
            )
        };
        r.is_ok().then(|| String::from_utf16_lossy(&buf[..(bytes as usize / 2).saturating_sub(1)]))
    }

    fn run_set(name: &str, on: bool) -> bool {
        let name = wide(name);
        unsafe {
            if !on {
                let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, PCWSTR(name.as_ptr()));
                return r.is_ok() || r == ERROR_FILE_NOT_FOUND;
            }
            let Ok(exe) = std::env::current_exe() else { return false };
            let cmd = wide(&format!("\"{}\" --hidden", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                PCWSTR(name.as_ptr()),
                REG_SZ.0,
                Some(cmd.as_ptr() as _),
                size_of_val(&cmd[..]) as u32,
            )
            .is_ok()
        }
    }

    pub fn autostart_on() -> bool {
        run_get(RUN_NAME).is_some()
    }

    pub fn set_autostart(on: bool) -> bool {
        run_set(RUN_NAME, on)
    }

    /// File chạy đã bị chuyển chỗ: trỏ lại vào chỗ mới. Chỗ cũ còn thì không động vào.
    pub fn repair_autostart() {
        if let Some(cmd) = run_get(RUN_NAME) {
            let old = cmd.trim_start_matches('"').split('"').next().unwrap_or("");
            if !std::path::Path::new(old).is_file() {
                run_set(RUN_NAME, true);
            }
        }
    }

    /// Báo Windows là máy đang bận, để bộ đếm giờ ngủ tính lại từ đầu.
    pub fn keep_awake() {
        unsafe { SetThreadExecutionState(ES_SYSTEM_REQUIRED) };
    }

    // ---------- Địa chỉ MAC của các card mạng LAN, card chính đứng đầu ----------

    pub fn macs(ips: &[Ipv4Addr]) -> Vec<String> {
        let mut size = 32 * 1024u32;
        let mut found: Vec<(usize, String)> = vec![];
        for _ in 0..3 {
            // u64 để vùng nhớ được căn đúng cho cấu trúc của Windows.
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
            let r = unsafe {
                GetAdaptersAddresses(AF_INET.0 as u32, GAA_FLAG_SKIP_DNS_SERVER, None, Some(first), &mut size)
            };
            if r == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if r != 0 {
                break;
            }
            let mut p = first as *const IP_ADAPTER_ADDRESSES_LH;
            while let Some(a) = unsafe { p.as_ref() } {
                p = a.Next;
                // 6 là Ethernet, 71 là Wi-Fi
                if a.PhysicalAddressLength != 6 || !matches!(a.IfType, 6 | 71) {
                    continue;
                }
                let mut u = a.FirstUnicastAddress as *const IP_ADAPTER_UNICAST_ADDRESS_LH;
                while let Some(x) = unsafe { u.as_ref() } {
                    u = x.Next;
                    let ip = unsafe {
                        let s = &*(x.Address.lpSockaddr as *const SOCKADDR_IN);
                        Ipv4Addr::from(u32::from_be(s.sin_addr.S_un.S_addr))
                    };
                    if let Some(rank) = ips.iter().position(|i| *i == ip) {
                        let m = &a.PhysicalAddress[..6];
                        let text = m.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
                        found.push((rank, text));
                        break;
                    }
                }
            }
            break;
        }
        found.sort();
        found.into_iter().map(|(_, m)| m).take(4).collect()
    }

    // ---------- Không có cửa sổ đen ----------

    /// Chạy từ cửa sổ lệnh thì in được hướng dẫn ra đó.
    pub fn attach_console() {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    pub fn show_error(msg: &str) {
        eprintln!("\nLỗi: {msg}");
        let text = wide(msg);
        unsafe {
            MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Wool-Fi"), MB_ICONERROR | MB_SETFOREGROUND);
        }
    }

    // ---------- Biểu tượng cạnh đồng hồ ----------

    struct Tray {
        open: Box<dyn Fn() + Send + Sync>,
        quit: Arc<Stop>,
        /// Explorer phát tin này khi thanh tác vụ được tạo lại.
        created: u32,
        tip: Vec<u16>,
    }
    static TRAY: OnceLock<Tray> = OnceLock::new();
    const WM_TRAY: u32 = WM_APP + 1;
    static TRAY_WINDOW: AtomicIsize = AtomicIsize::new(0);

    /// Gỡ biểu tượng trước khi thoát, kẻo nó nằm lại cạnh đồng hồ.
    pub fn remove_tray() {
        let h = TRAY_WINDOW.load(Ordering::SeqCst);
        if let (Some(t), true) = (TRAY.get(), h != 0) {
            unsafe { icon(HWND(h as _), t, NIM_DELETE) };
        }
    }

    unsafe fn icon(h: HWND, t: &Tray, action: NOTIFY_ICON_MESSAGE) {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            ..Default::default()
        };
        let png = include_bytes!("../web/tray.png");
        d.hIcon = CreateIconFromResourceEx(png, true, 0x0003_0000, 32, 32, IMAGE_FLAGS(0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();
        for (to, from) in d.szTip[..127].iter_mut().zip(&t.tip) {
            *to = *from;
        }
        let _ = Shell_NotifyIconW(action, &d);
        let _ = DestroyIcon(d.hIcon);
    }

    unsafe extern "system" fn tray_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let Some(t) = TRAY.get() else { return DefWindowProcW(h, msg, wp, lp) };
        if msg == t.created && msg != 0 {
            icon(h, t, NIM_ADD);
            return LRESULT(0);
        }
        if msg == WM_TRAY {
            match lp.0 as u32 {
                WM_LBUTTONUP => (t.open)(),
                WM_RBUTTONUP => {
                    let Ok(menu) = CreatePopupMenu() else { return LRESULT(0) };
                    let _ = AppendMenuW(menu, MF_STRING, 1, w!("Mở Wool-Fi"));
                    let _ = AppendMenuW(menu, MF_STRING, 2, w!("Thoát (ngắt mọi kết nối)"));
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    // Không đưa lên trước thì bấm ra ngoài menu không tắt.
                    let _ = SetForegroundWindow(h);
                    let pick = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, h, None);
                    let _ = DestroyMenu(menu);
                    match pick.0 {
                        1 => (t.open)(),
                        2 => {
                            icon(h, t, NIM_DELETE);
                            t.quit.set();
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        DefWindowProcW(h, msg, wp, lp)
    }

    /// Chạy trên luồng riêng cho tới khi phần mềm thoát.
    pub fn tray(name: &str, open: impl Fn() + Send + Sync + 'static, quit: Arc<Stop>) {
        unsafe {
            let created = RegisterWindowMessageW(w!("TaskbarCreated"));
            let tip = wide(&format!("Wool-Fi đang chạy trên {name}"));
            if TRAY.set(Tray { open: Box::new(open), quit, created, tip }).is_err() {
                return;
            }
            let Ok(module) = GetModuleHandleW(None) else { return };
            let class = WNDCLASSW {
                lpfnWndProc: Some(tray_proc),
                hInstance: module.into(),
                lpszClassName: w!("Wool-FiTray"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let made = CreateWindowExW(
                WS_EX_TOOLWINDOW, w!("Wool-FiTray"), w!("Wool-Fi"), WS_POPUP, 0, 0, 0, 0,
                None, None, Some(module.into()), None,
            );
            let (Ok(h), Some(t)) = (made, TRAY.get()) else { return };
            icon(h, t, NIM_ADD);
            TRAY_WINDOW.store(h.0 as isize, Ordering::SeqCst);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Dùng tên riêng và luôn xoá lại, không động tới cài đặt thật.
        #[test]
        fn tu_chay_ghi_va_xoa_duoc() {
            let name = format!("Wool-Fi-test-{}", std::process::id());
            assert!(run_get(&name).is_none());
            assert!(run_set(&name, true));
            let got = run_get(&name);
            assert!(run_set(&name, false));
            assert!(run_get(&name).is_none() && run_set(&name, false));
            let exe = std::env::current_exe().unwrap();
            assert_eq!(got.unwrap(), format!("\"{}\" --hidden", exe.display()));
        }

        #[test]
        fn mac_dung_dang() {
            for m in macs(&crate::util::lan_addrs()) {
                assert!(crate::util::parse_mac(&m).is_some(), "{m}");
            }
        }
    }
}

/// Cho bản Wool-Fi đang chạy được đưa cửa sổ của nó lên trước.
pub fn allow_foreground() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}
