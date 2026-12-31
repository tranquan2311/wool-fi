use crate::state::{App, Device, PairError, PermsChange, Upload, MAX_IDLE_MINUTES};
use crate::util::*;
use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::time::Instant;
use tokio_util::io::ReaderStream;

type S = State<Arc<App>>;

pub struct Fail(StatusCode, String);

fn err<T>(code: StatusCode, msg: &str) -> Result<T, Fail> {
    Err(Fail(code, msg.into()))
}

fn io_err(e: std::io::Error) -> Fail {
    eprintln!("Lỗi đọc/ghi: {e}");
    let msg = if e.kind() == std::io::ErrorKind::StorageFull {
        "Ổ đĩa của máy chủ đã đầy"
    } else {
        "Máy chủ không đọc/ghi được file"
    };
    Fail(StatusCode::INSUFFICIENT_STORAGE, msg.into())
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

type Res<T = Json<Value>> = Result<T, Fail>;

fn ok() -> Res {
    Ok(Json(json!({"ok": true})))
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(|| asset("text/html; charset=utf-8", include_str!("../web/index.html"))))
        .route("/common.js", get(|| asset("text/javascript; charset=utf-8", include_str!("../web/common.js"))))
        .route("/app.js", get(|| asset("text/javascript; charset=utf-8", include_str!("../web/app.js"))))
        .route("/style.css", get(|| asset("text/css; charset=utf-8", include_str!("../web/style.css"))))
        .route("/icon.svg", get(|| asset("image/svg+xml", include_str!("../web/icon.svg"))))
        .route("/icons.svg", get(|| asset("image/svg+xml", include_str!("../web/icons.svg"))))
        .route("/icon.png", get(|| async {
            ([(header::CONTENT_TYPE, "image/png")], include_bytes!("../web/icon.png").as_slice())
        }))
        .route("/remote", get(|| asset("text/html; charset=utf-8", include_str!("../web/remote.html"))))
        .route("/remote.js", get(|| asset("text/javascript; charset=utf-8", include_str!("../web/remote.js"))))
        .route("/remote.css", get(|| asset("text/css; charset=utf-8", include_str!("../web/remote.css"))))
        .route("/api/remote", get(remote_ws).delete(remote_stop))
        .route("/api/remote/ping", post(remote_ping))
        .route("/api/device/{id}/control", post(set_control))
        .route("/api/device/{id}/perms", post(set_perms))
        .route("/api/me", get(me).post(rename))
        .route("/api/pair", post(pair))
        .route("/api/ws", get(ws))
        .route("/api/text", post(send_text))
        .route("/api/upload", post(upload_start))
        .route("/api/upload/{id}", get(upload_status).put(upload_chunk).delete(upload_cancel))
        .route("/api/file/{id}", get(download))
        .route("/api/item/{id}", delete(delete_item))
        .route("/api/device/{id}", delete(delete_device))
        .route("/api/password", post(set_password))
        .route("/api/unlock", post(unlock))
        .route("/api/settings", post(settings))
        .route("/api/update", post(install_update))
        .route("/api/update/check", post(check_update))
        .route("/api/wake/{id}", post(wake))
        .route("/api/pin", post(new_pin))
        .route("/api/qr", get(qr))
        .route("/api/show", post(show))
        .route("/api/open-folder", post(open_folder))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

async fn asset(mime: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime)], body).into_response()
}

