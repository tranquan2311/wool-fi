//! Chụp màn hình Windows: DXGI Desktop Duplication, dự phòng bằng GDI.
use std::time::{Duration, Instant};
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::{HMODULE, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_ROTATE90;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

#[derive(Clone, PartialEq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
    device: [u16; 32],
}

/// Để toạ độ là điểm ảnh thật dù Windows đang phóng to 125%, 150%...
pub fn use_real_pixels() {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let out = &mut *(out.0 as *mut Vec<Monitor>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut info.monitorInfo).as_bool() {
            let r = info.monitorInfo.rcMonitor;
            out.push(Monitor {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
                primary: info.monitorInfo.dwFlags & 1 != 0,
                device: info.szDevice,
            });
        }
        true.into()
    }
    let mut out: Vec<Monitor> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out.sort_by_key(|m| (!m.primary, m.x, m.y));
    out
}

pub fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).ok()? };
    Some((p.x, p.y))
}

/// Màn hình khoá và hộp thoại UAC nằm trên desktop riêng mà phần mềm không được chạm vào.
pub fn is_locked() -> bool {
    unsafe {
        match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0)) {
            Ok(d) => {
                let _ = CloseDesktop(d);
                false
            }
            Err(_) => true,
        }
    }
}

pub enum Grab {
    New,
    Same,
    Lost,
}

struct Dxgi {
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
}

pub struct Capturer {
    pub mon: Monitor,
    dxgi: Option<Dxgi>,
    gdi: Gdi,
    first: bool,
    /// DXGI không giao hình dù màn hình có đổi (thường gặp khi màn hình đã tắt).
    stale: bool,
    probe: Vec<u8>,
    probed: Instant,
    misses: u8,
}

impl Capturer {
    pub fn open(mon: Monitor) -> Option<Self> {
        let gdi = Gdi::new(mon.w, mon.h)?;
        let dxgi = Dxgi::new(&mon).ok();
        Some(Capturer {
            mon,
            dxgi,
            gdi,
            first: true,
            stale: false,
            probe: vec![],
            probed: Instant::now(),
            misses: 0,
        })
    }

    pub fn is_fast(&self) -> bool {
        self.dxgi.is_some() && !self.stale
    }

    /// Lấy khung hình BGRA mới nhất vào `out`.
    pub fn grab(&mut self, out: &mut Vec<u8>, timeout_ms: u32) -> Grab {
        out.resize((self.mon.w * self.mon.h * 4) as usize, 0);
        // Khung DXGI đầu tiên có thể đen khi màn hình đang tĩnh, nên lấy bằng GDI.
        if self.first || self.dxgi.is_none() {
            let ok = self.gdi.grab(&self.mon, out);
            self.first &= !ok;
            return if ok { Grab::New } else { Grab::Lost };
        }
        let wait = if self.stale { 0 } else { timeout_ms };
        match self.dxgi.as_mut().unwrap().grab(&self.mon, out, wait) {
            Ok(Grab::New) => {
                self.stale = false;
                self.misses = 0;
                self.probe.clear();
                self.probed = Instant::now();
                Grab::New
            }
            Ok(Grab::Same) if self.stale => {
                if self.gdi.grab(&self.mon, out) { Grab::New } else { Grab::Lost }
            }
            // DXGI im lặng: thỉnh thoảng đối chiếu với GDI. Hai lần liền thấy hình đổi
            // mà DXGI không báo thì không tin nó nữa, tới khi nó giao hình trở lại.
            Ok(Grab::Same) if self.probed.elapsed() > Duration::from_millis(200) => {
                self.probed = Instant::now();
                if !self.gdi.grab(&self.mon, out) {
                    return Grab::Lost;
                }
                if !self.probe.is_empty() && self.probe != *out {
                    self.misses += 1;
                    self.stale = self.misses >= 2;
                }
                self.probe.clone_from(out);
                Grab::New
            }
            Ok(g) => g,
            Err(_) => Grab::Lost,
        }
    }
}

