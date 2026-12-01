#![cfg(windows)]

use std::ffi::c_void;
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, SetBkMode, CLEARTYPE_QUALITY, COLOR_BTNFACE, DEFAULT_CHARSET,
    FW_BOLD, FW_NORMAL, HBRUSH, HFONT, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW, BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS, BROWSEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::server::{start_http_server, LogSender, RunningServer};

const ID_EDT_PORT: usize = 102;
const ID_BTN_START: usize = 103;
const ID_BTN_STOP: usize = 104;
const ID_BTN_OPEN: usize = 105;
const ID_LBL_STATUS: usize = 106;
const ID_EDT_LOG: usize = 107;

const WM_APP_LOG: u32 = WM_APP + 1;
const WM_APP_AUTOSTART: u32 = WM_APP + 2;

struct GuiContext {
    rt: Arc<Runtime>,
    server: Mutex<Option<RunningServer>>,
    log_tx: LogSender,
    log_lines: Mutex<Vec<String>>,
    bind_host: String,
    initial_port: u16,
    autostart: bool,
    font_title: HFONT,
    font_ui: HFONT,
    font_mono: HFONT,
}

unsafe impl Send for GuiContext {}
unsafe impl Sync for GuiContext {}

static GUI_CTX: OnceLock<Arc<GuiContext>> = OnceLock::new();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_hms() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let local = secs + 7 * 3600;
    let h = (local / 3600) % 24;
    let m = (local / 60) % 60;
    let s = local % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

#[repr(C)]
struct ComGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct IFileOpenDialogRaw {
    vtbl: *const IFileOpenDialogVtbl,
}

#[repr(C)]
struct IFileOpenDialogVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    show: unsafe extern "system" fn(*mut c_void, HWND) -> i32,
    set_file_types: *const c_void,
    set_file_type_index: *const c_void,
    get_file_type_index: *const c_void,
    advise: *const c_void,
    unadvise: *const c_void,
    set_options: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    set_default_folder: *const c_void,
    set_folder: *const c_void,
    get_folder: *const c_void,
    get_current_selection: *const c_void,
    set_file_name: *const c_void,
    get_file_name: *const c_void,
    set_title: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    set_ok_button_label: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
    set_file_name_label: *const c_void,
    get_result: unsafe extern "system" fn(*mut c_void, *mut *mut IShellItemRaw) -> i32,
}

#[repr(C)]
struct IShellItemRaw {
    vtbl: *const IShellItemVtbl,
}

#[repr(C)]
struct IShellItemVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    bind_to_handler: *const c_void,
    get_parent: *const c_void,
    get_display_name: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32,
}

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        rclsid: *const ComGuid,
        punkouter: *mut c_void,
        dwclscontext: u32,
        riid: *const ComGuid,
        ppv: *mut *mut c_void,
    ) -> i32;
}

const CLSID_FILE_OPEN_DIALOG: ComGuid = ComGuid {
    data1: 0xDC1C_5A9C,
    data2: 0xE88A,
    data3: 0x4DDE,
    data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
};

const IID_IFILE_OPEN_DIALOG: ComGuid = ComGuid {
    data1: 0xD57C_7288,
    data2: 0xD4AD,
    data3: 0x4768,
    data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
};

