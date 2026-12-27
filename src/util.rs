use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Chuỗi ngẫu nhiên 128 bit dạng hex (dùng cho mã phiên và id).
pub fn random_id() -> String {
    rand::random::<[u8; 16]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn random_pin() -> String {
    format!("{:06}", rand::random_range(0..1_000_000u32))
}

/// Băm mật khẩu bằng Argon2 với muối ngẫu nhiên; không bao giờ lưu mật khẩu gốc.
pub fn hash_password(pw: &str) -> Option<String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>()).ok()?;
    argon2::Argon2::default().hash_password(pw.as_bytes(), &salt).ok().map(|h| h.to_string())
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    PasswordHash::new(hash)
        .is_ok_and(|h| argon2::Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

/// Dải địa chỉ mà Tailscale dùng.
pub fn is_cgnat(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..128).contains(&o[1])
}

/// Chỉ nhận kết nối từ mạng riêng (LAN, Tailscale) và chính máy này.
pub fn is_trusted_net(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat(v4)
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_trusted_net(IpAddr::V4(v4)),
            // fd7a:115c:a1e0::/48 là dải IPv6 của Tailscale
            None => v6.is_loopback() || v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        },
    }
}

/// Các địa chỉ mà thiết bị khác có thể dùng, địa chỉ hợp lý nhất đứng đầu.
pub fn lan_addrs() -> Vec<Ipv4Addr> {
    // connect() trên UDP không gửi gói tin nào, chỉ hỏi hệ điều hành tuyến mặc định.
    let default = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .ok()
        .map(|a| a.ip());
    let mut out: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(v) if v.is_private() || is_cgnat(v) => Some(v),
            _ => None,
        })
        .collect();
    out.sort_by_key(|ip| {
        let rank = if is_cgnat(*ip) {
            4
        } else if Some(IpAddr::V4(*ip)) == default {
            0
        } else {
            match ip.octets()[0] {
                192 => 1,
                10 => 2,
                _ => 3,
            }
        };
        (rank, *ip)
    });
    out.dedup();
    out
}

/// Địa chỉ broadcast của các mạng LAN riêng (không phát ra VPN).
pub fn broadcast_addrs() -> Vec<Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v) if v.ip.is_private() => {
                Some(Ipv4Addr::from(u32::from(v.ip) | !u32::from(v.netmask)))
            }
            _ => None,
        })
        .collect()
}

pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut parts = s.split([':', '-']);
    for b in &mut out {
        let p = parts.next().filter(|p| p.len() == 2)?;
        *b = u8::from_str_radix(p, 16).ok()?;
    }
    (parts.next().is_none() && out != [0; 6] && out != [255; 6]).then_some(out)
}

/// Gói "đánh thức" chuẩn Wake-on-LAN: 6 byte FF rồi 16 lần địa chỉ MAC.
fn magic_packet(mac: [u8; 6]) -> Vec<u8> {
    let mut p = vec![0xFF; 6];
    (0..16).for_each(|_| p.extend_from_slice(&mac));
    p
}

