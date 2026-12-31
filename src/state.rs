use crate::remote::Stop;
use crate::system;
use crate::tailnet::Tail;
use crate::update::{self, Release};
use crate::util::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify};

const MAX_ITEMS: usize = 1000;
const MAX_FAILS_PER_IP: u32 = 5;
const MAX_FAILS_PER_PIN: u32 = 15;
/// Tổng số lần sai mật khẩu từ mọi địa chỉ trước khi tạm khoá mật khẩu.
const MAX_FAILS_PASSWORD: u32 = 20;
const LOCKOUT: Duration = Duration::from_secs(300);
/// Số phút không dùng thì tự ngắt điều khiển, nếu chưa chỉnh.
const IDLE_MINUTES: u32 = 30;
pub const MAX_IDLE_MINUTES: u32 = 24 * 60;
const PEER_TTL: Duration = Duration::from_secs(25);
/// Máy lâu không thấy thì thôi không hiện nút bật nữa.
const KNOWN_TTL_MS: u64 = 60 * 24 * 3_600_000;

pub struct Config {
    pub name: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub files_dir: PathBuf,
    pub allow_public: bool,
    /// Hỏi người dùng máy này có cho thiết bị (tên) điều khiển không.
    pub ask: fn(&str) -> bool,
    /// Hiện nhãn nổi khi đang bị điều khiển.
    pub banner: bool,
}

/// Những việc thiết bị được làm khi điều khiển máy này. Tắt hết thì chỉ còn xem.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Perms {
    /// Di chuột, bấm, kéo, cuộn
    pub mouse: bool,
    /// Gõ phím
    pub keys: bool,
    /// Chép, dán chữ qua lại
    pub clip: bool,
    /// Gửi file sang máy này
    pub files: bool,
    /// Nghe âm thanh của máy này
    pub sound: bool,
    /// Vẽ lên màn hình máy này
    pub draw: bool,
}

impl Default for Perms {
    fn default() -> Self {
        Perms { mouse: true, keys: true, clip: true, files: true, sound: true, draw: true }
    }
}

/// Chỉ những quyền cần đổi.
#[derive(Deserialize)]
pub struct PermsChange {
    mouse: Option<bool>,
    keys: Option<bool>,
    clip: Option<bool>,
    files: Option<bool>,
    sound: Option<bool>,
    draw: Option<bool>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// "phone" | "tablet" | "computer"
    pub kind: String,
    pub host: bool,
    pub last_seen: u64,
    /// Được điều khiển máy này mà không cần hỏi mỗi lần.
    #[serde(default)]
    pub control: bool,
    /// Quyền trên có được nhờ mật khẩu; đổi mật khẩu thì mất.
    #[serde(default)]
    pub by_password: bool,
    #[serde(default)]
    pub perms: Perms,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub mime: String,
    /// Tên thật trong thư mục nhận file; không gửi cho thiết bị khác.
    pub stored: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub cid: String,
    pub from: String,
    pub from_name: String,
    /// None = gửi cho mọi người
    pub to: Option<String>,
    pub ts: u64,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub file: Option<FileInfo>,
}

impl Item {
    pub fn visible_to(&self, device: &str) -> bool {
        match &self.to {
            None => true,
            Some(to) => to == device || self.from == device,
        }
    }

    fn view(&self) -> Value {
        json!({
            "id": self.id, "cid": self.cid, "from": self.from, "from_name": self.from_name,
            "to": self.to, "ts": self.ts, "text": self.text,
            "file": self.file.as_ref().map(|f| json!({"name": f.name, "size": f.size, "mime": f.mime})),
        })
    }
}

/// Máy từng thấy trong mạng, nhớ địa chỉ MAC để bật nó lên khi đang ngủ.
#[derive(Clone, Serialize, Deserialize)]
struct Known {
    name: String,
    macs: Vec<String>,
    seen: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    hub_id: String,
    tokens: HashMap<String, String>,
    devices: Vec<Device>,
    items: Vec<Item>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    awake: bool,
    #[serde(default)]
    idle: Option<u32>,
    #[serde(default)]
    known: HashMap<String, Known>,
}

struct Conn {
    device: String,
    tx: mpsc::Sender<String>,
}

/// Phiên điều khiển từ xa đang chiếm chỗ (mỗi lúc chỉ một thiết bị).
struct Remote {
    id: u64,
    device: String,
    granted: bool,
    stop: Arc<Stop>,
    perms: Arc<Mutex<Perms>>,
    /// Lần cuối bên điều khiển thao tác
    used: Instant,
}

struct Peer {
    name: String,
    /// Địa chỉ trong mạng nội bộ và địa chỉ Tailscale; có thể chỉ có một.
    lan: Option<IpAddr>,
    ts: Option<IpAddr>,
    port: u16,
    seen: Instant,
}