/// Lớp bảo vệ chung: chỉ mạng riêng, chặn trang web lạ gọi vào, thêm header an toàn.
async fn guard(
    State(app): S,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    mut req: Request,
    next: Next,
) -> Response {
    // `tailscale serve` chuyển tiếp từ chính máy này: lấy địa chỉ thật của thiết bị,
    // để nó không được coi là đang ngồi trước máy và vẫn bị khoá riêng khi dò mật khẩu.
    let mut addr = addr;
    if addr.ip().is_loopback() {
        let h = req.headers();
        let funnel = h.contains_key("tailscale-funnel-request");
        let real = h.get("x-forwarded-for").and_then(|v| v.to_str().ok()?.split(',').next_back()?.trim().parse().ok());
        if let Some(ip) = real {
            addr.set_ip(ip);
            req.extensions_mut().insert(ConnectInfo(addr));
        }
        if funnel && !app.cfg.allow_public {
            return Fail(StatusCode::FORBIDDEN, "Không nhận kết nối từ Internet công cộng".into())
                .into_response();
        }
    }
    if !app.cfg.allow_public && !is_trusted_net(addr.ip()) {
        return Fail(StatusCode::FORBIDDEN, "Chỉ nhận kết nối trong mạng nội bộ".into())
            .into_response();
    }
    if req.method() != Method::GET || matches!(req.uri().path(), "/api/ws" | "/api/remote") {
        let h = req.headers();
        if let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
            let from = origin.strip_prefix("http://").or(origin.strip_prefix("https://"));
            if from != Some(host) {
                return Fail(StatusCode::FORBIDDEN, "Nguồn yêu cầu không hợp lệ".into())
                    .into_response();
            }
        }
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
    h.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'self'; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
    ));
    res
}

fn current(app: &App, headers: &HeaderMap) -> Option<Device> {
    let name = app.cookie_name();
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .and_then(|(_, token)| app.device_by_token(token))
}

fn auth(app: &App, headers: &HeaderMap) -> Res<Device> {
    match current(app, headers) {
        Some(d) => Ok(d),
        None => err(StatusCode::UNAUTHORIZED, "Thiết bị chưa được ghép nối"),
    }
}

fn auth_host(app: &App, headers: &HeaderMap) -> Res<Device> {
    let d = auth(app, headers)?;
    if !d.host {
        return err(StatusCode::FORBIDDEN, "Chỉ máy chủ mới làm được việc này");
    }
    Ok(d)
}

// ---------- Ghép nối ----------

async fn me(State(app): S, headers: HeaderMap) -> Json<Value> {
    let d = current(&app, &headers);
    Json(json!({
        "app": "ketnoi", "hub": app.hub_id, "hub_name": app.cfg.name,
        "has_password": app.has_password(),
        "paired": d.is_some(), "host": d.as_ref().is_some_and(|d| d.host),
        "host_id": d.as_ref().and_then(|_| app.lock().devices.iter().find(|d| d.host).map(|d| d.id.clone())),
        "can_control": d.is_some_and(|d| app.can_control(&d.id)),
    }))
}

#[derive(Deserialize)]
struct PairReq {
    #[serde(default)]
    pin: String,
    #[serde(default)]
    admin: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    remember: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
}

async fn pair(
    State(app): S,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(r): Json<PairReq>,
) -> Res<Response> {
    let keep = r.password.is_empty() || r.remember;
    let token = if !r.admin.is_empty() {
        if !addr.ip().is_loopback() || r.admin != app.admin {
            return err(StatusCode::FORBIDDEN, "Liên kết quản trị đã hết hạn, hãy mở lại phần mềm");
        }
        app.pair_host()
    } else if !r.password.is_empty() {
        verify(&app, addr, r.password).await?;
        app.pair_password(&r.name, &r.kind, r.remember)
    } else {
        match app.pair(addr.ip(), r.pin.trim(), &r.name, &r.kind) {
            Ok(t) => t,
            Err(PairError::Wrong) => return err(StatusCode::UNAUTHORIZED, "Mã ghép nối không đúng"),
            Err(PairError::Locked) => {
                return err(StatusCode::TOO_MANY_REQUESTS, "Sai mã quá nhiều lần, hãy thử lại sau 5 phút")
            }
        }
    };
    let cookie = format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict{}",
        app.cookie_name(),
        // Không ghi nhớ: cookie mất khi đóng trình duyệt.
        if keep { "; Max-Age=31536000" } else { "" }
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response())
}