pub fn pick_folder_dialog() -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);

        // Buat jendela owner topmost tak terlihat agar File Explorer selalu muncul di depan browser
        let owner = CreateWindowExW(
            WS_EX_TOPMOST,
            wide("STATIC").as_ptr(),
            wide("").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if !owner.is_null() {
            SetForegroundWindow(owner);
        }

        // Gunakan dialog File Explorer modern (IFileOpenDialog + FOS_PICKFOLDERS)
        let mut raw_ptr: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            null_mut(),
            1, // CLSCTX_INPROC_SERVER
            &IID_IFILE_OPEN_DIALOG,
            &mut raw_ptr,
        );

        if hr >= 0 && !raw_ptr.is_null() {
            let dlg = raw_ptr as *mut IFileOpenDialogRaw;
            let vtbl = &*(*dlg).vtbl;

            let mut opts: u32 = 0;
            let _ = (vtbl.get_options)(raw_ptr, &mut opts);
            // FOS_PICKFOLDERS (0x20) | FOS_FORCEFILESYSTEM (0x40) | FOS_NOCHANGEDIR (0x08)
            let _ = (vtbl.set_options)(raw_ptr, opts | 0x20 | 0x40 | 0x08);
            let _ = (vtbl.set_title)(raw_ptr, wide("Pilih Folder Penyimpanan").as_ptr());
            let _ = (vtbl.set_ok_button_label)(raw_ptr, wide("Simpan di Sini").as_ptr());

            let show_hr = (vtbl.show)(raw_ptr, owner);
            let mut result_path = None;

            if show_hr >= 0 {
                let mut item: *mut IShellItemRaw = null_mut();
                if (vtbl.get_result)(raw_ptr, &mut item) >= 0 && !item.is_null() {
                    let item_vtbl = &*(*item).vtbl;
                    let mut psz: *mut u16 = null_mut();
                    // SIGDN_FILESYSPATH = 0x80058000
                    if (item_vtbl.get_display_name)(item as *mut c_void, 0x8005_8000, &mut psz) >= 0
                        && !psz.is_null()
                    {
                        let mut len = 0usize;
                        while *psz.add(len) != 0 {
                            len += 1;
                        }
                        let slice = std::slice::from_raw_parts(psz, len);
                        result_path = Some(String::from_utf16_lossy(slice));
                        CoTaskMemFree(psz as *const c_void);
                    }
                    (item_vtbl.release)(item as *mut c_void);
                }
            }

            (vtbl.release)(raw_ptr);
            if !owner.is_null() {
                DestroyWindow(owner);
            }
            return result_path;
        }

        // Fallback jika COM dialog tidak tersedia
        let title = wide("Pilih Folder Penyimpanan");
        let mut bi: BROWSEINFOW = zeroed();
        bi.hwndOwner = owner;
        bi.lpszTitle = title.as_ptr();
        bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;

        let pidl = SHBrowseForFolderW(&bi);
        if !owner.is_null() {
            DestroyWindow(owner);
        }
        if pidl.is_null() {
            return None;
        }

        let mut buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
        CoTaskMemFree(pidl as *const c_void);
        if ok == 0 {
            return None;
        }

        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

pub fn open_browser(url: &str) {
    unsafe {
        let op = wide("open");
        let target = wide(url);
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL as i32,
        );
    }
}

pub fn run_gui_runner(
    rt: Arc<Runtime>,
    host: String,
    port: u16,
    autostart: bool,
) -> Result<(), String> {
    unsafe {
        let _ = SetProcessDPIAware();
        let hinstance = GetModuleHandleW(null());

        let font_title = CreateFontW(
            -19,
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            wide("Segoe UI").as_ptr(),
        );
        let font_ui = CreateFontW(
            -14,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            wide("Segoe UI").as_ptr(),
        );
        let font_mono = CreateFontW(
            -13,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            wide("Consolas").as_ptr(),
        );

        let (log_tx, mut log_rx) = mpsc::unbounded_channel::<String>();

        let ctx = Arc::new(GuiContext {
            rt,
            server: Mutex::new(None),
            log_tx,
            log_lines: Mutex::new(vec![format!(
                "[{}] Klik 'Buka di Browser' untuk mulai memotong gambar.",
                now_hms()
            )]),
            bind_host: host,
            initial_port: port,
            autostart,
            font_title,
            font_ui,
            font_mono,
        });
        let _ = GUI_CTX.set(ctx.clone());

        let class_name = wide("MangaSplitterRunnerWnd");
        let mut wc: WNDCLASSW = zeroed();
        wc.style = CS_HREDRAW | CS_VREDRAW;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinstance;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        wc.hbrBackground = (COLOR_BTNFACE + 1) as usize as HBRUSH;
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);

        let win_w = 480;
        let win_h = 340;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let pos_x = ((screen_w - win_w) / 2).max(20);
        let pos_y = ((screen_h - win_h) / 2).max(20);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("Manga Splitter — Server Runner").as_ptr(),
            style,
            pos_x,
            pos_y,
            win_w,
            win_h,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );

        if hwnd.is_null() {
            return Err("Gagal membuat jendela Runner.".to_string());
        }

        let hwnd_val = hwnd as usize;
        let ctx_for_logs = ctx.clone();
        std::thread::spawn(move || {
            while let Some(msg) = log_rx.blocking_recv() {
                {
                    let mut lines = ctx_for_logs.log_lines.lock().unwrap();
                    lines.push(format!("[{}] {msg}", now_hms()));
                    if lines.len() > 200 {
                        let drain = lines.len() - 200;
                        lines.drain(0..drain);
                    }
                }
                PostMessageW(hwnd_val as HWND, WM_APP_LOG, 0, 0);
            }
        });

        ShowWindow(hwnd, SW_SHOW);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(mut srv) = ctx.server.lock().unwrap().take() {
            srv.stop();
        }
        if !font_title.is_null() {
            DeleteObject(font_title as _);
        }
        if !font_ui.is_null() {
            DeleteObject(font_ui as _);
        }
        if !font_mono.is_null() {
            DeleteObject(font_mono as _);
        }
    }

    Ok(())
}

