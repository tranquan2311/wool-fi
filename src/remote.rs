//! Phiên điều khiển từ xa: xin phép, gửi hình, nhận chuột và phím.
use crate::state::{App, Device};
use axum::extract::ws::WebSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;

pub const SUPPORTED: bool = cfg!(windows);

/// Cờ dừng dùng chung giữa các luồng của một phiên.
#[derive(Default)]
pub struct Stop {
    flag: AtomicBool,
    notify: Notify,
}

impl Stop {
    pub fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
    pub fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
    pub async fn wait(&self) {
        while !self.is_set() {
            self.notify.notified().await;
        }
    }
}

#[cfg(not(windows))]
pub fn ask(_: &str) -> bool {
    false
}
#[cfg(windows)]
pub use crate::notice::ask;

/// Người ngồi trước máy vừa chạm vào chuột hoặc phím.
pub fn host_present() -> bool {
    #[cfg(windows)]
    return crate::local::present();
    #[cfg(not(windows))]
    true
}

#[cfg(not(windows))]
pub async fn session(_: Arc<App>, _: Device, mut ws: WebSocket) {
    let msg = r#"{"t":"deny","msg":"Máy này chưa hỗ trợ điều khiển từ xa"}"#;
    let _ = ws.send(axum::extract::ws::Message::Text(msg.into())).await;
}

#[cfg(windows)]
pub use win::{session, Shared};

#[cfg(windows)]
mod win {
    use super::*;
    use crate::ink::Ink;
    use crate::input::Injector;
    use crate::notice::Say;
    use crate::screen::{self, Capturer, Grab, Monitor};
    use crate::state::Perms;
    use axum::extract::ws::Message;
    use futures_util::{SinkExt, StreamExt};
    use rayon::prelude::*;
    use serde::Deserialize;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::mpsc as std_mpsc;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;
    use windows::Win32::System::Power::*;

    const TILE: usize = 64;
    const CLIP_LIMIT: usize = 500_000;

    #[derive(Deserialize)]
    #[serde(tag = "t", rename_all = "lowercase")]
    enum In {
        /// Đã vẽ xong một khung hình
        A,
        M { x: f64, y: f64 },
        B { b: u8, d: bool },
        W { x: f64, y: f64 },
        K { c: String, d: bool },
        S { s: String },
        Paste { s: String },
        Release,
        Mon { i: usize },
        Mode { fast: bool },
        Audio { on: bool },
        /// Vẽ: n là nét mới, c màu 0xRRGGBB, w cỡ nét, p các điểm x, y nối tiếp
        D { n: bool, c: u32, w: f32, p: Vec<f32> },
        Undo,
        Wipe,
        Text { x: f32, y: f32, c: u32, w: f32, s: String },
        Erase { n: bool, p: Vec<f32> },
        /// Còn đó: người dùng vừa chạm vào trang khi được báo sắp ngắt
        Here,
        /// Đổ chuông ở máy này
        Ping,
        /// Trả lời khi máy này gọi: bên kia có phát được chuông không
        Called { heard: bool },
        Bye,
    }

    enum Ctl {
        Ack,
        Mon(usize),
        Mode(bool),
    }

    enum Out {
        Text(String),
        Frame(Vec<u8>),
    }

    /// Màn hình bên điều khiển đang xem.
    pub type Shared = Arc<Mutex<Option<Monitor>>>;

    fn text(v: serde_json::Value) -> Message {
        Message::Text(v.to_string().into())
    }

    /// Trả lại chỗ khi phiên kết thúc bằng bất kỳ cách nào.
    struct Slot {
        app: Arc<App>,
        id: u64,
        stop: Arc<Stop>,
        /// Rớt mạng thì được nối lại trong chốc lát mà không phải hỏi lại.
        resumable: bool,
    }
    impl Drop for Slot {
        fn drop(&mut self) {
            let resumable = self.resumable && !self.stop.is_set();
            self.stop.set();
            self.app.remote_end(self.id, resumable);
        }
    }