async fn verify(app: &Arc<App>, addr: SocketAddr, pw: String) -> Res<()> {
    let a = app.clone();
    let r = tokio::task::spawn_blocking(move || a.check_password(addr.ip(), &pw)).await;
    match r {
        Ok(Ok(())) => Ok(()),
        Ok(Err(PairError::Locked)) => {
            err(StatusCode::TOO_MANY_REQUESTS, "Sai quá nhiều lần, hãy thử lại sau 5 phút")
        }
        _ => err(StatusCode::UNAUTHORIZED, "Mật khẩu không đúng"),
    }
}

#[derive(Deserialize)]
struct PasswordReq {
    password: String,
    #[serde(default)]
    remember: bool,
}

/// Mật khẩu trống nghĩa là xoá.
async fn set_password(State(app): S, headers: HeaderMap, Json(r): Json<PasswordReq>) -> Res {
    auth_host(&app, &headers)?;
    if r.password.is_empty() {
        app.set_password(None);
        return ok();
    }
    let len = r.password.chars().count();
    if !(8..=100).contains(&len) {
        return err(StatusCode::BAD_REQUEST, "Mật khẩu cần từ 8 đến 100 ký tự");
    }
    let hash = tokio::task::spawn_blocking(move || hash_password(&r.password)).await.ok().flatten();
    if hash.is_none() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Không lưu được mật khẩu");
    }
    app.set_password(hash);
    ok()
}

async fn unlock(
    State(app): S,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(r): Json<PasswordReq>,
) -> Res {
    let d = auth(&app, &headers)?;
    verify(&app, addr, r.password).await?;
    app.unlock(&d.id, r.remember);
    ok()
}

#[derive(Deserialize)]
struct SettingsReq {
    autostart: Option<bool>,
    awake: Option<bool>,
    idle: Option<u32>,
}

async fn settings(
    State(app): S,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(r): Json<SettingsReq>,
) -> Res {
    auth_host(&app, &headers)?;
    if !addr.ip().is_loopback() {
        return err(StatusCode::FORBIDDEN, "Chỉ đổi được ngay trên máy đó");
    }
    if let Some(minutes) = r.idle {
        if minutes > MAX_IDLE_MINUTES {
            return err(StatusCode::BAD_REQUEST, "Số phút tự ngắt phải từ 0 tới 1440");
        }
        app.set_idle(minutes);
    }
    if let Some(on) = r.awake {
        app.set_awake(on);
    }
    if r.autostart.is_some_and(|on| !app.set_autostart(on)) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Windows không cho đổi mục tự chạy");
    }
    ok()
}

/// Chỉ cửa sổ mở ngay trên máy này mới được cập nhật.
fn auth_here(app: &App, headers: &HeaderMap, addr: SocketAddr) -> Res<()> {
    auth_host(app, headers)?;
    if !addr.ip().is_loopback() {
        return err(StatusCode::FORBIDDEN, "Chỉ cập nhật được ngay trên máy đó");
    }
    if !crate::update::SUPPORTED {
        return err(StatusCode::NOT_IMPLEMENTED, "Máy này chưa hỗ trợ tự cập nhật");
    }
    Ok(())
}

