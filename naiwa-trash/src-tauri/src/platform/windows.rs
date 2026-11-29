use crate::model::{now, TrashSnapshot};
use std::{mem::size_of, process::Command, ptr};
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows::{core::PCWSTR, Win32::{
    System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED},
    UI::Shell::{FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
        FOF_NO_UI, FOFX_RECYCLEONDELETE, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE},
}};
use windows_sys::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO, SHFileOperationW, SHFILEOPSTRUCTW,
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
};

pub fn snapshot() -> Result<TrashSnapshot, String> {
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32, i64Size: 0, i64NumItems: 0,
    };
    // A null root asks the Shell for this user's combined Recycle Bin.
    let result = unsafe { SHQueryRecycleBinW(ptr::null(), &mut info) };
    if result < 0 { return Err(format!("读取系统回收站失败（HRESULT {result:#x}）。")); }
    Ok(TrashSnapshot {
        items: info.i64NumItems.max(0) as u64, bytes: Some(info.i64Size.max(0) as u64),
        measured_at: now(), detail: None,
    })
}

struct ComApartment;
impl Drop for ComApartment {
    fn drop(&mut self) { unsafe { CoUninitialize(); } }
}

pub fn recycle(path: &Path) -> Result<(), String> {
    match recycle_with_file_operation(path) {
        Ok(()) => Ok(()),
        Err(first) => {
            // IFileOperation 在某些精简/受限的 Windows 环境里会直接失败，
            // 退回老牌的 SHFileOperation（同样是移入回收站）。
            match recycle_with_shfileoperation(path) {
                Ok(()) => Ok(()),
                Err(second) => Err(format!("{first}；回退也失败：{second}")),
            }
        }
    }
}

fn recycle_with_shfileoperation(path: &Path) -> Result<(), String> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0); // 路径列表以双 null 结尾
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: wide.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let code = unsafe { SHFileOperationW(&mut op as *mut SHFILEOPSTRUCTW) };
    if code != 0 { return Err(format!("SHFileOperation 返回 {code}")); }
    if op.fAnyOperationsAborted != 0 { return Err("回收被系统中止".into()); }
    Ok(())
}

fn recycle_with_file_operation(path: &Path) -> Result<(), String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // Recycle-only Shell semantics: unavailable Recycle Bin is an error, not a permanent delete.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.to_string())?;
        let _apartment = ComApartment;
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| e.to_string())?;
        operation.SetOperationFlags(FOF_NO_UI | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD | FOFX_EARLYFAILURE)
            .map_err(|e| e.to_string())?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
            .map_err(|e| e.to_string())?;
        operation.DeleteItem(&item, None).map_err(|e| e.to_string())?;
        operation.PerformOperations().map_err(|e| e.to_string())?;
        if operation.GetAnyOperationsAborted().map_err(|e| e.to_string())?.as_bool() {
            return Err("系统未能把该项目移入回收站。".into());
        }
    }
    Ok(())
}

pub fn empty_all() -> Result<(), String> {
    let result = unsafe {
        SHEmptyRecycleBinW(ptr::null_mut(), ptr::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND)
    };
    if result < 0 { return Err(format!("清空系统回收站失败（HRESULT {result:#x}）。")); }
    Ok(())
}

pub fn open_trash() -> Result<(), String> {
    Command::new("explorer.exe").arg("shell:RecycleBinFolder")
        .spawn().map_err(|e| e.to_string())?;
    Ok(())
}

/// 右键菜单被点中的那一刻，指针就停在文件上——拿它的位置就是文件的大致位置。
pub fn cursor_position() -> Option<(f64, f64)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 { return None; }
    Some((point.x as f64, point.y as f64))
}

/// 所有显示器的物理像素矩形 (left, top, width, height)。
/// 直接问 Windows 要，不经过 Tauri 的显示器 API（那边在部分环境下会拿到空值，
/// 而且受 DPI 缩放影响，算出来的边跟实际屏幕对不上）。
pub fn display_bounds() -> Vec<(f64, f64, f64, f64)> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORENUMPROC,
    };

    unsafe extern "system" fn callback(
        monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM,
    ) -> windows_sys::core::BOOL {
        let out = &mut *(data as *mut Vec<(f64, f64, f64, f64)>);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let r = info.rcMonitor;
            out.push((
                r.left as f64,
                r.top as f64,
                (r.right - r.left) as f64,
                (r.bottom - r.top) as f64,
            ));
        }
        1
    }

    let mut found: Vec<(f64, f64, f64, f64)> = Vec::new();
    unsafe {
        // MONITORENUMPROC 本身就是 Option<fn>，直接传函数即可
        let callback: MONITORENUMPROC = Some(callback);
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            callback,
            &mut found as *mut Vec<(f64, f64, f64, f64)> as LPARAM,
        );
    }
    found
}

/// 真正去屏幕上看这个文件在哪：用 UI Automation 按名字找到桌面/文件夹里的那个图标，
/// 返回它的屏幕矩形（物理像素）。找不到就返回 None，调用方退回鼠标位置。
pub fn icon_rect(name: &str) -> Option<(f64, f64, f64, f64)> {
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_NamePropertyId,
    };
    unsafe {
        // 线程可能已经被初始化成别的套间模式，失败也能继续用 UIA。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let root = automation.GetRootElement().ok()?;
        let condition = automation
            .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(name))
            .ok()?;
        let element = root.FindFirst(TreeScope_Descendants, &condition).ok()?;
        let rect = element.CurrentBoundingRectangle().ok()?;
        if rect.right <= rect.left || rect.bottom <= rect.top { return None; }
        Some((rect.left as f64, rect.top as f64, rect.right as f64, rect.bottom as f64))
    }
}

/// 注册资源管理器右键菜单「召唤奶蛙吃掉文件」。
/// 写在 HKCU 下，不需要管理员权限；每次启动重写一遍，程序换位置后命令会自动更正。
pub fn register_shell_menu() -> Result<(), String> {
    const MENU_TEXT: &str = "召唤奶蛙吃掉文件";
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_str = exe.to_string_lossy().to_string();
    let command = format!("\"{exe_str}\" --eat \"%1\"");
    for key in [r"Software\Classes\*\shell\NaiwaEatFile",
                r"Software\Classes\Directory\shell\NaiwaEatFile"] {
        let root = format!("HKCU\\{key}");
        let cmd_key = format!("{root}\\command");
        reg(&["add", root.as_str(), "/ve", "/d", MENU_TEXT, "/f"])?;
        reg(&["add", root.as_str(), "/v", "Icon", "/d", exe_str.as_str(), "/f"])?;
        reg(&["add", root.as_str(), "/v", "MultiSelectModel", "/d", "Player", "/f"])?;
        reg(&["add", cmd_key.as_str(), "/ve", "/d", command.as_str(), "/f"])?;
    }
    Ok(())
}

fn reg(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() { Ok(()) }
    else { Err(format!("写入右键菜单失败：reg {args:?}")) }
}