    pub async fn session(app: Arc<App>, dev: Device, mut ws: WebSocket) {
        let (id, stop, allowed, perms) = match app.remote_begin(&dev.id) {
            Ok(v) => v,
            Err(msg) => {
                let _ = ws.send(text(json!({"t": "deny", "msg": msg}))).await;
                return;
            }
        };
        let mut slot = Slot { app: app.clone(), id, stop: stop.clone(), resumable: false };
        if !allowed {
            if ws.send(text(json!({"t": "wait"}))).await.is_err() {
                return;
            }
            let (ask, name) = (app.cfg.ask, dev.name.clone());
            let yes = tokio::task::spawn_blocking(move || ask(&name)).await.unwrap_or(false);
            if !yes || stop.is_set() {
                app.remote_denied(&dev.id);
                let msg = "Người dùng máy đó không cho phép";
                let _ = ws.send(text(json!({"t": "deny", "msg": msg}))).await;
                return;
            }
        }
        // Trong lúc chờ có thể thiết bị đã bị gỡ.
        if !app.remote_granted(id, &dev.id) {
            return;
        }
        slot.resumable = true;
        println!("  {} bắt đầu điều khiển máy này.", dev.name);

        let shared: Shared = Arc::default();
        let (out_tx, mut out_rx) = mpsc::channel::<Out>(16);
        let (ctl_tx, ctl_rx) = std_mpsc::channel::<Ctl>();
        let (in_tx, in_rx) = std_mpsc::channel::<In>();
        let (ink_tx, ink_rx) = std_mpsc::channel::<Ink>();
        {
            let (stop, shared, perms) = (stop.clone(), shared.clone(), perms.clone());
            std::thread::spawn(move || crate::ink::run(ink_rx, &stop, shared, perms));
        }
        {
            let (out, stop, shared) = (out_tx.clone(), stop.clone(), shared.clone());
            std::thread::spawn(move || {
                video(out, ctl_rx, &stop, shared);
                stop.set();
            });
        }
        {
            let stop = stop.clone();
            let out = out_tx.clone();
            let (shared, perms) = (shared.clone(), perms.clone());
            std::thread::spawn(move || input(in_rx, out, &stop, shared, perms));
        }
        {
            let stop = stop.clone();
            std::thread::spawn(move || crate::local::watch(&stop));
        }
        let sound = Arc::new(AtomicBool::new(false));
        {
            let (out, stop, sound) = (out_tx.clone(), stop.clone(), sound.clone());
            std::thread::spawn(move || {
                let pcm = |pcm: Vec<u8>| {
                    if !perms.lock().unwrap().sound {
                        return;
                    }
                    // Chiều rộng 0 đánh dấu gói âm thanh. Mạng nghẽn thì bỏ gói, không chờ.
                    let mut m = vec![0u8; 4];
                    m.extend_from_slice(&pcm);
                    let _ = out.try_send(Out::Frame(m));
                };
                crate::audio::run(&stop, &sound, pcm, || {
                    let _ = out.try_send(Out::Text(json!({"t": "nosound"}).to_string()));
                })
            });
        }
        if app.cfg.banner {
            let (name, stop, app) = (dev.name.clone(), stop.clone(), app.clone());
            std::thread::spawn(move || crate::notice::banner(&name, stop, shared, move || _ = app.remote_call()));
        }

        // Chỉ giữ tham chiếu yếu, để luồng gửi vẫn tự kết thúc khi phiên dừng.
        let notice = out_tx.downgrade();
        let mut warned = false;
        let ringing = Arc::new(AtomicBool::new(false));
        let mut heard = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut reason = "Phiên điều khiển đã được ngắt từ máy đó".to_string();
        drop(out_tx);
        let (mut tx, mut rx) = ws.split();
        let mut writer = tokio::spawn(async move {
            let mut ping = tokio::time::interval(Duration::from_secs(5));
            loop {
                let msg = tokio::select! {
                    m = out_rx.recv() => match m {
                        Some(Out::Text(t)) => Message::Text(t.into()),
                        Some(Out::Frame(f)) => Message::Binary(f.into()),
                        None => break,
                    },
                    _ = ping.tick() => Message::Ping(Default::default()),
                };
                match tokio::time::timeout(Duration::from_secs(15), tx.send(msg)).await {
                    Ok(Ok(())) => {}
                    _ => break,
                }
            }
            tx
        });
        loop {
            tokio::select! {
                _ = stop.wait() => break,
                _ = &mut writer => return,
                _ = app.call.notified() => {
                    if let Some(n) = notice.upgrade() {
                        crate::notice::say(Say::Calling);
                        let _ = n.try_send(Out::Text(json!({"t": "call"}).to_string()));
                    }
                }
                _ = tick.tick() => {
                    // Trình duyệt trả lời ping mỗi 5 giây; im lặng lâu là đã rớt mạng.
                    if heard.elapsed() > Duration::from_secs(20) {
                        return;
                    }
                    let (left, total) = app.remote_idle(id).unwrap_or((u64::MAX, 0));
                    if left == 0 {
                        reason = format!("Đã tự ngắt vì không dùng trong {} phút", total / 60);
                        slot.resumable = false;
                        stop.set();
                        break;
                    }
                    let warn = left <= (total / 2).min(60);
                    if warn != warned {
                        let v = json!({"t": "idle", "left": warn.then_some(left)});
                        if notice.upgrade().is_some_and(|n| n.try_send(Out::Text(v.to_string())).is_ok()) {
                            warned = warn;
                        }
                    }
                }
                got = rx.next() => {
                    heard = Instant::now();
                    let msg = match got {
                        Some(Ok(Message::Text(t))) => t,
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                        _ => continue,
                    };
                    let msg = serde_json::from_str::<In>(&msg);
                    // Hồi đáp khung hình là tự động, không tính là đang dùng.
                    if !matches!(msg, Ok(In::A | In::Release | In::Called { .. }) | Err(_)) {
                        app.remote_used(&dev.id);
                    }
                    let _ = match msg {
                        Ok(In::A) => ctl_tx.send(Ctl::Ack).is_ok(),
                        Ok(In::Mon { i }) => ctl_tx.send(Ctl::Mon(i)).is_ok(),
                        Ok(In::Mode { fast }) => ctl_tx.send(Ctl::Mode(fast)).is_ok(),
                        Ok(In::Audio { on }) => {
                            sound.store(on, Ordering::SeqCst);
                            true
                        }
                        Ok(In::D { n, c, w, p }) => {
                            ink_tx.send(Ink::Draw { new: n, color: c, size: w, points: p }).is_ok()
                        }
                        Ok(In::Undo) => ink_tx.send(Ink::Undo).is_ok(),
                        Ok(In::Wipe) => ink_tx.send(Ink::Wipe).is_ok(),
                        Ok(In::Text { x, y, c, w, s }) => {
                            ink_tx.send(Ink::Text { x, y, color: c, size: w, text: s }).is_ok()
                        }
                        Ok(In::Erase { n, p }) => ink_tx.send(Ink::Erase { new: n, points: p }).is_ok(),
                        Ok(In::Here) => true,
                        Ok(In::Called { heard }) => {
                            crate::notice::say(if heard { Say::Rang } else { Say::Muted });
                            true
                        }
                        // Đang kêu thì thôi, không để dồn thành chuỗi.
                        Ok(In::Ping) => {
                            if !ringing.swap(true, Ordering::SeqCst) {
                                crate::notice::say(Say::Called);
                                let (ringing, out) = (ringing.clone(), notice.clone());
                                std::thread::spawn(move || {
                                    let v = json!({"t": "pinged", "heard": crate::bell::ring()});
                                    ringing.store(false, Ordering::SeqCst);
                                    if let Some(out) = out.upgrade() {
                                        let _ = out.try_send(Out::Text(v.to_string()));
                                    }
                                });
                            }
                            true
                        }
                        Ok(In::Bye) => {
                            slot.resumable = false;
                            return;
                        }
                        Ok(other) => in_tx.send(other).is_ok(),
                        Err(_) => false,
                    };
                }
            }
        }
        // Dừng từ phía máy này: báo cho bên kia biết là chủ ý, không phải rớt mạng.
        drop((ctl_tx, in_tx, ink_tx));
        if let Ok(Ok(mut tx)) = tokio::time::timeout(Duration::from_secs(3), writer).await {
            let _ = tx.send(text(json!({"t": "end", "msg": reason}))).await;
            let _ = tx.close().await;
        }
    }