async fn check_update(State(app): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Res {
    auth_here(&app, &headers, addr)?;
    match tokio::task::spawn_blocking(move || app.check_update()).await {
        Ok(Ok(newer)) => Ok(Json(json!({ "newer": newer }))),
        Ok(Err(msg)) => err(StatusCode::BAD_GATEWAY, &msg),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Không kiểm tra được"),
    }
}

async fn install_update(State(app): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Res {
    auth_here(&app, &headers, addr)?;
    match tokio::task::spawn_blocking(move || app.install_update()).await {
        Ok(Ok(())) => ok(),
        Ok(Err(msg)) => err(StatusCode::BAD_GATEWAY, &msg),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Không cập nhật được"),
    }
}

async fn wake(State(app): S, headers: HeaderMap, Path(id): Path<String>) -> Res {
    auth(&app, &headers)?;
    let Some(macs) = app.known_macs(&id) else {
        return err(StatusCode::NOT_FOUND, "Không còn nhớ máy này");
    };
    let sent = tokio::task::spawn_blocking(move || send_wake(&macs)).await;
    if !matches!(sent, Ok(Ok(()))) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Không gửi được tín hiệu bật máy");
    }
    ok()
}

#[derive(Deserialize)]
struct RenameReq {
    name: String,
}

async fn rename(State(app): S, headers: HeaderMap, Json(r): Json<RenameReq>) -> Res {
    let d = auth(&app, &headers)?;
    if !app.rename(&d.id, &r.name) {
        return err(StatusCode::BAD_REQUEST, "Tên không được để trống");
    }
    ok()
}

async fn delete_device(State(app): S, headers: HeaderMap, Path(id): Path<String>) -> Res {
    auth_host(&app, &headers)?;
    if !app.remove_device(&id) {
        return err(StatusCode::NOT_FOUND, "Không tìm thấy thiết bị");
    }
    ok()
}

async fn new_pin(State(app): S, headers: HeaderMap) -> Res {
    auth_host(&app, &headers)?;
    app.rotate_pin();
    ok()
}

#[derive(Deserialize)]
struct QrReq {
    ip: String,
}

async fn qr(State(app): S, headers: HeaderMap, Query(q): Query<QrReq>) -> Res<Response> {
    auth_host(&app, &headers)?;
    let Some(ip) = app.addrs().into_iter().find(|a| a.to_string() == q.ip) else {
        return err(StatusCode::NOT_FOUND, "Địa chỉ không còn dùng được");
    };
    // Mã nằm sau dấu # nên trình duyệt không gửi nó lên mạng khi mở trang.
    let url = format!("http://{ip}:{}/#p={}", app.cfg.port, app.lock().pin);
    let Ok(code) = qrcode::QrCode::new(url) else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Không tạo được mã QR");
    };
    let svg = code.render::<qrcode::render::svg::Color>().min_dimensions(240, 240).build();
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response())
}

#[derive(Deserialize)]
struct Show {
    admin: String,
}

/// Bản Wool-Fi mở sau báo cho bản đang chạy hiện cửa sổ.
async fn show(State(app): S, ConnectInfo(addr): ConnectInfo<SocketAddr>, Json(r): Json<Show>) -> Res {
    if !addr.ip().is_loopback() || r.admin != app.admin {
        return err(StatusCode::FORBIDDEN, "Chỉ mở được từ chính máy này");
    }
    app.show.notify_one();
    ok()
}

async fn open_folder(
    State(app): S,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Res {
    let d = auth(&app, &headers)?;
    // Đang điều khiển máy này thì đằng nào cũng tự mở được.
    if !(d.host && addr.ip().is_loopback()) && !(d.perms.mouse && app.controlling(&d.id)) {
        return err(StatusCode::FORBIDDEN, "Chỉ mở được thư mục khi đang điều khiển máy đó");
    }
    let prog = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(prog).arg(&app.cfg.files_dir).spawn().map_err(io_err)?;
    ok()
}

// ---------- WebSocket ----------

async fn ws(State(app): S, headers: HeaderMap, up: WebSocketUpgrade) -> Res<Response> {
    let d = auth(&app, &headers)?;
    Ok(up.max_message_size(4096).on_upgrade(move |s| ws_loop(app, d.id, s)))
}

async fn ws_loop(app: Arc<App>, device: String, mut socket: WebSocket) {
    let Some((conn, mut rx)) = app.connect(&device) else { return };
    let mut tick = tokio::time::interval(Duration::from_secs(12));
    let mut last = Instant::now();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                let Some(msg) = msg else {
                    let _ = socket
                        .send(Message::Close(Some(CloseFrame { code: 4001, reason: "".into() })))
                        .await;
                    break;
                };
                let send = socket.send(Message::Text(msg.into()));
                if !matches!(tokio::time::timeout(Duration::from_secs(20), send).await, Ok(Ok(()))) {
                    break;
                }
            }
            got = socket.recv() => match got {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => last = Instant::now(),
            },
            _ = tick.tick() => {
                // Phía trình duyệt trả lời "pong"; im lặng quá lâu nghĩa là đã rời mạng.
                if last.elapsed() > Duration::from_secs(40) {
                    break;
                }
                let ping = socket.send(Message::Text(r#"{"type":"ping"}"#.into()));
                if !matches!(tokio::time::timeout(Duration::from_secs(20), ping).await, Ok(Ok(()))) {
                    break;
                }
            }
        }
    }
    app.disconnect(conn);
}

