//! Chạy máy chủ thật trên cổng ngẫu nhiên và giả lập nhiều thiết bị qua HTTP/WebSocket.
use futures_util::{SinkExt, StreamExt};
use ketnoi::state::{App, Config};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

struct Hub {
    app: Arc<App>,
    base: String,
    dir: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

async fn hub_in(dir: PathBuf) -> Hub {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let app = Arc::new(
        App::load(Config {
            name: "May chu".into(),
            port,
            data_dir: dir.join("data"),
            files_dir: dir.join("files"),
            allow_public: false,
            ask: |name| name == "Duoc phep",
            banner: false,
        })
        .unwrap(),
    );
    let a = app.clone();
    let task = tokio::spawn(async move { ketnoi::serve(a, l).await.unwrap() });
    Hub { app, base: format!("http://127.0.0.1:{port}"), dir, task }
}

async fn hub() -> Hub {
    hub_in(std::env::temp_dir().join(format!("ketnoi-test-{}", ketnoi::util::random_id()))).await
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct Dev {
    http: Client,
    base: String,
    cookie: String,
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Hub {
    async fn join(&self, body: Value) -> Dev {
        let http = Client::new();
        let r = http.post(format!("{}/api/pair", self.base)).json(&body).send().await.unwrap();
        assert_eq!(r.status(), 200);
        let c = r.headers()["set-cookie"].to_str().unwrap().to_string();
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict"));
        Dev { http, base: self.base.clone(), cookie: c.split(';').next().unwrap().into() }
    }
    async fn phone(&self, name: &str) -> Dev {
        let pin = self.app.lock().pin.clone();
        self.join(json!({"pin": pin, "name": name, "kind": "phone"})).await
    }
    async fn host(&self) -> Dev {
        self.join(json!({"admin": self.app.admin})).await
    }
}

impl Dev {
    fn req(&self, m: &str, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(m.parse().unwrap(), format!("{}{path}", self.base))
            .header("cookie", &self.cookie)
    }
    async fn ws(&self) -> (Ws, Value) {
        let mut r = format!("{}/api/ws", self.base.replace("http", "ws")).into_client_request().unwrap();
        r.headers_mut().insert("cookie", self.cookie.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(r).await.unwrap();
        let init = wait(&mut ws, "init").await;
        (ws, init)
    }
    async fn text(&self, cid: &str, to: Value, text: &str) -> StatusCode {
        let body = json!({"cid": cid, "to": to, "text": text});
        self.req("POST", "/api/text").json(&body).send().await.unwrap().status()
    }
    async fn start(&self, cid: &str, to: Value, name: &str, size: usize, mime: &str) -> Value {
        let body = json!({"cid": cid, "to": to, "name": name, "size": size, "mime": mime});
        self.req("POST", "/api/upload").json(&body).send().await.unwrap().json().await.unwrap()
    }
    async fn put(&self, id: &str, offset: usize, data: Vec<u8>) -> (StatusCode, Value) {
        let r = self
            .req("PUT", &format!("/api/upload/{id}?offset={offset}"))
            .body(data)
            .send()
            .await;
        // Máy chủ từ chối khi chưa đọc hết khối thì kết nối có thể bị cắt trước khi có trả lời.
        match r {
            Ok(r) => (r.status(), r.json().await.unwrap_or_default()),
            Err(_) => (StatusCode::REQUEST_TIMEOUT, Value::Null),
        }
    }
}

async fn wait(ws: &mut Ws, kind: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await.expect("ws đóng").unwrap() {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == kind {
                        return v;
                    }
                }
                Message::Close(_) => panic!("ws đóng"),
                _ => {}
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("không nhận được {kind}"))
}

fn blob(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 + i / 251) as u8).collect()
}

#[tokio::test]
async fn khong_ghep_noi_thi_khong_vao_duoc() {
    let h = hub().await;
    let c = Client::new();
    for p in ["/api/ws", "/api/file/x", "/api/qr?ip=1.1.1.1", "/api/upload/x"] {
        let r = c.get(format!("{}{p}", h.base)).send().await.unwrap();
        assert!(r.status().is_client_error(), "{p}");
    }
    let r = c.post(format!("{}/api/text", h.base)).json(&json!({"cid":"1","text":"x"})).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = c.post(format!("{}/api/pair", h.base)).json(&json!({"admin":"sai"})).send().await.unwrap();
    assert_eq!(r.status(), 403);
}

#[tokio::test]
async fn do_ma_bi_khoa() {
    let h = hub().await;
    let c = Client::new();
    let mut last = 0;
    for _ in 0..6 {
        let r = c.post(format!("{}/api/pair", h.base)).json(&json!({"pin":"xxxxxx"})).send().await.unwrap();
        last = r.status().as_u16();
    }
    assert_eq!(last, 429);
    // Đang bị khoá thì mã đúng cũng không vào được.
    let pin = h.app.lock().pin.clone();
    let r = c.post(format!("{}/api/pair", h.base)).json(&json!({"pin": pin})).send().await.unwrap();
    assert_eq!(r.status(), 429);
}

#[tokio::test]
async fn trang_web_la_bi_chan() {
    let h = hub().await;
    let d = h.phone("A").await;
    let body = json!({"cid":"1","text":"x"});
    let r = d.req("POST", "/api/text").header("origin", "http://evil.example").json(&body).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = d.req("POST", "/api/text").header("origin", &h.base).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn nhan_tin_chung_rieng_va_khong_trung() {
    let h = hub().await;
    let (a, b, c) = (h.phone("A").await, h.phone("B").await, h.phone("C").await);
    let (mut wa, _) = a.ws().await;
    let (mut wb, ib) = b.ws().await;
    let (mut wc, _) = c.ws().await;
    assert!(ib["hub"].is_null(), "điện thoại không được thấy mã ghép nối");

    assert_eq!(a.text("m1", Value::Null, "xin chào").await, 200);
    assert_eq!(a.text("m1", Value::Null, "xin chào").await, 200);
    for w in [&mut wa, &mut wb, &mut wc] {
        assert_eq!(wait(w, "item").await["item"]["text"], "xin chào");
    }
    let to_b = ib["me"].clone();
    assert_eq!(a.text("m2", to_b, "bí mật").await, 200);
    assert_eq!(a.text("m3", Value::Null, "cuối").await, 200);
    assert_eq!(wait(&mut wb, "item").await["item"]["text"], "bí mật", "m1 không bị trùng");
    assert_eq!(wait(&mut wc, "item").await["item"]["text"], "cuối", "C không thấy tin riêng");
    assert_eq!(a.text("m4", json!("khong-co"), "x").await, 404);
    let (_, ic) = c.ws().await;
    assert_eq!(ic["items"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn gui_file_dut_quang_roi_noi_tiep() {
    let h = hub().await;
    let (a, b) = (h.phone("A").await, h.phone("B").await);
    let (mut wb, _) = b.ws().await;
    let data = blob(5_300_000);
    let st = a.start("f1", Value::Null, "../phim hè.mp4", data.len(), "video/mp4").await;
    let id = st["id"].as_str().unwrap().to_string();
    assert_eq!(a.put(&id, 0, data[..2_000_000].to_vec()).await.1["offset"], 2_000_000);
    assert_eq!(a.put(&id, 0, data[..10].to_vec()).await.0, 409, "sai vị trí");
    assert_eq!(b.put(&id, 2_000_000, vec![1]).await.0, 404, "máy khác không chen vào được");
    assert_ne!(a.put(&id, 2_000_000, vec![0; 4_000_000]).await.0, 200, "quá dung lượng");

    // Đứt giữa chừng: khai 3 MB nhưng chỉ gửi 1,5 MB (dữ liệu đúng) rồi ngắt.
    {
        use tokio::io::AsyncWriteExt;
        let host = h.base.trim_start_matches("http://");
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        let off = a.req("GET", &format!("/api/upload/{id}")).send().await.unwrap().json::<Value>().await.unwrap()
            ["offset"].as_u64().unwrap() as usize;
        assert_eq!(off, 2_000_000, "khối bị từ chối không được làm hỏng vị trí");
        let head = format!("PUT /api/upload/{id}?offset={off} HTTP/1.1\r\nHost: {host}\r\nCookie: {}\r\nContent-Length: 3000000\r\n\r\n", a.cookie);
        s.write_all(head.as_bytes()).await.unwrap();
        s.write_all(&data[off..off + 1_500_000]).await.unwrap();
        s.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let mut off = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let s: Value = a.req("GET", &format!("/api/upload/{id}")).send().await.unwrap().json().await.unwrap();
        off = s["offset"].as_u64().unwrap() as usize;
        let (code, v) = a.put(&id, off, data[off..].to_vec()).await;
        if code == 200 {
            assert_eq!(v["done"], true);
            break;
        }
    }
    assert!(off > 2_000_000, "phải giữ được phần đã nhận, off={off}");

    let item = wait(&mut wb, "item").await["item"].clone();
    assert_eq!(item["file"]["name"], "phim hè.mp4");
    assert!(item["file"].get("stored").is_none());
    let path = format!("/api/file/{}", item["id"].as_str().unwrap());
    let r = b.req("GET", &path).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "video/mp4");
    assert!(r.bytes().await.unwrap() == data, "nội dung phải giống hệt");
    let r = b.req("GET", &path).header("range", "bytes=100-199").send().await.unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.bytes().await.unwrap(), data[100..200]);
    assert!(h.dir.join("files/phim hè.mp4").is_file());
}

#[tokio::test]
async fn file_rieng_tu_trung_ten_va_nguy_hiem() {
    let h = hub().await;
    let (a, b, c) = (h.phone("A").await, h.phone("B").await, h.phone("C").await);
    let (mut wb, ib) = b.ws().await;
    let mut ids = vec![];
    for cid in ["1", "2"] {
        let st = a.start(cid, ib["me"].clone(), "x.html", 3, "text/html").await;
        assert_eq!(a.put(st["id"].as_str().unwrap(), 0, b"<b>".to_vec()).await.1["done"], true);
        ids.push(wait(&mut wb, "item").await["item"]["id"].as_str().unwrap().to_string());
    }
    assert!(h.dir.join("files/x.html").is_file() && h.dir.join("files/x (1).html").is_file());
    let path = format!("/api/file/{}", ids[0]);
    assert_eq!(c.req("GET", &path).send().await.unwrap().status(), 404, "C không được tải file riêng");
    let r = b.req("GET", &path).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
    assert!(r.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
    // Người nhận không xoá được, người gửi xoá được.
    let item = format!("/api/item/{}", ids[0]);
    assert_eq!(b.req("DELETE", &item).send().await.unwrap().status(), 403);
    assert_eq!(a.req("DELETE", &item).send().await.unwrap().status(), 200);
    assert!(!h.dir.join("files/x.html").exists());
    // File rỗng hoàn tất ngay.
    assert_eq!(a.start("0", Value::Null, "rong.txt", 0, "").await["done"], true);
}

#[tokio::test]
async fn huy_gui_xoa_file_tam() {
    let h = hub().await;
    let a = h.phone("A").await;
    let st = a.start("1", Value::Null, "a.bin", 100, "").await;
    let id = st["id"].as_str().unwrap();
    a.put(id, 0, vec![1; 50]).await;
    let part = h.dir.join("files/.dang-nhan").join(id);
    assert!(part.exists());
    assert_eq!(a.req("DELETE", &format!("/api/upload/{id}")).send().await.unwrap().status(), 200);
    assert!(!part.exists());
}

#[tokio::test]
async fn may_chu_go_thiet_bi() {
    let h = hub().await;
    let (host, a) = (h.host().await, h.phone("A").await);
    let (_wh, ih) = host.ws().await;
    assert_eq!(ih["hub"]["pin"].as_str().unwrap().len(), 6);
    let (mut wa, ia) = a.ws().await;
    let path = format!("/api/device/{}", ia["me"].as_str().unwrap());
    assert_eq!(a.req("DELETE", &path).send().await.unwrap().status(), 403);
    assert_eq!(host.req("DELETE", &path).send().await.unwrap().status(), 200);
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(m)) = wa.next().await {
            if m.is_close() {
                break;
            }
        }
    });
    closed.await.expect("phải bị ngắt");
    assert_eq!(a.text("1", Value::Null, "x").await, 401);
}

#[tokio::test]
async fn chi_may_chu_moi_cap_nhat_duoc() {
    let h = hub().await;
    let (host, a) = (h.host().await, h.phone("A").await);
    for path in ["/api/update", "/api/update/check"] {
        assert_eq!(a.req("POST", path).send().await.unwrap().status(), 403);
        // Qua Tailscale thì không còn là ngồi trước máy.
        let r = host.req("POST", path).header("x-forwarded-for", "100.64.0.9").send().await.unwrap();
        assert_eq!(r.status(), 403);
    }
    let (_w, init) = host.ws().await;
    assert_eq!(init["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(init["hub"]["newer"], Value::Null);
}

#[tokio::test]
async fn khoi_dong_lai_van_nho() {
    let h = hub().await;
    let mut a = h.phone("A").await;
    a.text("1", Value::Null, "còn đây").await;
    h.app.save();
    let dir = h.dir.clone();
    drop(h);
    let h2 = hub_in(dir).await;
    a.base = h2.base.clone();
    let (_w, init) = a.ws().await;
    assert_eq!(init["items"][0]["text"], "còn đây");
}

/// Mở phiên điều khiển và đọc tới gói đầu tiên có ý nghĩa. Không gửi chuột hay phím.
#[cfg(windows)]
async fn remote(d: &Dev) -> (Ws, Value) {
    let mut r = format!("{}/api/remote", d.base.replace("http", "ws")).into_client_request().unwrap();
    r.headers_mut().insert("cookie", d.cookie.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(r).await.unwrap();
    let v = remote_text(&mut ws).await;
    (ws, v)
}

#[cfg(windows)]
async fn remote_text(ws: &mut Ws) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Message::Text(t) = ws.next().await.expect("đóng").unwrap() {
                let v: Value = serde_json::from_str(&t).unwrap();
                if !matches!(v["t"].as_str(), Some("cur" | "perm" | "busy")) {
                    return v;
                }
            }
        }
    })
    .await
    .unwrap()
}