impl Dxgi {
    fn new(mon: &Monitor) -> windows::core::Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for a in 0.. {
                let adapter = factory.EnumAdapters1(a)?;
                for o in 0.. {
                    let Ok(output) = adapter.EnumOutputs(o) else { break };
                    let desc = output.GetDesc()?;
                    if desc.DeviceName != mon.device {
                        continue;
                    }
                    // Màn hình xoay dọc: DXGI trả ảnh chưa xoay, để GDI xử lý.
                    if desc.Rotation.0 >= DXGI_MODE_ROTATION_ROTATE90.0 {
                        return Err(windows::core::Error::empty());
                    }
                    let (mut dev, mut ctx) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_FLAG(0),
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        None,
                        Some(&mut ctx),
                    )?;
                    let dev = dev.ok_or_else(windows::core::Error::empty)?;
                    let ctx = ctx.ok_or_else(windows::core::Error::empty)?;
                    let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&dev)?;
                    let mode = dup.GetDesc().ModeDesc;
                    if (mode.Width as i32, mode.Height as i32) != (mon.w, mon.h) {
                        return Err(windows::core::Error::empty());
                    }
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: mode.Width,
                        Height: mode.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    dev.CreateTexture2D(&desc, None, Some(&mut staging))?;
                    let staging = staging.ok_or_else(windows::core::Error::empty)?;
                    return Ok(Dxgi { ctx, dup, staging });
                }
            }
            Err(windows::core::Error::empty())
        }
    }

    fn grab(&mut self, mon: &Monitor, out: &mut [u8], timeout: u32) -> windows::core::Result<Grab> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match self.dup.AcquireNextFrame(timeout, &mut info, &mut res) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Grab::Same),
                r => r?,
            }
            // Chỉ con trỏ chuột di chuyển thì hình không đổi.
            if info.LastPresentTime == 0 {
                self.dup.ReleaseFrame()?;
                return Ok(Grab::Same);
            }
            let tex: ID3D11Texture2D = res.ok_or_else(windows::core::Error::empty)?.cast()?;
            self.ctx.CopyResource(&self.staging, &tex);
            self.dup.ReleaseFrame()?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let row = mon.w as usize * 4;
            for (y, line) in out.chunks_exact_mut(row).enumerate() {
                let src = (map.pData as *const u8).add(y * map.RowPitch as usize);
                std::ptr::copy_nonoverlapping(src, line.as_mut_ptr(), row);
            }
            self.ctx.Unmap(&self.staging, 0);
            Ok(Grab::New)
        }
    }
}

struct Gdi {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
    len: usize,
}

impl Gdi {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            Some(Gdi { dc, bmp, old, bits: bits as *const u8, len: (w * h * 4) as usize })
        }
    }

    fn grab(&self, mon: &Monitor, out: &mut [u8]) -> bool {
        unsafe {
            let screen = GetDC(None);
            let ok = BitBlt(self.dc, 0, 0, mon.w, mon.h, Some(screen), mon.x, mon.y, SRCCOPY | CAPTUREBLT).is_ok();
            ReleaseDC(None, screen);
            let _ = GdiFlush();
            if ok {
                out.copy_from_slice(std::slice::from_raw_parts(self.bits, self.len));
            }
            ok
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Đo tốc độ chụp thật: cargo test do_toc_do -- --ignored --nocapture
    #[test]
    #[ignore]
    fn do_toc_do() {
        use_real_pixels();
        for mon in monitors() {
            let mut cap = Capturer::open(mon.clone()).unwrap();
            let (mut new, mut same, mut lost) = (0, 0, 0);
            let (mut buf, mut worst) = (vec![], Duration::ZERO);
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(3) {
                let a = Instant::now();
                match cap.grab(&mut buf, 15) {
                    Grab::New => new += 1,
                    Grab::Same => same += 1,
                    Grab::Lost => lost += 1,
                }
                worst = worst.max(a.elapsed());
            }
            println!("{}x{} dxgi={} new={new} same={same} lost={lost} worst={worst:?}", mon.w, mon.h, cap.is_fast());
        }
    }
}