//! Single-instance IPC server & client for Tron PDF Viewer.
//!
//! Mirrors `V1.5/PDFViewer.py` (`QLocalServer` / `QLocalSocket` using
//! `TronPDFViewer_SingleInstance_IPC_Server`):
//! - On Windows: uses a kernel Named Pipe (`\\.\pipe\<name>`) with
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE` for atomic single-instance arbitration and
//!   Win32 foreground activation (`AllowSetForegroundWindow` + `SetForegroundWindow`).
//! - On Unix/Linux: uses a Unix domain socket in the system temp directory.
//!
//! When a user opens another PDF file while an instance is already running, the
//! secondary process forwards the absolute file path(s) over IPC and exits
//! immediately so the primary window opens them in new tabs instead of spawning
//! a second window.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

/// Same IPC endpoint name as the Python V1.5 edition for consistent behavior.
pub const IPC_SERVER_NAME: &str = "TronPDFViewer_SingleInstance_IPC_Server";
const ACTIVATE_TOKEN: &str = "__ACTIVATE__";

/// Message received by the primary instance from a secondary launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcMessage {
    pub files: Vec<PathBuf>,
}

/// Outcome of `acquire_or_forward`.
pub enum SingleInstanceOutcome {
    /// We are the primary instance; keep the guard alive for the app's lifetime.
    Primary(SingleInstanceGuard),
    /// Another instance is already running and received our files/activate signal.
    ForwardedToExisting,
}

/// Holds the receiving channel and wakeup handles for the primary IPC server.
pub struct SingleInstanceGuard {
    rx: Receiver<IpcMessage>,
    shared: Arc<ServerShared>,
    #[cfg(windows)]
    pipe_name_wide: Vec<u16>,
    #[cfg(unix)]
    socket_path: PathBuf,
}

struct ServerShared {
    wakeup_cb: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    stop: AtomicBool,
    #[cfg(windows)]
    main_hwnd: AtomicIsize,
}

impl SingleInstanceGuard {
    /// Attach a UI wakeup callback once the GUI initializes so incoming IPC
    /// messages immediately wake up the UI loop even when the window is idle.
    pub fn attach_wakeup(&self, cb: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.shared.wakeup_cb.lock() {
            *slot = Some(Box::new(cb));
        }
    }

    /// Cache the primary top-level window handle on Windows (safe to call once
    /// the window is created).
    pub fn capture_main_window(&self) {
        #[cfg(windows)]
        {
            if self.shared.main_hwnd.load(Ordering::Relaxed) == 0 {
                let hwnd = win32::find_main_window();
                if hwnd != 0 {
                    self.shared.main_hwnd.store(hwnd, Ordering::Relaxed);
                }
            }
        }
    }

    /// Non-blocking poll for any messages sent by secondary launches.
    pub fn try_recv(&self) -> Option<IpcMessage> {
        self.rx.try_recv().ok()
    }

    /// Restore (if minimized) and bring the primary window to the foreground.
    pub fn bring_to_foreground(&self) {
        #[cfg(windows)]
        {
            let mut hwnd = self.shared.main_hwnd.load(Ordering::Relaxed);
            if hwnd == 0 {
                hwnd = win32::find_main_window();
                if hwnd != 0 {
                    self.shared.main_hwnd.store(hwnd, Ordering::Relaxed);
                }
            }
            if hwnd != 0 {
                win32::activate_and_raise_window(hwnd);
            }
        }
    }

    /// Returns true once the native top-level window handle has been captured.
    pub fn main_hwnd_ready(&self) -> bool {
        #[cfg(windows)]
        {
            self.capture_main_window();
            self.shared.main_hwnd.load(Ordering::Relaxed) != 0
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    /// Center the window on the monitor's work area (or set its centered restore placement when maximized).
    pub fn ensure_centered_normal_placement(&self, start_maximized: bool) {
        #[cfg(windows)]
        {
            self.capture_main_window();
            let hwnd = self.shared.main_hwnd.load(Ordering::Relaxed);
            if hwnd != 0 {
                win32::center_window_or_restore_rect(hwnd, start_maximized);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = start_maximized;
        }
    }

    /// Query whether the OS window is currently maximized (or restores to maximized if minimized).
    pub fn query_window_maximized(&self) -> Option<bool> {
        #[cfg(windows)]
        {
            self.capture_main_window();
            let hwnd = self.shared.main_hwnd.load(Ordering::Relaxed);
            if hwnd != 0 {
                Some(win32::is_window_or_restore_maximized(hwnd))
            } else {
                None
            }
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Override the Win32 client-area cursor with a crisp Open Hand (`1`) or Closed Hand (`2`)
    /// `HCURSOR` (instead of `winit`'s 4-way `IDC_SIZEALL`), or `0` to use the standard OS cursor.
    pub fn apply_hand_cursor_override(&self, mode: u8) {
        #[cfg(windows)]
        {
            self.capture_main_window();
            let hwnd = self.shared.main_hwnd.load(Ordering::Relaxed);
            if hwnd != 0 {
                win32::apply_hand_cursor(hwnd, mode);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = mode;
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            // Nudge the blocking ConnectNamedPipe call so the background thread
            // wakes up and exits promptly (especially useful in unit tests).
            win32::nudge_pipe_for_shutdown(&self.pipe_name_wide);
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::net::UnixStream::connect(&self.socket_path);
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

/// Set Windows AppUserModelID so taskbar icon & grouping match Python V1.5.
pub fn init_app_user_model_id() {
    #[cfg(windows)]
    win32::set_app_user_model_id("Tron.TronPDFViewer.1");
}

/// Resolve a path to a clean absolute `PathBuf` without `\\?\` UNC prefixes.
pub fn normalize_open_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Check if two file paths refer to the same file (case-insensitive on Windows,
/// resolves symlinks / short names / relative segments when possible).
pub fn same_file_path(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return ca == cb;
    }
    let aa = normalize_open_path(a);
    let ab = normalize_open_path(b);
    #[cfg(windows)]
    {
        aa.to_string_lossy()
            .eq_ignore_ascii_case(&ab.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        aa == ab
    }
}

/// Try to forward `files` to an already-running primary instance; otherwise
/// become the primary instance and start listening for future launches.
pub fn acquire_or_forward(files: &[PathBuf]) -> SingleInstanceOutcome {
    acquire_or_forward_with_name(IPC_SERVER_NAME, files)
}

pub fn acquire_or_forward_with_name(server_name: &str, files: &[PathBuf]) -> SingleInstanceOutcome {
    let payload = encode_payload(files);

    #[cfg(windows)]
    {
        win32::acquire_or_forward_windows(server_name, &payload)
    }

    #[cfg(unix)]
    {
        unix_ipc::acquire_or_forward_unix(server_name, &payload)
    }

    #[cfg(not(any(windows, unix)))]
    {
        let (_tx, rx) = mpsc::channel();
        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            rx,
            shared: Arc::new(ServerShared {
                wakeup_cb: Mutex::new(None),
                stop: AtomicBool::new(false),
            }),
        })
    }
}

fn encode_payload(files: &[PathBuf]) -> String {
    if files.is_empty() {
        ACTIVATE_TOKEN.to_owned()
    } else {
        files
            .iter()
            .map(|p| normalize_open_path(p).to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn decode_payload(raw: &str) -> IpcMessage {
    let mut files = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == ACTIVATE_TOKEN {
            continue;
        }
        files.push(PathBuf::from(trimmed));
    }
    IpcMessage { files }
}

fn notify_primary(shared: &ServerShared) {
    #[cfg(windows)]
    {
        // Restore & focus from the IPC thread too: if the main window is
        // minimized, winit/eframe may defer redraws until the window is un-minimized.
        let mut hwnd = shared.main_hwnd.load(Ordering::Relaxed);
        if hwnd == 0 {
            hwnd = win32::find_main_window();
            if hwnd != 0 {
                shared.main_hwnd.store(hwnd, Ordering::Relaxed);
            }
        }
        if hwnd != 0 {
            win32::activate_and_raise_window(hwnd);
        }
    }
    if let Ok(slot) = shared.wakeup_cb.lock()
        && let Some(ref cb) = *slot
    {
        cb();
    }
}

// ============================================================================
// Windows Named Pipe + Win32 Foreground Implementation
// ============================================================================

#[cfg(windows)]
mod win32 {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::time::Duration;

    use std::sync::OnceLock;
    use std::sync::atomic::AtomicU8;

    use windows_sys::Win32::Foundation::{
        BOOL, CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
        ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_WRITE, GetLastError, HANDLE, HWND,
        INVALID_HANDLE_VALUE, LPARAM, LRESULT, RECT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, OPEN_EXISTING,
        PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, CallWindowProcW, CreateIconIndirect, EnumWindows,
        GW_OWNER, GWLP_WNDPROC, GetWindow, GetWindowPlacement, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, HCURSOR, HTCLIENT, HWND_NOTOPMOST, HWND_TOPMOST, ICONINFO,
        IsIconic, IsWindowVisible, IsZoomed, PostMessageW, SW_RESTORE, SW_SHOWMAXIMIZED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor,
        SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOWPLACEMENT,
        WM_SETCURSOR, WNDPROC, WPF_RESTORETOMAXIMIZED,
    };

    struct SendHandle(HANDLE);
    // Win32 kernel pipe handles are process-wide and safe to move to the listener thread.
    unsafe impl Send for SendHandle {}

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn set_app_user_model_id(id: &str) {
        let wide = to_wide_null(id);
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
        }
    }

    pub fn acquire_or_forward_windows(server_name: &str, payload: &str) -> SingleInstanceOutcome {
        let pipe_path = format!(r"\\.\pipe\{server_name}");
        let pipe_wide = to_wide_null(&pipe_path);

        // Retry loop handles simultaneous launches cleanly (e.g., selecting multiple
        // PDFs in Windows Explorer and pressing Enter).
        for _ in 0..40 {
            // 1. Try connecting as client to an existing primary instance
            match try_send_to_existing_pipe(&pipe_wide, payload.as_bytes()) {
                ClientAttempt::Sent => return SingleInstanceOutcome::ForwardedToExisting,
                ClientAttempt::Busy => {
                    unsafe {
                        WaitNamedPipeW(pipe_wide.as_ptr(), 500);
                    }
                    continue;
                }
                ClientAttempt::NotFound => {}
            }

            // 2. Atomically attempt to create the FIRST instance of this named pipe
            let pipe = unsafe {
                CreateNamedPipeW(
                    pipe_wide.as_ptr(),
                    PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    1,
                    0,
                    65536,
                    1000,
                    ptr::null(),
                )
            };

            if pipe != INVALID_HANDLE_VALUE {
                let (tx, rx) = mpsc::channel();
                let shared = Arc::new(ServerShared {
                    wakeup_cb: Mutex::new(None),
                    stop: AtomicBool::new(false),
                    main_hwnd: AtomicIsize::new(0),
                });
                let shared_bg = Arc::clone(&shared);
                let send_pipe = SendHandle(pipe);

                thread::Builder::new()
                    .name("tron-ipc-server".to_owned())
                    .spawn(move || {
                        run_pipe_server(send_pipe, tx, shared_bg);
                    })
                    .ok();

                return SingleInstanceOutcome::Primary(SingleInstanceGuard {
                    rx,
                    shared,
                    pipe_name_wide: pipe_wide,
                });
            }

            let err = unsafe { GetLastError() };
            if err == ERROR_ACCESS_DENIED || err == ERROR_PIPE_BUSY {
                // Another instance won the race moments ago; loop back to forward to it.
                thread::sleep(Duration::from_millis(25));
                continue;
            }
            break;
        }

        // Unexpected failure fallback: run standalone instead of blocking startup
        let (_tx, rx) = mpsc::channel();
        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            rx,
            shared: Arc::new(ServerShared {
                wakeup_cb: Mutex::new(None),
                stop: AtomicBool::new(false),
                main_hwnd: AtomicIsize::new(0),
            }),
            pipe_name_wide: pipe_wide,
        })
    }

    enum ClientAttempt {
        Sent,
        Busy,
        NotFound,
    }

    fn try_send_to_existing_pipe(pipe_wide: &[u16], data: &[u8]) -> ClientAttempt {
        let handle = unsafe {
            CreateFileW(
                pipe_wide.as_ptr(),
                GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            let err = unsafe { GetLastError() };
            return if err == ERROR_PIPE_BUSY {
                ClientAttempt::Busy
            } else if err == ERROR_FILE_NOT_FOUND {
                ClientAttempt::NotFound
            } else {
                ClientAttempt::NotFound
            };
        }

        // Grant foreground activation permission to the primary instance before sending
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
        }

        let mut written_total = 0usize;
        let mut ok = true;
        while written_total < data.len() {
            let mut written: u32 = 0;
            let chunk = &data[written_total..];
            let res = unsafe {
                WriteFile(
                    handle,
                    chunk.as_ptr(),
                    chunk.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if res == 0 || written == 0 {
                ok = false;
                break;
            }
            written_total += written as usize;
        }

        unsafe {
            let _ = FlushFileBuffers(handle);
            let _ = CloseHandle(handle);
        }

        if ok {
            ClientAttempt::Sent
        } else {
            ClientAttempt::Busy
        }
    }

    fn run_pipe_server(
        pipe: SendHandle,
        tx: mpsc::Sender<IpcMessage>,
        shared: Arc<ServerShared>,
    ) {
        let handle = pipe.0;
        let mut buf = [0u8; 4096];

        while !shared.stop.load(Ordering::SeqCst) {
            let connected = unsafe {
                ConnectNamedPipe(handle, ptr::null_mut()) != 0
                    || GetLastError() == ERROR_PIPE_CONNECTED
            };
            if !connected {
                if shared.stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
                continue;
            }

            if shared.stop.load(Ordering::SeqCst) {
                unsafe {
                    let _ = DisconnectNamedPipe(handle);
                }
                break;
            }

            let mut received = Vec::new();
            loop {
                let mut bytes_read: u32 = 0;
                let res = unsafe {
                    ReadFile(
                        handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut bytes_read,
                        ptr::null_mut(),
                    )
                };
                if res != 0 && bytes_read > 0 {
                    received.extend_from_slice(&buf[..bytes_read as usize]);
                } else {
                    let err = unsafe { GetLastError() };
                    if res == 0 && err != ERROR_BROKEN_PIPE {
                        log::debug!("IPC ReadFile stopped with Win32 error {err}");
                    }
                    break;
                }
            }

            unsafe {
                let _ = DisconnectNamedPipe(handle);
            }

            if !received.is_empty() {
                let text = String::from_utf8_lossy(&received);
                let msg = decode_payload(&text);
                let _ = tx.send(msg);
                notify_primary(&shared);
            }
        }

        unsafe {
            let _ = CloseHandle(handle);
        }
    }

    pub fn nudge_pipe_for_shutdown(pipe_wide: &[u16]) {
        let handle = unsafe {
            CreateFileW(
                pipe_wide.as_ptr(),
                GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }

    pub fn find_main_window() -> isize {
        struct Search {
            pid: u32,
            found: HWND,
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let search = unsafe { &mut *(lparam as *mut Search) };
            let mut win_pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut win_pid);
            }
            if win_pid == search.pid {
                let visible = unsafe { IsWindowVisible(hwnd) } != 0;
                let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
                if visible && owner.is_null() {
                    // winit/OpenGL may create invisible/empty-titled helper windows;
                    // match the actual Tron PDF Viewer top-level window by its title.
                    let mut title_buf = [0u16; 512];
                    let len = unsafe {
                        GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32)
                    };
                    if len > 0 {
                        let title = String::from_utf16_lossy(&title_buf[..len as usize]);
                        if title.contains("Tron PDF Viewer") {
                            search.found = hwnd;
                            return 0; // stop enumeration
                        }
                    }
                }
            }
            1 // continue
        }

        let mut search = Search {
            pid: unsafe { GetCurrentProcessId() },
            found: ptr::null_mut(),
        };
        unsafe {
            EnumWindows(Some(enum_cb), (&mut search as *mut Search) as LPARAM);
        }
        search.found as isize
    }

    pub fn activate_and_raise_window(hwnd_raw: isize) {
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsIconic(hwnd) != 0 {
                // SW_RESTORE restores a minimized window to its prior normal or maximized state
                ShowWindow(hwnd, SW_RESTORE);
            }
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            SetForegroundWindow(hwnd);
        }
    }

    pub fn is_window_or_restore_maximized(hwnd_raw: isize) -> bool {
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            if IsIconic(hwnd) != 0 {
                let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
                wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                if GetWindowPlacement(hwnd, &mut wp) != 0 {
                    return (wp.flags & WPF_RESTORETOMAXIMIZED) != 0
                        || wp.showCmd == SW_SHOWMAXIMIZED as u32;
                }
                return false;
            }
            IsZoomed(hwnd) != 0
        }
    }

    pub fn center_window_or_restore_rect(hwnd_raw: isize, start_maximized: bool) {
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return;
            }
            let work = mi.rcWork;
            let work_w = (work.right - work.left).max(640);
            let work_h = (work.bottom - work.top).max(480);

            // If Windows/winit somehow left WS_MAXIMIZE set at wrong bounds, restore to Normal first
            if IsZoomed(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }

            let mut wr = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut wr) != 0 {
                let cur_w = (wr.right - wr.left).max(800);
                let cur_h = (wr.bottom - wr.top).max(560);
                let target_w = cur_w.min((work_w as f32 * 0.92) as i32).max(800);
                let target_h = cur_h.min((work_h as f32 * 0.92) as i32).max(560);
                let nx = work.left + (work_w - target_w) / 2;
                let ny = work.top + (work_h - target_h) / 2;
                let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
                if target_w == cur_w && target_h == cur_h {
                    flags |= SWP_NOSIZE;
                }
                let _ = SetWindowPos(hwnd, ptr::null_mut(), nx, ny, target_w, target_h, flags);
            }

            // Now transition cleanly from centered Normal -> Maximized so the window genuinely
            // fills the entire monitor work area while remembering the centered Restore rect!
            if start_maximized {
                ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Custom Win32 Open-Hand & Closed-Hand HCURSOR + WM_SETCURSOR Subclass
    // ------------------------------------------------------------------------

    static HAND_CURSOR_MODE: AtomicU8 = AtomicU8::new(0);
    static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static HAND_CURSORS: OnceLock<(isize, isize)> = OnceLock::new();

    fn get_hand_cursors() -> (HCURSOR, HCURSOR) {
        let &(open_raw, closed_raw) = HAND_CURSORS.get_or_init(|| {
            let open_bgra = super::render_hand_cursor_bgra(false);
            let closed_bgra = super::render_hand_cursor_bgra(true);
            let open_hc = create_argb_cursor(&open_bgra, 32, 32, 15, 14) as isize;
            let closed_hc = create_argb_cursor(&closed_bgra, 32, 32, 15, 16) as isize;
            (open_hc, closed_hc)
        });
        (open_raw as HCURSOR, closed_raw as HCURSOR)
    }

    fn create_argb_cursor(
        bgra: &[u8],
        width: i32,
        height: i32,
        hotspot_x: u32,
        hotspot_y: u32,
    ) -> HCURSOR {
        unsafe {
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB as u32,
                biSizeImage: (width * height * 4) as u32,
                ..std::mem::zeroed()
            };
            let mut bits_ptr: *mut core::ffi::c_void = ptr::null_mut();
            let hbm_color = CreateDIBSection(
                ptr::null_mut(),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                ptr::null_mut(),
                0,
            );
            if hbm_color.is_null() || bits_ptr.is_null() {
                return ptr::null_mut();
            }
            ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, bgra.len());

            let mask_bytes = vec![0u8; ((width + 15) / 16 * 2 * height) as usize];
            let hbm_mask = CreateBitmap(width, height, 1, 1, mask_bytes.as_ptr() as *const _);
            let icon_info = ICONINFO {
                fIcon: 0, // FALSE = Cursor
                xHotspot: hotspot_x,
                yHotspot: hotspot_y,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let hcur = CreateIconIndirect(&icon_info) as HCURSOR;
            let _ = DeleteObject(hbm_color);
            if !hbm_mask.is_null() {
                let _ = DeleteObject(hbm_mask);
            }
            hcur
        }
    }

    unsafe extern "system" fn hand_cursor_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_SETCURSOR && (lparam as usize & 0xFFFF) == HTCLIENT as usize {
            let mode = HAND_CURSOR_MODE.load(Ordering::Relaxed);
            if mode == 1 || mode == 2 {
                let (open_hc, closed_hc) = get_hand_cursors();
                let target = if mode == 2 { closed_hc } else { open_hc };
                if !target.is_null() {
                    unsafe {
                        SetCursor(target);
                    }
                    return 1;
                }
            }
        }
        let orig = ORIG_WNDPROC.load(Ordering::Relaxed);
        if orig != 0 {
            let proc_fn: WNDPROC = unsafe { std::mem::transmute(orig) };
            unsafe { CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam) }
        } else {
            0
        }
    }

    pub fn apply_hand_cursor(hwnd_raw: isize, mode: u8) {
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return;
        }
        // Install the WM_SETCURSOR subclass once on the primary window
        if SUBCLASSED_HWND.load(Ordering::Acquire) != hwnd_raw {
            let prev = unsafe {
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, hand_cursor_wndproc as *const () as isize)
            };
            if prev != 0 {
                ORIG_WNDPROC.store(prev, Ordering::Release);
                SUBCLASSED_HWND.store(hwnd_raw, Ordering::Release);
            }
        }

        let prev_mode = HAND_CURSOR_MODE.swap(mode, Ordering::Relaxed);
        if mode == 1 || mode == 2 {
            if prev_mode != mode {
                let (open_hc, closed_hc) = get_hand_cursors();
                let target = if mode == 2 { closed_hc } else { open_hc };
                if !target.is_null() {
                    unsafe {
                        SetCursor(target);
                        let _ = PostMessageW(hwnd, WM_SETCURSOR, hwnd_raw as usize, HTCLIENT as isize);
                    }
                }
            }
        } else if prev_mode != 0 {
            unsafe {
                let _ = PostMessageW(hwnd, WM_SETCURSOR, hwnd_raw as usize, HTCLIENT as isize);
            }
        }
    }
}

/// Render a crisp, anti-aliased 32x32 premultiplied BGRA cursor bitmap for the Hand Tool:
/// - `closed == false`: Open palm hand with 4 spread fingers + thumb (hovering page)
/// - `closed == true`: Compact closed grabbing hand with 4 curled knuckles (panning page)
pub fn render_hand_cursor_bgra(closed: bool) -> Vec<u8> {
    const W: usize = 32;
    const H: usize = 32;

    fn seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let vx = bx - ax;
        let vy = by - ay;
        let wx = px - ax;
        let wy = py - ay;
        let len_sq = vx * vx + vy * vy;
        let t = if len_sq > 1e-5 {
            ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = px - (ax + t * vx);
        let dy = py - (ay + t * vy);
        (dx * dx + dy * dy).sqrt()
    }

    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    // Capsule primitives: (ax, ay, bx, by, radius)
    let capsules: &[(f32, f32, f32, f32, f32)] = if !closed {
        &[
            // 4 open spread fingers (index, middle, ring, pinky)
            (12.2, 17.6, 11.2, 6.8, 1.55),
            (15.6, 17.0, 15.6, 5.2, 1.58),
            (19.0, 17.4, 19.6, 6.6, 1.55),
            (22.0, 18.6, 23.0, 9.8, 1.45),
            // Thumb extending left
            (11.6, 22.8, 6.2, 16.4, 1.72),
            (13.2, 23.8, 9.8, 20.4, 2.10),
            // Palm & wrist pad
            (12.3, 18.2, 21.6, 19.0, 2.75),
            (12.2, 21.4, 21.2, 21.6, 2.95),
            (13.4, 24.6, 19.8, 24.6, 2.75),
        ]
    } else {
        &[
            // 4 curled knuckles
            (11.9, 17.4, 11.9, 12.2, 1.72),
            (15.3, 17.0, 15.3, 11.3, 1.75),
            (18.7, 17.2, 18.7, 11.9, 1.72),
            (21.8, 18.0, 21.8, 13.4, 1.60),
            // Tucked thumb
            (11.2, 21.6, 8.4, 16.4, 1.80),
            (13.0, 22.8, 10.2, 19.2, 2.10),
            // Compact palm pad
            (12.0, 18.2, 21.4, 18.8, 2.85),
            (12.4, 21.6, 20.8, 21.6, 2.95),
            (13.6, 24.4, 19.6, 24.4, 2.60),
        ]
    };

    let hand_sdf = |px: f32, py: f32| -> f32 {
        let mut d = f32::INFINITY;
        for &(ax, ay, bx, by, r) in capsules {
            d = d.min(seg_dist(px, py, ax, ay, bx, by) - r);
        }
        d
    };

    let mut out = vec![0u8; W * H * 4];
    let outline_w = 1.25_f32;

    for y in 0..H {
        for x in 0..W {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            let d = hand_sdf(px, py);
            let d_shadow = hand_sdf(px - 0.9, py - 1.2);

            // Soft drop shadow outside the black outline
            let shadow_a = (1.0 - smoothstep(outline_w - 0.2, outline_w + 1.8, d_shadow)) * 0.28;
            // Outer silhouette (fill + black border)
            let body_a = 1.0 - smoothstep(outline_w - 0.55, outline_w + 0.55, d);
            // White interior fill
            let mut fill_t = 1.0 - smoothstep(-0.55, 0.55, d);

            // Subtle knuckle divider lines for Closed Hand so folded fingers are crisp
            if closed && fill_t > 0.05 {
                let mut crease_d = f32::INFINITY;
                for &(cx, y0, y1) in &[
                    (13.6_f32, 11.8_f32, 16.4_f32),
                    (17.0_f32, 11.4_f32, 16.4_f32),
                    (20.3_f32, 12.2_f32, 16.8_f32),
                ] {
                    crease_d = crease_d.min(seg_dist(px, py, cx, y0, cx, y1));
                }
                let crease_strength = 1.0 - smoothstep(0.25, 0.95, crease_d);
                fill_t *= 1.0 - crease_strength * 0.85;
            }

            // Composite body (dark outline #181818 -> white interior #FFFFFF) over drop shadow
            let fg_lum = 24.0 + (255.0 - 24.0) * fill_t;
            let out_a = body_a + shadow_a * (1.0 - body_a);
            let idx = (y * W + x) * 4;
            if out_a > 0.004 {
                // Premultiplied BGRA for crisp Win32 alpha cursor blending
                let premul_rgb = (fg_lum * body_a).round().clamp(0.0, 255.0) as u8;
                let alpha_u8 = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                let clamped_rgb = premul_rgb.min(alpha_u8);
                out[idx] = clamped_rgb;     // B
                out[idx + 1] = clamped_rgb; // G
                out[idx + 2] = clamped_rgb; // R
                out[idx + 3] = alpha_u8;    // A
            }
        }
    }
    out
}

// ============================================================================
// Unix Domain Socket Implementation (Linux / macOS)
// ============================================================================

#[cfg(unix)]
mod unix_ipc {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    pub fn acquire_or_forward_unix(server_name: &str, payload: &str) -> SingleInstanceOutcome {
        let sock_path = std::env::temp_dir().join(format!("{server_name}.sock"));

        for _ in 0..10 {
            if let Ok(mut stream) = UnixStream::connect(&sock_path) {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                if stream.write_all(payload.as_bytes()).is_ok() {
                    let _ = stream.flush();
                    return SingleInstanceOutcome::ForwardedToExisting;
                }
            }

            // Stale socket file from a crashed instance? Remove and bind.
            let _ = std::fs::remove_file(&sock_path);
            if let Ok(listener) = UnixListener::bind(&sock_path) {
                let (tx, rx) = mpsc::channel();
                let shared = Arc::new(ServerShared {
                    wakeup_cb: Mutex::new(None),
                    stop: AtomicBool::new(false),
                });
                let shared_bg = Arc::clone(&shared);

                thread::Builder::new()
                    .name("tron-ipc-server".to_owned())
                    .spawn(move || {
                        for conn in listener.incoming() {
                            if shared_bg.stop.load(Ordering::SeqCst) {
                                break;
                            }
                            if let Ok(mut stream) = conn {
                                let mut buf = String::new();
                                let _ = stream.read_to_string(&mut buf);
                                if !buf.is_empty() {
                                    let _ = tx.send(decode_payload(&buf));
                                    notify_primary(&shared_bg);
                                }
                            }
                        }
                    })
                    .ok();

                return SingleInstanceOutcome::Primary(SingleInstanceGuard {
                    rx,
                    shared,
                    socket_path: sock_path,
                });
            }

            thread::sleep(Duration::from_millis(30));
        }

        let (_tx, rx) = mpsc::channel();
        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            rx,
            shared: Arc::new(ServerShared {
                wakeup_cb: Mutex::new(None),
                stop: AtomicBool::new(false),
            }),
            socket_path: sock_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn unique_pipe_name(suffix: &str) -> String {
        format!(
            "TronPDFViewer_Test_{}_{}_{}",
            std::process::id(),
            suffix,
            uuid::Uuid::new_v4().simple()
        )
    }

    fn wait_recv(guard: &SingleInstanceGuard, timeout: Duration) -> Option<IpcMessage> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Some(msg) = guard.try_recv() {
                return Some(msg);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn primary_receives_forwarded_unicode_paths_and_activate() {
        let name = unique_pipe_name("basic");
        let guard = match acquire_or_forward_with_name(&name, &[]) {
            SingleInstanceOutcome::Primary(g) => g,
            SingleInstanceOutcome::ForwardedToExisting => {
                panic!("first instance should become primary")
            }
        };

        // 1. Secondary opens a Vietnamese Unicode PDF path
        let p1 = PathBuf::from(r"C:\Tài liệu\Hợp đồng 2026.pdf");
        let p2 = PathBuf::from(r"D:\Reports\Báo cáo tài chính.pdf");
        match acquire_or_forward_with_name(&name, &[p1.clone(), p2.clone()]) {
            SingleInstanceOutcome::ForwardedToExisting => {}
            SingleInstanceOutcome::Primary(_) => panic!("second instance should forward"),
        }

        let msg = wait_recv(&guard, Duration::from_secs(2)).expect("primary should receive files");
        assert_eq!(msg.files.len(), 2);
        assert_eq!(msg.files[0], normalize_open_path(&p1));
        assert_eq!(msg.files[1], normalize_open_path(&p2));

        // 2. Secondary launched with no args sends activate-only message
        match acquire_or_forward_with_name(&name, &[]) {
            SingleInstanceOutcome::ForwardedToExisting => {}
            SingleInstanceOutcome::Primary(_) => panic!("third instance should forward"),
        }

        let activate = wait_recv(&guard, Duration::from_secs(2))
            .expect("primary should receive activate signal");
        assert!(activate.files.is_empty());
    }

    #[test]
    fn concurrent_secondary_launches_all_deliver_files() {
        let name = unique_pipe_name("concurrent");
        let guard = match acquire_or_forward_with_name(&name, &[]) {
            SingleInstanceOutcome::Primary(g) => g,
            SingleInstanceOutcome::ForwardedToExisting => {
                panic!("first instance should become primary")
            }
        };

        let mut handles = Vec::new();
        for i in 0..6 {
            let n = name.clone();
            handles.push(thread::spawn(move || {
                let p = PathBuf::from(format!(r"C:\Docs\file_{i}.pdf"));
                match acquire_or_forward_with_name(&n, &[p]) {
                    SingleInstanceOutcome::ForwardedToExisting => true,
                    SingleInstanceOutcome::Primary(_) => false,
                }
            }));
        }

        for h in handles {
            assert!(h.join().unwrap(), "every concurrent client must forward");
        }

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while received.len() < 6 && Instant::now() < deadline {
            if let Some(msg) = guard.try_recv() {
                received.extend(msg.files);
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(received.len(), 6, "all 6 concurrent PDF paths must arrive");
    }

    #[test]
    fn same_file_path_handles_case_and_slashes_on_windows() {
        #[cfg(windows)]
        {
            assert!(same_file_path(
                Path::new(r"C:\Docs\Report.PDF"),
                Path::new("c:/docs/report.pdf")
            ));
        }
        assert!(!same_file_path(
            Path::new(r"C:\Docs\a.pdf"),
            Path::new(r"C:\Docs\b.pdf")
        ));
    }

    #[test]
    fn hand_cursor_bitmaps_are_valid_premultiplied_argb_and_distinct() {
        let open_bgra = render_hand_cursor_bgra(false);
        let closed_bgra = render_hand_cursor_bgra(true);
        assert_eq!(open_bgra.len(), 32 * 32 * 4);
        assert_eq!(closed_bgra.len(), 32 * 32 * 4);
        assert_ne!(open_bgra, closed_bgra);

        for buf in [&open_bgra, &closed_bgra] {
            let mut opaque_count = 0usize;
            for px in buf.chunks_exact(4) {
                let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                assert!(b <= a && g <= a && r <= a, "premultiplied invariant violated");
                if a > 200 {
                    opaque_count += 1;
                }
            }
            assert!(
                opaque_count >= 80 && opaque_count <= 500,
                "unexpected opaque hand pixel count: {opaque_count}"
            );
        }
    }
}