#[cfg(windows)]
#[tokio::test]
async fn dieu_khien_phai_duoc_phep() {
    let h = hub().await;
    let (host, a, b) = (h.host().await, h.phone("La").await, h.phone("Duoc phep").await);
    assert!(Client::new().get(format!("{}/api/remote", h.base)).send().await.unwrap().status().is_client_error());

    // Người dùng từ chối, và hỏi lại ngay thì bị chặn.
    let (mut w, v) = remote(&a).await;
    assert_eq!(v["t"], "wait");
    assert_eq!(remote_text(&mut w).await["t"], "deny");
    assert_eq!(remote(&a).await.1["t"], "deny");

    // Người dùng đồng ý; lúc đó máy khác không chen vào được.
    let (mut wb, v) = remote(&b).await;
    assert_eq!(v["t"], "wait");
    let v = remote_text(&mut wb).await;
    assert!(v["t"] == "start" || v["t"] == "lock", "{v}");
    assert_eq!(remote(&a).await.1["t"], "deny");
    let (_hw, init) = host.ws().await;
    assert_eq!(init["hub"]["controller"], "Duoc phep");

    // Máy chủ gọi được bên điều khiển; bên điều khiển không tự gọi mình được.
    assert_eq!(b.req("POST", "/api/remote/ping").send().await.unwrap().status(), 403);
    assert_eq!(host.req("POST", "/api/remote/ping").send().await.unwrap().status(), 200);
    while remote_text(&mut wb).await["t"] != "call" {}

    // Chỉ máy chủ được ngắt và cấp quyền.
    assert_eq!(b.req("DELETE", "/api/remote").send().await.unwrap().status(), 403);
    let (_aw, ia) = a.ws().await;
    let path = format!("/api/device/{}/control", ia["me"].as_str().unwrap());
    assert_eq!(a.req("POST", &path).json(&json!({"allow": true})).send().await.unwrap().status(), 403);
    assert_eq!(host.req("DELETE", "/api/remote").send().await.unwrap().status(), 200);
    assert_eq!(remote_text(&mut wb).await["t"], "end");
    drop(wb);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(host.req("POST", "/api/remote/ping").send().await.unwrap().status(), 409);

    // Được cấp quyền lâu dài thì vào thẳng, bị gỡ thì đứt ngay.
    assert_eq!(host.req("POST", &path).json(&json!({"allow": true})).send().await.unwrap().status(), 200);
    let (mut wa, v) = remote(&a).await;
    assert!(v["t"] == "start" || v["t"] == "lock", "{v}");
    let dev = path.trim_end_matches("/control");
    assert_eq!(host.req("DELETE", dev).send().await.unwrap().status(), 200);
    assert_eq!(remote_text(&mut wa).await["t"], "end");
}