// ---------- Điều khiển từ xa ----------

async fn remote_ws(State(app): S, headers: HeaderMap, up: WebSocketUpgrade) -> Res<Response> {
    let d = auth(&app, &headers)?;
    Ok(up.max_message_size(2 << 20).on_upgrade(move |s| crate::remote::session(app, d, s)))
}

async fn remote_ping(State(app): S, headers: HeaderMap) -> Res {
    auth_host(&app, &headers)?;
    if !app.remote_call() {
        return err(StatusCode::CONFLICT, "Không có ai đang điều khiển máy này");
    }
    ok()
}

async fn remote_stop(State(app): S, headers: HeaderMap) -> Res {
    auth_host(&app, &headers)?;
    app.remote_stop();
    ok()
}

#[derive(Deserialize)]
struct ControlReq {
    allow: bool,
}

async fn set_control(
    State(app): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(r): Json<ControlReq>,
) -> Res {
    auth_host(&app, &headers)?;
    if !app.set_control(&id, r.allow) {
        return err(StatusCode::NOT_FOUND, "Không tìm thấy thiết bị");
    }
    ok()
}

async fn set_perms(
    State(app): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(r): Json<PermsChange>,
) -> Res {
    auth_host(&app, &headers)?;
    match app.set_perms(&id, r) {
        Ok(()) => ok(),
        Err(msg) => err(StatusCode::FORBIDDEN, msg),
    }
}

// ---------- Tin nhắn ----------

#[derive(Deserialize)]
struct TextReq {
    cid: String,
    to: Option<String>,
    text: String,
}

fn check_target(app: &App, cid: &str, to: &Option<String>) -> Res<()> {
    if cid.is_empty() || cid.len() > 64 {
        return err(StatusCode::BAD_REQUEST, "Yêu cầu không hợp lệ");
    }
    if !app.recipient_ok(to) {
        return err(StatusCode::NOT_FOUND, "Thiết bị nhận không còn trong danh sách");
    }
    Ok(())
}

async fn send_text(State(app): S, headers: HeaderMap, Json(r): Json<TextReq>) -> Res {
    let d = auth(&app, &headers)?;
    check_target(&app, &r.cid, &r.to)?;
    if r.text.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "Nội dung trống");
    }
    if r.text.len() > 200_000 {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "Nội dung quá dài, hãy gửi dưới dạng file");
    }
    app.add_item(&d.id, r.to, r.cid, Some(r.text), None);
    ok()
}

async fn delete_item(State(app): S, headers: HeaderMap, Path(id): Path<String>) -> Res {
    let d = auth(&app, &headers)?;
    let Some(item) = app.find_item(&id, &d.id) else {
        return err(StatusCode::NOT_FOUND, "Mục này đã được xoá");
    };
    if item.from != d.id && !d.host {
        return err(StatusCode::FORBIDDEN, "Bạn chỉ xoá được mục do mình gửi");
    }
    app.delete_item(&item).map_err(io_err)?;
    ok()
}

// ---------- Gửi file (chia khối, nối tiếp được khi rớt mạng) ----------

#[derive(Deserialize)]
struct UploadReq {
    cid: String,
    to: Option<String>,
    name: String,
    size: u64,
    #[serde(default)]
    mime: String,
}

fn may_send(d: &Device) -> Res<()> {
    if !d.host && !d.perms.files {
        return err(StatusCode::FORBIDDEN, "Máy đó đang tắt quyền gửi file của thiết bị này");
    }
    Ok(())
}

