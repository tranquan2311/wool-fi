//! Tailscale: đọc trạng thái và tìm máy khác đang mở Wool-Fi. Broadcast không đi qua
//! Tailscale nên phải hỏi từng máy. Chỉ đọc, không thay đổi cài đặt Tailscale.
use crate::state::App;
use crate::util::is_cgnat;
use serde_json::Value;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PORT: u16 = 47800;

#[derive(Clone, PartialEq, Debug)]
pub struct Tail {
    /// None: đã cài nhưng đang tắt hoặc chưa đăng nhập
    pub ip: Option<Ipv4Addr>,
    /// Các máy tính đang trực tuyến trong cùng tài khoản
    pub computers: Vec<Ipv4Addr>,
}

fn ipv4(node: &Value) -> Option<Ipv4Addr> {
    let ips = node["TailscaleIPs"].as_array()?;
    ips.iter().filter_map(|i| i.as_str()?.parse().ok()).find(|i| is_cgnat(*i))
}

fn parse(json: &[u8]) -> Option<Tail> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let state = v["BackendState"].as_str()?;
    if state != "Running" {
        return Some(Tail { ip: None, computers: vec![] });
    }
    let computers = v["Peer"].as_object().into_iter().flat_map(|p| p.values());
    let computers = computers
        .filter(|p| p["Online"] == true && matches!(p["OS"].as_str(), Some("windows" | "macOS" | "linux")))
        .filter_map(ipv4)
        .take(50)
        .collect();
    Some(Tail { ip: ipv4(&v["Self"]), computers })
}

/// None nếu máy không cài Tailscale.
fn status() -> Option<Tail> {
    let mut exe = std::path::PathBuf::from("tailscale");
    if let Some(dir) = std::env::var_os("ProgramFiles") {
        let full = std::path::Path::new(&dir).join("Tailscale/tailscale.exe");
        if full.is_file() {
            exe = full;
        }
    }
    let mut cmd = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    parse(&cmd.args(["status", "--json"]).output().ok()?.stdout)
}

/// Hỏi một máy xem có đang mở Wool-Fi không. Trả về (mã máy, tên).
async fn probe(ip: Ipv4Addr, port: u16) -> Option<(String, String)> {
    let mut s = tokio::net::TcpStream::connect((ip, port)).await.ok()?;
    let req = format!("GET /api/me HTTP/1.1\r\nHost: {ip}:{port}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.ok()?;
    let mut raw = vec![];
    s.take(16_384).read_to_end(&mut raw).await.ok()?;
    let at = raw.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let v: Value = serde_json::from_slice(&raw[at..]).ok()?;
    let name = crate::util::clean_name(v["hub_name"].as_str()?);
    (v["app"] == "ketnoi" && !name.is_empty()).then(|| (v["hub"].as_str().unwrap_or("").to_string(), name))
}

pub async fn watch(app: Arc<App>) {
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    loop {
        tick.tick().await;
        let tail = tokio::task::spawn_blocking(status).await.ok().flatten();
        let computers = tail.as_ref().map(|t| t.computers.clone()).unwrap_or_default();
        app.set_tail(tail);
        for ip in computers {
            let app = app.clone();
            tokio::spawn(async move {
                let found = tokio::time::timeout(Duration::from_secs(4), probe(ip, PORT)).await;
                if let Ok(Some((id, name))) = found {
                    app.saw_peer(id, name, ip.into(), PORT, vec![]);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_trang_thai() {
        let json = r#"{"BackendState":"Running","Self":{"TailscaleIPs":["fd7a::1","100.64.0.5"]},"Peer":{
            "a":{"OS":"windows","Online":true,"TailscaleIPs":["100.64.0.6"]},
            "b":{"OS":"iOS","Online":true,"TailscaleIPs":["100.64.0.7"]},
            "c":{"OS":"linux","Online":false,"TailscaleIPs":["100.64.0.8"]},
            "d":{"OS":"linux","Online":true,"TailscaleIPs":["8.8.8.8"]}}}"#;
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let t = parse(json.as_bytes()).unwrap();
        assert_eq!(t, Tail { ip: Some(ip("100.64.0.5")), computers: vec![ip("100.64.0.6")] });
        let off = parse(br#"{"BackendState":"Stopped","Self":{},"Peer":null}"#).unwrap();
        assert_eq!(off.ip, None);
        let alone = parse(br#"{"BackendState":"Running","Self":{"TailscaleIPs":null},"Peer":null}"#).unwrap();
        assert!(alone.computers.is_empty());
        assert!(parse(b"loi").is_none());
    }

    #[tokio::test]
    async fn hoi_may_khac() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            for body in [r#"{"app":"ketnoi","hub":"h1","hub_name":"Máy B"}"#, r#"{"app":"khac"}"#] {
                let (mut s, _) = l.accept().await.unwrap();
                let _ = s.read(&mut [0; 1024]).await;
                let res = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                s.write_all(res.as_bytes()).await.unwrap();
            }
        });
        let ip = Ipv4Addr::LOCALHOST;
        assert_eq!(probe(ip, port).await, Some(("h1".into(), "Máy B".into())));
        assert_eq!(probe(ip, port).await, None);
    }
}
