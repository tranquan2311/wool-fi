//! Cửa sổ của Wool-Fi. Giao diện vẫn là trang web, hiện bằng WebView2 có sẵn trong Windows.
//! Máy này một cửa sổ, mỗi máy khác một cửa sổ; liên kết lạ thì mở bằng trình duyệt.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tao::dpi::{LogicalSize, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::{EventLoopBuilderExtWindows, IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Fullscreen, Icon, Window, WindowBuilder, WindowId};
use webview2_com::ContainsFullScreenElementChangedEventHandler;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, SW_SHOWNORMAL,
};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

/// Cho biết tên máy khi địa chỉ gốc (http://ip:cổng) là một máy Wool-Fi đã thấy trong mạng.
pub type Peers = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

enum Cmd {
    Main,
    Open(String),
    Go(WindowId, String),
    Title(WindowId, String),
    Full(WindowId, bool),
    /// Trang đã trả lời có đang gửi dở hay không
    Close(WindowId, bool),
    CloseAll,
}

pub struct Ui {
    proxy: Mutex<Option<EventLoopProxy<Cmd>>>,
    main_open: Arc<AtomicBool>,
    main_url: String,
    fallback: fn(&str),
}

impl Ui {
    /// `fallback` mở giao diện theo cách cũ khi máy không có WebView2.
    pub fn start(data: &Path, main_url: String, peers: Peers, fallback: fn(&str)) -> Self {
        let main_open = Arc::new(AtomicBool::new(false));
        let mut proxy = None;
        if wry::webview_version().is_ok() {
            let (tx, rx) = std::sync::mpsc::channel();
            let (data, url, open) = (data.to_path_buf(), main_url.clone(), main_open.clone());
            std::thread::spawn(move || {
                let events = EventLoopBuilder::<Cmd>::with_user_event().with_any_thread(true).build();
                let proxy = events.create_proxy();
                let _ = tx.send(events.create_proxy());
                let mut all = Windows::new(data, url, peers, fallback, proxy, open);
                events.run(move |event, target, flow| {
                    *flow = ControlFlow::Wait;
                    all.handle(event, target);
                });
            });
            proxy = rx.recv().ok();
        }
        Self { proxy: Mutex::new(proxy), main_open, main_url, fallback }
    }

    fn send(&self, cmd: Cmd) -> bool {
        let p = self.proxy.lock().unwrap_or_else(|e| e.into_inner());
        p.as_ref().is_some_and(|p| p.send_event(cmd).is_ok())
    }

    /// Mở cửa sổ chính, hoặc đưa nó lên trước.
    pub fn show(&self) {
        if !self.send(Cmd::Main) {
            (self.fallback)(&self.main_url);
        }
    }

    pub fn is_open(&self) -> bool {
        self.main_open.load(Ordering::Relaxed)
    }

    pub fn close_all(&self) {
        self.send(Cmd::CloseAll);
    }
}

struct Win {
    // Phải huỷ trang trước cửa sổ chứa nó.
    view: WebView,
    win: Window,
    /// Địa chỉ gốc của trang, cũng là khoá để không mở hai cửa sổ cho cùng một máy
    origin: String,
    peer: Option<String>,
    main: bool,
    closing: bool,
}

struct Windows {
    web: WebContext,
    sizes: PathBuf,
    main_url: String,
    peers: Peers,
    fallback: fn(&str),
    proxy: EventLoopProxy<Cmd>,
    main_open: Arc<AtomicBool>,
    list: HashMap<WindowId, Win>,
}

/// "http://10.0.0.2:47800/remote" -> "http://10.0.0.2:47800"
fn origin(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    if !matches!(&url[..start], "http://" | "https://") {
        return None;
    }
    let end = url[start..].find(['/', '?', '#']).map_or(url.len(), |i| start + i);
    // Có tên đăng nhập trong địa chỉ thì dễ nhìn nhầm máy: coi là lạ.
    (end > start && !url[start..end].contains('@')).then_some(&url[..end])
}

fn is_remote(url: &str) -> bool {
    origin(url).is_some_and(|o| url[o.len()..].split(['?', '#']).next() == Some("/remote"))
}

/// Mở bằng trình duyệt của người dùng. Chỉ nhận địa chỉ web, không chạy file hay giao thức khác.
fn browse(url: &str) {
    if origin(url).is_some() {
        unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };
    }
}

/// Nền kính của Windows 11. Bản cũ hơn không có thì trang tự tô nền.
fn glass(win: &Window) -> bool {
    let kind = DWMSBT_TRANSIENTWINDOW;
    unsafe {
        DwmSetWindowAttribute(
            HWND(win.hwnd() as _),
            DWMWA_SYSTEMBACKDROP_TYPE,
            &kind as *const _ as *const _,
            std::mem::size_of_val(&kind) as u32,
        )
    }
    .is_ok()
}