async fn upload_start(State(app): S, headers: HeaderMap, Json(r): Json<UploadReq>) -> Res {
    let d = auth(&app, &headers)?;
    may_send(&d)?;
    check_target(&app, &r.cid, &r.to)?;
    // Hỏi lại cùng một cid thì trả về lần gửi đang dở.
    {
        let ups = app.uploads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((id, u)) = ups.iter().find(|(_, u)| u.from == d.id && u.cid == r.cid) {
            return Ok(Json(status_json(id, u)));
        }
    }
    let id = random_id();
    let part = app.cfg.files_dir.join(".dang-nhan").join(&id);
    let file = tokio::fs::File::create(&part).await.map_err(io_err)?;
    let mime_ok = r.mime.len() <= 100 && r.mime.bytes().all(|b| b.is_ascii_graphic());
    let up = Arc::new(Upload {
        from: d.id,
        to: r.to,
        cid: r.cid,
        name: safe_filename(&r.name),
        mime: if mime_ok { r.mime.to_ascii_lowercase() } else { String::new() },
        size: r.size,
        part,
        offset: AtomicU64::new(0),
        touched: AtomicU64::new(now_ms()),
        done: AtomicBool::new(false),
        file: tokio::sync::Mutex::new(Some(file)),
    });
    if up.size == 0 {
        drop(up.file.lock().await.take());
        app.finish_upload(&up).map_err(io_err)?;
    }
    let json = status_json(&id, &up);
    app.uploads.lock().unwrap_or_else(|e| e.into_inner()).insert(id, up);
    Ok(Json(json))
}

fn status_json(id: &str, u: &Upload) -> Value {
    json!({
        "id": id,
        "offset": u.offset.load(Ordering::SeqCst),
        "done": u.done.load(Ordering::SeqCst),
    })
}

fn find_upload(app: &App, id: &str, device: &str) -> Res<Arc<Upload>> {
    let ups = app.uploads.lock().unwrap_or_else(|e| e.into_inner());
    match ups.get(id) {
        Some(u) if u.from == device => Ok(u.clone()),
        _ => err(StatusCode::NOT_FOUND, "Lần gửi này không còn, hãy gửi lại file"),
    }
}

async fn upload_status(State(app): S, headers: HeaderMap, Path(id): Path<String>) -> Res {
    let d = auth(&app, &headers)?;
    Ok(Json(status_json(&id, &*find_upload(&app, &id, &d.id)?)))
}

#[derive(Deserialize)]
struct ChunkReq {
    offset: u64,
}

async fn upload_chunk(
    State(app): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<ChunkReq>,
    body: Body,
) -> Res {
    let d = auth(&app, &headers)?;
    may_send(&d)?;
    let up = find_upload(&app, &id, &d.id)?;
    // Đang gửi file cũng là đang dùng, đừng tự ngắt.
    app.remote_used(&d.id);
    if up.done.load(Ordering::SeqCst) {
        return Ok(Json(status_json(&id, &up)));
    }
    let Ok(mut slot) = up.file.try_lock() else {
        return err(StatusCode::CONFLICT, "Khối trước đang được ghi");
    };
    let mut offset = up.offset.load(Ordering::SeqCst);
    if q.offset != offset {
        return err(StatusCode::CONFLICT, "Sai vị trí, cần đồng bộ lại");
    }
    // Từ chối khối quá lớn trước khi ghi, để phần đã nhận không bị lẫn dữ liệu sai.
    let len = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if len.is_some_and(|n| n > up.size - offset) {
        return err(StatusCode::BAD_REQUEST, "File đã thay đổi trong lúc gửi");
    }
    let Some(file) = slot.as_mut() else {
        return err(StatusCode::CONFLICT, "File đã đóng");
    };
    // Lần trước có thể đứt giữa chừng: quay về đúng chỗ đã xác nhận.
    file.seek(SeekFrom::Start(offset)).await.map_err(io_err)?;

    let mut stream = body.into_data_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
    loop {
        let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await;
        let (data, end, broken) = match next {
            Ok(Some(Ok(b))) => (Some(b), false, false),
            Ok(None) => (None, true, false),
            _ => (None, true, true),
        };
        if let Some(b) = data {
            if offset + (buf.len() + b.len()) as u64 > up.size {
                return err(StatusCode::BAD_REQUEST, "File đã thay đổi trong lúc gửi");
            }
            buf.extend_from_slice(&b);
        }
        if buf.len() >= 1 << 20 || (end && !buf.is_empty()) {
            file.write_all(&buf).await.map_err(io_err)?;
            file.flush().await.map_err(io_err)?;
            offset += buf.len() as u64;
            buf.clear();
            up.offset.store(offset, Ordering::SeqCst);
            up.touched.store(now_ms(), Ordering::SeqCst);
        }
        if broken {
            return err(StatusCode::REQUEST_TIMEOUT, "Kết nối bị gián đoạn");
        }
        if end {
            break;
        }
    }
    if offset == up.size {
        // Đóng file hẳn trước khi đổi tên (Windows yêu cầu).
        if let Some(f) = slot.take() {
            drop(f.into_std().await);
        }
        if let Err(e) = app.finish_upload(&up) {
            *slot = tokio::fs::OpenOptions::new().write(true).open(&up.part).await.ok();
            return Err(io_err(e));
        }
    }
    Ok(Json(status_json(&id, &up)))
}

