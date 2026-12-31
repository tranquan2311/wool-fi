//! Thu âm thanh máy tính đang phát ra loa (WASAPI loopback), PCM 16 bit, 48 kHz, 2 kênh.
use crate::remote::Stop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::Result;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

/// Chạy tới khi phiên dừng; chỉ thu trong lúc `on` bật. `fail` báo một lần khi không thu được.
pub fn run(stop: &Stop, on: &AtomicBool, mut send: impl FnMut(Vec<u8>), fail: impl Fn()) {
    let mut failed = false;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        while !stop.is_set() {
            if !on.load(Ordering::SeqCst) {
                failed = false;
                std::thread::sleep(Duration::from_millis(100));
            } else if let Err(e) = capture(stop, on, &mut send) {
                if !std::mem::replace(&mut failed, true) {
                    eprintln!("Không thu được âm thanh: {e}");
                    fail();
                }
                // Chưa có loa, hoặc loa vừa bị rút: chờ rồi mở lại.
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        CoUninitialize();
    }
}

unsafe fn id_of(dev: &IMMDevice) -> Result<Vec<u16>> {
    let p = dev.GetId()?;
    let id = p.as_wide().to_vec();
    CoTaskMemFree(Some(p.0 as _));
    Ok(id)
}

unsafe fn capture(stop: &Stop, on: &AtomicBool, send: &mut impl FnMut(Vec<u8>)) -> Result<()> {
    let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let dev = list.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let id = id_of(&dev)?;
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 192_000,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
    let cap: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    let mut checked = Instant::now();
    let mut buf: Vec<u8> = vec![];
    while !stop.is_set() && on.load(Ordering::SeqCst) {
        while cap.GetNextPacketSize()? > 0 {
            let (mut p, mut n, mut f) = (std::ptr::null_mut(), 0u32, 0u32);
            cap.GetBuffer(&mut p, &mut n, &mut f, None, None)?;
            if f & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !p.is_null() {
                buf.extend_from_slice(std::slice::from_raw_parts(p, n as usize * 4));
            }
            cap.ReleaseBuffer(n)?;
        }
        // Gộp khoảng 20 ms mỗi gói; im lặng thì không gửi cho đỡ tốn mạng.
        if buf.len() >= 960 * 4 {
            let data = std::mem::take(&mut buf);
            if data.iter().any(|b| *b != 0) {
                send(data);
            }
        }
        if checked.elapsed() > Duration::from_secs(2) {
            checked = Instant::now();
            // Người dùng đổi sang loa hoặc tai nghe khác.
            if id_of(&list.GetDefaultAudioEndpoint(eRender, eConsole)?)? != id {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    let _ = client.Stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cần loa thật nên không chạy mặc định. Phát tiếng rất nhỏ rồi thu lại.
    #[test]
    #[ignore]
    fn thu_duoc_tieng_dang_phat() {
        let (stop, on) = (Stop::default(), AtomicBool::new(true));
        let mut peak = 0i32;
        let mut bytes = 0;
        std::thread::scope(|s| {
            s.spawn(|| unsafe { tone(&stop).unwrap() });
            run(&stop, &on, |d| {
                bytes += d.len();
                for c in d.chunks_exact(2) {
                    peak = peak.max((i16::from_le_bytes([c[0], c[1]]) as i32).abs());
                }
            }, || panic!("không thu được"));
        });
        println!("{bytes} byte, đỉnh {peak}");
        assert!(bytes > 192_000 && peak > 100, "{bytes} byte, đỉnh {peak}");
    }

    unsafe fn tone(stop: &Stop) -> Result<()> {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let list: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = list.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 192_000,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let out: IAudioRenderClient = client.GetService()?;
        let size = client.GetBufferSize()?;
        client.Start()?;
        let (t0, mut i) = (Instant::now(), 0u32);
        while t0.elapsed() < Duration::from_secs(3) {
            let n = size - client.GetCurrentPadding()?;
            let p = out.GetBuffer(n)? as *mut i16;
            for k in 0..n as usize {
                let v = ((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 300.0) as i16;
                *p.add(2 * k) = v;
                *p.add(2 * k + 1) = v;
                i = (i + 1) % 48_000;
            }
            out.ReleaseBuffer(n, 0)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.set();
        Ok(())
    }
}
