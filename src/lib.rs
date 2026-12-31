#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod bell;
#[cfg(windows)]
mod ink;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod local;
#[cfg(windows)]
mod notice;
pub mod remote;
#[cfg(windows)]
mod screen;
pub mod server;
pub mod state;
pub mod system;
mod tailnet;
pub mod update;
pub mod util;
#[cfg(windows)]
pub mod window;

use axum::serve::ListenerExt;
use serde::{Deserialize, Serialize};
use state::App;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};

const DISCOVERY_PORT: u16 = 47801;

/// Chạy máy chủ và các việc nền cho tới khi `listener` dừng.
pub async fn serve(app: Arc<App>, listener: TcpListener) -> std::io::Result<()> {
    // Chỉ nghe trên chính máy này thì không cần báo cho mạng.
    let local_only = listener.local_addr()?.ip().is_loopback();
    let bg = app.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut n = 0u32;
        loop {
            tick.tick().await;
            n = n.wrapping_add(1);
            let app = bg.clone();
            let _ = tokio::task::spawn_blocking(move || {
                app.refresh_network();
                #[cfg(debug_assertions)]
                fake_peers(&app);
                app.save();
                if app.awake() {
                    system::keep_awake();
                }
                if n % 5 == 1 && !local_only {
                    app.check_firewall();
                }
                if n % 60 == 0 {
                    app.sweep_uploads();
                }
            })
            .await;
        }
    });
    let disc = app.clone();
    tokio::spawn(async move {
        if local_only {
            return;
        }
        if let Err(e) = discovery(disc).await {
            eprintln!("Không tự tìm được máy khác trong mạng ({e}); các chức năng còn lại vẫn chạy.");
        }
    });
    if !local_only {
        tokio::spawn(tailnet::watch(app.clone()));
        if update::SUPPORTED {
            let app = app.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(15)).await;
                loop {
                    let a = app.clone();
                    let ok = tokio::task::spawn_blocking(move || a.check_update().is_ok()).await.unwrap_or(false);
                    tokio::time::sleep(Duration::from_secs(if ok { 24 * 3600 } else { 3600 })).await;
                }
            });
        }
    }
    // Gửi ngay các gói nhỏ, tránh trễ khi điều khiển từ xa.
    let listener = listener.tap_io(|s| {
        let _ = s.set_nodelay(true);
    });
    axum::serve(
        listener,
        server::router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Bản debug: khai máy khác bằng tay để thử giao diện, ví dụ WOOLFI_PEERS=May-2=127.0.0.1:47970
#[cfg(debug_assertions)]
fn fake_peers(app: &App) {
    for p in std::env::var("WOOLFI_PEERS").unwrap_or_default().split(',') {
        let Some((name, at)) = p.split_once('=') else { continue };
        if let Ok(at) = at.parse::<SocketAddr>() {
            app.saw_peer(name.into(), name.into(), at.ip(), at.port(), vec![]);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Hello {
    app: String,
    id: String,
    name: String,
    port: u16,
    #[serde(default)]
    macs: Vec<String>,
}

/// Các máy chạy Wool-Fi báo tên cho nhau bằng gói UDP broadcast mỗi 3 giây.
async fn discovery(app: Arc<App>) -> std::io::Result<()> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).into())?;
    let sock = UdpSocket::from_std(s.into())?;
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let mut buf = [0u8; 1024];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let hello = serde_json::to_vec(&Hello {
                    app: "ketnoi".into(),
                    id: app.hub_id.clone(),
                    name: app.cfg.name.clone(),
                    port: app.cfg.port,
                    macs: app.macs(),
                })?;
                for ip in util::broadcast_addrs() {
                    let _ = sock.send_to(&hello, (ip, DISCOVERY_PORT)).await;
                }
            }
            got = sock.recv_from(&mut buf) => {
                // Windows trả lỗi ICMP qua recv; bỏ qua và nghe tiếp.
                let Ok((n, from)) = got else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                if !util::is_trusted_net(from.ip()) {
                    continue;
                }
                if let Ok(h) = serde_json::from_slice::<Hello>(&buf[..n]) {
                    let name = util::clean_name(&h.name);
                    if h.app == "ketnoi" && !name.is_empty() {
                        app.saw_peer(h.id, name, from.ip(), h.port, h.macs);
                    }
                }
            }
        }
    }
}