    // ---------- Chuột, phím, clipboard ----------

    fn input(rx: std_mpsc::Receiver<In>, out: mpsc::Sender<Out>, stop: &Stop, shared: Shared, perms: Arc<Mutex<Perms>>) {
        screen::use_real_pixels();
        let mut inj = Injector::default();
        let seq = || clipboard_win::raw::seq_num();
        let mut last_seq = seq();
        let mut checked = Instant::now();
        let (mut told_perms, mut told_busy) = (None, false);
        let (mut had, mut was_busy) = (*perms.lock().unwrap(), false);
        while !stop.is_set() {
            let msg = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(m) => Some(m),
                Err(std_mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => break,
            };
            let p = *perms.lock().unwrap();
            let busy = crate::local::busy();
            // Máy chính vừa dùng lại, hoặc quyền vừa đổi: nhả hết phím và nút bên kia đang giữ.
            if (busy && !was_busy) || p != had {
                inj.release_all();
            }
            (had, was_busy) = (p, busy);
            if told_perms != Some(p) {
                let mut v = json!(p);
                v["t"] = "perm".into();
                if out.try_send(Out::Text(v.to_string())).is_ok() {
                    told_perms = Some(p);
                }
            }
            if told_busy != busy && out.try_send(Out::Text(json!({"t": "busy", "on": busy}).to_string())).is_ok() {
                told_busy = busy;
            }
            let (mouse, keys) = (p.mouse && !busy, p.keys && !busy);
            match msg {
                Some(In::M { .. } | In::B { .. } | In::W { .. }) if !mouse => {}
                Some(In::K { .. } | In::S { .. }) if !keys => {}
                Some(In::Paste { .. }) if !(keys && p.clip) => {}
                Some(In::M { x, y }) => {
                    if let Some(m) = shared.lock().unwrap().as_ref() {
                        inj.move_to(m, x, y);
                    }
                }
                Some(In::B { b, d }) => inj.button(b, d),
                Some(In::W { x, y }) => inj.wheel(x, y),
                Some(In::K { c, d }) => inj.key(&c, d),
                Some(In::S { s }) => {
                    if s.len() <= 20_000 {
                        inj.text(&s);
                    }
                }
                Some(In::Paste { s }) => {
                    // Bên điều khiển đang giữ Ctrl; ở đây chỉ cần nhấn V.
                    if !s.is_empty() && s.len() <= CLIP_LIMIT && clipboard_win::set_clipboard_string(&s).is_ok() {
                        last_seq = seq();
                    }
                    inj.tap("KeyV");
                }
                Some(In::Release) => inj.release_all(),
                _ => {}
            }
            // Chép ở máy này thì bên điều khiển dán được.
            if checked.elapsed() > Duration::from_millis(150) {
                checked = Instant::now();
                let now = seq();
                if now != last_seq {
                    last_seq = now;
                    if !p.clip {
                        continue;
                    }
                    if let Ok(s) = clipboard_win::get_clipboard_string() {
                        if !s.is_empty() && s.len() <= CLIP_LIMIT {
                            let _ = out.try_send(Out::Text(json!({"t": "clip", "s": s}).to_string()));
                        }
                    }
                }
            }
        }
    }

