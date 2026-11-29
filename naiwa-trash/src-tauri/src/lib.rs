mod model;
mod platform;
mod service;
mod store;

use model::*;
use service::Service;
use std::{collections::HashMap, path::PathBuf, sync::{Arc, Mutex}, time::Duration};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

struct DropGrant { paths: Vec<PathBuf>, issued_at: u64 }
struct AppState {
    service: Arc<Mutex<Service>>,
    drops: Mutex<HashMap<String, DropGrant>>,
    settings_window: Mutex<()>,
    runtime: RuntimeConfig,
    // 首次启动时如果带着文件参数，先存下来等前端就绪后再取走。
    pending_launch: Mutex<Vec<PathBuf>>,
}

#[derive(Clone, serde::Serialize)]
struct DropNotice { token: String, count: usize, x: f64, y: f64 }

#[derive(Clone, serde::Serialize)]
struct IconRect { left: f64, top: f64, right: f64, bottom: f64 }

#[derive(Clone, serde::Serialize)]
struct SummonNotice {
    token: String, count: usize, name: String,
    x: Option<f64>, y: Option<f64>, icon: Option<IconRect>,
}

// 去屏幕上找这个文件的图标。找不到（比如在资源管理器里但被别的窗口挡住）就返回 None。
fn icon_rect_for(path: &std::path::Path) -> Option<IconRect> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let (left, top, right, bottom) = platform::icon_rect(&name)?;
    Some(IconRect { left, top, right, bottom })
}

// 右键菜单传进来的是 --eat "C:\path\a.txt"，直接双击启动时没有路径。
fn paths_from_args(argv: &[String]) -> Vec<PathBuf> {
    argv.iter().skip(1)
        .filter(|arg| !arg.starts_with('-'))
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect()
}

fn file_label(paths: &[PathBuf]) -> String {
    paths.first().and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "这个文件".into())
}

// 被右键召唤：登记一次投喂授权，把奶蛙叫出来并让前端弹确认气泡。
fn dispatch_summon(app: &AppHandle, paths: Vec<PathBuf>) {
    if paths.is_empty() { let _ = show_pet(app); return; }
    let token = uuid::Uuid::new_v4().to_string();
    let count = paths.len();
    let name = file_label(&paths);
    let probe = paths.first().cloned();
    {
        let state = app.state::<AppState>();
        let Ok(mut grants) = state.drops.lock() else { return };
        grants.retain(|_, grant| now().saturating_sub(grant.issued_at) <= state.runtime.drop_ttl_seconds);
        grants.insert(token.clone(), DropGrant { paths, issued_at: now() });
    }
    let (x, y) = match platform::cursor_position() {
        Some((x, y)) => (Some(x), Some(y)),
        None => (None, None),
    };
    let _ = show_pet(app);
    // UIA 查找要几百毫秒，放后台算，别卡住窗口重绘
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let icon = tauri::async_runtime::spawn_blocking(move || probe.and_then(|p| icon_rect_for(&p)))
            .await.ok().flatten();
        let _ = app.emit_to("pet", "summon-files",
            SummonNotice { token, count, name, x, y, icon });
    });
}

fn only_window(window: &WebviewWindow, label: &str) -> Result<(), String> {
    if window.label() == label { Ok(()) } else { Err("此操作不适用于当前窗口。".into()) }
}