pub fn send_wake(macs: &[String]) -> std::io::Result<()> {
    let s = UdpSocket::bind("0.0.0.0:0")?;
    s.set_broadcast(true)?;
    let mut to = broadcast_addrs();
    to.push(Ipv4Addr::BROADCAST);
    let mut sent = Err(std::io::Error::other("không gửi được"));
    for _ in 0..3 {
        for m in macs.iter().filter_map(|m| parse_mac(m)) {
            for ip in &to {
                if s.send_to(&magic_packet(m), (*ip, 9)).is_ok() {
                    sent = Ok(());
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    sent
}

/// Biến tên file do thiết bị khác gửi thành tên an toàn trên mọi hệ điều hành.
pub fn safe_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| {
            // Bỏ ký tự điều khiển và ký tự đảo chiều chữ (dùng để giả đuôi file).
            !c.is_control()
                && !matches!(*c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
        })
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']).trim_start_matches('.');
    let (stem, ext) = split_ext(cleaned);
    let stem = truncate_bytes(stem, 150);
    let ext = truncate_bytes(ext, 30);
    let device = stem.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.as_bytes()[3].is_ascii_digit());
    let stem = if stem.is_empty() {
        "file".to_string()
    } else if reserved {
        format!("_{stem}")
    } else {
        stem.to_string()
    };
    format!("{stem}{ext}")
}

/// Tách "anh.jpg" thành ("anh", ".jpg").
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

fn truncate_bytes(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Tìm tên chưa bị dùng: "anh.jpg" -> "anh (1).jpg" -> ...
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = split_ext(name);
    (1u32..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

/// Phân tích header Range đơn. Ok(None): gửi cả file. Err: khoảng không hợp lệ.
pub fn parse_range(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.strip_prefix("bytes=")) else {
        return Ok(None);
    };
    let Some((a, b)) = spec.split_once('-') else {
        return Ok(None);
    };
    if spec.contains(',') {
        return Ok(None);
    }
    let (start, end) = match (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
        (Ok(s), Ok(e)) if s <= e => (s, e.min(size.saturating_sub(1))),
        (Ok(s), Err(_)) if b.trim().is_empty() => (s, size.saturating_sub(1)),
        (Err(_), Ok(n)) if a.trim().is_empty() && n > 0 => {
            (size.saturating_sub(n), size.saturating_sub(1))
        }
        _ => return Ok(None),
    };
    if start >= size {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// Tường lửa Windows có đang chặn chính phần mềm này không (chỉ đọc, không thay đổi gì).
pub fn firewall_blocked() -> bool {
    if !cfg!(windows) {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let key = r"HKLM\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
    let mut cmd = std::process::Command::new("reg");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW, không nháy cửa sổ đen
    }
    let Ok(out) = cmd.args(["query", key]).output() else {
        return false;
    };
    has_block_rule(&String::from_utf8_lossy(&out.stdout), &exe.to_string_lossy())
}

fn has_block_rule(rules: &str, exe: &str) -> bool {
    let app = format!("|app={}|", exe.to_lowercase());
    rules.lines().map(str::to_lowercase).any(|l| {
        l.contains(&app) && l.contains("|action=block|") && l.contains("|active=true|") && l.contains("|dir=in|")
    })
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Máy tính".into())
}

/// Rút gọn tên thiết bị do người dùng nhập.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    s.trim().chars().take(40).collect::<String>().trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames() {
        assert_eq!(safe_filename("ảnh đẹp.jpg"), "ảnh đẹp.jpg");
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(safe_filename("C:\\Windows\\a.exe"), "a.exe");
        assert_eq!(safe_filename("a:b?.txt"), "a_b_.txt");
        assert_eq!(safe_filename("con.txt"), "_con.txt");
        assert_eq!(safe_filename("NUL.tar.gz"), "_NUL.tar.gz");
        assert_eq!(safe_filename(".."), "file");
        assert_eq!(safe_filename(""), "file");
        assert_eq!(safe_filename("a.txt. . "), "a.txt");
        assert_eq!(safe_filename("x\u{202E}gpj.exe"), "xgpj.exe");
        let long = safe_filename(&format!("{}.jpg", "ế".repeat(500)));
        assert!(long.len() < 200 && long.ends_with(".jpg"));
    }

    #[test]
    fn wake() {
        let m = parse_mac("00:1A:2b:3C:4D:5E").unwrap();
        assert_eq!(m, [0, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E]);
        let p = magic_packet(m);
        assert!(p.len() == 102 && p[..6] == [255; 6] && p[96..] == m);
        for bad in ["", "00:1A:2B:3C:4D", "00:1A:2B:3C:4D:5E:6F", "+1:1A:2B:3C:4D:5", "00:00:00:00:00:00", "ế:1A:2B:3C:4D:5E"] {
            assert!(parse_mac(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 10), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-3"), 10), Ok(Some((0, 3))));
        assert_eq!(parse_range(Some("bytes=5-"), 10), Ok(Some((5, 9))));
        assert_eq!(parse_range(Some("bytes=-4"), 10), Ok(Some((6, 9))));
        assert_eq!(parse_range(Some("bytes=0-99"), 10), Ok(Some((0, 9))));
        assert_eq!(parse_range(Some("bytes=10-"), 10), Err(()));
        assert_eq!(parse_range(Some("bytes=0-"), 0), Err(()));
        assert_eq!(parse_range(Some("bytes=xyz"), 10), Ok(None));
    }

    #[test]
    fn firewall() {
        let rule = |a: &str, on: &str| format!("  {{X}}  REG_SZ  v2.10|Action={a}|Active={on}|Dir=In|Protocol=6|App=c:\\a\\ketnoi.exe|Name=k|");
        assert!(has_block_rule(&rule("Block", "TRUE"), "C:\\A\\KetNoi.exe"));
        assert!(!has_block_rule(&rule("Allow", "TRUE"), "C:\\A\\KetNoi.exe"));
        assert!(!has_block_rule(&rule("Block", "FALSE"), "C:\\A\\KetNoi.exe"));
        assert!(!has_block_rule(&rule("Block", "TRUE"), "C:\\B\\KetNoi.exe"));
    }

    #[test]
    fn networks() {
        for ok in ["127.0.0.1", "192.168.1.5", "10.0.0.1", "172.20.0.1", "100.77.1.1", "fd7a:115c:a1e0::1", "::ffff:192.168.1.5"] {
            assert!(is_trusted_net(ok.parse().unwrap()), "{ok}");
        }
        for bad in ["8.8.8.8", "26.201.223.13", "100.200.0.1", "2001:db8::1"] {
            assert!(!is_trusted_net(bad.parse().unwrap()), "{bad}");
        }
    }
}