async fn upload_cancel(State(app): S, headers: HeaderMap, Path(id): Path<String>) -> Res {
    let d = auth(&app, &headers)?;
    let up = find_upload(&app, &id, &d.id)?;
    app.uploads.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    // Chờ khối đang ghi (nếu có) dừng rồi mới xoá.
    drop(up.file.lock().await.take());
    if !up.done.load(Ordering::SeqCst) {
        let _ = tokio::fs::remove_file(&up.part).await;
    }
    ok()
}

// ---------- Tải file ----------

#[derive(Deserialize)]
struct DownloadReq {
    dl: Option<u8>,
}

/// Chỉ các loại không chạy được mã mới cho xem trực tiếp trong trình duyệt.
fn previewable(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" | "image/bmp")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
}

async fn download(
    State(app): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<DownloadReq>,
) -> Res<Response> {
    let d = auth(&app, &headers)?;
    let Some(info) = app.find_item(&id, &d.id).and_then(|i| i.file) else {
        return err(StatusCode::NOT_FOUND, "Không tìm thấy file");
    };
    let Ok(mut file) = tokio::fs::File::open(app.cfg.files_dir.join(&info.stored)).await else {
        return err(StatusCode::NOT_FOUND, "File đã bị xoá hoặc chuyển đi trên máy chủ");
    };
    let size = file.metadata().await.map_err(io_err)?.len();
    let etag = format!("\"{id}-{size}\"");
    let mut range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    if headers.get(header::IF_RANGE).is_some_and(|v| v.as_bytes() != etag.as_bytes()) {
        range_header = None;
    }
    let Ok(range) = parse_range(range_header, size) else {
        return Ok((
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{size}"))],
        )
            .into_response());
    };
    let (start, len) = range.map_or((0, size), |(a, b)| (a, b - a + 1));
    if start > 0 {
        file.seek(SeekFrom::Start(start)).await.map_err(io_err)?;
    }
    let inline = q.dl.is_none() && previewable(&info.mime);
    let mut res = Response::builder()
        .status(if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "private, max-age=86400")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox")
        .header(
            header::CONTENT_TYPE,
            if previewable(&info.mime) { info.mime.as_str() } else { "application/octet-stream" },
        )
        .header(
            header::CONTENT_DISPOSITION,
            format!(
                "{}; filename*=UTF-8''{}",
                if inline { "inline" } else { "attachment" },
                utf8_percent_encode(&info.name, NON_ALPHANUMERIC)
            ),
        );
    if let Some((a, b)) = range {
        res = res.header(header::CONTENT_RANGE, format!("bytes {a}-{b}/{size}"));
    }
    let stream = ReaderStream::with_capacity(file.take(len), 256 * 1024);
    match res.body(Body::from_stream(stream)) {
        Ok(r) => Ok(r),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Không tạo được phản hồi"),
    }
}