async fn operate<T, F>(app: AppHandle, service: Arc<Mutex<Service>>, action: F) -> Result<T, String>
where T: Send + 'static, F: FnOnce(&mut Service) -> Result<T, String> + Send + 'static {
    tauri::async_runtime::spawn_blocking(move || {
        let mut service = service.lock().map_err(|e| e.to_string())?;
        let result = action(&mut service);
        let _ = app.emit("state-changed", service.state());
        result
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_state(app: AppHandle, state: State<'_, AppState>) -> Result<AppSnapshot, String> {
    operate(app, state.service.clone(), |service| Ok(service.state())).await
}

#[tauri::command]
async fn refresh_trash(app: AppHandle, state: State<'_, AppState>) -> Result<AppSnapshot, String> {
    operate(app, state.service.clone(), |service| {
        let _ = service.refresh();
        Ok(service.state())
    }).await
}

#[tauri::command]
async fn save_settings(window: WebviewWindow, app: AppHandle, state: State<'_, AppState>,
    settings: Settings) -> Result<AppSnapshot, String> {
    only_window(&window, "settings")?;
    operate(app, state.service.clone(), move |service| service.settings(settings)).await
}

#[tauri::command]
async fn recycle_drop(window: WebviewWindow, app: AppHandle, state: State<'_, AppState>,
    token: String) -> Result<FeedReceipt, String> {
    only_window(&window, "pet")?;
    let grant = state.drops.lock().map_err(|e| e.to_string())?.remove(&token)
        .ok_or("这次文件拖放已失效，请重新拖入。")?;
    if now().saturating_sub(grant.issued_at) > state.runtime.drop_ttl_seconds {
        return Err("这次文件拖放已过期，请重新拖入。".into());
    }
    operate(app, state.service.clone(), move |service| Ok(service.feed(grant.paths))).await
}

#[tauri::command]
fn discard_drop(state: State<'_, AppState>, token: String) -> Result<(), String> {
    state.drops.lock().map_err(|e| e.to_string())?.remove(&token);
    Ok(())
}

#[tauri::command]
async fn clean_now(window: WebviewWindow, app: AppHandle, state: State<'_, AppState>) -> Result<CleanupReceipt, String> {
    only_window(&window, "settings")?;
    let receipt = operate(app.clone(), state.service.clone(),
        |service| service.cleanup("手动清理")).await?;
    if receipt.removed_items > 0 { let _ = app.emit_to("pet", "cleanup-complete", &receipt); }
    Ok(receipt)
}

#[tauri::command]
async fn open_trash() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(platform::open_trash).await.map_err(|e| e.to_string())?
}

fn open_settings(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _guard = state.settings_window.lock().map_err(|e| e.to_string())?;
    if let Some(window) = app.get_webview_window("settings") {
        window.show().map_err(|e| e.to_string())?;
        return window.set_focus().map_err(|e| e.to_string());
    }
    WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("奶蛙回收站 · 设置").inner_size(500.0, 560.0)
        .skip_taskbar(true).resizable(false).build().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn show_settings(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_settings(&app)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn hide_pet(window: WebviewWindow) -> Result<(), String> {
    only_window(&window, "pet")?;
    window.hide().map_err(|e| e.to_string())
}

fn show_pet(app: &AppHandle) -> Result<(), String> {
    let window = app.get_webview_window("pet").ok_or("找不到奶蛙窗口。")?;
    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
fn exit_app(app: AppHandle) { app.exit(0); }

#[derive(Clone, serde::Deserialize)]
struct RunSpec {
    // 目标图标的屏幕坐标（物理像素，UIA 给的就是这个）
    cx: f64, cy: f64,
    // 奶蛙头顶距离图标底部多远（物理像素）
    gap: f64,
    speed: f64, min_ms: u64, max_ms: u64,
}

// 一次搞定"从屏幕外跑进来 + 跑到目标"：窗口几何全在 Rust 里算，不依赖前端的显示器 API。
// 全部使用物理像素，前端只负责给出目标点的物理坐标。
#[tauri::command]
async fn run_in(window: WebviewWindow, spec: RunSpec) -> Result<(), String> {
    only_window(&window, "pet")?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    // 显示器信息直接问 Windows 要（物理像素，不受 DPI 缩放影响）。
    let bounds = platform::display_bounds();
    let monitor = bounds.iter().find(|b| {
        spec.cx >= b.0 && spec.cx < b.0 + b.2
            && spec.cy >= b.1 && spec.cy < b.1 + b.3
    }).or_else(|| bounds.first()).copied();
    tauri::async_runtime::spawn_blocking(move || {
        let mut from = window.outer_position().map_err(|e| e.to_string())?;
        // 目标所在屏幕（拿不到就用主屏兜底）
        let (mon_x, mon_y, mon_w, mon_h) = monitor.unwrap_or((0.0, 0.0, 1920.0, 1080.0));
        let right = mon_x + mon_w;
        let bottom = mon_y + mon_h;
        let w = size.width as f64;
        let h = size.height as f64;
        // 奶蛙在窗口里贴着底部：窗口底部留 14px 内边距 + 身体高度。
        // 身体高度与窗口高度的比例是固定的（见 config/defaults.json 的 pet 段），
        // 这里按同样的比例从实际窗口尺寸反推，保证缩放后依然对得准。
        let body = h * 0.738;
        // 窗口左上角：横向对准图标中心，纵向让奶蛙站在图标下方
        let tx = spec.cx - w / 2.0;
        let ty = spec.cy + spec.gap - (h - body);
        // 别让它跑出屏幕
        let tx = tx.clamp(mon_x, (mon_x + mon_w - w).max(mon_x));
        let ty = ty.clamp(mon_y, (bottom - h).max(mon_y));

        // 只做水平方向的进场：奶蛙从屏幕左右某一侧的外面跑进来，
        // 竖直方向始终和目标对齐，一路横穿过去。这样它始终在屏幕的同一高度，
        // 既看得见全貌，跑动距离也够长。
        let from_left = tx + w / 2.0 - mon_x <= right - (tx + w / 2.0);
        let start_x = if from_left { mon_x - w - 8.0 } else { right + 8.0 };
        let mut start = (start_x, ty);

        // 先瞬移到起点，等它真的到了再开始跑
        let jumped = window.set_position(tauri::PhysicalPosition::new(start.0 as i32, start.1 as i32));
        {
            use std::io::Write;
            let mut log = std::fs::OpenOptions::new()
                .create(true).append(true)
                .open(std::env::temp_dir().join("naiwa-run.log")).ok();
            if let Some(file) = log.as_mut() {
                let _ = writeln!(file, "mon=({mon_x},{mon_y},{mon_w},{mon_h}) icon=({},{}) win=({tx:.0},{ty:.0}) start=({},{}) w={w} h={h} from=({},{}) jump={:?}",
                    spec.cx as i32, spec.cy as i32, start.0 as i32, start.1 as i32,
                    from.x, from.y, jumped.as_ref().err().map(|e| e.to_string()));
            }
        }
        if jumped.is_ok() {
            std::thread::sleep(Duration::from_millis(140));
            from = tauri::PhysicalPosition::new(start.0 as i32, start.1 as i32);
        } else {
            // 移到屏幕外被系统拒了，退回贴着屏幕边缘起跑
            start = if from_left { (mon_x, ty) } else { (right - w, ty) };
            if window.set_position(tauri::PhysicalPosition::new(start.0 as i32, start.1 as i32)).is_ok() {
                std::thread::sleep(Duration::from_millis(140));
                from = tauri::PhysicalPosition::new(start.0 as i32, start.1 as i32);
            }
        }
        let distance = ((tx - from.x as f64).powi(2) + (ty - from.y as f64).powi(2)).sqrt();
        let ms = ((distance / spec.speed).round() as u64).clamp(spec.min_ms, spec.max_ms).max(1);
        let steps = (ms / 16).max(1);
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            let eased = t * t * (3.0 - 2.0 * t);
            let nx = from.x as f64 + (tx - from.x as f64) * eased;
            let ny = from.y as f64 + (ty - from.y as f64) * eased;
            if window.set_position(tauri::PhysicalPosition::new(nx.round() as i32, ny.round() as i32)).is_err() {
                return Err("移动奶蛙窗口失败。".to_string());
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        Ok(())
    }).await.map_err(|e| e.to_string())?
}

// 直接把窗口放到某点（物理像素），用来把奶蛙先藏到屏幕边缘外，再让它跑进来。
#[tauri::command]
fn jump_to(window: WebviewWindow, x: f64, y: f64) -> Result<(), String> {
    only_window(&window, "pet")?;
    window.set_position(tauri::PhysicalPosition::new(x.round() as i32, y.round() as i32))
        .map_err(|e| e.to_string())
}

// 所有显示器的物理像素矩形，前端用来判断空间够不够（气泡往哪儿放）。
#[tauri::command]
fn display_bounds() -> Vec<[f64; 4]> {
    platform::display_bounds().into_iter().map(|b| [b.0, b.1, b.2, b.3]).collect()
}

// 把奶蛙窗口平滑挪到目标点（物理像素，约 60fps）。跑过去找文件就靠它。
#[tauri::command]
async fn glide_to(window: WebviewWindow, x: f64, y: f64, ms: u64) -> Result<(), String> {
    only_window(&window, "pet")?;
    let start = window.outer_position().map_err(|e| e.to_string())?;
    let steps = (ms / 16).max(1);
    tauri::async_runtime::spawn_blocking(move || {
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            let eased = t * t * (3.0 - 2.0 * t);
            let nx = start.x as f64 + (x - start.x as f64) * eased;
            let ny = start.y as f64 + (y - start.y as f64) * eased;
            if window.set_position(tauri::PhysicalPosition::new(nx.round() as i32, ny.round() as i32)).is_err() {
                return Err("移动奶蛙窗口失败。".to_string());
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        Ok(())
    }).await.map_err(|e| e.to_string())?
}

// 前端就绪后主动来取：首次启动带文件参数时，确认气泡就靠它弹出来。
#[tauri::command]
fn take_launch_request(state: State<'_, AppState>) -> Option<SummonNotice> {
    let mut pending = state.pending_launch.lock().ok()?;
    if pending.is_empty() { return None; }
    let paths: Vec<PathBuf> = std::mem::take(&mut *pending);
    drop(pending);
    let token = uuid::Uuid::new_v4().to_string();
    let count = paths.len();
    let name = file_label(&paths);
    let probe = paths.first().cloned();
    {
        let mut grants = state.drops.lock().ok()?;
        grants.insert(token.clone(), DropGrant { paths, issued_at: now() });
    }
    let (x, y) = match platform::cursor_position() {
        Some((x, y)) => (Some(x), Some(y)),
        None => (None, None),
    };
    // 首次启动时多等几百毫秒没关系，这里同步算，省得前端还要等第二次事件。
    let icon = probe.as_ref().and_then(|path| icon_rect_for(path));
    Some(SummonNotice { token, count, name, x, y, icon })
}

fn monitor(app: AppHandle, service: Arc<Mutex<Service>>, seconds: u64) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(seconds));
        let Ok(mut service) = service.lock() else { break };
        let result = service.tick();
        let _ = app.emit("state-changed", service.state());
        match result {
            Some(Ok(receipt)) if receipt.removed_items > 0 => {
                let _ = app.emit_to("pet", "cleanup-complete", receipt);
            }
            Some(Err(error)) => { let _ = app.emit_to("pet", "operation-error", error); }
            _ => {}
        }
    });
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            dispatch_summon(app, paths_from_args(&argv));
        }))
        .plugin(tauri_plugin_window_state::Builder::default()
            .with_state_flags(tauri_plugin_window_state::StateFlags::POSITION).build())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let defaults: Defaults = serde_json::from_str(include_str!("../../config/defaults.json"))?;
            defaults.settings.validate().map_err(std::io::Error::other)?;
            let runtime = defaults.runtime.clone();
            let launch_paths = paths_from_args(&std::env::args().collect::<Vec<_>>());
            let store = store::Store::new(app.path().app_data_dir()?).map_err(std::io::Error::other)?;
            let service = Arc::new(Mutex::new(Service::new(store, defaults).map_err(std::io::Error::other)?));
            app.manage(AppState { service: service.clone(), drops: Mutex::new(HashMap::new()),
                settings_window: Mutex::new(()), runtime: runtime.clone(),
                pending_launch: Mutex::new(launch_paths) });
            // 每次启动都重写一遍右键菜单：程序挪了位置，注册的命令也能跟着更正。
            if let Err(error) = platform::register_shell_menu() {
                eprintln!("{error}");
            }
            use tauri::{menu::{Menu, MenuItem}, tray::TrayIconBuilder};
            let settings = MenuItem::with_id(app, "settings", "设置与清理", true, None::<&str>)?;
            let show = MenuItem::with_id(app, "show", "显示奶蛙", true, None::<&str>)?;
            let hide = MenuItem::with_id(app, "hide", "收起奶蛙", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出奶蛙", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &hide, &settings, &quit])?;
            let mut tray = TrayIconBuilder::new().menu(&menu).tooltip("奶蛙回收站");
            if let Some(icon) = app.default_window_icon() { tray = tray.icon(icon.clone()); }
            tray.on_menu_event(|app, event| match event.id().as_ref() {
                "settings" => {
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(error) = show_settings(app.clone()).await {
                            let _ = app.emit_to("pet", "operation-error", error);
                        }
                    });
                }
                "show" => { let _ = show_pet(app); }
                "hide" => { if let Some(window) = app.get_webview_window("pet") { let _ = window.hide(); } }
                "quit" => app.exit(0),
                _ => {}
            }).build(app)?;
            monitor(app.handle().clone(), service, runtime.monitor_seconds);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "pet" { return; }
            if let tauri::WindowEvent::DragDrop(DragDropEvent::Drop { paths, position }) = event {
                let state = window.state::<AppState>();
                let Ok(mut grants) = state.drops.lock() else { return };
                grants.retain(|_, grant| now().saturating_sub(grant.issued_at) <= state.runtime.drop_ttl_seconds);
                if grants.len() >= state.runtime.max_pending_drops {
                    let _ = window.emit("operation-error", "还有太多文件在排队，请稍后再拖入。");
                    return;
                }
                let token = uuid::Uuid::new_v4().to_string();
                grants.insert(token.clone(), DropGrant { paths: paths.clone(), issued_at: now() });
                let _ = window.emit("files-dropped", DropNotice {
                    token, count: paths.len(), x: position.x, y: position.y,
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state, refresh_trash, save_settings, recycle_drop, discard_drop,
            clean_now, open_trash, show_settings, hide_pet, exit_app, take_launch_request,
            glide_to, jump_to, run_in, display_bounds
        ])
        .run(tauri::generate_context!())
        .expect("奶蛙回收站启动失败");
}