/// Đọc tới khi gặp gói quyền.
#[cfg(windows)]
async fn next_perm(ws: &mut Ws) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Message::Text(t) = ws.next().await.expect("đóng").unwrap() {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["t"] == "perm" {
                    return v;
                }
            }
        }
    })
    .await
    .unwrap()
}

#[cfg(windows)]
#[tokio::test]
async fn bat_tat_quyen_cua_thiet_bi() {
    let h = hub().await;
    let (host, a) = (h.host().await, h.phone("Duoc phep").await);
    let (_aw, ia) = a.ws().await;
    let path = format!("/api/device/{}/perms", ia["me"].as_str().unwrap());
    let set = |d: &Dev, v: Value| d.req("POST", &path).json(&v).send();
    assert_eq!(set(&a, json!({"files": true})).await.unwrap().status(), 403, "không tự cấp quyền được");

    // Đổi trước khi vào, rồi đổi tiếp lúc đang điều khiển.
    assert_eq!(set(&host, json!({"mouse": false})).await.unwrap().status(), 200);
    let (mut w, _) = remote(&a).await;
    let v = next_perm(&mut w).await;
    assert_eq!((&v["mouse"], &v["keys"], &v["sound"]), (&json!(false), &json!(true), &json!(true)));
    assert_eq!(a.req("POST", "/api/open-folder").send().await.unwrap().status(), 403);
    assert_eq!(set(&host, json!({"keys": false, "files": false})).await.unwrap().status(), 200);
    let v = next_perm(&mut w).await;
    assert_eq!((&v["mouse"], &v["keys"], &v["files"]), (&json!(false), &json!(false), &json!(false)));

    let body = json!({"cid": "1", "to": null, "name": "a.txt", "size": 3, "mime": ""});
    let up = || a.req("POST", "/api/upload").json(&body).send();
    assert_eq!(up().await.unwrap().status(), 403);
    w.send(Message::Text(r#"{"t":"bye"}"#.into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(set(&host, json!({"files": true})).await.unwrap().status(), 200);
    assert_eq!(up().await.unwrap().status(), 200);

    // Khởi động lại vẫn nhớ.
    h.app.save();
    let saved = std::fs::read_to_string(h.dir.join("data/state.json")).unwrap();
    assert!(saved.contains(r#""mouse":false,"keys":false,"clip":true,"files":true"#), "{saved}");
}

#[cfg(windows)]
#[tokio::test]
async fn chinh_so_phut_tu_ngat() {
    let h = hub().await;
    let (host, a) = (h.host().await, h.phone("Duoc phep").await);
    let set = |d: &Dev, n: u32| d.req("POST", "/api/settings").json(&json!({"idle": n})).send();
    let (_w, init) = host.ws().await;
    assert_eq!(init["hub"]["idle"], 30, "mặc định 30 phút");
    assert_eq!(set(&a, 5).await.unwrap().status(), 403);
    assert_eq!(set(&host, 1441).await.unwrap().status(), 400);
    assert_eq!(set(&host, 0).await.unwrap().status(), 200);
    let (_r, _) = remote(&a).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_w, init) = host.ws().await;
    assert_eq!((&init["hub"]["idle"], &init["hub"]["controller"]), (&json!(0), &json!("Duoc phep")));
    // Khởi động lại vẫn nhớ, kể cả số 0.
    h.app.save();
    let saved = std::fs::read_to_string(h.dir.join("data/state.json")).unwrap();
    assert!(saved.contains(r#""idle":0"#), "{saved}");
}

#[cfg(windows)]
#[tokio::test]
async fn mat_khau_co_dinh() {
    let h = hub().await;
    let (host, a) = (h.host().await, h.phone("La").await);
    let set = |d: &Dev, p: &str| d.req("POST", "/api/password").json(&json!({"password": p})).send();
    let unlock = |d: &Dev, p: &str, keep: bool| {
        d.req("POST", "/api/unlock").json(&json!({"password": p, "remember": keep})).send()
    };
    assert_eq!(set(&a, "mat khau dai").await.unwrap().status(), 403);
    assert_eq!(set(&host, "ngan").await.unwrap().status(), 400);
    assert_eq!(unlock(&a, "", true).await.unwrap().status(), 401, "chưa đặt mật khẩu thì không mở được");
    assert_eq!(set(&host, "mật khẩu dài").await.unwrap().status(), 200);
    h.app.save();
    let saved = std::fs::read_to_string(h.dir.join("data/state.json")).unwrap();
    assert!(saved.contains("$argon2") && !saved.contains("mật khẩu dài"));

    // Sai thì không vào được; đúng nhưng không ghi nhớ thì chỉ dùng một lần.
    assert_eq!(unlock(&a, "sai", true).await.unwrap().status(), 401);
    assert_eq!(unlock(&a, "mật khẩu dài", false).await.unwrap().status(), 200);
    let (mut w, v) = remote(&a).await;
    assert!(v["t"] == "start" || v["t"] == "lock", "{v}");
    w.send(Message::Text(r#"{"t":"bye"}"#.into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(remote(&a).await.1["t"], "wait");
    tokio::time::sleep(Duration::from_millis(400)).await;

    // Ghép nối bằng mật khẩu có ghi nhớ: vào thẳng, tới khi mật khẩu bị đổi.
    let b = h.join(json!({"password": "mật khẩu dài", "remember": true, "name": "B"})).await;
    let me = |d: &Dev| d.req("GET", "/api/me").send();
    let v: Value = me(&b).await.unwrap().json().await.unwrap();
    assert_eq!(v["can_control"], true);
    assert_eq!(set(&host, "mật khẩu mới").await.unwrap().status(), 200);
    let v: Value = me(&b).await.unwrap().json().await.unwrap();
    assert_eq!((&v["can_control"], &v["paired"]), (&json!(false), &json!(true)));

    // Dò mật khẩu bị khoá, kể cả thử song song.
    let tries = futures_util::future::join_all((0..12).map(|_| unlock(&a, "đoán mò", true))).await;
    let wrong = tries.into_iter().filter(|r| r.as_ref().unwrap().status() == 401).count();
    assert!(wrong <= 5, "{wrong}");
    assert_eq!(unlock(&a, "mật khẩu mới", true).await.unwrap().status(), 429);
}

#[cfg(windows)]
#[tokio::test]
async fn thu_hoi_quyen_thi_ngat_ngay() {
    let h = hub().await;
    let host = h.host().await;
    let set = |p: &str| host.req("POST", "/api/password").json(&json!({"password": p})).send();
    let can = |d: Dev| async move {
        d.req("GET", "/api/me").send().await.unwrap().json::<Value>().await.unwrap()["can_control"].clone()
    };
    assert_eq!(set("ế".repeat(100).as_str()).await.unwrap().status(), 200, "100 chữ có dấu vẫn hợp lệ");
    assert_eq!(set("mat khau 1").await.unwrap().status(), 200);

    // Đổi mật khẩu trong lúc đang bị điều khiển.
    let a = h.join(json!({"password": "mat khau 1", "remember": true, "name": "A"})).await;
    let (mut w, v) = remote(&a).await;
    assert!(v["t"] == "start" || v["t"] == "lock", "{v}");
    assert_eq!(set("mat khau 2").await.unwrap().status(), 200);
    assert_eq!(remote_text(&mut w).await["t"], "end");
    drop(w);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(can(a.clone()).await, false);

    // Tắt "Điều khiển không cần hỏi" trong lúc đang bị điều khiển.
    let b = h.phone("B").await;
    let (_bw, ib) = b.ws().await;
    let path = format!("/api/device/{}/control", ib["me"].as_str().unwrap());
    let allow = |on: bool| host.req("POST", &path).json(&json!({"allow": on})).send();
    assert_eq!(allow(true).await.unwrap().status(), 200);
    let (mut w, _) = remote(&b).await;
    assert_eq!(allow(false).await.unwrap().status(), 200);
    assert_eq!(remote_text(&mut w).await["t"], "end");
    drop(w);
    tokio::time::sleep(Duration::from_millis(400)).await;

    // Mật khẩu dùng một lần: rớt mạng thì được nối lại, không phải hỏi lại.
    let body = json!({"password": "mat khau 2", "remember": false});
    assert_eq!(a.req("POST", "/api/unlock").json(&body).send().await.unwrap().status(), 200);
    let (w, _) = remote(&a).await;
    assert_eq!(can(a.clone()).await, true);
    drop(w);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(can(a.clone()).await, true);
    let (_w, v) = remote(&a).await;
    assert!(v["t"] == "start" || v["t"] == "lock", "{v}");
}

#[tokio::test]
async fn cai_dat_va_bat_may_khac() {
    let h = hub().await;
    let (host, a) = (h.host().await, h.phone("A").await);
    let post = |d: &Dev, p: &str, b: Value| d.req("POST", p).json(&b).send();
    // Chỉ máy chủ đổi được cài đặt, và nó được nhớ qua lần khởi động sau.
    assert_eq!(post(&a, "/api/settings", json!({"awake": true})).await.unwrap().status(), 403);
    assert_eq!(post(&host, "/api/settings", json!({"awake": true})).await.unwrap().status(), 200);
    assert_eq!(post(&a, "/api/open-folder", json!({})).await.unwrap().status(), 403, "không điều khiển thì không mở được");

    // Máy từng thấy trong mạng mà nay vắng thì hiện để bật; địa chỉ sai bị bỏ qua.
    let ip = "192.168.1.77".parse().unwrap();
    h.app.saw_peer("may-b".into(), "Máy B".into(), ip, 47800, vec!["02:00:00:00:00:01".into(), "bậy".into()]);
    h.app.saw_peer("may-c".into(), "Máy C".into(), ip, 47800, vec!["bậy".into()]);
    let (_w, init) = a.ws().await;
    assert_eq!(init["peers"].as_array().unwrap().len(), 2);
    assert_eq!(init["asleep"].as_array().unwrap().len(), 0);
    assert_eq!(post(&a, "/api/wake/khong-co", json!({})).await.unwrap().status(), 404);
    assert_eq!(h.app.known_macs("may-b").unwrap(), ["02:00:00:00:00:01"]);
    assert!(h.app.known_macs("may-c").is_none());
    h.app.save();
    let dir = h.dir.clone();
    drop(h);
    let h2 = hub_in(dir).await;
    assert!(h2.app.awake());
    let mut a = a;
    a.base = h2.base.clone();
    let (_w, init) = a.ws().await;
    assert_eq!(init["asleep"], json!([{"id": "may-b", "name": "Máy B"}]));
}

#[tokio::test]
async fn di_qua_tailscale() {
    let h = hub().await;
    let c = Client::new();
    // Máy khác thấy qua cả Wi-Fi lẫn Tailscale: gộp thành một, có đủ hai địa chỉ.
    h.app.saw_peer("b".into(), "B".into(), "192.168.1.9".parse().unwrap(), 47800, vec![]);
    h.app.saw_peer("b".into(), "B".into(), "100.64.0.9".parse().unwrap(), 47800, vec![]);
    h.app.saw_peer("c".into(), "C".into(), "100.64.0.10".parse().unwrap(), 47800, vec![]);
    let a = h.phone("A").await;
    let (_w, init) = a.ws().await;
    assert_eq!(init["peers"], json!([
        {"id": "b", "name": "B", "url": "http://192.168.1.9:47800/", "ts": "http://100.64.0.9:47800/"},
        {"id": "c", "name": "C", "url": "http://100.64.0.10:47800/", "ts": "http://100.64.0.10:47800/"},
    ]));

    // Qua `tailscale serve`: trang https được chấp nhận, trang lạ thì không.
    let host = h.base.trim_start_matches("http://");
    let text = |origin: String| a.req("POST", "/api/text").header("origin", origin).json(&json!({"cid": "1", "text": "x"})).send();
    assert_eq!(text(format!("https://{host}")).await.unwrap().status(), 200);
    assert_eq!(text("https://evil.example".into()).await.unwrap().status(), 403);

    // Thiết bị được chuyển tiếp không được coi là ngồi trước máy, và Internet thì bị chặn.
    let get = |k: &'static str, v: &'static str| c.get(format!("{}/api/me", h.base)).header(k, v).send();
    assert_eq!(get("x-forwarded-for", "100.64.0.7").await.unwrap().status(), 200);
    assert_eq!(get("x-forwarded-for", "8.8.8.8").await.unwrap().status(), 403);
    assert_eq!(get("tailscale-funnel-request", "?1").await.unwrap().status(), 403);
    let r = c.post(format!("{}/api/pair", h.base)).header("x-forwarded-for", "100.64.0.7")
        .json(&json!({"admin": h.app.admin})).send().await.unwrap();
    assert_eq!(r.status(), 403);
}
#[tokio::test]
async fn chi_may_nay_goi_duoc_cua_so() {
    let h = hub().await;
    let show = |admin: String| reqwest::Client::new().post(format!("{}/api/show", h.base)).json(&json!({"admin": admin})).send();
    assert_eq!(show("sai".into()).await.unwrap().status(), 403);
    assert_eq!(show(h.app.admin.clone()).await.unwrap().status(), 200);
    tokio::time::timeout(Duration::from_secs(1), h.app.show.notified()).await.expect("phải báo mở cửa sổ");
}

#[tokio::test]
async fn trang_khong_tro_toi_phan_tu_thieu() {
    // Mỗi $('id') trong mã phải có trong trang, mỗi biểu tượng phải có trong icons.svg.
    let h = hub().await;
    let get = |p: &str| {
        let url = format!("{}{p}", h.base);
        async { reqwest::get(url).await.unwrap().text().await.unwrap() }
    };
    let icons = get("/icons.svg").await;
    for (page, script) in [("/", "/app.js"), ("/remote", "/remote.js")] {
        let (html, js) = (get(page).await, get(script).await);
        for id in js.split("$('").skip(1).filter_map(|s| s.split("')").next()) {
            // Bỏ qua chỗ ghép tên lúc chạy.
            if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                continue;
            }
            assert!(html.contains(&format!("id=\"{id}\"")), "{page} thiếu {id}");
        }
        for name in html.split("icons.svg#").skip(1).filter_map(|s| s.split('"').next()) {
            assert!(icons.contains(&format!("id=\"{name}\"")), "thiếu biểu tượng {name}");
        }
    }
}
