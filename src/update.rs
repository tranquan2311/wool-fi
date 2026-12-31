//! Tự cập nhật: hỏi GitHub bản mới nhất, tải về, kiểm tra rồi thay file đang chạy.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const REPO: &str = "tranquan2311/wool-fi";
const FILE: &str = "Wool-Fi.exe";
const MAX_SIZE: u64 = 200 << 20;

pub const SUPPORTED: bool = cfg!(windows);

#[derive(Clone, PartialEq, Debug)]
pub struct Release {
    pub version: String,
    url: String,
    size: u64,
    sha256: String,
}

/// Bản đang chạy. Bản debug đổi được qua biến môi trường để thử cập nhật.
pub fn version() -> String {
    if cfg!(debug_assertions) {
        if let Ok(v) = std::env::var("WOOLFI_VERSION") {
            return v;
        }
    }
    env!("CARGO_PKG_VERSION").into()
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut it = v.trim_start_matches('v').split('.').map(|n| n.parse().ok());
    let out = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(out)
}

fn parse(json: &[u8]) -> Option<Release> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let version = v["tag_name"].as_str()?.trim_start_matches('v').to_string();
    numbers(&version)?;
    let a = v["assets"].as_array()?.iter().find(|a| a["name"] == FILE)?;
    let url = a["browser_download_url"].as_str()?.to_string();
    let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
    let size = a["size"].as_u64()?;
    let ours = url.starts_with(&format!("https://github.com/{REPO}/releases/download/"));
    (ours && sha256.len() == 64 && (1..=MAX_SIZE).contains(&size)).then_some(Release { version, url, size, sha256 })
}

/// Dùng curl có sẵn trong Windows, chỉ qua https.
fn curl(seconds: u32) -> Command {
    let mut cmd = match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => Command::new(Path::new(&root).join("System32").join("curl.exe")),
        _ => Command::new("curl"),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.args(["-q", "-fsSL", "--proto", "=https", "--proto-redir", "=https", "--retry", "2", "--connect-timeout", "10"]);
    cmd.arg("--max-time").arg(seconds.to_string());
    cmd
}

/// Hỏi GitHub. None nghĩa là đang dùng bản mới nhất.
pub fn latest() -> Result<Option<Release>, String> {
    let mut path = "latest".to_string();
    if cfg!(debug_assertions) {
        if let Ok(tag) = std::env::var("WOOLFI_TAG") {
            path = format!("tags/{tag}");
        }
    }
    let out = curl(20)
        .args(["-H", "Accept: application/vnd.github+json"])
        .arg(format!("https://api.github.com/repos/{REPO}/releases/{path}"))
        .output()
        .map_err(|e| format!("Không chạy được curl của Windows: {e}"))?;
    if !out.status.success() {
        return Err("Không hỏi được GitHub, hãy kiểm tra Internet rồi thử lại".into());
    }
    let r = parse(&out.stdout).ok_or("Bản phát hành trên GitHub không đúng dạng")?;
    Ok((numbers(&r.version) > numbers(&version())).then_some(r))
}

/// Tải về cạnh file đang chạy và kiểm tra. Trả về đường dẫn file mới.
pub fn fetch(r: &Release, exe: &Path) -> Result<PathBuf, String> {
    let to = exe.with_extension("moi");
    let fail = |msg: &str| {
        let _ = std::fs::remove_file(&to);
        Err(msg.to_string())
    };
    // Thử ghi trước để báo đúng lỗi khi thư mục không cho ghi.
    if std::fs::write(&to, b"").is_err() {
        return fail("Không ghi được vào thư mục chứa Wool-Fi, hãy chuyển Wool-Fi sang thư mục khác");
    }
    let done = curl(900).arg("--max-filesize").arg(MAX_SIZE.to_string()).arg("-o").arg(&to).arg(&r.url).status();
    if !done.is_ok_and(|s| s.success()) {
        return fail("Tải bản mới không thành công, hãy thử lại");
    }
    let Ok(data) = std::fs::read(&to) else { return fail("Không đọc được file vừa tải") };
    if !genuine(&data, r) {
        return fail("File tải về không khớp với bản trên GitHub, đã bỏ");
    }
    Ok(to)
}

