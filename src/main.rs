// Không hiện cửa sổ đen; phần mềm nằm ở biểu tượng cạnh đồng hồ.
#![cfg_attr(windows, windows_subsystem = "windows")]

use ketnoi::remote::Stop;
use ketnoi::state::{App, Config};
use ketnoi::{system, update};
use ketnoi::util::computer_name;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const HELP: &str = "Wool-Fi - kết nối máy tính và điện thoại qua mạng nội bộ

Cách dùng: Wool-Fi.exe [tuỳ chọn]
  --port <số>        Cổng mạng (mặc định 47800)
  --name <tên>       Tên máy hiển thị cho thiết bị khác
  --files <thư mục>  Nơi lưu file nhận được (mặc định Downloads/Wool-Fi)
  --data <thư mục>   Nơi lưu danh sách thiết bị và lịch sử
  --hidden           Chạy ẩn, không tự mở giao diện (dùng khi tự chạy cùng Windows)
  --local            Chỉ mở trên chính máy này, thiết bị khác không vào được
  --allow-public     Nhận cả kết nối từ địa chỉ ngoài mạng nội bộ (không khuyến khích)
  --help             Hiện hướng dẫn này";

/// Tên cũ của phần mềm. Dữ liệu và thư mục nhận file đã có thì dùng tiếp, không chuyển chỗ.
const OLD_NAME: &str = "KetNoi";

struct Args {
    port: u16,
    name: String,
    files: PathBuf,
    data: PathBuf,
    open: bool,
    allow_public: bool,
    local: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        port: 47800,
        name: computer_name(),
        files: dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(OLD_NAME),
        data: dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join(OLD_NAME),
        open: true,
        allow_public: false,
        local: false,
    };
    if !a.files.is_dir() {
        a.files.set_file_name("Wool-Fi");
    }
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("Thiếu giá trị cho {arg}"));
        match arg.as_str() {
            "--port" => a.port = value()?.parse().map_err(|_| "Cổng không hợp lệ".to_string())?,
            "--name" => a.name = value()?,
            "--files" => a.files = value()?.into(),
            "--data" => a.data = value()?.into(),
            "--no-open" | "--hidden" => a.open = false,
            "--local" => a.local = true,
            "--allow-public" => a.allow_public = true,
            "--help" | "-h" => {
                system::attach_console();
                println!("{HELP}");
                std::process::exit(0);
            }
            _ => return Err(format!("Không hiểu tuỳ chọn {arg}. Chạy với --help để xem hướng dẫn.")),
        }
    }
    Ok(a)
}

fn local_url(port: u16, admin: &str) -> String {
    format!("http://127.0.0.1:{port}/#a={admin}")
}

/// Mở giao diện dạng cửa sổ ứng dụng bằng Edge, không có thì dùng trình duyệt mặc định.
fn open_ui(url: &str) {
    if cfg!(windows) {
        for base in ["ProgramFiles(x86)", "ProgramFiles"] {
            let Some(dir) = std::env::var_os(base) else { continue };
            let edge = Path::new(&dir).join("Microsoft/Edge/Application/msedge.exe");
            if edge.is_file()
                && Command::new(edge)
                    .arg(format!("--app={url}"))
                    .arg("--window-size=1080,760")
                    .spawn()
                    .is_ok()
            {
                return;
            }
        }
        let _ = Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    } else if cfg!(target_os = "macos") {
        let _ = Command::new("open").arg(url).spawn();
    } else {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

/// Nếu phần mềm đang chạy sẵn thì trả về liên kết mở lại giao diện của nó.
fn running_instance(runtime: &Path) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(runtime).ok()?).ok()?;
    let port = u16::try_from(v["port"].as_u64()?).ok()?;
    let (hub, admin) = (v["hub"].as_str()?, v["admin"].as_str()?);
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(b"GET /api/me HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").ok()?;
    let mut body = String::new();
    s.take(8192).read_to_string(&mut body).ok()?;
    body.contains(hub).then(|| local_url(port, admin))
}

/// Việc còn lại sau khi đã thoát hẳn: thay file bằng bản mới tải.
struct Swap {
    exe: PathBuf,
    new: PathBuf,
    runtime: PathBuf,
}

async fn run() -> Result<Option<Swap>, String> {
    let args = parse_args()?;
    let runtime = args.data.join("runtime.json");
    if let Some(url) = running_instance(&runtime) {
        println!("Wool-Fi đang chạy sẵn, mở lại giao diện.");
        if args.open {
            open_ui(&url);
        }
        return Ok(None);
    }
    // Lấy trước khi file bị đổi tên lúc cập nhật.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    update::clean();

    system::repair_autostart();
    let mut listener = None;
    let bind = if args.local { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    for port in args.port..=args.port.saturating_add(20) {
        if let Ok(l) = tokio::net::TcpListener::bind((bind, port)).await {
            listener = Some(l);
            break;
        }
    }
    let listener = listener.ok_or(format!("Không mở được cổng {} trở đi", args.port))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let app = App::load(Config {
        name: args.name,
        port,
        data_dir: args.data,
        files_dir: args.files,
        allow_public: args.allow_public,
        ask: ketnoi::remote::ask,
        banner: true,
    })
    .map_err(|e| format!("Không tạo được thư mục dữ liệu: {e}"))?;
    let app = Arc::new(app);
    let info = serde_json::json!({"port": port, "hub": app.hub_id, "admin": app.admin});
    std::fs::write(&runtime, info.to_string()).map_err(|e| e.to_string())?;

    println!("\n  Wool-Fi đang chạy trên {}\n", app.cfg.name);
    for ip in app.addrs() {
        println!("  Mở trên điện thoại / máy khác:  http://{ip}:{port}");
    }
    println!("  Mã ghép nối:                    {}", app.lock().pin);
    println!("  File nhận được lưu tại:         {}", app.cfg.files_dir.display());
    let quit = Arc::new(Stop::default());
    #[cfg(windows)]
    {
        let (name, url, quit) = (app.cfg.name.clone(), local_url(port, &app.admin), quit.clone());
        std::thread::spawn(move || system::tray(&name, move || open_ui(&url), quit));
    }

    if args.open {
        open_ui(&local_url(port, &app.admin));
    }
    let res = tokio::select! {
        r = ketnoi::serve(app.clone(), listener) => r.map_err(|e| e.to_string()),
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = quit.wait() => Ok(()),
        _ = app.restart.wait() => {
            // Để trả lời xong cho cửa sổ vừa bấm Cập nhật.
            tokio::time::sleep(Duration::from_millis(500)).await;
            Ok(())
        }
    };
    app.save();
    let _ = std::fs::remove_file(&runtime);
    system::remove_tray();
    res?;
    let new = app.ready.lock().unwrap_or_else(|e| e.into_inner()).take();
    Ok(new.map(|new| Swap { exe, new, runtime }))
}

fn main() {
    let done = tokio::runtime::Runtime::new().map_err(|e| e.to_string()).and_then(|rt| {
        let r = rt.block_on(run());
        // Đóng hết kết nối để bản mới mở lại được đúng cổng.
        rt.shutdown_timeout(Duration::from_secs(3));
        r
    });
    let done = done.and_then(|swap| {
        let Some(s) = swap else { return Ok(()) };
        // Cửa sổ đang mở tự nối lại nên không mở thêm cái mới.
        let mut args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--hidden" && a != "--no-open").collect();
        args.push("--hidden".into());
        update::swap(&s.exe, &s.new, &args, || running_instance(&s.runtime).is_some())
    });
    if let Err(e) = done {
        system::show_error(&e);
        std::process::exit(1);
    }
}