const MARK: &str = "new MutationObserver((_, o) => { const h = document.documentElement; \
    if (h) { h.classList.add('win'); o.disconnect(); } }).observe(document, { childList: true });";
/// Hỏi trang xem có đang gửi dở không, giống trình duyệt hỏi trước khi đóng thẻ.
const BUSY: &str = "(() => { const e = new Event('beforeunload', { cancelable: true }); \
    dispatchEvent(e); return e.defaultPrevented; })()";

impl Windows {
    fn new(data: PathBuf, main_url: String, peers: Peers, fallback: fn(&str), proxy: EventLoopProxy<Cmd>, main_open: Arc<AtomicBool>) -> Self {
        Self {
            web: WebContext::new(Some(data.join("webview"))),
            sizes: data.join("windows.json"),
            main_url,
            peers,
            fallback,
            proxy,
            main_open,
            list: HashMap::new(),
        }
    }

    fn handle(&mut self, event: Event<Cmd>, target: &EventLoopWindowTarget<Cmd>) {
        match event {
            Event::UserEvent(Cmd::Main) => {
                let url = self.main_url.clone();
                self.open(&url, true, target);
            }
            Event::UserEvent(Cmd::Open(url)) => self.open(&url, false, target),
            Event::UserEvent(Cmd::Go(id, url)) => {
                if let Some(w) = self.list.get_mut(&id) {
                    if let Some(o) = origin(&url) {
                        w.origin = o.into();
                    }
                    let _ = w.view.load_url(&url);
                }
            }
            Event::UserEvent(Cmd::Title(id, title)) => {
                if let Some(w) = self.list.get(&id) {
                    w.win.set_title(&match &w.peer {
                        Some(name) if !title.contains(name.as_str()) => format!("{title} - {name}"),
                        _ => title,
                    });
                }
            }
            Event::UserEvent(Cmd::Full(id, on)) => {
                if let Some(w) = self.list.get(&id) {
                    w.win.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                }
            }
            Event::UserEvent(Cmd::Close(id, busy)) => {
                let Some(w) = self.list.get(&id) else { return };
                if busy {
                    let text = w!("Đang gửi file. Đóng cửa sổ thì phần đang gửi sẽ dừng lại.\n\nVẫn đóng?");
                    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
                    let hwnd = HWND(w.win.hwnd() as _);
                    if unsafe { MessageBoxW(Some(hwnd), text, w!("Wool-Fi"), style) } != IDYES {
                        if let Some(w) = self.list.get_mut(&id) {
                            w.closing = false;
                        }
                        return;
                    }
                }
                self.close(id);
            }
            Event::UserEvent(Cmd::CloseAll) => {
                for id in self.list.keys().copied().collect::<Vec<_>>() {
                    self.close(id);
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                let Some(w) = self.list.get_mut(&window_id) else { return };
                let proxy = self.proxy.clone();
                let asked = !w.closing
                    && w.view
                        .evaluate_script_with_callback(BUSY, move |r| {
                            let _ = proxy.send_event(Cmd::Close(window_id, r == "true"));
                        })
                        .is_ok();
                // Trang bị treo nên không trả lời: bấm đóng lần nữa là đóng luôn.
                w.closing = true;
                if !asked {
                    self.close(window_id);
                }
            }
            _ => {}
        }
    }

    fn saved(&self) -> Value {
        std::fs::read(&self.sizes).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}))
    }

    fn close(&mut self, id: WindowId) {
        let Some(w) = self.list.remove(&id) else { return };
        if w.main {
            self.main_open.store(false, Ordering::Relaxed);
        }
        if w.win.is_minimized() || w.win.fullscreen().is_some() {
            return;
        }
        let mut all = self.saved();
        let key = if w.main { "main" } else { "peer" };
        let max = w.win.is_maximized();
        let size = w.win.inner_size().to_logical::<f64>(w.win.scale_factor());
        // Đang phóng to thì giữ cỡ cũ để lần sau thu nhỏ lại vẫn vừa.
        if !max || all[key].is_null() {
            all[key] = json!({"w": size.width, "h": size.height});
        }
        all[key]["max"] = max.into();
        let _ = std::fs::write(&self.sizes, all.to_string());
    }

    fn open(&mut self, url: &str, main: bool, target: &EventLoopWindowTarget<Cmd>) {
        let Some(from) = origin(url).map(str::to_string) else { return };
        let page = url[from.len()..].len() > 1 && !main && !is_remote(url);
        if let Some(w) = self.list.values().find(|w| !page && w.main == main && w.origin == from) {
            if is_remote(url) && !w.view.url().is_ok_and(|u| is_remote(&u)) {
                let _ = w.view.load_url(url);
            }
            w.win.set_minimized(false);
            w.win.set_focus();
            return;
        }
        let made = self.create(url, &from, main, page, target);
        match made {
            Ok(w) => {
                if main {
                    self.main_open.store(true, Ordering::Relaxed);
                }
                self.list.insert(w.win.id(), w);
            }
            Err(_) => (self.fallback)(url),
        }
    }

    fn create(&mut self, url: &str, from: &str, main: bool, page: bool, target: &EventLoopWindowTarget<Cmd>) -> Result<Win, Box<dyn std::error::Error>> {
        let peer = if main { None } else { (self.peers)(from) };
        let saved = &self.saved()[if main { "main" } else { "peer" }];
        let (dw, dh) = if main { (1040.0, 720.0) } else { (1280.0, 800.0) };
        let size = |key: &str, default: f64| saved[key].as_f64().filter(|v| (300.0..8000.0).contains(v)).unwrap_or(default);
        // build.rs gắn biểu tượng với số 1.
        let icon = |px| Icon::from_resource(1, Some(PhysicalSize::new(px, px))).ok();
        let win = WindowBuilder::new()
            .with_title(peer.as_deref().unwrap_or("Wool-Fi"))
            .with_inner_size(LogicalSize::new(size("w", dw), size("h", dh)))
            .with_min_inner_size(LogicalSize::new(380.0, 480.0))
            .with_maximized(saved["max"] == true)
            .with_window_icon(icon(32))
            .with_taskbar_icon(icon(256))
            .with_transparent(true)
            // Không có lớp vẽ riêng thì kính của Windows mới hiện qua được trang.
            .with_no_redirection_bitmap(true)
            .with_drag_and_drop(false)
            .build(target)?;
        let id = win.id();
        let clear = glass(&win);

        let (send, peers, home) = (self.proxy.clone(), self.peers.clone(), from.to_string());
        let own = move |u: &str| origin(u).is_some_and(|o| o == home || (!main && peers(o).is_some()));
        let navigate = {
            let own = own.clone();
            move |u: String| {
                let ok = own(&u) || u == "about:blank";
                if !ok {
                    browse(&u);
                }
                ok
            }
        };
        let peers = self.peers.clone();
        let popup = move |u: String, _| {
            let known = origin(&u).is_some_and(|o| peers(o).is_some());
            let _ = if own(&u) {
                // Điều khiển thì vào ngay trong cửa sổ của máy đó; file, ảnh thì mở cửa sổ khác.
                send.send_event(if is_remote(&u) { Cmd::Go(id, u) } else { Cmd::Open(u) })
            } else if known {
                send.send_event(Cmd::Open(u))
            } else {
                browse(&u);
                Ok(())
            };
            NewWindowResponse::Deny
        };
        let titles = self.proxy.clone();
        let mut view = WebViewBuilder::new_with_web_context(&mut self.web)
            .with_url(url)
            .with_transparent(clear)
            .with_autoplay(true)
            .with_hotkeys_zoom(true)
            // F5, Ctrl+F, Ctrl+P... phải tới được máy đang điều khiển.
            .with_browser_accelerator_keys(false)
            .with_navigation_handler(navigate)
            .with_new_window_req_handler(popup)
            .with_document_title_changed_handler(move |t| {
                let _ = titles.send_event(Cmd::Title(id, t));
            });
        if clear && !page {
            view = view.with_initialization_script_for_main_only(MARK, true);
        }
        let view = view.build(&win)?;
        let full = self.proxy.clone();
        let changed = ContainsFullScreenElementChangedEventHandler::create(Box::new(move |v, _| {
            if let Some(v) = v {
                let mut on = Default::default();
                unsafe { v.ContainsFullScreenElement(&mut on)? };
                let _ = full.send_event(Cmd::Full(id, on.as_bool()));
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe { view.webview().add_ContainsFullScreenElementChanged(&changed, &mut token)? };
        win.set_focus();
        Ok(Win { view, win, origin: from.into(), peer, main, closing: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tach_dia_chi_goc() {
        assert_eq!(origin("http://10.0.0.2:47800/remote"), Some("http://10.0.0.2:47800"));
        assert_eq!(origin("http://10.0.0.2:47800"), Some("http://10.0.0.2:47800"));
        assert_eq!(origin("https://a.ts.net?x=/"), Some("https://a.ts.net"));
        for bad in ["file:///C:/a.exe", "javascript:alert(1)", "ms-settings:x", "http://", "http://10.0.0.2:47800@evil.example/", ""] {
            assert_eq!(origin(bad), None, "{bad}");
        }
        assert!(is_remote("http://10.0.0.2:47800/remote?x") && !is_remote("http://10.0.0.2:47800/remotes"));
        assert!(!is_remote("http://10.0.0.2:47800/") && !is_remote("x"));
    }
}
