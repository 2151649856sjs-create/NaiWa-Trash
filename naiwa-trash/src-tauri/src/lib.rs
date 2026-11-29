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
struct SummonNotice { token: String, count: usize, name: String }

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
    let state = app.state::<AppState>();
    let token = uuid::Uuid::new_v4().to_string();
    let count = paths.len();
    let name = file_label(&paths);
    {
        let Ok(mut grants) = state.drops.lock() else { return };
        grants.retain(|_, grant| now().saturating_sub(grant.issued_at) <= state.runtime.drop_ttl_seconds);
        grants.insert(token.clone(), DropGrant { paths, issued_at: now() });
    }
    let _ = show_pet(app);
    trace(&format!("dispatch_summon 发出 summon-files token={token} count={count} name={name}"));
    let _ = app.emit_to("pet", "summon-files", SummonNotice { token, count, name });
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
    trace(&format!("recycle_drop 收到 token={token}"));
    let removed = state.drops.lock().map_err(|e| e.to_string())?.remove(&token);
    let grant = match removed {
        Some(grant) => grant,
        None => { trace(&format!("token 不在表里：{token}")); return Err("这次文件拖放已失效，请重新拖入。".into()); }
    };
    if now().saturating_sub(grant.issued_at) > state.runtime.drop_ttl_seconds {
        trace("token 已过期");
        return Err("这次文件拖放已过期，请重新拖入。".into());
    }
    trace(&format!("准备回收 {} 条路径", grant.paths.len()));
    let result = operate(app, state.service.clone(), move |service| Ok(service.feed(grant.paths))).await;
    match &result {
        Ok(receipt) => trace(&format!("回收完成 accepted={:?} 失败={:?}", receipt.accepted,
            receipt.failures.iter().map(|f| format!("{}：{}", f.name, f.message)).collect::<Vec<_>>())),
        Err(error) => trace(&format!("回收失败：{error}")),
    }
    result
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

// —— 临时诊断（定位确认气泡为什么没走到回收）——
fn trace(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("naiwa-trace.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{} {msg}", now());
    }
}

#[tauri::command]
fn trace_front(state: State<'_, AppState>, msg: String) {
    let _ = state;
    trace(&format!("[front] {msg}"));
}

#[tauri::command]
fn trace_snapshot(state: State<'_, AppState>) -> Vec<String> {
    let Ok(grants) = state.drops.lock() else { return Vec::new() };
    grants.iter().map(|(token, grant)| {
        format!("{token} {} 项 {}", grant.paths.len(), grant.issued_at)
    }).collect()
}

// 前端就绪后主动来取：首次启动带文件参数时，确认气泡就靠它弹出来。
#[tauri::command]
fn take_launch_request(state: State<'_, AppState>) -> Option<SummonNotice> {
    let mut pending = state.pending_launch.lock().ok()?;
    if pending.is_empty() { return None; }
    let paths: Vec<PathBuf> = std::mem::take(&mut *pending);
    let token = uuid::Uuid::new_v4().to_string();
    let count = paths.len();
    let name = file_label(&paths);
    let mut grants = state.drops.lock().ok()?;
    grants.insert(token.clone(), DropGrant { paths, issued_at: now() });
    trace(&format!("take_launch_request 取出 token={token} count={count}"));
    Some(SummonNotice { token, count, name })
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
            trace_front, trace_snapshot
        ])
        .run(tauri::generate_context!())
        .expect("奶蛙回收站启动失败");
}