    // ---------- Hình ảnh ----------

    struct Pace {
        sent: VecDeque<Instant>,
        delay: f64,
        /// Độ trễ của riêng đường truyền, khi không bị dồn
        base: f64,
        quality: f64,
    }
    impl Pace {
        /// Mạng chậm thì giảm chất lượng để giữ độ trễ thấp, mạng nhanh thì tăng lại.
        fn ack(&mut self) {
            let Some(t) = self.sent.pop_front() else { return };
            self.measured(t.elapsed().as_secs_f64() * 1000.0);
        }

        /// Ở xa (Tailscale) thì trễ cao dù mạng vẫn khoẻ, nên chỉ phần trễ tăng thêm
        /// so với mức nền mới tính là nghẽn.
        fn measured(&mut self, ms: f64) {
            self.base = if self.base == 0.0 { ms } else { (self.base * 1.003 + 0.02).min(ms) };
            self.delay = self.delay * 0.8 + ms * 0.2;
            let queued = self.delay - self.base;
            if queued > 90.0 {
                self.quality -= 4.0;
            } else if queued < 45.0 {
                self.quality += 2.0;
            }
            self.quality = self.quality.clamp(30.0, 80.0);
        }

        /// Số khung được gửi trước khi có hồi đáp: đường càng xa càng phải gửi gối đầu.
        fn window(&self) -> usize {
            let far = (self.base / 33.0) as usize;
            if self.delay - self.base > 90.0 { 2 + far / 3 } else { (2 + far).min(10) }
        }
    }

