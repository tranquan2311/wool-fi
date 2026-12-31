//! Tiếng chuông khi bên điều khiển bấm Ping.
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

const RATE: u32 = 44_100;

/// Hai tiếng "ting tong" liền nhau, dựng thành file WAV trong bộ nhớ.
fn wav() -> &'static [u8] {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    WAV.get_or_init(|| {
        // (bắt đầu ở giây thứ, tần số)
        let notes = [(0.0, 1318.5), (0.22, 1046.5), (0.8, 1318.5), (1.02, 1046.5)];
        let count = RATE * 9 / 5;
        let bytes = count * 2;
        let mut v = Vec::with_capacity(44 + bytes as usize);
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + bytes).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        for n in [1u16, 1] {
            v.extend_from_slice(&n.to_le_bytes()); // PCM, một kênh
        }
        v.extend_from_slice(&RATE.to_le_bytes());
        v.extend_from_slice(&(RATE * 2).to_le_bytes());
        for n in [2u16, 16] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        v.extend_from_slice(b"data");
        v.extend_from_slice(&bytes.to_le_bytes());
        for i in 0..count {
            let now = i as f32 / RATE as f32;
            let mut s = 0.0;
            for (at, hz) in notes {
                let t = now - at;
                if t >= 0.0 {
                    let wave = (t * hz * std::f32::consts::TAU).sin() + 0.3 * (t * hz * 2.0 * std::f32::consts::TAU).sin();
                    // Vào nhanh rồi tắt dần, không bị tiếng "tách".
                    s += wave * (t * 200.0).min(1.0) * (-t * 6.0).exp();
                }
            }
            let end = ((count - i) as f32 / 2000.0).min(1.0);
            let level = (s * 0.4 * end).clamp(-1.0, 1.0) * 32767.0;
            v.extend_from_slice(&(level as i16).to_le_bytes());
        }
        v
    })
}

/// Loa mặc định đang tắt tiếng hoặc để mức 0.
fn silent() -> windows::core::Result<bool> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let v: IAudioEndpointVolume = all.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
        Ok(v.GetMute()?.as_bool() || v.GetMasterVolumeLevelScalar()? < 0.01)
    }
}

/// Phát chuông, chờ tới khi xong. Trả về true nếu loa có thể nghe được. Gọi trên luồng riêng.
pub fn ring() -> bool {
    let heard = matches!(silent(), Ok(false));
    let played = unsafe { PlaySoundW(PCWSTR(wav().as_ptr() as _), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
    heard && played.as_bool()
}

#[cfg(test)]
mod tests {
    #[test]
    fn chuong_la_file_wav_hop_le() {
        let w = super::wav();
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize, w.len() - 44);
        let s: Vec<i16> = w[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        assert!(s.iter().any(|v| *v > 8000), "phải đủ to");
        assert!(s[0].abs() < 200 && s[s.len() - 1].abs() < 200, "đầu và cuối phải êm");
    }
}