fn genuine(data: &[u8], r: &Release) -> bool {
    let hash: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
    data.len() as u64 == r.size && data.starts_with(b"MZ") && hash == r.sha256
}

/// Phần mềm diệt virus hay Google Drive có thể giữ file trong chốc lát.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut left = 10;
    loop {
        match std::fs::rename(from, to) {
            Err(_) if left > 0 => left -= 1,
            r => return r,
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Đổi file rồi mở bản mới; `alive` cho biết nó đã chạy. Không chạy được thì trả lại bản cũ và mở lại.
/// Gọi khi bản đang chạy đã đóng hết cổng mạng.
pub fn swap(exe: &Path, new: &Path, args: &[String], alive: impl Fn() -> bool) -> Result<(), String> {
    let old = exe.with_extension("cu");
    let _ = std::fs::remove_file(&old);
    let start = || Command::new(exe).args(args).spawn();
    let moved = rename(exe, &old).and_then(|_| {
        rename(new, exe).inspect_err(|_| {
            let _ = rename(&old, exe);
        })
    });
    if let Err(e) = moved {
        let _ = std::fs::remove_file(new);
        let _ = start();
        return Err(format!("Không thay được file Wool-Fi ({e}). Vẫn dùng bản cũ."));
    }
    let mut child = start();
    if child.as_mut().is_ok_and(|c| wait_alive(c, &alive)) {
        return Ok(());
    }
    if let Ok(c) = &mut child {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = std::fs::remove_file(exe);
    if let Err(e) = rename(&old, exe) {
        return Err(format!("Bản mới không chạy được. Bản cũ nằm ở {} ({e}), hãy đổi đuôi thành .exe.", old.display()));
    }
    let _ = start();
    Err("Bản mới không chạy được trên máy này nên Wool-Fi đã quay về bản cũ.".into())
}

fn wait_alive(child: &mut Child, alive: &impl Fn() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(20) {
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        if alive() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Dọn file của lần cập nhật trước. Bản cũ có thể còn đang thoát nên phải chờ.
pub fn clean() {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = std::fs::remove_file(exe.with_extension("moi"));
    let old = exe.with_extension("cu");
    if !old.exists() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..60 {
            if std::fs::remove_file(&old).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn so_sanh_so_ban() {
        assert!(numbers("1.10.0") > numbers("v1.9.9"));
        assert_eq!(numbers("v1.5.0"), Some([1, 5, 0]));
        for bad in ["1.5", "1.5.0.1", "1.5.x", ""] {
            assert_eq!(numbers(bad), None, "{bad}");
        }
    }

    fn release(url: &str, digest: &str) -> Option<Release> {
        parse(json!({"tag_name": "v1.5.0", "assets": [
            {"name": "khac.zip"},
            {"name": FILE, "browser_download_url": url, "digest": digest, "size": 5},
        ]}).to_string().as_bytes())
    }

    #[test]
    fn chi_nhan_file_dung_nguon_va_dung_ma() {
        let url = "https://github.com/tranquan2311/wool-fi/releases/download/v1.5.0/Wool-Fi.exe";
        let hash: String = Sha256::digest(b"MZabc").iter().map(|b| format!("{b:02x}")).collect();
        let digest = format!("sha256:{hash}");
        let r = release(url, &digest).unwrap();
        assert_eq!(r.version, "1.5.0");
        assert!(genuine(b"MZabc", &r));
        assert!(!genuine(b"MZabd", &r) && !genuine(b"MZab", &r));
        assert!(release("https://example.com/Wool-Fi.exe", &digest).is_none());
        assert!(release("http://github.com/tranquan2311/wool-fi/releases/download/a", &digest).is_none());
        assert!(release(url, "").is_none(), "thiếu mã kiểm tra thì bỏ");
        assert!(parse(b"{}").is_none());
    }
}