    fn video(out: mpsc::Sender<Out>, ctl: std_mpsc::Receiver<Ctl>, stop: &Stop, shared: Shared) {
        screen::use_real_pixels();
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
        let mut index = 0usize;
        let mut fast = false;
        let mut locked = false;
        let mut pace = Pace { sent: VecDeque::new(), delay: 40.0, base: 0.0, quality: 70.0 };
        let send = |o: Out| out.blocking_send(o).is_ok();

        'open: while !stop.is_set() {
            let is_locked = screen::is_locked();
            if is_locked != locked {
                locked = is_locked;
                if !send(Out::Text(json!({"t": "lock", "on": locked}).to_string())) {
                    return;
                }
            }
            let mons = screen::monitors();
            index = index.min(mons.len().saturating_sub(1));
            let cap = (!locked).then(|| mons.get(index).cloned()).flatten().and_then(Capturer::open);
            let Some(mut cap) = cap else {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            };
            *shared.lock().unwrap() = Some(cap.mon.clone());
            let list: Vec<_> = mons.iter().map(|m| json!({"w": m.w, "h": m.h})).collect();
            if !send(Out::Text(json!({"t": "start", "monitors": list, "mon": index}).to_string())) {
                return;
            }

            let step = if fast { 2 } else { 1 };
            let (w, h) = (cap.mon.w as usize / step, cap.mon.h as usize / step);
            let (cols, rows) = (w.div_ceil(TILE), h.div_ceil(TILE));
            let mut raw = vec![];
            let mut small = vec![];
            let mut prev: Vec<u8> = vec![];
            let mut rough = vec![false; cols * rows];
            let mut changed_at = Instant::now();
            let mut next = Instant::now();
            let mut layout_check = Instant::now();
            let mut cur = None;

            while !stop.is_set() {
                let mut wait = pace.sent.len() >= pace.window();
                loop {
                    let c = if wait {
                        ctl.recv_timeout(Duration::from_millis(50)).map_err(|e| e == std_mpsc::RecvTimeoutError::Disconnected)
                    } else {
                        ctl.try_recv().map_err(|e| e == std_mpsc::TryRecvError::Disconnected)
                    };
                    match c {
                        Ok(Ctl::Ack) => pace.ack(),
                        Ok(Ctl::Mon(i)) => {
                            index = i;
                            continue 'open;
                        }
                        Ok(Ctl::Mode(f)) => {
                            fast = f;
                            continue 'open;
                        }
                        Err(true) => return,
                        Err(false) => break,
                    }
                    wait = false;
                }

                if let Some((x, y)) = screen::cursor() {
                    if cur != Some((x, y)) {
                        cur = Some((x, y));
                        let m = &cap.mon;
                        let v = json!({"t": "cur", "x": (x - m.x) as f64 / m.w as f64, "y": (y - m.y) as f64 / m.h as f64});
                        let _ = out.try_send(Out::Text(v.to_string()));
                    }
                }
                if pace.sent.len() >= pace.window() {
                    continue;
                }
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
                // GDI tốn CPU hơn, nên chụp thưa lại khi màn hình đứng yên.
                let gap = match cap.is_fast() {
                    true => 16,
                    false if changed_at.elapsed() < Duration::from_secs(2) => 20,
                    false => 80,
                };
                next = Instant::now() + Duration::from_millis(gap);

                if layout_check.elapsed() > Duration::from_secs(1) {
                    layout_check = Instant::now();
                    if screen::is_locked() || screen::monitors() != mons {
                        continue 'open;
                    }
                }

                match cap.grab(&mut raw, 15) {
                    Grab::Lost => {
                        std::thread::sleep(Duration::from_millis(100));
                        continue 'open;
                    }
                    Grab::Same => {}
                    Grab::New => {
                        let frame = if fast {
                            halve(&raw, cap.mon.w as usize, w, h, &mut small);
                            &mut small
                        } else {
                            &mut raw
                        };
                        let dirty = diff(&prev, frame, w, h, cols);
                        std::mem::swap(&mut prev, frame);
                        if dirty.iter().any(|d| *d) {
                            let q = if fast { pace.quality.min(55.0) } else { pace.quality } as u8;
                            if !send(Out::Frame(encode(&prev, w, h, cols, &dirty, q, false))) {
                                return;
                            }
                            pace.sent.push_back(Instant::now());
                            rough.iter_mut().zip(&dirty).for_each(|(r, d)| *r |= d);
                            changed_at = Instant::now();
                            continue;
                        }
                    }
                }
                // Màn hình đứng yên: gửi lại vùng còn mờ với chất lượng cao cho chữ sắc nét.
                if !fast && pace.sent.is_empty() && changed_at.elapsed() > Duration::from_millis(250) {
                    let mut left = 160;
                    let pick: Vec<bool> = rough
                        .iter_mut()
                        .map(|r| {
                            let take = *r && left > 0;
                            if take {
                                *r = false;
                                left -= 1;
                            }
                            take
                        })
                        .collect();
                    if left < 160 {
                        if !send(Out::Frame(encode(&prev, w, h, cols, &pick, 92, true))) {
                            return;
                        }
                        pace.sent.push_back(Instant::now());
                    }
                }
            }
        }
    }

    /// Thu nhỏ một nửa bằng trung bình 2x2.
    fn halve(src: &[u8], sw: usize, w: usize, h: usize, out: &mut Vec<u8>) {
        out.resize(w * h * 4, 0);
        out.par_chunks_exact_mut(w * 4).enumerate().for_each(|(y, line)| {
            let a = &src[y * 2 * sw * 4..][..w * 8];
            let b = &src[(y * 2 + 1) * sw * 4..][..w * 8];
            for ((d, a), b) in line.chunks_exact_mut(4).zip(a.chunks_exact(8)).zip(b.chunks_exact(8)) {
                for c in 0..3 {
                    d[c] = ((a[c] as u16 + a[c + 4] as u16 + b[c] as u16 + b[c + 4] as u16 + 2) / 4) as u8;
                }
            }
        });
    }

    /// Ô nào khác khung trước. Khung trước rỗng nghĩa là gửi tất cả.
    pub(super) fn diff(prev: &[u8], cur: &[u8], w: usize, h: usize, cols: usize) -> Vec<bool> {
        let rows = h.div_ceil(TILE);
        if prev.len() != cur.len() {
            return vec![true; cols * rows];
        }
        let mut dirty = vec![false; cols * rows];
        dirty.par_chunks_exact_mut(cols).enumerate().for_each(|(r, row)| {
            for y in r * TILE..((r + 1) * TILE).min(h) {
                let (a, b) = (&prev[y * w * 4..][..w * 4], &cur[y * w * 4..][..w * 4]);
                if a == b {
                    continue;
                }
                for ((d, a), b) in row.iter_mut().zip(a.chunks(TILE * 4)).zip(b.chunks(TILE * 4)) {
                    *d = *d || a != b;
                }
            }
        });
        dirty
    }

    /// Gộp các ô kề nhau thành hình chữ nhật (x, y, rộng, cao tính bằng ô), tối đa 8x4 ô.
    pub(super) fn rects(tiles: &[bool], cols: usize) -> Vec<(usize, usize, usize, usize)> {
        let rows = tiles.len() / cols;
        let mut left = tiles.to_vec();
        let mut out = vec![];
        for r in 0..rows {
            let mut c = 0;
            while c < cols {
                if !left[r * cols + c] {
                    c += 1;
                    continue;
                }
                let n = (c..cols.min(c + 8)).take_while(|i| left[r * cols + i]).count();
                let m = (r..rows.min(r + 4))
                    .take_while(|y| left[y * cols + c..][..n].iter().all(|t| *t))
                    .count();
                for y in r..r + m {
                    left[y * cols + c..][..n].fill(false);
                }
                out.push((c, r, n, m));
                c += n;
            }
        }
        out
    }

    /// Gói nhị phân: [rộng u16][cao u16] rồi lặp [x][y][w][h] u16, [độ dài] u32, JPEG.
    pub(super) fn encode(f: &[u8], w: usize, h: usize, cols: usize, tiles: &[bool], q: u8, crisp: bool) -> Vec<u8> {
        use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
        let parts: Vec<Vec<u8>> = rects(tiles, cols)
            .into_par_iter()
            .map(|(c, r, n, m)| {
                let (x, y) = (c * TILE, r * TILE);
                let (rw, rh) = ((n * TILE).min(w - x), (m * TILE).min(h - y));
                let mut px = Vec::with_capacity(rw * rh * 4);
                for line in y..y + rh {
                    px.extend_from_slice(&f[(line * w + x) * 4..][..rw * 4]);
                }
                let mut out = Vec::with_capacity(rw * rh / 4 + 1024);
                for v in [x, y, rw, rh] {
                    out.extend_from_slice(&(v as u16).to_le_bytes());
                }
                out.extend_from_slice(&[0; 4]);
                let mut e = Encoder::new(&mut out, q);
                e.set_sampling_factor(if crisp { SamplingFactor::F_1_1 } else { SamplingFactor::F_2_2 });
                if e.encode(&px, rw as u16, rh as u16, ColorType::Bgra).is_err() {
                    return vec![];
                }
                let n = (out.len() - 12) as u32;
                out[8..12].copy_from_slice(&n.to_le_bytes());
                out
            })
            .collect();
        let mut out = Vec::with_capacity(4 + parts.iter().map(Vec::len).sum::<usize>());
        out.extend_from_slice(&(w as u16).to_le_bytes());
        out.extend_from_slice(&(h as u16).to_le_bytes());
        parts.iter().for_each(|p| out.extend_from_slice(p));
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn nhip_gui_theo_duong_truyen() {
            let run = |ms: &[f64]| {
                let mut p = Pace { sent: VecDeque::new(), delay: 40.0, base: 0.0, quality: 70.0 };
                (0..300).for_each(|i| p.measured(ms[i % ms.len()]));
                (p.window(), p.quality)
            };
            assert_eq!(run(&[12.0, 18.0]), (2, 80.0), "cùng Wi-Fi");
            assert_eq!(run(&[200.0, 215.0]), (8, 80.0), "xa nhưng khoẻ thì vẫn nét và mượt");
            let mut p = Pace { sent: VecDeque::new(), delay: 40.0, base: 0.0, quality: 70.0 };
            p.measured(60.0);
            (0..40).for_each(|_| p.measured(500.0));
            assert!(p.quality < 35.0 && p.window() <= 3, "nghẽn thì phải giảm");
        }

        #[test]
        fn chi_gui_o_thay_doi() {
            let (w, h) = (200usize, 130usize);
            let cols = w.div_ceil(TILE);
            let a = vec![9u8; w * h * 4];
            let mut b = a.clone();
            assert!(diff(&[], &b, w, h, cols).iter().all(|d| *d));
            assert!(!diff(&a, &b, w, h, cols).iter().any(|d| *d));
            b[(129 * w + 199) * 4] = 0; // góc dưới phải, ô lẻ
            let d = diff(&a, &b, w, h, cols);
            assert_eq!(d.iter().filter(|x| **x).count(), 1);
            assert!(d[d.len() - 1]);
            let f = encode(&b, w, h, cols, &d, 80, false);
            let u = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]) as usize;
            assert_eq!([u(0), u(2), u(4), u(6), u(8), u(10)], [w, h, 192, 128, 8, 2]);
            assert_eq!(u32::from_le_bytes(f[12..16].try_into().unwrap()) as usize, f.len() - 16);
            assert_eq!(f[16..18], [0xFF, 0xD8]);
        }

        #[test]
        fn hinh_chu_nhat_phu_kin_khong_chong() {
            let cols = 20;
            let tiles: Vec<bool> = (0..cols * 11).map(|i| i % 7 != 0 && i % 5 != 1).collect();
            let mut hit = vec![0; tiles.len()];
            for (c, r, n, m) in rects(&tiles, cols) {
                for y in r..r + m {
                    for x in c..c + n {
                        hit[y * cols + x] += 1;
                    }
                }
            }
            for (t, h) in tiles.iter().zip(hit) {
                assert_eq!(*t as i32, h);
            }
        }
    }
}
