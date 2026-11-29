#[cfg(target_os = "macos")]
use std::path::Path;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{empty_all, open_trash, snapshot};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{empty_all, open_trash, recycle, snapshot};

/// 把「召唤奶蛙吃掉文件」挂到资源管理器右键菜单上。macOS 走 Finder 服务，另行处理。
#[cfg(target_os = "windows")]
pub fn register_shell_menu() -> Result<(), String> { windows::register_shell_menu() }

#[cfg(target_os = "macos")]
pub fn register_shell_menu() -> Result<(), String> { Ok(()) }

/// 指针所在位置，用来让奶蛙跑过去找文件。拿不到就不跑。
#[cfg(target_os = "windows")]
pub fn cursor_position() -> Option<(f64, f64)> { windows::cursor_position() }

#[cfg(target_os = "macos")]
pub fn cursor_position() -> Option<(f64, f64)> { None }

/// 所有显示器的物理像素矩形 (left, top, width, height)。
#[cfg(target_os = "windows")]
pub fn display_bounds() -> Vec<(f64, f64, f64, f64)> { windows::display_bounds() }

#[cfg(target_os = "macos")]
pub fn display_bounds() -> Vec<(f64, f64, f64, f64)> { Vec::new() }

/// 文件图标在屏幕上的矩形（物理像素），靠 UI Automation 按名字找。
#[cfg(target_os = "windows")]
pub fn icon_rect(name: &str) -> Option<(f64, f64, f64, f64)> { windows::icon_rect(name) }

#[cfg(target_os = "macos")]
pub fn icon_rect(_name: &str) -> Option<(f64, f64, f64, f64)> { None }

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
compile_error!("奶蛙回收站目前只支持 macOS 和 Windows。");

#[cfg(target_os = "macos")]
pub fn recycle(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}