pub struct Inner {
    tokens: HashMap<String, String>,
    pub devices: Vec<Device>,
    pub items: Vec<Item>,
    conns: HashMap<u64, Conn>,
    next_conn: u64,
    pub pin: String,
    pin_fails: u32,
    fails: HashMap<IpAddr, (u32, Instant)>,
    peers: HashMap<String, Peer>,
    addrs: Vec<Ipv4Addr>,
    remote: Option<Remote>,
    /// Vừa rớt mạng khi đang điều khiển: được nối lại không cần hỏi.
    resume: Option<(String, Instant)>,
    /// Vừa bị từ chối: chưa được hỏi lại, tránh làm phiền liên tục.
    denied: HashMap<String, Instant>,
    /// Bản băm mật khẩu cố định
    password: Option<String>,
    password_fails: (u32, Instant),
    /// Không cho máy ngủ khi phần mềm đang chạy
    awake: bool,
    /// Số phút không dùng thì tự ngắt điều khiển; 0 là không tự ngắt
    idle: u32,
    known: HashMap<String, Known>,
    macs: Vec<String>,
    /// None: máy không cài Tailscale
    tail: Option<Tail>,
}

pub struct Upload {
    pub from: String,
    pub to: Option<String>,
    pub cid: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub part: PathBuf,
    pub offset: AtomicU64,
    pub touched: AtomicU64,
    pub done: AtomicBool,
    pub file: tokio::sync::Mutex<Option<tokio::fs::File>>,
}

pub struct App {
    pub cfg: Config,
    pub hub_id: String,
    /// Khoá quản trị, chỉ nằm trên máy chủ (dùng khi mở giao diện tại chỗ).
    pub admin: String,
    inner: Mutex<Inner>,
    pub uploads: Mutex<HashMap<String, Arc<Upload>>>,
    dirty: AtomicBool,
    blocked: AtomicBool,
    autostart: AtomicBool,
    /// Bản mới hơn trên GitHub, nếu có
    newer: Mutex<Option<Release>>,
    updating: AtomicBool,
    /// File mới đã tải xong, chờ thay
    pub ready: Mutex<Option<PathBuf>>,
    /// Bật lên khi cần thoát để thay file.
    pub restart: Stop,
    /// Wool-Fi được mở thêm lần nữa: đưa cửa sổ đang có lên trước.
    pub show: Notify,
    /// Người ngồi trước máy bấm Ping: phiên đang chạy sẽ làm bên điều khiển kêu chuông.
    pub call: Notify,
}

pub enum PairError {
    Wrong,
    Locked,
}

impl App {
    pub fn load(cfg: Config) -> std::io::Result<Self> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        std::fs::create_dir_all(&cfg.files_dir)?;
        let part_dir = cfg.files_dir.join(".dang-nhan");
        let _ = std::fs::remove_dir_all(&part_dir);
        std::fs::create_dir_all(&part_dir)?;