unsafe fn create_ctrl(
    ex_style: u32,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: HWND,
    id: usize,
    font: HFONT,
) -> HWND {
    let hinstance = GetModuleHandleW(null());
    let hwnd = CreateWindowExW(
        ex_style,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x,
        y,
        w,
        h,
        parent,
        id as usize as HMENU,
        hinstance,
        null(),
    );
    if !hwnd.is_null() && !font.is_null() {
        SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
    }
    hwnd
}

unsafe fn get_ctrl_text(parent: HWND, id: i32) -> String {
    let ctrl = GetDlgItem(parent, id);
    if ctrl.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(ctrl);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(ctrl, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..(copied.max(0) as usize)])
}

unsafe fn set_ctrl_text(parent: HWND, id: i32, text: &str) {
    let ctrl = GetDlgItem(parent, id);
    if !ctrl.is_null() {
        SetWindowTextW(ctrl, wide(text).as_ptr());
    }
}

unsafe fn refresh_log_box(hwnd: HWND, ctx: &GuiContext) {
    let joined = ctx.log_lines.lock().unwrap().join("\r\n");
    let edit = GetDlgItem(hwnd, ID_EDT_LOG as i32);
    if !edit.is_null() {
        SetWindowTextW(edit, wide(&joined).as_ptr());
        let char_len = joined.encode_utf16().count();
        SendMessageW(edit, 0x00B1, char_len, char_len as isize);
        SendMessageW(edit, 0x00B7, 0, 0);
    }
}

unsafe fn update_ui_running(hwnd: HWND, running_url: Option<&str>) {
    let is_running = running_url.is_some();
    EnableWindow(GetDlgItem(hwnd, ID_EDT_PORT as i32), if is_running { 0 } else { 1 });
    EnableWindow(GetDlgItem(hwnd, ID_BTN_START as i32), if is_running { 0 } else { 1 });
    EnableWindow(GetDlgItem(hwnd, ID_BTN_STOP as i32), if is_running { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_BTN_OPEN as i32), if is_running { 1 } else { 0 });

    if let Some(url) = running_url {
        set_ctrl_text(hwnd, ID_LBL_STATUS as i32, &format!("● Server Aktif: {url}"));
    } else {
        set_ctrl_text(hwnd, ID_LBL_STATUS as i32, "○ Server Berhenti");
    }
}

fn browser_url_for(addr_ip: &str, port: u16) -> String {
    let host = if addr_ip == "0.0.0.0" || addr_ip.is_empty() {
        "127.0.0.1"
    } else {
        addr_ip
    };
    format!("http://{host}:{port}")
}