        let path = cfg.data_dir.join("state.json");
        let mut saved: Saved = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                // Giữ lại bản hỏng để có thể cứu dữ liệu, rồi bắt đầu mới.
                let _ = std::fs::rename(&path, cfg.data_dir.join("state.hong.json"));
                Saved::default()
            }),
            Err(_) => Saved::default(),
        };
        if saved.hub_id.is_empty() {
            saved.hub_id = random_id();
        }
        saved.items.retain(|i| match &i.file {
            Some(f) => cfg.files_dir.join(&f.stored).is_file(),
            None => true,
        });
        if !saved.devices.iter().any(|d| d.host) {
            saved.devices.insert(
                0,
                Device {
                    id: random_id(),
                    name: cfg.name.clone(),
                    kind: "computer".into(),
                    host: true,
                    last_seen: now_ms(),
                    control: false,
                    by_password: false,
                    perms: Perms::default(),
                },
            );
        }
        let old = now_ms().saturating_sub(KNOWN_TTL_MS);
        saved.known.retain(|_, k| k.seen > old);
        let addrs = lan_addrs();
        Ok(App {
            cfg,
            hub_id: saved.hub_id,
            admin: random_id(),
            inner: Mutex::new(Inner {
                tokens: saved.tokens,
                devices: saved.devices,
                items: saved.items,
                conns: HashMap::new(),
                next_conn: 0,
                pin: random_pin(),
                pin_fails: 0,
                fails: HashMap::new(),
                peers: HashMap::new(),
                tail: None,
                macs: system::macs(&addrs),
                addrs,
                remote: None,
                resume: None,
                denied: HashMap::new(),
                password: saved.password,
                password_fails: (0, Instant::now()),
                awake: saved.awake,
                idle: saved.idle.unwrap_or(IDLE_MINUTES).min(MAX_IDLE_MINUTES),
                known: saved.known,
            }),
            uploads: Mutex::new(HashMap::new()),
            dirty: AtomicBool::new(true),
            blocked: AtomicBool::new(false),
            autostart: AtomicBool::new(system::autostart_on()),
            newer: Mutex::new(None),
            updating: AtomicBool::new(false),
            ready: Mutex::new(None),
            restart: Stop::default(),
            show: Notify::new(),
            call: Notify::new(),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn save(&self) {
        if !self.dirty.swap(false, Ordering::SeqCst) {
            return;
        }
        let bytes = {
            let i = self.lock();
            serde_json::to_vec(&Saved {
                hub_id: self.hub_id.clone(),
                tokens: i.tokens.clone(),
                devices: i.devices.clone(),
                items: i.items.clone(),
                password: i.password.clone(),
                awake: i.awake,
                idle: Some(i.idle),
                known: i.known.clone(),
            })
        };
        let path = self.cfg.data_dir.join("state.json");
        let tmp = self.cfg.data_dir.join("state.json.tmp");
        let res = bytes
            .map_err(std::io::Error::other)
            .and_then(|b| std::fs::write(&tmp, b))
            .and_then(|_| std::fs::rename(&tmp, &path));
        if let Err(e) = res {
            eprintln!("Không lưu được dữ liệu: {e}");
            self.dirty.store(true, Ordering::SeqCst);
        }
    }

    fn mark(&self) {
        self.dirty.store(true, Ordering::SeqCst);
    }

    pub fn cookie_name(&self) -> String {
        format!("ketnoi_{}", &self.hub_id[..8])
    }

    pub fn device_by_token(&self, token: &str) -> Option<Device> {
        let i = self.lock();
        let id = i.tokens.get(token)?;
        i.devices.iter().find(|d| &d.id == id).cloned()
    }

    // ---------- Ghép nối ----------

    pub fn pair_host(&self) -> String {
        let mut i = self.lock();
        let id = i.devices.iter().find(|d| d.host).map(|d| d.id.clone()).unwrap_or_default();
        let token = random_id();
        i.tokens.insert(token.clone(), id);
        self.mark();
        token
    }

    pub fn pair(&self, ip: IpAddr, pin: &str, name: &str, kind: &str) -> Result<String, PairError> {
        let mut i = self.lock();
        i.fails.retain(|_, (_, at)| at.elapsed() < LOCKOUT);
        if i.fails.get(&ip).is_some_and(|(n, _)| *n >= MAX_FAILS_PER_IP) {
            return Err(PairError::Locked);
        }
        if pin != i.pin {
            let e = i.fails.entry(ip).or_insert((0, Instant::now()));
            e.0 += 1;
            e.1 = Instant::now();
            i.pin_fails += 1;
            // Bị dò từ nhiều địa chỉ: đổi mã để các lần thử trước thành vô ích.
            if i.pin_fails >= MAX_FAILS_PER_PIN {
                self.rotate_pin_locked(&mut i);
            }
            return Err(PairError::Wrong);
        }
        i.fails.remove(&ip);
        Ok(self.new_device(&mut i, name, kind).0)
    }

    /// Thêm thiết bị, trả về (mã phiên, id).
    fn new_device(&self, i: &mut Inner, name: &str, kind: &str) -> (String, String) {
        let base = match clean_name(name) {
            n if n.is_empty() => "Thiết bị".to_string(),
            n => n,
        };
        let mut unique = base.clone();
        let mut n = 2;
        while i.devices.iter().any(|d| d.name == unique) {
            unique = format!("{base} {n}");
            n += 1;
        }
        let kind = if matches!(kind, "phone" | "tablet") { kind } else { "computer" };
        let dev = Device {
            id: random_id(),
            name: unique,
            kind: kind.into(),
            host: false,
            last_seen: now_ms(),
            control: false,
            by_password: false,
            perms: Perms::default(),
        };
        let (token, id) = (random_id(), dev.id.clone());
        i.tokens.insert(token.clone(), id.clone());
        i.devices.push(dev);
        self.mark();
        self.push_devices(i);
        (token, id)
    }

    // ---------- Mật khẩu cố định ----------

    pub fn has_password(&self) -> bool {
        self.lock().password.is_some()
    }

    /// Đặt (hoặc xoá) mật khẩu. Thiết bị từng vào bằng mật khẩu cũ phải nhập lại.
    pub fn set_password(&self, hash: Option<String>) {
        let mut i = self.lock();
        i.password = hash;
        i.password_fails.0 = 0;
        i.resume = None;
        for d in i.devices.iter_mut().filter(|d| d.by_password) {
            d.by_password = false;
            d.control = false;
        }
        Self::stop_revoked(&i);
        self.mark();
        self.push_devices(&mut i);
        self.push_hub(&mut i);
    }

    /// Chậm có chủ ý (Argon2), nên gọi trong spawn_blocking.
    pub fn check_password(&self, ip: IpAddr, pw: &str) -> Result<(), PairError> {
        let hash = {
            let mut i = self.lock();
            i.fails.retain(|_, (_, at)| at.elapsed() < LOCKOUT);
            if i.password_fails.1.elapsed() >= LOCKOUT {
                i.password_fails.0 = 0;
            }
            if i.fails.get(&ip).is_some_and(|(n, _)| *n >= MAX_FAILS_PER_IP)
                || i.password_fails.0 >= MAX_FAILS_PASSWORD
            {
                return Err(PairError::Locked);
            }
            let Some(hash) = i.password.clone() else { return Err(PairError::Wrong) };
            // Tính là sai trước khi kiểm tra, để thử song song cũng không vượt giới hạn.
            let e = i.fails.entry(ip).or_insert((0, Instant::now()));
            *e = (e.0 + 1, Instant::now());
            i.password_fails = (i.password_fails.0 + 1, Instant::now());
            hash
        };
        if !verify_password(pw, &hash) {
            return Err(PairError::Wrong);
        }
        let mut i = self.lock();
        // Mật khẩu vừa bị đổi trong lúc đang kiểm tra.
        if i.password.as_ref() != Some(&hash) {
            return Err(PairError::Wrong);
        }
        i.fails.remove(&ip);
        i.password_fails.0 = 0;
        Ok(())
    }

    pub fn pair_password(&self, name: &str, kind: &str, remember: bool) -> String {
        let (token, id) = self.new_device(&mut self.lock(), name, kind);
        self.unlock(&id, remember);
        token
    }

    /// Đã nhập đúng mật khẩu: cho điều khiển lâu dài, hoặc chỉ một lần.
    pub fn unlock(&self, id: &str, remember: bool) {
        let mut i = self.lock();
        if !remember {
            i.resume = Some((id.into(), Instant::now()));
            return;
        }
        if let Some(d) = i.devices.iter_mut().find(|d| d.id == id && !d.control) {
            d.control = true;
            d.by_password = true;
        }
        self.mark();
        self.push_devices(&mut i);
    }

    fn rotate_pin_locked(&self, i: &mut Inner) {
        i.pin = random_pin();
        i.pin_fails = 0;
        self.push_hub(i);
    }

    pub fn rotate_pin(&self) {
        self.rotate_pin_locked(&mut self.lock());
    }

    pub fn rename(&self, id: &str, name: &str) -> bool {
        let name = clean_name(name);
        if name.is_empty() {
            return false;
        }
        let mut i = self.lock();
        if let Some(d) = i.devices.iter_mut().find(|d| d.id == id) {
            d.name = name;
        }
        self.mark();
        self.push_devices(&mut i);
        true
    }

    /// Gỡ thiết bị: thu hồi quyền, ngắt kết nối và xoá hội thoại riêng với nó.
    pub fn remove_device(&self, id: &str) -> bool {
        let mut i = self.lock();
        if !i.devices.iter().any(|d| d.id == id && !d.host) {
            return false;
        }
        i.devices.retain(|d| d.id != id);
        i.tokens.retain(|_, d| d != id);
        i.conns.retain(|_, c| c.device != id);
        if let Some(r) = i.remote.as_ref().filter(|r| r.device == id) {
            r.stop.set();
        }
        i.items.retain(|it| it.to.is_none() || !it.visible_to(id));
        self.mark();
        self.push_devices(&mut i);
        true
    }

    // ---------- Điều khiển từ xa ----------

    pub fn set_control(&self, id: &str, allow: bool) -> bool {
        let mut i = self.lock();
        let Some(d) = i.devices.iter_mut().find(|d| d.id == id && !d.host) else { return false };
        d.control = allow;
        d.by_password = false;
        if !allow {
            i.resume = None;
            Self::stop_revoked(&i);
        }
        self.mark();
        self.push_devices(&mut i);
        true
    }

    /// Đổi quyền của một thiết bị, có hiệu lực ngay cả khi nó đang điều khiển.
    pub fn set_perms(&self, id: &str, c: PermsChange) -> Result<(), &'static str> {
        let mut i = self.lock();
        let live = i.remote.as_ref().is_some_and(|r| r.granted && !r.stop.is_set());
        let Some(d) = i.devices.iter_mut().find(|d| d.id == id && !d.host) else {
            return Err("Không tìm thấy thiết bị");
        };
        let old = d.perms;
        let new = Perms {
            mouse: c.mouse.unwrap_or(old.mouse),
            keys: c.keys.unwrap_or(old.keys),
            clip: c.clip.unwrap_or(old.clip),
            files: c.files.unwrap_or(old.files),
            sound: c.sound.unwrap_or(old.sound),
            draw: c.draw.unwrap_or(old.draw),
        };
        let more = (new.mouse && !old.mouse)
            || (new.keys && !old.keys)
            || (new.clip && !old.clip)
            || (new.files && !old.files)
            || (new.sound && !old.sound)
            || (new.draw && !old.draw);
        // Bên điều khiển không được tự bấm vào cửa sổ này để lấy lại quyền.
        if more && live && !crate::remote::host_present() {
            return Err("Chỉ người ngồi trước máy mới bật thêm quyền được");
        }
        d.perms = new;
        if let Some(r) = i.remote.as_ref().filter(|r| r.device == id) {
            *r.perms.lock().unwrap_or_else(|e| e.into_inner()) = new;
        }
        self.mark();
        self.push_devices(&mut i);
        Ok(())
    }

    /// Quyền vừa bị thu hồi thì phiên đang chạy cũng phải dừng.
    fn stop_revoked(i: &Inner) {
        if let Some(r) = &i.remote {
            if !i.devices.iter().any(|d| d.id == r.device && d.control) {
                r.stop.set();
            }
        }
    }

    /// Vào thẳng được không: có quyền lâu dài, vừa rớt mạng, hoặc đang điều khiển dở.
    fn allowed(i: &Inner, device: &str) -> bool {
        i.devices.iter().any(|d| d.id == device && d.control)
            || i.resume.as_ref().is_some_and(|(d, at)| d == device && at.elapsed() < Duration::from_secs(60))
            || i.remote.as_ref().is_some_and(|r| r.device == device && r.granted && !r.stop.is_set())
    }

    /// Đang điều khiển máy này ngay lúc này.
    pub fn controlling(&self, device: &str) -> bool {
        self.lock().remote.as_ref().is_some_and(|r| r.device == device && r.granted && !r.stop.is_set())
    }

    pub fn can_control(&self, device: &str) -> bool {
        Self::allowed(&self.lock(), device)
    }

    /// Giữ chỗ cho một phiên. Trả về (mã phiên, cờ dừng, đã được phép sẵn, quyền).
    #[allow(clippy::type_complexity)]
    pub fn remote_begin(&self, device: &str) -> Result<(u64, Arc<Stop>, bool, Arc<Mutex<Perms>>), &'static str> {
        let mut i = self.lock();
        let Some(dev) = i.devices.iter().find(|d| d.id == device).cloned() else {
            return Err("Thiết bị chưa được ghép nối");
        };
        if dev.host {
            return Err("Đây chính là máy này");
        }
        let allowed = Self::allowed(&i, device);
        if let Some(r) = &i.remote {
            if r.granted && r.device != device {
                return Err("Thiết bị khác đang điều khiển máy này");
            }
            // Thiết bị đã có quyền thì không phải chờ một câu hỏi chưa ai trả lời.
            if !r.granted && !allowed {
                return Err("Máy đó đang hỏi người dùng, hãy chờ rồi thử lại");
            }
            // Cùng thiết bị mở lại trang: phiên mới thay phiên cũ.
            r.stop.set();
        }
        i.denied.retain(|_, at| at.elapsed() < Duration::from_secs(20));
        if !allowed && i.denied.contains_key(device) {
            return Err("Vừa bị từ chối, hãy chờ 20 giây rồi thử lại");
        }
        i.resume = None;
        let (id, stop) = (i.next_conn, Arc::new(Stop::default()));
        i.next_conn += 1;
        let perms = Arc::new(Mutex::new(dev.perms));
        i.remote = Some(Remote { id, device: device.into(), granted: false, stop: stop.clone(), perms: perms.clone(), used: Instant::now() });
        Ok((id, stop, allowed, perms))
    }

    pub fn remote_granted(&self, id: u64, device: &str) -> bool {
        let mut i = self.lock();
        if !i.devices.iter().any(|d| d.id == device) {
            return false;
        }
        match i.remote.as_mut().filter(|r| r.id == id) {
            Some(r) => (r.granted, r.used) = (true, Instant::now()),
            None => return false,
        }
        self.push_hub(&mut i);
        self.push_devices(&mut i);
        true
    }

    pub fn remote_used(&self, device: &str) {
        if let Some(r) = self.lock().remote.as_mut().filter(|r| r.device == device) {
            r.used = Instant::now();
        }
    }

    /// Còn bao nhiêu giây thì tự ngắt, trên tổng số giây. None là không tự ngắt.
    pub fn remote_idle(&self, id: u64) -> Option<(u64, u64)> {
        let i = self.lock();
        let r = i.remote.as_ref().filter(|r| r.id == id && i.idle > 0)?;
        let total = i.idle as u64 * 60;
        Some((total.saturating_sub(r.used.elapsed().as_secs()), total))
    }

    pub fn remote_denied(&self, device: &str) {
        self.lock().denied.insert(device.into(), Instant::now());
    }

    pub fn remote_end(&self, id: u64, resumable: bool) {
        let mut i = self.lock();
        if i.remote.as_ref().is_some_and(|r| r.id == id) {
            let r = i.remote.take();
            i.resume = r.filter(|_| resumable).map(|r| (r.device, Instant::now()));
            self.push_hub(&mut i);
            self.push_devices(&mut i);
        }
    }

    /// Gọi bên đang điều khiển. false nếu không có ai.
    pub fn remote_call(&self) -> bool {
        let live = self.lock().remote.as_ref().is_some_and(|r| r.granted && !r.stop.is_set());
        if live {
            self.call.notify_one();
        }
        live
    }

    pub fn remote_stop(&self) {
        let mut i = self.lock();
        i.resume = None;
        if let Some(r) = &i.remote {
            r.stop.set();
        }
    }

    // ---------- Kết nối trực tiếp ----------

    pub fn connect(&self, device: &str) -> Option<(u64, mpsc::Receiver<String>)> {
        let mut i = self.lock();
        let me = i.devices.iter().find(|d| d.id == device)?.clone();
        let (tx, rx) = mpsc::channel(256);
        let id = i.next_conn;
        i.next_conn += 1;
        i.conns.insert(id, Conn { device: device.into(), tx: tx.clone() });
        let items: Vec<Value> =
            i.items.iter().filter(|it| it.visible_to(device)).map(Item::view).collect();
        let init = json!({
            "type": "init", "version": update::version(), "me": me.id, "host": me.host, "hub_name": self.cfg.name,
            "devices": self.devices_view(&i), "items": items,
            "peers": self.peers_view(&i), "asleep": self.asleep_view(&i),
            "ts": self.tail_url(&i),
            "remote": crate::remote::SUPPORTED,
            "hub": me.host.then(|| self.hub_view(&i)),
        });
        let _ = tx.try_send(init.to_string());
        self.push_devices(&mut i);
        Some((id, rx))
    }

    pub fn disconnect(&self, conn: u64) {
        let mut i = self.lock();
        if let Some(c) = i.conns.remove(&conn) {
            if let Some(d) = i.devices.iter_mut().find(|d| d.id == c.device) {
                d.last_seen = now_ms();
                self.mark();
            }
            self.push_devices(&mut i);
        }
    }

    /// Gửi tới các kết nối phù hợp. Máy nào quá chậm sẽ bị ngắt; nó tự nối lại
    /// và nhận trạng thái đầy đủ, nên không bao giờ bị thiếu tin.
    fn push(&self, i: &mut Inner, msg: Value, want: impl Fn(&str) -> bool) {
        let msg = msg.to_string();
        i.conns.retain(|_, c| !want(&c.device) || c.tx.try_send(msg.clone()).is_ok());
    }

    fn devices_view(&self, i: &Inner) -> Value {
        i.devices
            .iter()
            .map(|d| {
                json!({
                    "id": d.id, "name": d.name, "kind": d.kind, "host": d.host,
                    "last_seen": d.last_seen, "control": d.control, "perms": d.perms,
                    "online": i.conns.values().any(|c| c.device == d.id)
                        || i.remote.as_ref().is_some_and(|r| r.device == d.id),
                })
            })
            .collect()
    }

    fn push_devices(&self, i: &mut Inner) {
        let msg = json!({
            "type": "devices", "devices": self.devices_view(i),
            "peers": self.peers_view(i), "asleep": self.asleep_view(i),
        });
        self.push(i, msg, |_| true);
    }

    fn peers_view(&self, i: &Inner) -> Value {
        let mut peers: Vec<_> = i.peers.iter().collect();
        peers.sort_by(|a, b| (&a.1.name, a.0).cmp(&(&b.1.name, b.0)));
        peers
            .iter()
            .map(|(id, p)| {
                let url = |ip: Option<IpAddr>| ip.map(|ip| format!("http://{ip}:{}/", p.port));
                json!({"id": id, "name": p.name, "url": url(p.lan.or(p.ts)), "ts": url(p.ts)})
            })
            .collect()
    }

    /// Tên máy khác theo địa chỉ gốc của trang, ví dụ http://10.0.0.2:47800.
    pub fn peer_at(&self, origin: &str) -> Option<String> {
        let i = self.lock();
        let at = |p: &Peer| [p.lan, p.ts].into_iter().flatten().any(|ip| format!("http://{ip}:{}", p.port) == origin);
        i.peers.values().find(|p| at(p)).map(|p| p.name.clone())
    }

    /// Địa chỉ mở được từ mọi nơi qua Tailscale.
    fn tail_url(&self, i: &Inner) -> Option<String> {
        let ip = i.tail.as_ref()?.ip?;
        Some(format!("http://{ip}:{}/", self.cfg.port))
    }

    pub fn set_tail(&self, tail: Option<Tail>) {
        let mut i = self.lock();
        let key = |t: &Option<Tail>| t.as_ref().map(|t| t.ip);
        let changed = key(&i.tail) != key(&tail);
        i.tail = tail;
        if changed {
            self.push_hub(&mut i);
        }
    }

    fn asleep_view(&self, i: &Inner) -> Value {
        let mut list: Vec<_> = i.known.iter().filter(|(id, _)| !i.peers.contains_key(*id)).collect();
        list.sort_by(|a, b| (&a.1.name, a.0).cmp(&(&b.1.name, b.0)));
        list.iter().map(|(id, k)| json!({"id": id, "name": k.name})).collect()
    }

    // ---------- Cài đặt máy này, bật máy khác ----------

    pub fn awake(&self) -> bool {
        self.lock().awake
    }

    pub fn set_awake(&self, on: bool) {
        let mut i = self.lock();
        i.awake = on;
        self.mark();
        self.push_hub(&mut i);
    }

    pub fn set_idle(&self, minutes: u32) {
        let mut i = self.lock();
        i.idle = minutes;
        self.mark();
        self.push_hub(&mut i);
    }

    pub fn set_autostart(&self, on: bool) -> bool {
        let ok = system::set_autostart(on);
        self.autostart.store(system::autostart_on(), Ordering::SeqCst);
        self.push_hub(&mut self.lock());
        ok
    }

    // ---------- Cập nhật phần mềm ----------

    /// Hỏi GitHub, trả về số bản mới nếu có. Gọi trong spawn_blocking.
    pub fn check_update(&self) -> Result<Option<String>, String> {
        let found = update::latest()?;
        let version = found.as_ref().map(|r| r.version.clone());
        *self.newer.lock().unwrap_or_else(|e| e.into_inner()) = found;
        self.push_hub(&mut self.lock());
        Ok(version)
    }

    /// Tải bản mới rồi báo phần mềm thoát để thay file. Gọi trong spawn_blocking.
    pub fn install_update(&self) -> Result<(), String> {
        let live = self.lock().remote.as_ref().is_some_and(|r| r.granted && !r.stop.is_set());
        if live && !crate::remote::host_present() {
            return Err("Chỉ người ngồi trước máy mới cập nhật được".into());
        }
        let newer = self.newer.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let r = newer.ok_or("Đang dùng bản mới nhất")?;
        if self.updating.swap(true, Ordering::SeqCst) {
            return Err("Đang cập nhật rồi, hãy chờ một chút".into());
        }
        self.push_hub(&mut self.lock());
        let got = std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| update::fetch(&r, &exe));
        match got {
            Ok(new) => {
                *self.ready.lock().unwrap_or_else(|e| e.into_inner()) = Some(new);
                self.restart.set();
                Ok(())
            }
            Err(e) => {
                self.updating.store(false, Ordering::SeqCst);
                self.push_hub(&mut self.lock());
                Err(e)
            }
        }
    }

    pub fn macs(&self) -> Vec<String> {
        self.lock().macs.clone()
    }

    pub fn known_macs(&self, id: &str) -> Option<Vec<String>> {
        self.lock().known.get(id).map(|k| k.macs.clone())
    }

    fn hub_view(&self, i: &Inner) -> Value {
        json!({
            "pin": i.pin,
            "version": update::version(),
            "newer": self.newer.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| &r.version),
            "updating": self.updating.load(Ordering::SeqCst),
            "password": i.password.is_some(),
            "blocked": self.blocked.load(Ordering::SeqCst),
            "controller": i.remote.as_ref().filter(|r| r.granted)
                .and_then(|r| i.devices.iter().find(|d| d.id == r.device)).map(|d| &d.name),
            "controller_id": i.remote.as_ref().filter(|r| r.granted).map(|r| &r.device),
            "folder": self.cfg.files_dir.display().to_string(),
            "urls": i.addrs.iter().map(|ip| json!({
                "ip": ip.to_string(), "url": format!("http://{ip}:{}", self.cfg.port),
                "ts": is_cgnat(*ip),
            })).collect::<Vec<_>>(),
            "tail": i.tail.as_ref().map(|t| if t.ip.is_some() { "on" } else { "off" }),
            "settings": cfg!(windows), "autostart": self.autostart.load(Ordering::SeqCst),
            "awake": i.awake, "idle": i.idle, "mac": i.macs.first(),
        })
    }

    fn push_hub(&self, i: &mut Inner) {
        let host = i.devices.iter().find(|d| d.host).map(|d| d.id.clone()).unwrap_or_default();
        let msg = json!({"type": "hub", "hub": self.hub_view(i)});
        self.push(i, msg, |d| d == host);
    }

    pub fn addrs(&self) -> Vec<Ipv4Addr> {
        self.lock().addrs.clone()
    }

    pub fn check_firewall(&self) {
        let now = firewall_blocked();
        if self.blocked.swap(now, Ordering::SeqCst) != now {
            self.push_hub(&mut self.lock());
        }
    }

    pub fn refresh_network(&self) {
        let addrs = lan_addrs();
        let macs = (addrs != self.addrs()).then(|| system::macs(&addrs));
        let mut i = self.lock();
        let before = i.peers.len();
        i.peers.retain(|_, p| p.seen.elapsed() < PEER_TTL);
        if before != i.peers.len() {
            self.push_devices(&mut i);
        }
        if let Some(macs) = macs {
            i.addrs = addrs;
            i.macs = macs;
            self.push_hub(&mut i);
        }
    }

    pub fn saw_peer(&self, id: String, name: String, ip: IpAddr, port: u16, macs: Vec<String>) {
        if id == self.hub_id || id.len() > 64 || port == 0 {
            return;
        }
        let mut i = self.lock();
        let known = i.peers.get(&id);
        // Máy có nhiều card mạng sẽ báo từ nhiều IP; giữ IP đầu tiên của mỗi loại cho ổn định.
        let (mut lan, mut ts) = known.map_or((None, None), |p| (p.lan, p.ts));
        let slot = if matches!(ip, IpAddr::V4(v) if is_cgnat(v)) { &mut ts } else { &mut lan };
        slot.get_or_insert(ip);
        let changed = known.is_none_or(|p| p.name != name || p.port != port || (p.lan, p.ts) != (lan, ts));
        if known.is_none() && i.peers.len() >= 50 {
            return;
        }
        let macs: Vec<String> = macs.into_iter().filter(|m| parse_mac(m).is_some()).take(4).collect();
        // Bản Wool-Fi khác trên chính máy này thì không cần bật từ xa.
        if !macs.is_empty() && !macs.iter().any(|m| i.macs.contains(m)) {
            let now = now_ms();
            let room = i.known.len() < 50 || i.known.contains_key(&id);
            let same = i.known.get(&id).is_some_and(|k| {
                k.name == name && k.macs == macs && now.saturating_sub(k.seen) < 3_600_000
            });
            if room && !same {
                i.known.insert(id.clone(), Known { name: name.clone(), macs, seen: now });
                self.mark();
            }
        }
        i.peers.insert(id, Peer { name, lan, ts, port, seen: Instant::now() });
        if changed {
            self.push_devices(&mut i);
        }
    }

    // ---------- Tin nhắn và file ----------

    pub fn recipient_ok(&self, to: &Option<String>) -> bool {
        match to {
            None => true,
            Some(id) => self.lock().devices.iter().any(|d| &d.id == id),
        }
    }

    /// Thêm mục mới. Gửi lại cùng `cid` (do mạng chập chờn) không tạo bản trùng.
    pub fn add_item(
        &self,
        from: &str,
        to: Option<String>,
        cid: String,
        text: Option<String>,
        file: Option<FileInfo>,
    ) {
        let mut i = self.lock();
        if i.items.iter().rev().any(|it| it.from == from && it.cid == cid) {
            return;
        }
        let from_name =
            i.devices.iter().find(|d| d.id == from).map(|d| d.name.clone()).unwrap_or_default();
        let item = Item {
            id: random_id(),
            cid,
            from: from.into(),
            from_name,
            to,
            ts: now_ms(),
            text,
            file,
        };
        let msg = json!({"type": "item", "item": item.view()});
        self.push(&mut i, msg, |d| item.visible_to(d));
        i.items.push(item);
        if i.items.len() > MAX_ITEMS {
            let extra = i.items.len() - MAX_ITEMS;
            i.items.drain(..extra);
        }
        self.mark();
    }

    pub fn find_item(&self, id: &str, viewer: &str) -> Option<Item> {
        self.lock().items.iter().find(|i| i.id == id && i.visible_to(viewer)).cloned()
    }

    pub fn delete_item(&self, item: &Item) -> std::io::Result<()> {
        if let Some(f) = &item.file {
            match std::fs::remove_file(self.cfg.files_dir.join(&f.stored)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        let mut i = self.lock();
        i.items.retain(|x| x.id != item.id);
        let msg = json!({"type": "removed", "id": item.id});
        self.push(&mut i, msg, |d| item.visible_to(d));
        self.mark();
        Ok(())
    }

    /// File đã nhận đủ: chuyển vào thư mục nhận và báo cho người nhận.
    pub fn finish_upload(&self, up: &Upload) -> std::io::Result<()> {
        static NAMING: Mutex<()> = Mutex::new(());
        let stored = {
            let _guard = NAMING.lock().unwrap_or_else(|e| e.into_inner());
            let dest = unique_path(&self.cfg.files_dir, &up.name);
            std::fs::rename(&up.part, &dest)?;
            dest.file_name().unwrap_or_default().to_string_lossy().into_owned()
        };
        up.done.store(true, Ordering::SeqCst);
        self.add_item(
            &up.from,
            up.to.clone(),
            up.cid.clone(),
            None,
            Some(FileInfo {
                name: up.name.clone(),
                size: up.size,
                mime: up.mime.clone(),
                stored,
            }),
        );
        Ok(())
    }

    /// Dọn các lần gửi bị bỏ dở quá một giờ.
    pub fn sweep_uploads(&self) {
        let now = now_ms();
        let mut ups = self.uploads.lock().unwrap_or_else(|e| e.into_inner());
        ups.retain(|_, u| {
            let keep = now.saturating_sub(u.touched.load(Ordering::SeqCst)) < 3_600_000;
            if !keep && !u.done.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&u.part);
            }
            keep
        });
    }
}