unsafe fn handle_start(hwnd: HWND, ctx: &GuiContext) {
    if ctx.server.lock().unwrap().is_some() {
        return;
    }
    let port_raw = get_ctrl_text(hwnd, ID_EDT_PORT as i32);
    let Ok(port) = port_raw.trim().parse::<u16>() else {
        let _ = ctx.log_tx.send(format!("Port tidak valid: '{port_raw}'."));
        return;
    };

    match ctx
        .rt
        .block_on(start_http_server(&ctx.bind_host, port, Some(ctx.log_tx.clone())))
    {
        Ok(running) => {
            let url = browser_url_for(&ctx.bind_host, running.addr.port());
            *ctx.server.lock().unwrap() = Some(running);
            update_ui_running(hwnd, Some(&url));
        }
        Err(err) => {
            let _ = ctx.log_tx.send(err);
            update_ui_running(hwnd, None);
        }
    }
}

unsafe fn handle_stop(hwnd: HWND, ctx: &GuiContext) {
    if let Some(mut srv) = ctx.server.lock().unwrap().take() {
        srv.stop();
    }
    update_ui_running(hwnd, None);
}

unsafe fn handle_open_browser(ctx: &GuiContext) {
    let maybe_url = ctx
        .server
        .lock()
        .unwrap()
        .as_ref()
        .map(|srv| browser_url_for(&ctx.bind_host, srv.addr.port()));
    if let Some(url) = maybe_url {
        open_browser(&url);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(ctx) = GUI_CTX.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_CREATE => {
            create_ctrl(
                0,
                "STATIC",
                "Manga Splitter — Server Runner",
                0,
                18,
                14,
                430,
                26,
                hwnd,
                200,
                ctx.font_title,
            );
            create_ctrl(
                0,
                "STATIC",
                "Menyiapkan server...",
                0,
                18,
                42,
                430,
                20,
                hwnd,
                ID_LBL_STATUS,
                ctx.font_ui,
            );

            create_ctrl(
                0,
                "BUTTON",
                "🌐 Buka di Browser",
                BS_DEFPUSHBUTTON as u32,
                18,
                72,
                168,
                32,
                hwnd,
                ID_BTN_OPEN,
                ctx.font_ui,
            );

            create_ctrl(0, "STATIC", "Port:", 0, 202, 79, 34, 22, hwnd, 203, ctx.font_ui);
            create_ctrl(
                WS_EX_CLIENTEDGE,
                "EDIT",
                &ctx.initial_port.to_string(),
                (ES_AUTOHSCROLL | ES_NUMBER) as u32,
                238,
                75,
                62,
                26,
                hwnd,
                ID_EDT_PORT,
                ctx.font_ui,
            );

            create_ctrl(
                0,
                "BUTTON",
                "▶ Start",
                BS_PUSHBUTTON as u32,
                308,
                74,
                66,
                28,
                hwnd,
                ID_BTN_START,
                ctx.font_ui,
            );
            create_ctrl(
                0,
                "BUTTON",
                "■ Stop",
                BS_PUSHBUTTON as u32,
                380,
                74,
                66,
                28,
                hwnd,
                ID_BTN_STOP,
                ctx.font_ui,
            );

            create_ctrl(
                WS_EX_CLIENTEDGE,
                "EDIT",
                "",
                WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32,
                18,
                118,
                428,
                168,
                hwnd,
                ID_EDT_LOG,
                ctx.font_mono,
            );

            update_ui_running(hwnd, None);
            refresh_log_box(hwnd, ctx);

            if ctx.autostart {
                PostMessageW(hwnd, WM_APP_AUTOSTART, 0, 0);
            }
            0
        }
        WM_APP_AUTOSTART => {
            handle_start(hwnd, ctx);
            0
        }
        WM_APP_LOG => {
            refresh_log_box(hwnd, ctx);
            0
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as *mut c_void;
            SetBkMode(hdc, TRANSPARENT as i32);
            (COLOR_BTNFACE + 1) as usize as LRESULT
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            match id {
                ID_BTN_START => handle_start(hwnd, ctx),
                ID_BTN_STOP => handle_stop(hwnd, ctx),
                ID_BTN_OPEN => handle_open_browser(ctx),
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
