// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.
// SAFETY: every FFI block in this backend is a direct Win32/GDI hand binding; handles are
// local, buffers are sized for the call, and unsafe is never exposed outside this file.
//! Win32 backend: std + hand-written FFI to user32 / gdi32 / kernel32 / shell32
//! / comdlg32. No crates.
//!
//! Model: one borderless window (`WS_POPUP | WS_THICKFRAME`) — we draw the
//! title bar (tabs, window buttons) ourselves; `WM_NCHITTEST` maps the app's
//! `TitleHit` to native drag/resize. The portable `Canvas` (BGRA, top-down) is
//! blitted with `stretch_dibits` (Win32 `StretchDIBits`) on WM_PAINT. All
//! sizes/coordinates are *physical pixels*; `scale` = dpi/96 is reported in
//! `Event::Resized` so the app can scale fonts/layout.
//!
//! Threading: single thread. `State` lives in a leaked Box whose pointer is stored in
//! GWLP_USERDATA and freed after the message loop ends.
//!
//! Everything M6 listed lives here now: `GetOpenFileNameW`/`GetSaveFileNameW`
//! (comdlg32), `WM_DROPFILES` with `DragAcceptFiles`, and `AttachConsole` so
//! `--help` reaches a console despite the GUI subsystem. The remaining
//! cross-platform gaps are per-target, not per-milestone: see `Event`'s gates.
use super::{Handler, Host, WHEEL_LINES_PER_NOTCH};
use crate::{
    error::{Error, Result},
    gfx::{
        canvas::{Canvas, TextSpec},
        font::{FontStyle, FontSystem},
        geom::Rect as GfxRect,
    },
    layout::theme::Theme,
    model::sanitize,
    ui::{
        event::{CursorShape, Event, Key, Modifiers, MouseButton, TrayAction, WindowGeometry},
        titlebar::TitleHit,
    },
};
use std::{
    ffi::c_void,
    mem,
    ptr::{null, null_mut},
    time::Instant,
};

/// Raw Win32/GDI types and imports. Rust-style names are used throughout; each
/// function carries `link_name` with its real Win32 symbol so the binary links
/// against user32/gdi32/kernel32 exactly like the C API.
mod ffi {
    use std::ffi::c_void;

    pub type Hwnd = *mut c_void;
    pub type Hinstance = *mut c_void;
    pub type Hdc = *mut c_void;
    pub type Handle = *mut c_void;
    pub type Wparam = usize;
    pub type Lparam = isize;
    pub type Lresult = isize;
    pub type WndProc = Option<unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult>;

    #[repr(C)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    pub struct Msg {
        pub hwnd: Hwnd,
        pub message: u32,
        pub w_param: Wparam,
        pub l_param: Lparam,
        pub time: u32,
        pub pt: Point,
        pub l_private: u32,
    }

    #[repr(C)]
    pub struct WndClassExW {
        pub cb_size: u32,
        pub style: u32,
        pub wnd_proc: WndProc,
        pub cls_extra: i32,
        pub wnd_extra: i32,
        pub instance: Hinstance,
        pub icon: Handle,
        pub cursor: Handle,
        pub background: Handle,
        pub menu_name: *const u16,
        pub class_name: *const u16,
        pub icon_sm: Handle,
    }

    #[repr(C)]
    pub struct CreateStructW {
        pub create_params: *mut c_void,
        pub instance: Hinstance,
        pub menu: Handle,
        pub parent: Hwnd,
        pub cy: i32,
        pub cx: i32,
        pub y: i32,
        pub x: i32,
        pub style: i32,
        pub name: *const u16,
        pub class: *const u16,
        pub ex_style: u32,
    }

    #[repr(C)]
    pub struct PaintStruct {
        pub hdc: Hdc,
        pub erase: i32,
        pub paint_rect: Rect,
        pub restore: i32,
        pub inc_update: i32,
        pub reserved: [u8; 32],
    }

    #[repr(C)]
    pub struct BitmapInfoHeader {
        pub size: u32,
        pub width: i32,
        pub height: i32,
        pub planes: u16,
        pub bit_count: u16,
        pub compression: u32,
        pub image_size: u32,
        pub x_pels_per_meter: i32,
        pub y_pels_per_meter: i32,
        pub used: u32,
        pub important: u32,
    }

    #[repr(C)]
    pub struct BitmapInfo {
        pub header: BitmapInfoHeader,
        pub colors: [u32; 1],
    }

    /// `BITMAP` as returned by `GetObjectW` for an HBITMAP.
    #[repr(C)]
    pub struct Bitmap {
        pub bm_type: i32,
        pub bm_width: i32,
        pub bm_height: i32,
        pub bm_width_bytes: i32,
        pub bm_planes: u16,
        pub bm_bits_pixel: u16,
        pub bm_bits: *mut c_void,
    }

    /// `NCCALCSIZE_PARAMS`: we only touch `rgrc[0]` (the new client rect).
    #[repr(C)]
    pub struct NcCalcSizeParams {
        pub rgrc: [Rect; 3],
        pub lppos: *mut c_void,
    }

    /// `MINMAXINFO` for `WM_GETMINMAXINFO`. All five fields are part of the
    /// struct Win32 writes through, so they are all declared. `ptMaxPosition`
    /// is relative to the monitor origin, not the virtual-screen origin.
    #[repr(C)]
    pub struct MinMaxInfo {
        pub reserved: Point,
        pub max_size: Point,
        pub max_position: Point,
        pub min_track_size: Point,
        pub max_track_size: Point,
    }

    /// `MONITORINFO` — `cbSize` must be `size_of::<MonitorInfo>()` before the
    /// `GetMonitorInfoW` call or it fails.
    #[repr(C)]
    pub struct MonitorInfo {
        pub size: u32,
        pub monitor: Rect,
        pub work: Rect,
        pub flags: u32,
    }

    /// `OPENFILENAMEW` for `GetOpenFileNameW`.
    #[repr(C)]
    pub struct OpenFileNameW {
        pub l_struct_size: u32,
        pub hwnd_owner: Hwnd,
        pub h_instance: Hinstance,
        pub lpstr_filter: *const u16,
        pub lpstr_custom_filter: *mut u16,
        pub n_max_cust_filter: u32,
        pub n_filter_index: u32,
        pub lpstr_file: *mut u16,
        pub n_max_file: u32,
        pub lpstr_file_title: *mut u16,
        pub n_max_file_title: u32,
        pub lpstr_initial_dir: *const u16,
        pub lpstr_title: *const u16,
        pub flags: u32,
        pub n_file_offset: u16,
        pub n_file_extension: u16,
        pub lpstr_def_ext: *const u16,
        pub l_cust_data: isize,
        pub lpfn_hook: *const c_void,
        pub lp_template_name: *const u16,
        pub pv_reserved: *mut c_void,
        pub dw_reserved: u32,
        pub flags_ex: u32,
    }

    /// `KNOWNFOLDERID` / `REFKNOWNFOLDERID` — a plain GUID.
    #[repr(C)]
    pub struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    /// `FOLDERID_Documents` = {FDD39AD0-238F-46AF-ADB4-6C85480369C7}.
    pub const FOLDERID_DOCUMENTS: Guid = Guid {
        data1: 0xFDD3_9AD0,
        data2: 0x238F,
        data3: 0x46AF,
        data4: [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7],
    };

    /// `TOUCHINPUT` for `WM_TOUCH` (coordinates are screen px × 100).
    ///
    /// Field order and size matter: `GetTouchInputInfo` rejects a `cbSize`
    /// that is not exactly `sizeof(TOUCHINPUT)`, so a missing member silently
    /// disables all touch handling.
    #[repr(C)]
    pub struct TouchInput {
        pub x: i32,
        pub y: i32,
        pub source: Handle,
        /// `dwID` — the touch contact identifier.
        pub id: u32,
        pub flags: u32,
        pub mask: u32,
        pub time: u32,
        pub extra_info: usize,
        pub contact_x: u32,
        pub contact_y: u32,
    }

    /// `ICONINFO` for `CreateIconIndirect`.
    #[repr(C)]
    pub struct IconInfo {
        pub f_icon: i32,
        pub x_hotspot: u32,
        pub y_hotspot: u32,
        pub hbm_mask: Handle,
        pub hbm_color: Handle,
    }

    /// `ATTACH_PARENT_PROCESS` for `AttachConsole`.
    pub const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    /// `STD_OUTPUT_HANDLE`.
    pub const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    /// `STD_ERROR_HANDLE`.
    pub const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    /// `FILE_TYPE_CHAR` — the std handle is a console screen buffer.
    pub const FILE_TYPE_CHAR: u32 = 2;
    /// `GENERIC_WRITE` for `CreateFileW`.
    pub const GENERIC_WRITE: u32 = 0x8000_0000;
    /// `FILE_SHARE_READ | FILE_SHARE_WRITE` for `CreateFileW` on CONOUT$.
    pub const FILE_SHARE_RW: u32 = 3;
    /// `OPEN_EXISTING` for `CreateFileW`.
    pub const OPEN_EXISTING: u32 = 3;

    // Window messages
    pub const WM_DESTROY: u32 = 0x0002;
    /// The window moved; the app's remembered rect follows it.
    pub const WM_MOVE: u32 = 0x0003;
    pub const WM_SIZE: u32 = 0x0005;
    /// Focus loss (Alt+Tab, another window activated). A client drag holds the
    /// mouse, so losing focus means the release is no longer ours to receive.
    pub const WM_KILLFOCUS: u32 = 0x0008;
    /// Sent before a size/position change; the hook for clamping maximize to
    /// the monitor work area so a borderless window does not bury the taskbar.
    pub const WM_GETMINMAXINFO: u32 = 0x0024;
    pub const WM_PAINT: u32 = 0x000F;
    pub const WM_CLOSE: u32 = 0x0010;
    /// Windows is asking every window to close: shutdown, restart, sign-out,
    /// or an installer that needs the exe (Restart Manager). The answer is a
    /// session write and a normal quit; vetoing would block the whole session.
    pub const WM_QUERYENDSESSION: u32 = 0x0011;
    pub const WM_ERASEBKGND: u32 = 0x0014;
    /// Activation change; returning TRUE without DefWindowProc keeps the
    /// legacy inactive frame off our borderless client edges.
    pub const WM_NCACTIVATE: u32 = 0x0086;
    pub const WM_NCCREATE: u32 = 0x0081;
    pub const WM_NCCALCSIZE: u32 = 0x0083;
    pub const WM_NCHITTEST: u32 = 0x0084;
    pub const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    pub const WM_NCMOUSEMOVE: u32 = 0x00A0;
    pub const WM_KEYDOWN: u32 = 0x0100;
    pub const WM_KEYUP: u32 = 0x0101;
    pub const WM_SYSKEYUP: u32 = 0x0105;
    pub const WM_CHAR: u32 = 0x0102;
    pub const WM_SYSKEYDOWN: u32 = 0x0104;
    pub const WM_SETCURSOR: u32 = 0x0020;
    pub const WM_MOUSELEAVE: u32 = 0x02A3;
    pub const WM_MOUSEMOVE: u32 = 0x0200;
    pub const WM_LBUTTONDOWN: u32 = 0x0201;
    pub const WM_LBUTTONUP: u32 = 0x0202;
    pub const WM_RBUTTONDOWN: u32 = 0x0204;
    pub const WM_RBUTTONUP: u32 = 0x0205;
    pub const WM_MBUTTONDOWN: u32 = 0x0207;
    pub const WM_MBUTTONUP: u32 = 0x0208;
    pub const WM_MOUSEWHEEL: u32 = 0x020A;
    pub const WM_MOUSEHWHEEL: u32 = 0x020E;

    #[repr(C)]
    pub struct TrackMouseEventStruct {
        pub cb_size: u32,
        pub flags: u32,
        pub hwnd_track: Hwnd,
        pub hover_time: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        pub fn TrackMouseEvent(event: *mut TrackMouseEventStruct) -> i32;
    }
    pub const TME_LEAVE: u32 = 0x0000_0002;
    /// Capture changed hands, so the button-up now belongs to whoever holds it;
    /// `end_gesture` is the reconciliation point for this and `WM_KILLFOCUS`.
    pub const WM_CAPTURECHANGED: u32 = 0x0215;
    pub const WM_DROPFILES: u32 = 0x0233;
    /// Inter-process buffer transfer: lParam points at a `CopyDataStruct`
    /// whose data the kernel copies into the receiver for the call.
    pub const WM_COPYDATA: u32 = 0x004A;
    /// The dwData tag a genuine editor-to-editor handoff carries; anything
    /// else in a WM_COPYDATA aimed at our window is ignored at the receiver
    /// (another app may legitimately send WM_COPYDATA with its own tag).
    pub const HANDOFF_TAG: u32 = 0x00ED_17E5;
    pub const WM_TIMER: u32 = 0x0113;
    /// `WM_TIMER` ids. `TIMER_TICK` is the app's slow heartbeat (caret blink,
    /// drag auto-scroll). Frame pacing is a waitable timer, not a user timer,
    /// so no `WM_TIMER` id exists for it.
    pub const TIMER_TICK: usize = 1;
    /// `TIMER_ALL_ACCESS` for waitable timers: STANDARD_RIGHTS_REQUIRED
    /// (0x000F0000) + SYNCHRONIZE (0x00100000) — *needed*: a wait without it
    /// fails with WAIT_FAILED — + the timer-specific rights (0xF).
    pub const TIMER_ALL_ACCESS: u32 = 0x001F_000F;
    /// A signed 64-bit value for waitable-timer due times (a `LARGE_INTEGER`).
    #[repr(C)]
    pub struct LargeInteger {
        pub quad: i64,
    }
    /// `COPYDATASTRUCT` (winuser.h): the WM_COPYDATA payload descriptor. `data`
    /// points into the *sender's* address space; the kernel copies `size`
    /// bytes from it into the receiver for the duration of the call.
    #[repr(C)]
    pub struct CopyDataStruct {
        /// Sender's private tag (our HANDOFF_TAG).
        pub dw_data: usize,
        /// Payload size in bytes.
        pub size: u32,
        pub data: *const c_void,
    }
    /// `WM_APP` — the base for application-private messages.
    pub const WM_APP: u32 = 0x8000;
    /// Tray callback: `lParam` carries the mouse message (`WM_LBUTTONUP`, ...).
    pub const WM_APP_TRAY: u32 = WM_APP + 2;
    pub const WM_COMMAND: u32 = 0x0111;
    pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
    /// `NOTIFYICONDATAW` flags used by our icon.
    pub const NIF_MESSAGE: u32 = 0x0001;
    pub const NIF_ICON: u32 = 0x0002;
    pub const NIF_TIP: u32 = 0x0004;
    pub const NIM_ADD: u32 = 0;
    pub const NIM_DELETE: u32 = 2;
    pub const MF_STRING: u32 = 0x0000;
    pub const TPM_LEFTALIGN: u32 = 0x0000;
    pub const TPM_BOTTOMALIGN: u32 = 0x0020;

    /// Full `NOTIFYICONDATAW` (version 3 layout). `cbSize` must be the whole
    /// struct or Shell32 may reject the call on newer Windows.
    #[repr(C)]
    pub struct NotifyIconDataW {
        pub cb_size: u32,
        pub hwnd: Hwnd,
        pub u_id: u32,
        pub u_flags: u32,
        pub u_callback_message: u32,
        pub h_icon: Handle,
        pub sz_tip: [u16; 128],
        pub dw_state: u32,
        pub dw_state_mask: u32,
        pub sz_info: [u16; 256],
        /// `uTimeout`/`uVersion` union; we use `uVersion`.
        pub u_version: u32,
        pub sz_info_title: [u16; 64],
        pub dw_info_flags: u32,
        pub guid_item: [u8; 16],
        pub h_balloon_icon: Handle,
    }
    /// `PM_NOREMOVE` for `PeekMessageW`: look, do not take.
    pub const PM_NOREMOVE: u32 = 0x0000;
    /// Ask the window proc to start (wParam 1) or stop (0) the animation
    /// frame timer. `set_animating` is called from inside `dispatch` — under
    /// `&mut State` — so the request has to come back through the message
    /// queue rather than touch `State` from the host side.
    pub const WM_APP_ANIMATION: u32 = WM_APP + 1;
    pub const WM_TOUCH: u32 = 0x0240;
    pub const WM_DPICHANGED: u32 = 0x02E0;
    pub const WM_SETICON: u32 = 0x0080;
    /// `ICON_SMALL` wParam for `WM_SETICON`.
    pub const ICON_SMALL: usize = 0;
    /// `ICON_BIG` wParam for `WM_SETICON`.
    pub const ICON_BIG: usize = 1;

    // Touch input flags (TOUCHEVENTF_*). The values are Win32's, in the order
    // Win32 declares them — MOVE is 0x1 and DOWN is 0x2, which is the opposite
    // of what reading the names suggests. With them swapped a finger drag does
    // nothing but end in a synthetic click at the release point (see
    // [`touch_action`]).
    pub const TOUCHEVENTF_MOVE: u32 = 0x0000_0001;
    pub const TOUCHEVENTF_DOWN: u32 = 0x0000_0002;
    pub const TOUCHEVENTF_UP: u32 = 0x0000_0004;
    /// The first contact of a gesture: the one a pan should follow.
    pub const TOUCHEVENTF_PRIMARY: u32 = 0x0000_0010;

    // Theme detection (registry)
    pub const WM_SETTINGCHANGE: u32 = 0x001A;
    /// `HKEY_CURRENT_USER`
    pub const HKEY_CURRENT_USER: isize = 0x8000_0001;
    /// `RRF_RT_REG_DWORD`
    pub const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

    // Styles & misc
    pub const CS_HREDRAW: u32 = 0x0002;
    pub const CS_VREDRAW: u32 = 0x0001;
    /// Borderless custom-title-bar style: resize frame + min/max/system menu, no caption.
    pub const WS_POPUP: u32 = 0x8000_0000;
    /// Notification popups: topmost, never in the taskbar, never steal focus.
    pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
    pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    pub const SW_SHOWNA: i32 = 8;
    pub const SPI_GETWORKAREA: u32 = 0x0030;
    pub const WS_SYSMENU: u32 = 0x0008_0000;
    pub const WS_THICKFRAME: u32 = 0x0004_0000;
    pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
    pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
    pub const CW_USEDEFAULT: i32 = i32::MIN; // 0x80000000
    pub const SW_HIDE: i32 = 0;
    pub const SW_SHOW: i32 = 5;
    pub const SW_MINIMIZE: i32 = 6;
    pub const SW_MAXIMIZE: i32 = 3;
    pub const SW_RESTORE: i32 = 9;
    pub const SIZE_MINIMIZED: usize = 1;
    pub const IDC_ARROW: usize = 32512;
    /// `IDC_IBEAM` — 32513, NOT 32613 (that is OCR_IBEAM and fails to load).
    pub const IDC_IBEAM: usize = 32513;
    pub const IDC_HAND: usize = 32649;
    pub const GWLP_USERDATA: i32 = -21;
    pub const SRCCOPY: u32 = 0x00CC_0020;
    pub const DIB_RGB_COLORS: u32 = 0;
    pub const BI_RGB: u32 = 0;
    pub const SWP_NOZORDER: u32 = 0x0004;
    pub const SWP_NOACTIVATE: u32 = 0x0010;
    /// `CF_UNICODETEXT` for clipboard get/set.
    pub const CF_UNICODETEXT: u32 = 13;
    /// `GMEM_MOVEABLE` for clipboard-owned allocations.
    pub const GMEM_MOVEABLE: u32 = 0x0002;
    /// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
    pub const DPI_PER_MONITOR_V2: isize = -4;

    // Non-client hit codes (WM_NCHITTEST / WM_SETCURSOR)
    pub const HTCLIENT: isize = 1;
    pub const HTCAPTION: isize = 2;
    /// What Win11's Snap Layouts flyout keys on: a hover reported as the
    /// maximize button opens the layouts popup over it (F21), nothing else
    /// does.
    pub const HTMAXBUTTON: isize = 9;
    pub const HTLEFT: isize = 10;
    pub const HTRIGHT: isize = 11;
    pub const HTTOP: isize = 12;
    pub const HTTOPLEFT: isize = 13;
    pub const HTTOPRIGHT: isize = 14;
    pub const HTBOTTOM: isize = 15;
    pub const HTBOTTOMLEFT: isize = 16;
    pub const HTBOTTOMRIGHT: isize = 17;

    // System metrics
    pub const SM_CXSCREEN: i32 = 0;
    pub const SM_CYSCREEN: i32 = 1;
    /// Virtual screen (every monitor, which is the desktop a remembered rect
    /// has to be reachable on).
    pub const SM_XVIRTUALSCREEN: i32 = 76;
    pub const SM_YVIRTUALSCREEN: i32 = 77;
    pub const SM_CXVIRTUALSCREEN: i32 = 78;
    pub const SM_CYVIRTUALSCREEN: i32 = 79;
    pub const SM_CXFRAME: i32 = 32;
    pub const SM_CYFRAME: i32 = 33;
    pub const SM_CXPADDEDBORDER: i32 = 92;

    /// `MONITOR_DEFAULTTONEAREST` for `MonitorFromWindow`.
    pub const MONITOR_DEFAULTTONEAREST: u32 = 2;

    // GetOpenFileNameW / GetSaveFileNameW flags
    pub const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    pub const OFN_HIDEREADONLY: u32 = 0x0000_0004;
    pub const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    pub const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    pub const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;

    // Virtual keys
    pub const VK_BACK: u32 = 0x08;
    pub const VK_TAB: u32 = 0x09;
    pub const VK_RETURN: u32 = 0x0D;
    pub const VK_CONTROL: i32 = 0x11;
    pub const VK_MENU: i32 = 0x12;
    pub const VK_SHIFT: i32 = 0x10;
    pub const VK_ESCAPE: u32 = 0x1B;
    pub const VK_PRIOR: u32 = 0x21;
    pub const VK_NEXT: u32 = 0x22;
    pub const VK_END: u32 = 0x23;
    pub const VK_HOME: u32 = 0x24;
    pub const VK_LEFT: u32 = 0x25;
    pub const VK_UP: u32 = 0x26;
    pub const VK_RIGHT: u32 = 0x27;
    pub const VK_DOWN: u32 = 0x28;
    pub const VK_DELETE: u32 = 0x2E;
    pub const VK_F1: u32 = 0x70;
    pub const VK_F12: u32 = 0x7B;
    pub const VK_OEM_PLUS: u32 = 0xBB;
    pub const VK_OEM_MINUS: u32 = 0xBD;

    #[link(name = "kernel32")]
    extern "system" {
        #[link_name = "GetModuleHandleW"]
        pub fn get_module_handle_w(name: *const u16) -> Hinstance;
        #[link_name = "GlobalAlloc"]
        pub fn global_alloc(flags: u32, bytes: usize) -> *mut c_void;
        #[link_name = "GlobalLock"]
        pub fn global_lock(mem: *mut c_void) -> *mut c_void;
        #[link_name = "GlobalUnlock"]
        pub fn global_unlock(mem: *mut c_void) -> i32;
        #[link_name = "GlobalFree"]
        pub fn global_free(mem: *mut c_void) -> *mut c_void;
        #[link_name = "AttachConsole"]
        pub fn attach_console(pid: u32) -> i32;
        #[link_name = "GetStdHandle"]
        pub fn get_std_handle(id: u32) -> Handle;
        #[link_name = "WriteConsoleW"]
        pub fn write_console_w(
            handle: Handle,
            buf: *const u16,
            chars: u32,
            written: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
        #[link_name = "WriteFile"]
        pub fn write_file(
            handle: Handle,
            buf: *const u8,
            bytes: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        #[link_name = "GetFileType"]
        pub fn get_file_type(handle: Handle) -> u32;
        #[link_name = "CloseHandle"]
        pub fn close_handle(handle: Handle) -> i32;
        #[link_name = "CreateFileW"]
        pub fn create_file_w(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        #[link_name = "GetFileSizeEx"]
        pub fn get_file_size_ex(handle: Handle, size: *mut i64) -> i32;
        #[link_name = "CreateFileMappingW"]
        pub fn create_file_mapping_w(
            file: Handle,
            attributes: *mut c_void,
            protect: u32,
            max_high: u32,
            max_low: u32,
            name: *const u16,
        ) -> Handle;
        #[link_name = "MapViewOfFile"]
        pub fn map_view_of_file(
            mapping: Handle,
            access: u32,
            high: u32,
            low: u32,
            bytes: usize,
        ) -> *mut c_void;
    }

    #[link(name = "user32")]
    extern "system" {
        #[link_name = "SetProcessDpiAwarenessContext"]
        pub fn set_process_dpi_awareness_context(ctx: isize) -> i32;
        #[link_name = "GetDpiForWindow"]
        pub fn get_dpi_for_window(hwnd: Hwnd) -> u32;
        #[link_name = "RegisterClassExW"]
        pub fn register_class_ex_w(wc: *const WndClassExW) -> u16;
        #[link_name = "CreateWindowExW"]
        pub fn create_window_ex_w(
            ex_style: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: Handle,
            inst: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        #[link_name = "DefWindowProcW"]
        pub fn def_window_proc_w(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult;
        #[link_name = "ShowWindow"]
        pub fn show_window(hwnd: Hwnd, cmd: i32) -> i32;
        #[link_name = "UpdateWindow"]
        pub fn update_window(hwnd: Hwnd) -> i32;
        #[link_name = "DestroyWindow"]
        pub fn destroy_window(hwnd: Hwnd) -> i32;
        #[link_name = "PostQuitMessage"]
        pub fn post_quit_message(code: i32);
        #[link_name = "PeekMessageW"]
        pub fn peek_message_w(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
        #[link_name = "GetMessageW"]
        pub fn get_message_w(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        #[link_name = "TranslateMessage"]
        pub fn translate_message(msg: *const Msg) -> i32;
        #[link_name = "DispatchMessageW"]
        pub fn dispatch_message_w(msg: *const Msg) -> Lresult;
        #[link_name = "BeginPaint"]
        pub fn begin_paint(hwnd: Hwnd, ps: *mut PaintStruct) -> Hdc;
        #[link_name = "EndPaint"]
        pub fn end_paint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
        #[link_name = "InvalidateRect"]
        pub fn invalidate_rect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
        #[link_name = "SetWindowTextW"]
        pub fn set_window_text_w(hwnd: Hwnd, text: *const u16) -> i32;
        #[link_name = "LoadCursorW"]
        pub fn load_cursor_w(inst: Hinstance, name: *const u16) -> Handle;
        #[link_name = "SetWindowLongPtrW"]
        pub fn set_window_long_ptr_w(hwnd: Hwnd, index: i32, value: isize) -> isize;
        #[link_name = "GetWindowLongPtrW"]
        pub fn get_window_long_ptr_w(hwnd: Hwnd, index: i32) -> isize;
        /// The window's full rect (identical to the client rect here: the
        /// borderless `WM_NCCALCSIZE` leaves no frame to subtract).
        #[link_name = "GetWindowRect"]
        pub fn get_window_rect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        #[link_name = "SetWindowPos"]
        pub fn set_window_pos(
            hwnd: Hwnd,
            after: Hwnd,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        #[link_name = "GetKeyState"]
        pub fn get_key_state(vk: i32) -> i16;
        #[link_name = "OpenClipboard"]
        pub fn open_clipboard(hwnd: Hwnd) -> i32;
        #[link_name = "CloseClipboard"]
        pub fn close_clipboard() -> i32;
        #[link_name = "EmptyClipboard"]
        pub fn empty_clipboard() -> i32;
        #[link_name = "GetClipboardData"]
        pub fn get_clipboard_data(format: u32) -> *mut c_void;
        #[link_name = "SetClipboardData"]
        pub fn set_clipboard_data(format: u32, mem: *mut c_void) -> *mut c_void;
        #[link_name = "IsClipboardFormatAvailable"]
        pub fn is_clipboard_format_available(format: u32) -> i32;
        #[link_name = "SetCursor"]
        pub fn set_cursor(cursor: Handle) -> Handle;
        /// Hold the mouse for as long as our own drag runs (a scrollbar thumb,
        /// a text selection). A borderless window has no implicit capture: the
        /// release is delivered to whatever is under the pointer, so letting
        /// go outside the client area silently loses the `MouseUp` the app's
        /// drags end on.
        #[link_name = "SetCapture"]
        pub fn set_capture(hwnd: Hwnd) -> Hwnd;
        #[link_name = "ReleaseCapture"]
        pub fn release_capture() -> i32;
        #[link_name = "ScreenToClient"]
        pub fn screen_to_client(hwnd: Hwnd, pt: *mut Point) -> i32;
        #[link_name = "IsZoomed"]
        pub fn is_zoomed(hwnd: Hwnd) -> i32;
        #[link_name = "MonitorFromWindow"]
        pub fn monitor_from_window(hwnd: Hwnd, flags: u32) -> Handle;
        #[link_name = "GetMonitorInfoW"]
        pub fn get_monitor_info_w(monitor: Handle, info: *mut MonitorInfo) -> i32;
        #[link_name = "GetSystemMetrics"]
        pub fn get_system_metrics(index: i32) -> i32;
        #[link_name = "GetCursorPos"]
        pub fn get_cursor_pos(pt: *mut Point) -> i32;
        #[link_name = "CreatePopupMenu"]
        pub fn create_popup_menu() -> Handle;
        #[link_name = "AppendMenuW"]
        pub fn append_menu_w(menu: Handle, flags: u32, id: usize, text: *const u16) -> i32;
        #[link_name = "TrackPopupMenuEx"]
        pub fn track_popup_menu_ex(
            menu: Handle,
            flags: u32,
            x: i32,
            y: i32,
            hwnd: Hwnd,
            params: *const c_void,
        ) -> i32;
        #[link_name = "DestroyMenu"]
        pub fn destroy_menu(menu: Handle) -> i32;
        #[link_name = "SetTimer"]
        pub fn set_timer(hwnd: Hwnd, id: usize, ms: u32, proc: *const c_void) -> usize;
        #[link_name = "SystemParametersInfoW"]
        pub fn system_parameters_info_w(
            action: u32,
            param: u32,
            data: *mut c_void,
            win_ini: u32,
        ) -> i32;
        #[link_name = "CreateWaitableTimerExW"]
        pub fn create_waitable_timer_ex_w(
            attrs: *const c_void,
            name: *const u16,
            flags: u32,
            access: u32,
        ) -> Handle;
        #[link_name = "SetWaitableTimer"]
        pub fn set_waitable_timer(
            timer: Handle,
            due: *const c_void,
            period_ms: i32,
            completion: *const c_void,
            arg: *mut c_void,
            resume: i32,
        ) -> i32;
        #[link_name = "WaitForSingleObject"]
        pub fn wait_for_single_object(handle: Handle, ms: u32) -> u32;
        #[link_name = "CreateMutexW"]
        pub fn create_mutex_w(attrs: *mut c_void, initial_owner: i32, name: *const u16) -> Handle;
        #[link_name = "GetLastError"]
        pub fn get_last_error() -> u32;
        #[link_name = "RegisterTouchWindow"]
        pub fn register_touch_window(hwnd: Hwnd, flags: u32) -> i32;
        #[link_name = "GetTouchInputInfo"]
        pub fn get_touch_input_info(
            input: Handle,
            count: u32,
            inputs: *mut TouchInput,
            size: u32,
        ) -> i32;
        #[link_name = "CloseTouchInputHandle"]
        pub fn close_touch_input_handle(input: Handle) -> i32;
        #[link_name = "SendMessageW"]
        pub fn send_message_w(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult;
        #[link_name = "FindWindowW"]
        pub fn find_window_w(class: *const u16, title: *const u16) -> Hwnd;
        #[link_name = "SetForegroundWindow"]
        pub fn set_foreground_window(hwnd: Hwnd) -> i32;
        #[link_name = "FlashWindowEx"]
        pub fn flash_window_ex(info: *mut FlashInfo) -> i32;
        #[link_name = "IsIconic"]
        pub fn is_iconic(hwnd: Hwnd) -> i32;
        #[link_name = "IsWindowVisible"]
        pub fn is_window_visible(hwnd: Hwnd) -> i32;
        #[link_name = "GetDC"]
        pub fn get_dc(hwnd: Hwnd) -> Hdc;
        #[link_name = "ReleaseDC"]
        pub fn release_dc(hwnd: Hwnd, hdc: Hdc) -> i32;
        #[link_name = "CreateIconIndirect"]
        pub fn create_icon_indirect(info: *const IconInfo) -> Handle;
        #[link_name = "GetIconInfo"]
        pub fn get_icon_info(icon: Handle, info: *mut IconInfo) -> i32;
        #[link_name = "DestroyIcon"]
        pub fn destroy_icon(icon: Handle) -> i32;
    }

    /// `FLASHWINFO` for `FlashWindowEx`.
    #[repr(C)]
    pub struct FlashInfo {
        pub size: u32,
        pub hwnd: Hwnd,
        pub flags: u32,
        pub count: u32,
        pub timeout: u32,
    }

    /// Flash both the caption and the taskbar button.
    pub const FLASHW_ALL: u32 = 3;
    /// …but stop as soon as the window comes to the foreground itself.
    pub const FLASHW_TIMERNOFG: u32 = 12;

    #[link(name = "shell32")]
    extern "system" {
        #[link_name = "DragAcceptFiles"]
        pub fn drag_accept_files(hwnd: Hwnd, accept: i32);
        #[link_name = "DragQueryFileW"]
        pub fn drag_query_file_w(drop: Handle, i_file: u32, buf: *mut u16, size: u32) -> u32;
        #[link_name = "DragFinish"]
        pub fn drag_finish(drop: Handle);
        #[link_name = "ShellExecuteW"]
        pub fn shell_execute_w(
            hwnd: Hwnd,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> Hinstance;
        /// The small (usually 16x16) icon of an executable, no COM needed.
        #[link_name = "Shell_NotifyIconW"]
        pub fn shell_notify_icon_w(message: u32, data: *mut NotifyIconDataW) -> i32;
        #[link_name = "ExtractIconExW"]
        pub fn extract_icon_ex_w(
            file: *const u16,
            index: i32,
            large: *mut Handle,
            small: *mut Handle,
            icons: u32,
        ) -> u32;
        /// `SHGetKnownFolderPath` — resolve a KNOWNFOLDERID to a path. The
        /// returned buffer is CoTaskMem-allocated (free with `co_task_mem_free`).
        #[link_name = "SHGetKnownFolderPath"]
        pub fn sh_get_known_folder_path(
            rfid: *const Guid,
            flags: u32,
            token: Handle,
            out: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        /// Frees the buffer `SHGetKnownFolderPath` hands back.
        #[link_name = "CoTaskMemFree"]
        pub fn co_task_mem_free(p: *mut c_void);
    }

    #[link(name = "advapi32")]
    extern "system" {
        /// `RegGetValueW` — read a registry value without opening keys.
        #[link_name = "RegGetValueW"]
        pub fn reg_get_value_w(
            key: Handle,
            subkey: *const u16,
            name: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
        #[link_name = "OpenProcessToken"]
        pub fn open_process_token(process: Handle, access: u32, token: *mut Handle) -> i32;
        #[link_name = "GetTokenInformation"]
        pub fn get_token_information(
            token: Handle,
            class: u32,
            info: *mut c_void,
            info_len: u32,
            returned_len: *mut u32,
        ) -> i32;
    }

    #[link(name = "comdlg32")]
    extern "system" {
        #[link_name = "GetOpenFileNameW"]
        pub fn get_open_file_name_w(ofn: *mut OpenFileNameW) -> i32;
        #[link_name = "GetSaveFileNameW"]
        pub fn get_save_file_name_w(ofn: *mut OpenFileNameW) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        #[link_name = "StretchDIBits"]
        pub fn stretch_dibits(
            hdc: Hdc,
            xd: i32,
            yd: i32,
            wd: i32,
            hd: i32,
            xs: i32,
            ys: i32,
            ws: i32,
            hs: i32,
            bits: *const c_void,
            info: *const BitmapInfo,
            usage: u32,
            rop: u32,
        ) -> i32;
        #[link_name = "CreateDIBSection"]
        pub fn create_dib_section(
            hdc: Hdc,
            info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Handle;
        #[link_name = "CreateBitmap"]
        pub fn create_bitmap(
            w: i32,
            h: i32,
            planes: u32,
            bit_count: u32,
            bits: *const c_void,
        ) -> Handle;
        #[link_name = "DeleteObject"]
        pub fn delete_object(obj: Handle) -> i32;
        #[link_name = "GetObjectW"]
        pub fn get_object_w(obj: Handle, size: i32, out: *mut c_void) -> i32;
        #[link_name = "GetDIBits"]
        pub fn get_dibits(
            hdc: Hdc,
            bitmap: Handle,
            start: u32,
            lines: u32,
            bits: *mut c_void,
            info: *mut BitmapInfo,
            usage: u32,
        ) -> i32;
    }
}
use ffi::*;

// The GDI structs are passed by pointer with their sizeof as a Win32 argument;
// a layout drift here would corrupt memory. Pin them on 64-bit targets.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<Bitmap>() == 32);
    assert!(std::mem::size_of::<BitmapInfoHeader>() == 40);
    assert!(std::mem::size_of::<BitmapInfo>() == 44);
    assert!(std::mem::size_of::<IconInfo>() == 32);
};

/// The main window, published once it exists. `update::win_dialog` owns its
/// update prompt to it — an ownerless message box can open behind the app's own
/// window, which is how a user ends up reporting "no update dialogue".
pub static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The main window's handle, or null before the window is created (the update
/// check can reach its dialog first; `win_dialog` waits for this).
pub fn main_window() -> Hwnd {
    MAIN_HWND.load(std::sync::atomic::Ordering::Relaxed) as Hwnd
}

/// Put the window in front of the user, and if Windows refuses the foreground
/// (this process was started by something that did not hold it — an installer's
/// restart action, a background updater, a script), blink the taskbar button
/// instead. A window that opens silently *behind* whatever the user is looking
/// at is indistinguishable from one that never opened, which is exactly what an
/// update-and-relaunch is judged by.
fn come_to_the_front(hwnd: Hwnd) {
    // Nonzero means it was brought to the foreground; zero means refused, so
    // the flash is the only thing left that can be seen.
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    if unsafe { set_foreground_window(hwnd) } != 0 {
        return;
    }
    let mut info = FlashInfo {
        size: mem::size_of::<FlashInfo>() as u32,
        hwnd,
        flags: FLASHW_ALL | FLASHW_TIMERNOFG,
        count: 0,
        timeout: 0,
    };
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe { flash_window_ex(&mut info) };
}

/// Touch travel (client px) under which a contact is a tap rather than a pan.
const TAP_SLOP: f32 = 8.0;

/// Window of past contact positions (client px) from which the release
/// velocity is estimated. A fixed window straddles the last few `WM_TOUCH`
/// batches (which can be 16–32 ms apart), so the estimate is about a flick's
/// *last* ~100 ms rather than its whole history.
const VELOCITY_WINDOW: std::time::Duration = std::time::Duration::from_millis(100);

/// Touch diagnostics, all behind `EDITOR_TOUCH_TRACE=1`.
///
/// The touch path is the one input lane with no on-device observability: a
/// WM_TOUCH stream cannot be synthesized (its handles are kernel objects), so
/// a reported "no inertia" can only be read where a real finger lives. This
/// switch writes each phase — contact start/ move/ lift, the velocity
/// estimate it carries, `PanEnd` and the coast it starts, and the frame
/// cadence that advances it — to `%TEMP%\editor_touch_trace.log`, cost-free
/// when off (one env read, cached).
fn touch_trace() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("EDITOR_TOUCH_TRACE").is_some())
}

/// Whether touch diagnostic logging is on (see [`touch_trace`]). Shared with
/// the app's coast/frame sites, which live outside this module.
pub fn touch_trace_on() -> bool {
    touch_trace()
}

/// Append one diagnostic line to `%TEMP%\editor_touch_trace.log`.
pub fn touch_log(line: String) {
    use std::io::Write;
    let mut path = std::env::temp_dir();
    path.push("editor_touch_trace.log");
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let _ = writeln!(f, "{now} {line}");
}
macro_rules! ttrace {
    ($($arg:tt)*) => {
        if touch_trace() {
            touch_log(format!($($arg)*));
        }
    };
}

/// One past touch position, kept while a contact is live so its release
/// velocity can be estimated: `(when, x, y)`.
struct TouchSample {
    t: std::time::Instant,
    x: f32,
    y: f32,
}

/// Estimate a velocity (px/ms per axis) from samples within the window.
///
/// A plain (first - last) / dt is noise: it uses the window's endpoints, and
/// both of those can be zero-motion batches (the finger pausing) around real
/// movement, or two samples of a slow beat. An ordinary least-squares slope
/// over the whole window uses every sample, which is what keeps a stuttery
/// digitizer stream from producing a spurious flick.
fn velocity(samples: &[TouchSample]) -> (f32, f32) {
    if samples.len() < 2 {
        return (0.0, 0.0);
    }
    let t0 = samples[0].t;
    // x = (t in ms since the first sample), y = the axis. Σt is in units of
    // ms, f32 has plenty of headroom for it.
    let mut n = 0.0f32;
    let mut st = 0.0;
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut stt = 0.0;
    let mut stx = 0.0;
    let mut sty = 0.0;
    for s in samples {
        let t = s.t.duration_since(t0).as_secs_f32() * 1000.0;
        n += 1.0;
        st += t;
        sx += s.x;
        sy += s.y;
        stt += t * t;
        stx += t * s.x;
        sty += t * s.y;
    }
    let denom = n * stt - st * st;
    if denom <= f32::EPSILON * f32::EPSILON || n < 2.0 {
        ttrace!("[touch] velocity: degenerate (n={n}, denom={denom}) -> (0,0)");
        return (0.0, 0.0);
    }
    let vx = (n * stx - st * sx) / denom;
    let vy = (n * sty - st * sy) / denom;
    ttrace!(
        "[touch] velocity: n={} span_ms={:.1} -> vx={vx:.3} vy={vy:.3}",
        n,
        samples
            .last()
            .map(|s| s.t.duration_since(t0).as_secs_f32() * 1000.0)
            .unwrap_or(0.0)
    );
    (vx, vy)
}

/// What one `TOUCHINPUT` contact is asking for, decoded from its flags.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TouchAction {
    /// Not a phase this handler acts on (a hover, a palm, a pen).
    Ignore,
    Down,
    Move,
    Up,
}

/// Simulation interval of the animation frame timer, in ms: ~100 Hz, well past
/// any display here (a 240 Hz tablet would still get one step per beat, and
/// the app's easing is time-based, so extra beats cost ~nothing but redraws).
const FRAME_PERIOD_MS: u32 = 10;

/// A high-resolution waitable timer for the animation clock, or null if the
/// OS (pre-1703 Windows 10) cannot make one.
unsafe fn create_frame_timer() -> Option<Handle> {
    // CREATE_WAITABLE_TIMER_HIGH_RESOLUTION | manual-reset (so an unwaited
    // pulse is never lost while the pump drains a message burst).
    let t = create_waitable_timer_ex_w(null(), null(), 0x0000_0002 | 0x0000_0001, TIMER_ALL_ACCESS);
    if t.is_null() {
        return None;
    }
    // Period: negative = relative time, in 100 ns units.
    let period = (-10_000i64).wrapping_mul(FRAME_PERIOD_MS as i64);
    let li = LargeInteger { quad: period };
    if set_waitable_timer(
        t,
        core::ptr::addr_of!(li).cast::<core::ffi::c_void>(),
        0,
        null(),
        null_mut(),
        0,
    ) == 0
    {
        close_handle(t);
        return None;
    }
    Some(t)
}

/// Decode a touch contact's flags.
///
/// This is split out from the message handler because the failure mode of
/// getting the bits wrong is invisible: the flags arrive from the driver as
/// `0x1A` on contact, `0x19` per move and `0x14` on lift-off, so reading
/// `TOUCHEVENTF_DOWN` as `0x1` (its name order, not its value) makes every
/// *down* look like a move — the pan never dispatches anything — and every
/// *move* look like a down, which resets the travel counter and ends the
/// gesture in a synthetic click where the finger came up.
fn touch_action(flags: u32) -> TouchAction {
    if flags & TOUCHEVENTF_DOWN != 0 {
        TouchAction::Down
    } else if flags & TOUCHEVENTF_MOVE != 0 {
        TouchAction::Move
    } else if flags & TOUCHEVENTF_UP != 0 {
        TouchAction::Up
    } else {
        TouchAction::Ignore
    }
}

// ---------------------------------------------------------------- tray

const TRAY_OPEN: usize = 1;
const TRAY_PAUSE: usize = 2;
const TRAY_QUIT: usize = 3;

/// Add the tray icon. A failure is non-fatal: the window itself still works and
/// the CLI keeps reporting the truth about what the OS accepted.
unsafe fn tray_add(hwnd: Hwnd, icon: Handle) -> Option<Handle> {
    let mut data: ffi::NotifyIconDataW = mem::zeroed();
    data.cb_size = mem::size_of::<ffi::NotifyIconDataW>() as u32;
    data.hwnd = hwnd;
    data.u_id = 1;
    data.u_flags = ffi::NIF_MESSAGE | ffi::NIF_ICON | ffi::NIF_TIP;
    data.u_callback_message = ffi::WM_APP_TRAY;
    data.h_icon = icon;
    let tip = wide("manager");
    for (slot, unit) in data.sz_tip.iter_mut().zip(tip.iter().take(127)) {
        *slot = *unit;
    }
    if ffi::shell_notify_icon_w(ffi::NIM_ADD, &mut data) == 0 {
        return None;
    }
    Some(icon)
}

unsafe fn tray_delete(hwnd: Hwnd) {
    let mut data: ffi::NotifyIconDataW = mem::zeroed();
    data.cb_size = mem::size_of::<ffi::NotifyIconDataW>() as u32;
    data.hwnd = hwnd;
    data.u_id = 1;
    ffi::shell_notify_icon_w(ffi::NIM_DELETE, &mut data);
}

unsafe fn tray_menu(st: &mut State, hwnd: Hwnd) {
    let menu = ffi::create_popup_menu();
    if menu.is_null() {
        return;
    }
    let open = wide("Open Manager");
    let pause = wide(if st.handler.is_paused() {
        "Resume updates"
    } else {
        "Pause updates"
    });
    let quit = wide("Quit Manager");
    ffi::append_menu_w(menu, ffi::MF_STRING, TRAY_OPEN, open.as_ptr());
    ffi::append_menu_w(menu, ffi::MF_STRING, TRAY_PAUSE, pause.as_ptr());
    ffi::append_menu_w(menu, ffi::MF_STRING, TRAY_QUIT, quit.as_ptr());
    let mut point = mem::zeroed();
    if ffi::get_cursor_pos(&mut point) != 0 {
        ffi::set_foreground_window(hwnd);
        ffi::track_popup_menu_ex(
            menu,
            ffi::TPM_LEFTALIGN | ffi::TPM_BOTTOMALIGN,
            point.x,
            point.y,
            hwnd,
            null(),
        );
    }
    ffi::destroy_menu(menu);
}

// ---------------------------------------------------------------- notifications

const TOAST_W: i32 = 360;
const TOAST_H: i32 = 68;
const TOAST_MS: u32 = 6_000;
const TOAST_TIMER: usize = 1;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A standalone, custom-rendered notification window. It uses the same Canvas
/// and bundled fonts as the main window — no shell, no console, no PowerShell.
struct ToastState {
    canvas: Canvas,
    fonts: FontSystem,
    message: String,
    theme: Theme,
}

unsafe extern "system" fn toast_wndproc(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult {
    let st = get_window_long_ptr_w(hwnd, GWLP_USERDATA) as *mut ToastState;
    match msg {
        WM_PAINT => {
            if !st.is_null() {
                paint_toast(hwnd, &mut *st);
            }
            0
        }
        WM_ERASEBKGND => 1, // every pixel is ours
        WM_LBUTTONUP | WM_TIMER => {
            destroy_window(hwnd);
            0
        }
        WM_DESTROY => {
            if !st.is_null() {
                set_window_long_ptr_w(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(st));
            }
            post_quit_message(0);
            0
        }
        _ => def_window_proc_w(hwnd, msg, wp, lp),
    }
}

unsafe fn paint_toast(hwnd: Hwnd, st: &mut ToastState) {
    let mut ps: PaintStruct = mem::zeroed();
    let hdc = begin_paint(hwnd, &mut ps);
    let (w, h) = (st.canvas.width as f32, st.canvas.height as f32);
    st.canvas
        .fill_rounded_rect(GfxRect::new(0.0, 0.0, w, h), 8.0, st.theme.code_bg);
    st.canvas
        .fill_rect(GfxRect::new(0.0, 8.0, 3.0, h - 16.0), st.theme.accent);
    st.canvas.draw_text(
        &st.fonts,
        "manager",
        16.0,
        22.0,
        TextSpec {
            size: 10.0,
            style: FontStyle::Regular,
            color: st.theme.muted,
        },
    );
    let short: String = st.message.chars().take(58).collect();
    st.canvas.draw_text(
        &st.fonts,
        &short,
        16.0,
        48.0,
        TextSpec {
            size: 13.0,
            style: FontStyle::Bold,
            color: st.theme.fg,
        },
    );
    let mut bmi: BitmapInfo = mem::zeroed();
    bmi.header.size = mem::size_of::<BitmapInfoHeader>() as u32;
    bmi.header.width = w as i32;
    bmi.header.height = -(h as i32);
    bmi.header.planes = 1;
    bmi.header.bit_count = 32;
    bmi.header.compression = BI_RGB;
    stretch_dibits(
        hdc,
        0,
        0,
        w as i32,
        h as i32,
        0,
        0,
        w as i32,
        h as i32,
        st.canvas.pixels.as_ptr() as *const c_void,
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
    end_paint(hwnd, &ps);
}

/// Show the popup on this thread and return when it closes. Called only by the
/// short-lived helper process (`manager --show-notification`).
pub fn show_notification_window(message: &str) {
    // SAFETY: hand-bound Win32/GDI calls with local handles and buffers sized for each call.
    unsafe {
        let safe = sanitize(message, 180);
        let hinst = get_module_handle_w(null());
        let class = wide("ManagerToastW");
        let empty = wide("");
        let wc = WndClassExW {
            cb_size: mem::size_of::<WndClassExW>() as u32,
            style: 0,
            wnd_proc: Some(toast_wndproc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: hinst,
            icon: null_mut(),
            cursor: null_mut(),
            background: null_mut(),
            menu_name: null(),
            class_name: class.as_ptr(),
            icon_sm: null_mut(),
        };
        register_class_ex_w(&wc); // 0 means "already registered"; harmless
        let mut area: Rect = mem::zeroed();
        system_parameters_info_w(SPI_GETWORKAREA, 0, &mut area as *mut Rect as *mut c_void, 0);
        let x = (area.right - TOAST_W - 14).max(0);
        let y = (area.bottom - TOAST_H - 14).max(0);
        let state = Box::into_raw(Box::new(ToastState {
            canvas: Canvas::new(TOAST_W as usize, TOAST_H as usize),
            fonts: FontSystem::load_embedded(),
            message: safe,
            theme: if system_prefers_dark() {
                Theme::dark()
            } else {
                Theme::light()
            },
        }));
        let hwnd = create_window_ex_w(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            empty.as_ptr(),
            WS_POPUP,
            x,
            y,
            TOAST_W,
            TOAST_H,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state));
            return;
        }
        set_window_long_ptr_w(hwnd, GWLP_USERDATA, state as isize);
        show_window(hwnd, SW_SHOWNA);
        update_window(hwnd);
        set_timer(hwnd, TOAST_TIMER, TOAST_MS, null());
        let mut msg: Msg = mem::zeroed();
        while get_message_w(&mut msg, null_mut(), 0, 0) > 0 {
            translate_message(&msg);
            dispatch_message_w(&msg);
        }
    }
}

/// Spawn the custom popup in a helper process so the caller returns at once.
/// `CREATE_NO_WINDOW` keeps the helper from opening a console window; the popup
/// it draws is our own topmost custom UI in the lower-right of the work area.
pub fn notify(message: &str) -> &'static str {
    use std::os::windows::process::CommandExt;
    let safe = sanitize(message, 180);
    let Ok(exe) = std::env::current_exe() else {
        return "unavailable";
    };
    let spawned = std::process::Command::new(exe)
        .arg("--show-notification")
        .arg("--")
        .arg(&safe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok();
    if spawned {
        "custom window"
    } else {
        "unavailable"
    }
}

// ---------------------------------------------------------------- state & host

struct State {
    handler: Box<dyn Handler>,
    canvas: Canvas,
    last_title: String,
    /// Pending UTF-16 high surrogate from WM_CHAR (emoji etc. arrive as two messages).
    high_surrogate: Option<u16>,
    /// The animation frame timer, live only while something is animating.
    frame_timer: Option<Handle>,
    /// Last touch contact (client px) while a touch drag pans the view.
    touch: Option<(f32, f32)>,
    /// Touch travel since the contact began: a tap barely moves.
    touch_travel: f32,
    /// A mouse message arrived while a touch was live (Windows promotes touch
    /// to mouse input). A tap then needs no synthetic click — the OS sent one.
    touch_promoted: bool,
    /// Past positions of the live contact, for estimating its release
    /// velocity. Pruned to `VELOCITY_WINDOW` on every move.
    touch_history: Vec<TouchSample>,
    /// Left button held inside the client area. The app's drags last exactly
    /// that long and end only on `MouseUp`, so this is the platform's record of
    /// the gesture the app believes is in flight: `end_gesture` needs it to
    /// know whether a lost release still has to be delivered.
    left_down: bool,
    /// Last client-space pointer position, so a synthesized release lands
    /// where the pointer was last seen rather than at the origin.
    last_mouse: (f32, f32),
    /// Whether WM_MOUSELEAVE tracking is armed for this window.
    mouse_tracking: bool,
    /// OS dark preference as last seen; WM_SETTINGCHANGE compares against it.
    handler_dark: bool,
    /// The tray icon, owned by the shell while the window is alive.
    tray: Option<Handle>,
}

impl State {
    fn handler_prefers_dark(&self) -> bool {
        self.handler_dark
    }
}

struct WinHost {
    hwnd: Hwnd,
}

impl Host for WinHost {
    fn request_redraw(&mut self) {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe { invalidate_rect(self.hwnd, null(), 0) };
    }
    /// Ask for animation frames. The timer itself is owned by the window's
    /// `State` — it must outlive this event — so the request goes back through
    /// a `WM_APP` message to the window proc, the same way a released capture
    /// re-enters it synchronously.
    fn set_animating(&mut self, on: bool) {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            send_message_w(self.hwnd, WM_APP_ANIMATION, if on { 1 } else { 0 }, 0);
        }
    }
    fn set_title(&mut self, title: &str) {
        let w = wide(title);
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe { set_window_text_w(self.hwnd, w.as_ptr()) };
    }
    fn clipboard_get(&mut self) -> Option<String> {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            if is_clipboard_format_available(CF_UNICODETEXT) == 0 {
                return None;
            }
            if open_clipboard(null_mut()) == 0 {
                return None;
            }
            let text = Self::read_clipboard();
            close_clipboard();
            text
        }
    }
    fn clipboard_set(&mut self, text: &str) {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            if open_clipboard(null_mut()) == 0 {
                return;
            }
            Self::write_clipboard(text);
            close_clipboard();
        }
    }
    fn quit(&mut self) {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe { destroy_window(self.hwnd) };
    }
    fn elevate(&mut self) -> std::result::Result<(), String> {
        // A Windows process cannot be elevated in place: `runas` starts a new
        // process under the elevated token and this one quits afterwards.
        let exe = std::env::current_exe()
            .map_err(|e| format!("cannot locate our own executable: {e}"))?;
        let file = wide(&exe.to_string_lossy());
        let verb = wide("runas");
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        // ShellExecuteW only reads the NUL-terminated strings. A return above
        // 32 means success; anything else is an error code such as a declined
        // UAC prompt (ERROR_CANCELLED), in which case we must NOT quit.
        let result = unsafe {
            shell_execute_w(
                self.hwnd,
                verb.as_ptr(),
                file.as_ptr(),
                null(),
                null(),
                SW_SHOW,
            )
        };
        if (result as usize) > 32 {
            Ok(())
        } else {
            Err(format!(
                "elevation declined or unavailable (ShellExecuteW returned {})",
                result as usize
            ))
        }
    }
    fn is_elevated(&self) -> bool {
        process_is_elevated()
    }
    fn open_file_dialog(&mut self) -> Option<std::path::PathBuf> {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            // Filter pairs, double-NUL terminated: label\0pattern\0…\0\0.
            // manager's config/snapshot formats.
            let pattern = "*.txt;*.cfg;*.json;*.md;*.log";
            let label = format!("Documents ({pattern})");
            let mut filter: Vec<u16> = Vec::new();
            for s in [&label, pattern, "All files (*.*)", "*.*"] {
                filter.extend(s.encode_utf16());
                filter.push(0);
            }
            filter.push(0);
            let mut file = vec![0u16; 8192];
            let mut ofn: OpenFileNameW = mem::zeroed();
            ofn.l_struct_size = mem::size_of::<OpenFileNameW>() as u32;
            ofn.hwnd_owner = self.hwnd;
            ofn.lpstr_filter = filter.as_ptr();
            ofn.n_filter_index = 1;
            ofn.lpstr_file = file.as_mut_ptr();
            ofn.n_max_file = file.len() as u32;
            ofn.flags = OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST;
            let result = if get_open_file_name_w(&mut ofn) != 0 {
                let len = file.iter().position(|&c| c == 0).unwrap_or(0);
                Some(std::path::PathBuf::from(String::from_utf16_lossy(
                    &file[..len],
                )))
            } else {
                None
            };
            trim_working_set();
            result
        }
    }
    fn save_file_dialog(&mut self, default_name: &str) -> Option<std::path::PathBuf> {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            // Filter pairs, double-NUL terminated: label\0pattern\0…\0\0.
            // Groups come from SAVE_GROUPS so they cannot drift from the
            // claimed set (see `core::file_kind`).
            let mut pairs: Vec<String> = [
                "Text (*.txt;*.md)",
                "*.txt;*.md",
                "Data (*.json;*.cfg)",
                "*.json;*.cfg",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            pairs.push("All files (*.*)".to_string());
            pairs.push("*.*".to_string());
            let mut filter: Vec<u16> = Vec::new();
            for s in &pairs {
                filter.extend(s.encode_utf16());
                filter.push(0);
            }
            filter.push(0);

            let mut file: Vec<u16> = default_name.encode_utf16().collect();
            file.push(0);
            file.resize(8192, 0);

            let ext = wide("txt");
            let title = wide("Save As");
            // Default to the OS Documents folder unless the user navigates away.
            let docs = documents_dir();

            let mut ofn: OpenFileNameW = mem::zeroed();
            ofn.l_struct_size = mem::size_of::<OpenFileNameW>() as u32;
            ofn.hwnd_owner = self.hwnd;
            ofn.lpstr_filter = filter.as_ptr();
            ofn.n_filter_index = 1;
            ofn.lpstr_file = file.as_mut_ptr();
            ofn.n_max_file = file.len() as u32;
            ofn.lpstr_def_ext = ext.as_ptr();
            ofn.lpstr_title = title.as_ptr();
            if let Some(d) = docs.as_deref() {
                ofn.lpstr_initial_dir = d.as_ptr();
            }
            ofn.flags = OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST;
            let result = if get_save_file_name_w(&mut ofn) != 0 {
                let len = file.iter().position(|&c| c == 0).unwrap_or(0);
                if len == 0 {
                    None
                } else {
                    Some(std::path::PathBuf::from(String::from_utf16_lossy(
                        &file[..len],
                    )))
                }
            } else {
                None
            };
            trim_working_set();
            result
        }
    }
    fn is_visible(&self) -> bool {
        // SAFETY: hand-bound IsWindowVisible with our own HWND.
        unsafe { is_window_visible(self.hwnd) != 0 }
    }
    fn hide(&mut self) {
        // SAFETY: hand-bound ShowWindow with our own HWND.
        unsafe { show_window(self.hwnd, SW_HIDE) };
    }
    fn show(&mut self) {
        // SAFETY: hand-bound ShowWindow + SetForegroundWindow with our own HWND.
        unsafe {
            show_window(self.hwnd, SW_RESTORE);
            set_foreground_window(self.hwnd);
        }
    }
    fn minimize(&mut self) {
        // A tray-started window is already hidden. ShowWindow(SW_MINIMIZE) on a
        // hidden window can make it visible-and-iconic, which would undo
        // start_minimized on the first heartbeat.
        // SAFETY: both calls use our own HWND, which is valid for the lifetime of self.
        unsafe {
            if is_window_visible(self.hwnd) == 0 {
                return;
            }
            // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
            show_window(self.hwnd, SW_MINIMIZE);
        }
    }
    fn open_url(&mut self, url: &str) {
        // ShellExecute with the "open" verb launches the default browser.
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            let op = wide("open");
            let w = wide(url);
            shell_execute_w(self.hwnd, op.as_ptr(), w.as_ptr(), null(), null(), SW_SHOW);
        }
    }
    fn toggle_maximize(&mut self) {
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            if is_zoomed(self.hwnd) != 0 {
                show_window(self.hwnd, SW_RESTORE);
            } else {
                show_window(self.hwnd, SW_MAXIMIZE);
            }
        }
    }
}

impl WinHost {
    /// Read `CF_UNICODETEXT`. Caller must hold the clipboard open.
    unsafe fn read_clipboard() -> Option<String> {
        let mem = get_clipboard_data(CF_UNICODETEXT);
        if mem.is_null() {
            return None;
        }
        let chars = global_lock(mem) as *const u16;
        if chars.is_null() {
            return None;
        }
        // NUL-terminated UTF-16 with a sanity bound.
        let mut len = 0usize;
        while len < 10_000_000 && *chars.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16(std::slice::from_raw_parts(chars, len)).ok();
        global_unlock(mem);
        text
    }

    /// Publish `CF_UNICODETEXT`. Caller must hold the clipboard open; the
    /// system owns the allocation once `SetClipboardData` succeeds.
    unsafe fn write_clipboard(text: &str) {
        if empty_clipboard() == 0 {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mem = global_alloc(GMEM_MOVEABLE, wide.len() * 2);
        if mem.is_null() {
            return;
        }
        let dst = global_lock(mem) as *mut u16;
        if dst.is_null() {
            global_free(mem);
            return;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        global_unlock(mem);
        if set_clipboard_data(CF_UNICODETEXT, mem).is_null() {
            global_free(mem);
        }
    }
}

/// Trim the process working set after a modal common dialog closes.
///
/// `GetOpenFileNameW`/`GetSaveFileNameW` map the shell's whole file-picker
/// stack (comdlg32's UI, the storage/shell DLLs) into our process the first
/// time a dialog opens; those file-backed pages stay resident until the OS
/// needs the room — measured at ~31 MB of working set (and 5 MB of private
/// commit) on a cancelled open, which read as the process "doubling" in
/// Task Manager. Trimming afterwards is cheap: the pages are file-backed and
/// re-fault on demand, at the cost of a brief refault on the next paint.
fn trim_working_set() {
    use std::ffi::c_void;
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn EmptyWorkingSet(process: *mut c_void) -> i32;
    }
    // Pseudo-handle for "this process".
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe { EmptyWorkingSet(-1isize as usize as *mut c_void) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Best-effort small program icon, returned as `(width, height, 0xAARRGGBB
/// pixels, top-down)`. `None` when the executable has no icon, has no alpha
/// channel, or any Win32 step fails — callers then draw the emoji/letter badge.
/// Bounded to 64x64 so an untrusted image path cannot drive a large allocation.
pub fn process_icon(path: &str) -> Option<(usize, usize, Vec<u32>)> {
    const MAX_DIM: usize = 64;
    let file = wide(path);
    let mut icon: Handle = null_mut();
    // SAFETY: handles come from documented Win32 calls; GetDIBits writes into
    // a Vec sized from GetObjectW's reported dimensions with a negative
    // biHeight (top-down). GetIconInfo creates TWO bitmaps that the caller owns
    // even when hbmColor is null (mask-only icons), so every exit path below
    // falls through to the single cleanup at the end. No COM, no shell
    // namespace, no command string — the path is its own argument.
    unsafe {
        if extract_icon_ex_w(file.as_ptr(), 0, null_mut(), &mut icon, 1) == 0 || icon.is_null() {
            return None;
        }
        let mut info: IconInfo = mem::zeroed();
        let mut result: Option<(usize, usize, Vec<u32>)> = None;
        if get_icon_info(icon, &mut info) != 0 && !info.hbm_color.is_null() {
            let mut bitmap: Bitmap = mem::zeroed();
            let got = get_object_w(
                info.hbm_color,
                std::mem::size_of::<Bitmap>() as i32,
                &mut bitmap as *mut Bitmap as *mut c_void,
            );
            let (w, h) = (bitmap.bm_width as usize, bitmap.bm_height as usize);
            let usable = got != 0 && w > 0 && h > 0 && w <= MAX_DIM && h <= MAX_DIM;
            if usable {
                let dc = get_dc(null_mut());
                if !dc.is_null() {
                    let mut bmi: BitmapInfo = mem::zeroed();
                    bmi.header.size = std::mem::size_of::<BitmapInfoHeader>() as u32;
                    bmi.header.width = w as i32;
                    bmi.header.height = -(h as i32);
                    bmi.header.planes = 1;
                    bmi.header.bit_count = 32;
                    bmi.header.compression = BI_RGB;
                    let mut pixels = vec![0u32; w * h];
                    let ok = get_dibits(
                        dc,
                        info.hbm_color,
                        0,
                        h as u32,
                        pixels.as_mut_ptr() as *mut c_void,
                        &mut bmi,
                        DIB_RGB_COLORS,
                    );
                    let alpha = ok != 0 && pixels.iter().any(|c| (*c >> 24) != 0);
                    release_dc(null_mut(), dc);
                    if alpha {
                        result = Some((w, h, pixels));
                    }
                }
            }
        }
        // Single cleanup path: zeroed `info` means no-op on failure.
        if !info.hbm_color.is_null() {
            delete_object(info.hbm_color);
        }
        if !info.hbm_mask.is_null() {
            delete_object(info.hbm_mask);
        }
        destroy_icon(icon);
        result
    }
}

/// True when this process holds an elevated token. `GetCurrentProcess()` is the
/// pseudo-handle `(HANDLE)-1`, so it needs no import. A process started by a
/// standard user — or with UAC disabled — simply reports `false`.
fn process_is_elevated() -> bool {
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION: u32 = 20;
    let mut token: Handle = null_mut();
    // SAFETY: `open_process_token` only writes the token handle; the
    // TOKEN_ELEVATION structure is a single DWORD written into an aligned i32
    // of the correct size. The token is always closed before returning.
    unsafe {
        if open_process_token(-1isize as *mut c_void, TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation: i32 = 0;
        let mut returned: u32 = 0;
        let ok = get_token_information(
            token,
            TOKEN_ELEVATION,
            &mut elevation as *mut i32 as *mut c_void,
            4,
            &mut returned,
        );
        close_handle(token);
        ok != 0 && elevation != 0
    }
}

/// Read-only view of a file that lives as long as the process (see
/// `platform::map_file`): `None` for anything that cannot be mapped, which is
/// the caller's cue to read the file instead.
///
/// The handle and the section are deliberately left open, because the slice
/// handed out borrows the view for `'static`. Sharing is read/write/delete —
/// the same choice the browsers' font loaders make — so mapping a font never
/// locks it against an installer or another process; the price is that
/// overwriting a mapped font in place is undefined for us, which for a
/// system-installed font under a running viewer is not a real case.
pub fn map_file(path: &std::path::Path) -> Option<&'static [u8]> {
    // GENERIC_READ | share all | OPEN_EXISTING | FILE_ATTRIBUTE_NORMAL.
    const GENERIC_READ: u32 = 0x8000_0000;
    const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x0004;
    /// `CreateFileW`'s failure value; the `HANDLE` type here is a raw pointer
    /// (see `ffi`), so it is not `null`.
    const INVALID_HANDLE_VALUE: Handle = usize::MAX as *mut c_void;
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe {
        let name = wide(&path.to_string_lossy());
        let file = create_file_w(
            name.as_ptr(),
            GENERIC_READ,
            SHARE_ALL,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE || file.is_null() {
            return None;
        }
        let mut size: i64 = 0;
        if get_file_size_ex(file, &mut size) == 0 || size <= 0 {
            close_handle(file);
            return None;
        }
        // A zero-sized section is an error, hence the size check above.
        let mapping = create_file_mapping_w(file, null_mut(), PAGE_READONLY, 0, 0, null());
        if mapping.is_null() {
            close_handle(file);
            return None;
        }
        let view = map_view_of_file(mapping, FILE_MAP_READ, 0, 0, 0) as *const u8;
        if view.is_null() {
            close_handle(mapping);
            close_handle(file);
            return None;
        }
        Some(std::slice::from_raw_parts(view, size as usize))
    }
}

/// The user's Documents folder as a NUL-terminated UTF-16 path, or `None`
/// when the shell cannot resolve it (the dialog then uses its own default).
fn documents_dir() -> Option<Vec<u16>> {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe {
        let mut p: *mut u16 = null_mut();
        if sh_get_known_folder_path(&FOLDERID_DOCUMENTS, 0, null_mut(), &mut p) != 0 || p.is_null()
        {
            return None;
        }
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        let mut v = std::slice::from_raw_parts(p, len).to_vec();
        co_task_mem_free(p as *mut c_void);
        v.push(0);
        Some(v)
    }
}

fn loword(v: isize) -> i32 {
    (v & 0xFFFF) as i32
}
fn hiword(v: isize) -> i32 {
    ((v >> 16) & 0xFFFF) as i32
}
/// Signed x/y from a mouse lparam (coords can be negative on multi-monitor setups).
fn xy(lp: isize) -> (f32, f32) {
    (
        (lp & 0xFFFF) as i16 as f32,
        ((lp >> 16) & 0xFFFF) as i16 as f32,
    )
}

fn key_down(vk: i32) -> bool {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe { get_key_state(vk) < 0 }
}

/// Console output for the GUI-subsystem binary: attach to the parent
/// console once, then write UTF-16 to the screen buffer (or raw UTF-8 when
/// stdout is redirected to a file/pipe, e.g. `cargo run` or `--pretty > f`).
pub fn print_out(s: &str) {
    write_std(STD_OUTPUT_HANDLE, s);
}

/// `print_out` for stderr.
pub fn print_err(s: &str) {
    write_std(STD_ERROR_HANDLE, s);
}

fn write_std(handle_id: u32, s: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ATTACHED: AtomicBool = AtomicBool::new(false);
    if !ATTACHED.swap(true, Ordering::Relaxed) {
        // Best effort: fails when the parent has no console (double-click).
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe { attach_console(ATTACH_PARENT_PROCESS) };
    }
    // SAFETY: hand-bound Win32 calls; the returned handle is checked for NULL before use.
    unsafe {
        // The std handle is a console, a redirected file/pipe, or (when the
        // GUI subsystem started us detached) NULL — in which case the attach
        // above gives us a console via CONOUT$.
        let mut h = get_std_handle(handle_id);
        let mut conout = false;
        if h.is_null() {
            let name = wide("CONOUT$");
            h = create_file_w(
                name.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_RW,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            conout = !h.is_null();
        }
        if h.is_null() {
            return;
        }
        if get_file_type(h) == FILE_TYPE_CHAR {
            let w: Vec<u16> = s.encode_utf16().collect();
            let mut n = 0u32;
            for chunk in w.chunks(8192) {
                write_console_w(h, chunk.as_ptr(), chunk.len() as u32, &mut n, null_mut());
            }
        } else {
            let mut bytes = s.as_bytes();
            while !bytes.is_empty() {
                let mut n = 0u32;
                if write_file(h, bytes.as_ptr(), bytes.len() as u32, &mut n, null_mut()) == 0
                    || n == 0
                {
                    break;
                }
                bytes = &bytes[n as usize..];
            }
        }
        if conout {
            close_handle(h);
        }
    }
}

/// Is "Show animations in Windows" switched off?
///
/// `SPI_GETCLIENTAREAANIMATION` is the flag behind Settings → Accessibility →
/// Visual effects → Animation effects. A failed call reports animations on:
/// the app should only drop them when the system actually said so.
pub fn prefers_reduced_motion() -> bool {
    /// `SPI_GETCLIENTAREAANIMATION` (see winuser.h).
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut on: i32 = 1;
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    let ok = unsafe {
        system_parameters_info_w(
            SPI_GETCLIENTAREAANIMATION,
            0,
            &mut on as *mut i32 as *mut c_void,
            0,
        )
    };
    ok != 0 && on == 0
}

/// The Windows dark-mode preference: `AppsUseLightTheme` (0 = dark).
pub fn system_prefers_dark() -> bool {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe {
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let name = wide("AppsUseLightTheme");
        let mut value: u32 = 0;
        let mut size: u32 = 4;
        let rc = reg_get_value_w(
            HKEY_CURRENT_USER as Handle,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut value as *mut u32 as *mut c_void,
            &mut size,
        );
        rc == 0 && value == 0
    }
}

/// Horizontal frame thickness Win32 adds around a *maximized* `WS_THICKFRAME`
/// window (frame plus padded border). Used to compensate `WM_NCCALCSIZE` and
/// to build the maximize rect, so both agree and maximize lands on the work
/// area. Not the resize strip — see `resize_band`.
fn frame_inset() -> i32 {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe { (get_system_metrics(SM_CXFRAME) + get_system_metrics(SM_CXPADDEDBORDER)).max(4) }
}

/// Vertical frame thickness; see `frame_inset`.
fn frame_inset_y() -> i32 {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe { (get_system_metrics(SM_CYFRAME) + get_system_metrics(SM_CXPADDEDBORDER)).max(4) }
}

/// Logical thickness (96-dpi px) of the widest strip along the window edge
/// where a press starts a resize: the classic sizing border, matching what
/// Windows itself gives a `WS_THICKFRAME` window (8 px on current Windows, and
/// smaller where the theme or a user's accessibility settings say so).
///
/// This is the *maximum* the backend offers. A wide strip forces an overlay
/// scrollbar to float away from the edge to stay clickable (strip and bar
/// cannot share pixels), so the app narrows it to just the points where a bar
/// needs the pixels — see `Handler::grip_at`.
const EDGE_BAND_LOGICAL: f32 = 8.0;

/// `hwnd`'s monitor DPI as a 96-dpi scale factor.
fn dpi_scale(hwnd: Hwnd) -> f32 {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    let dpi = unsafe { get_dpi_for_window(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// Physical resize strip width for `hwnd`'s monitor DPI.
fn resize_band(hwnd: Hwnd) -> i32 {
    (EDGE_BAND_LOGICAL * dpi_scale(hwnd)).round().max(2.0) as i32
}

/// The widest window-edge strip this backend claims for resizing, in logical
/// px. `App` scales it by the window DPI and keeps its overlay scrollbars clear
/// of it (see `platform::edge_grip`).
pub fn edge_grip() -> f32 {
    EDGE_BAND_LOGICAL
}

/// Maximize geometry for a borderless window, as `WM_GETMINMAXINFO` wants it:
/// the window's `(max position, max size)`.
///
/// The client rect is what must land on the monitor work area (`rcWork`, i.e.
/// everything the taskbar/docked bars leave free), but the maximized
/// `WM_NCCALCSIZE` handler insets the client by the frame on each side, and
/// `ptMaxSize` is the *window*, so the frame is added back here. `work` and
/// `monitor` are in virtual-screen coords and may be negative; `ptMaxPosition`
/// is relative to the monitor's own origin — using the raw `work.left/top`
/// there offsets every window on a secondary monitor.
fn maximize_metrics(monitor: Rect, work: Rect, fx: i32, fy: i32) -> (Point, Point) {
    let position = Point {
        x: work.left - monitor.left - fx,
        y: work.top - monitor.top - fy,
    };
    let size = Point {
        x: (work.right - work.left) + 2 * fx,
        y: (work.bottom - work.top) + 2 * fy,
    };
    (position, size)
}

fn modifiers() -> Modifiers {
    Modifiers {
        ctrl: key_down(VK_CONTROL),
        alt: key_down(VK_MENU),
        shift: key_down(VK_SHIFT),
    }
}

fn map_key(vk: u32, mods: Modifiers) -> Option<Key> {
    Some(match vk {
        VK_BACK => Key::Backspace,
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_END => Key::End,
        VK_HOME => Key::Home,
        VK_LEFT => Key::Left,
        VK_UP => Key::Up,
        VK_RIGHT => Key::Right,
        VK_DOWN => Key::Down,
        VK_DELETE => Key::Delete,
        v if v == VK_CONTROL as u32 => Key::ModifierCtrl,
        v if v == VK_MENU as u32 => Key::ModifierAlt,
        v if v == VK_SHIFT as u32 => Key::ModifierShift,
        VK_F1..=VK_F12 => Key::F((vk - VK_F1 + 1) as u8),
        // Shortcut chords only; plain typing arrives via WM_CHAR as Event::Text.
        0x30..=0x39 | 0x41..=0x5A if mods.ctrl || mods.alt => {
            Key::Char((vk as u8 as char).to_ascii_lowercase())
        }
        VK_OEM_PLUS if mods.ctrl => Key::Char('+'),
        VK_OEM_MINUS if mods.ctrl => Key::Char('-'),
        _ => return None,
    })
}

// ---------------------------------------------------------------- window proc

/// The one `WM_TIMER` the app owns: its heartbeat (caret blink, drag
/// auto-scroll). Frame pacing is a waitable timer signalled in `run`, so it
/// never shares this message — a user timer could not pace it anyway (a 1 ms
/// request coalesces to the 15.6 ms system tick).
fn timer_event(id: usize) -> Event {
    let _ = id; // one id today; the function is the seam for a second one
    Event::Tick
}

/// Deliver an event, then sync the window title if the app's title changed.
fn dispatch(st: &mut State, hwnd: Hwnd, ev: Event) {
    let mut host = WinHost { hwnd };
    st.handler.on_event(ev, &mut host);
    let t = st.handler.title();
    if t != st.last_title {
        host.set_title(&t);
        st.last_title = t;
    }
}

/// Deliver the release that is not coming.
///
/// The app's drags — a scrollbar thumb, a text selection — end on `MouseUp` and
/// on nothing else, so the platform has to produce that event on every path
/// where the real one cannot arrive: capture taken away mid-drag, or the window
/// deactivated (Alt+Tab) with the button still down. Without this the drag
/// survives the release and keeps following the pointer, which is exactly what
/// a bar does when the pointer is let go outside the client area and Windows
/// hands the `WM_LBUTTONUP` to whatever is under it.
///
/// Idempotent, and only ever fires when a press is still on the books, so the
/// normal path (release with the button down) must clear `left_down` first —
/// `release_capture` re-enters this window proc with `WM_CAPTURECHANGED`.
fn end_gesture(st: &mut State, hwnd: Hwnd) {
    if !st.left_down {
        return;
    }
    st.left_down = false;
    let (x, y) = st.last_mouse;
    dispatch(
        st,
        hwnd,
        Event::MouseUp {
            x,
            y,
            button: MouseButton::Left,
        },
    );
}

/// Tell the app where the window is and whether it is maximized.
///
/// The app remembers only the normal rect (the place to reopen at), so this
/// fires for every OS-driven change — `WM_MOVE`, `WM_SIZE`, and the maximize
/// the window manager does on its own (double-clicking the title bar, Aero
/// Snap, a monitor coming back) — and not just for the ones the app asked for.
unsafe fn report_geometry(st: &mut State, hwnd: Hwnd) {
    let mut r: Rect = mem::zeroed();
    if get_window_rect(hwnd, &mut r) == 0 {
        return;
    }
    dispatch(
        st,
        hwnd,
        Event::WindowGeometry(WindowGeometry {
            x: r.left,
            y: r.top,
            width: (r.right - r.left).max(0) as u32,
            height: (r.bottom - r.top).max(0) as u32,
            maximized: is_zoomed(hwnd) != 0,
        }),
    );
}

unsafe fn paint(hwnd: Hwnd, st: &mut State) {
    let mut ps: PaintStruct = mem::zeroed();
    let hdc = begin_paint(hwnd, &mut ps);
    let (w, h) = (st.canvas.width, st.canvas.height);
    if w > 0 && h > 0 {
        st.handler.paint(&mut st.canvas);
        let mut bmi: BitmapInfo = mem::zeroed();
        bmi.header.size = mem::size_of::<BitmapInfoHeader>() as u32;
        bmi.header.width = w as i32;
        bmi.header.height = -(h as i32); // negative = top-down rows
        bmi.header.planes = 1;
        bmi.header.bit_count = 32;
        bmi.header.compression = BI_RGB;
        stretch_dibits(
            hdc,
            0,
            0,
            w as i32,
            h as i32,
            0,
            0,
            w as i32,
            h as i32,
            st.canvas.pixels.as_ptr() as *const c_void,
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
    end_paint(hwnd, &ps);
}

/// F21: which non-client code a title-bar point earns, before the resize
/// band gets a say. `Maximize` is the one app-drawn control that reports
/// an OS button — Win11's Snap Layouts flyout opens only when the hover
/// report is `HTMAXBUTTON`, so reporting `HTCLIENT` for it (as everything
/// app-drawn used to) quietly disabled the feature with no observable
/// failure. `Drag` and `Client` return `None`: the drag area's top edge
/// is the band's, so it cannot decide until the band test has run.
fn nc_code(hit: TitleHit) -> Option<isize> {
    match hit {
        TitleHit::Maximize => Some(HTMAXBUTTON),
        TitleHit::Drag | TitleHit::Client => None,
        _ => Some(HTCLIENT),
    }
}

unsafe extern "system" fn wndproc(hwnd: Hwnd, msg: u32, wp: Wparam, lp: Lparam) -> Lresult {
    if msg == WM_NCCREATE {
        let cs = lp as *const CreateStructW;
        set_window_long_ptr_w(hwnd, GWLP_USERDATA, (*cs).create_params as isize);
        return def_window_proc_w(hwnd, msg, wp, lp);
    }
    let state = get_window_long_ptr_w(hwnd, GWLP_USERDATA) as *mut State;
    if state.is_null() {
        return def_window_proc_w(hwnd, msg, wp, lp);
    }
    let st = &mut *state;

    // While a touch contact is live the finger owns the pointer. Windows
    // promotes touch to mouse messages; letting those through would start a
    // text selection instead of panning the document. Swallow them, and note
    // that promotion happened so the WM_TOUCH handler knows a tap already
    // produced a real click.
    if st.touch.is_some()
        && matches!(
            msg,
            WM_MOUSEMOVE
                | WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_LBUTTONUP
                | WM_RBUTTONUP
                | WM_MBUTTONUP
        )
    {
        st.touch_promoted = true;
        return 0;
    }

    match msg {
        WM_NCACTIVATE => {
            // Borderless: DefWindowProc paints the legacy inactive caption/
            // frame whenever activation changes (focus loss, minimize/
            // restore) — the grey band that appears when the app is not
            // focused. Handle the message ourselves and let the app repaint;
            // wParam == 0 (deactivate) with a -1 lParam keeps visual styles.
            1
        }
        WM_GETMINMAXINFO => {
            // A borderless WS_POPUP window maximizes to the whole monitor,
            // burying the taskbar (and any docked app bar) — the work area is
            // ignored. Clamp maximize to this window's monitor work area, then
            // add the frame back on each side so the maximized WM_NCCALCSIZE
            // inset below lands the client rect exactly on the work area.
            let mmi = &mut *(lp as *mut MinMaxInfo);
            let monitor = monitor_from_window(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info: MonitorInfo = mem::zeroed();
            info.size = mem::size_of::<MonitorInfo>() as u32;
            if !monitor.is_null() && get_monitor_info_w(monitor, &mut info) != 0 {
                let (fx, fy) = (frame_inset(), frame_inset_y());
                let (position, size) = maximize_metrics(info.monitor, info.work, fx, fy);
                mmi.max_position = position;
                mmi.max_size = size;
            }
            0
        }
        WM_NCCALCSIZE => {
            // Borderless: the client area is the whole window. When maximized a
            // WS_THICKFRAME window extends past the monitor by the frame, so
            // pull the client rect back in — the insets must match the frame
            // added back in WM_GETMINMAXINFO or maximize drifts off the work
            // area (and clips under the taskbar).
            if wp != 0 {
                let p = lp as *mut NcCalcSizeParams;
                if is_zoomed(hwnd) != 0 {
                    let (fx, fy) = (frame_inset(), frame_inset_y());
                    (*p).rgrc[0].left += fx;
                    (*p).rgrc[0].top += fy;
                    (*p).rgrc[0].right -= fx;
                    (*p).rgrc[0].bottom -= fy;
                }
                0
            } else {
                def_window_proc_w(hwnd, msg, wp, lp)
            }
        }
        WM_NCHITTEST => {
            // Screen -> client, then: app-drawn controls, resize edges, then
            // the title bar (Drag -> caption so the OS moves the window).
            // Controls win over the resize band: the window buttons and tabs
            // are flush with the top/right border, so a band-first test ate
            // the corner of the button the user aimed at.
            let mut pt = Point {
                x: loword(lp),
                y: hiword(lp),
            };
            screen_to_client(hwnd, &mut pt);
            let hit = st.handler.title_hit(pt.x as f32, pt.y as f32);
            // Every control that has a decided code leaves here — before the
            // resize band, which otherwise eats the corner of the buttons
            // flush with the border (the same rule the old control-first
            // return carried). `nc_code` decides nothing for the drag area,
            // whose top edge still has to reach the band below.
            if let Some(code) = nc_code(hit) {
                return code;
            }
            if is_zoomed(hwnd) == 0 {
                let (x, y) = (pt.x, pt.y);
                let (w, h) = (st.canvas.width, st.canvas.height);
                // Self-tuning: the app gives the points it draws on back to
                // itself (see `Handler::grip_at`), the rest of the edge keeps
                // the full band. Evaluated per point, so a bar can hold the
                // strip at its own pixels while the band widens around it.
                let band = resize_band(hwnd) as f32;
                let g = st.handler.grip_at(x as f32, y as f32, band);
                let (px, py) = (x as f32, y as f32);
                let (w, h) = (w as f32, h as f32);
                let edge = match (px < g, px >= w - g, py < g, py >= h - g) {
                    (true, _, true, _) => HTTOPLEFT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, ..) => HTLEFT,
                    (_, true, ..) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ => 0,
                };
                if edge != 0 {
                    return edge;
                }
            }
            match hit {
                TitleHit::Drag => HTCAPTION,
                _ => HTCLIENT,
            }
        }
        WM_NCLBUTTONDOWN => {
            if loword(wp as isize) == HTMAXBUTTON as i32 {
                // F21: the maximize button is non-client now, so its click
                // arrives here instead of WM_LBUTTONDOWN. The button acts on
                // press — the app toggles maximize on `MouseDown` — so only
                // the Down is converted, and Windows itself never sees a
                // click it would maximize on differently.
                let mut pt = Point {
                    x: loword(lp),
                    y: hiword(lp),
                };
                screen_to_client(hwnd, &mut pt);
                dispatch(
                    st,
                    hwnd,
                    Event::MouseDown {
                        x: pt.x as f32,
                        y: pt.y as f32,
                        button: MouseButton::Left,
                    },
                );
                return 0;
            }
            if loword(wp as isize) == HTCAPTION as i32 {
                // The empty title-bar strip is HTCAPTION, so its press arrives as
                // WM_NCLBUTTONDOWN. Forward it as a client MouseDown so the app can clear
                // a highlighted row; DefWindowProc still performs the native drag below.
                let mut pt = Point {
                    x: loword(lp),
                    y: hiword(lp),
                };
                screen_to_client(hwnd, &mut pt);
                dispatch(
                    st,
                    hwnd,
                    Event::MouseDown {
                        x: pt.x as f32,
                        y: pt.y as f32,
                        button: MouseButton::Left,
                    },
                );
            }
            def_window_proc_w(hwnd, msg, wp, lp)
        }
        WM_NCMOUSEMOVE => {
            // F21: over the claimed button the ordinary client
            // WM_MOUSEMOVE stops; NC move carries the same point on
            // screen. Converted and fed onward, the title bar keeps
            // repainting its hover; the default proc still tracks NC
            // hover for its own button.
            let mut pt = Point {
                x: loword(lp),
                y: hiword(lp),
            };
            screen_to_client(hwnd, &mut pt);
            dispatch(
                st,
                hwnd,
                Event::MouseMove {
                    x: pt.x as f32,
                    y: pt.y as f32,
                },
            );
            def_window_proc_w(hwnd, msg, wp, lp)
        }
        WM_SETCURSOR => {
            // Client area cursors come from the app; the OS handles the rest
            // (resize arrows etc.).
            if loword(lp) == HTCLIENT as i32 {
                let mut pt = Point { x: 0, y: 0 };
                get_cursor_pos(&mut pt);
                screen_to_client(hwnd, &mut pt);
                let id = match st.handler.cursor_at(pt.x as f32, pt.y as f32) {
                    CursorShape::Arrow => IDC_ARROW,
                    CursorShape::IBeam => IDC_IBEAM,
                    CursorShape::Hand => IDC_HAND,
                };
                set_cursor(load_cursor_w(null_mut(), id as *const u16));
                1
            } else {
                def_window_proc_w(hwnd, msg, wp, lp)
            }
        }
        WM_TOUCH => {
            // Touch drags pan the document; a tap (no travel) becomes a click.
            let count = (wp & 0xFFFF) as u32;
            let mut inputs: Vec<TouchInput> = Vec::new();
            inputs.resize_with(count as usize, || TouchInput {
                x: 0,
                y: 0,
                source: null_mut(),
                id: 0,
                flags: 0,
                mask: 0,
                time: 0,
                extra_info: 0,
                contact_x: 0,
                contact_y: 0,
            });
            let hinput = lp as Handle;
            if get_touch_input_info(
                hinput,
                count,
                inputs.as_mut_ptr(),
                mem::size_of::<TouchInput>() as u32,
            ) != 0
            {
                // A two-finger gesture reports both contacts: follow the
                // primary one, or the pan would jump between fingers. A
                // digitizer that marks none still pans.
                let marked = inputs.iter().any(|t| t.flags & TOUCHEVENTF_PRIMARY != 0);
                for t in &inputs {
                    if marked && t.flags & TOUCHEVENTF_PRIMARY == 0 {
                        continue;
                    }
                    // TOUCHINPUT coordinates are screen px × 100; the app
                    // speaks client px.
                    let mut pt = Point {
                        x: t.x / 100,
                        y: t.y / 100,
                    };
                    screen_to_client(hwnd, &mut pt);
                    let (x, y) = (pt.x as f32, pt.y as f32);
                    let now = Instant::now();
                    if touch_trace() {
                        touch_log(format!(
                            "[touch] WM_TOUCH contact action={:?} at=({x},{y})",
                            touch_action(t.flags),
                            x = x,
                            y = y
                        ));
                    }
                    if touch_action(t.flags) == TouchAction::Down && st.touch.is_none() {
                        st.touch = Some((x, y));
                        st.touch_travel = 0.0;
                        st.touch_promoted = false;
                        st.touch_history = vec![TouchSample { t: now, x, y }];
                    } else if touch_action(t.flags) == TouchAction::Move {
                        if let Some((lx, ly)) = st.touch {
                            let (dx, dy) = (x - lx, y - ly);
                            st.touch_travel += dx.abs() + dy.abs();
                            ttrace!(
                                "[touch] move dx={dx:.1} dy={dy:.1} hist={}",
                                st.touch_history.len()
                            );
                            if dx != 0.0 || dy != 0.0 {
                                // A finger is direct manipulation: `Pan`, not a
                                // wheel-like step the app may glide to.
                                dispatch(st, hwnd, Event::Pan { dx, dy, x, y });
                            }
                            // One instant stamps the new sample and prunes the
                            // old: two `now()`s would compare different clocks.
                            st.touch_history.push(TouchSample { t: now, x, y });
                            st.touch_history.retain(|s| s.t >= now - VELOCITY_WINDOW);
                        }
                        st.touch = Some((x, y));
                    } else if touch_action(t.flags) == TouchAction::Up {
                        // Only the lift of a contact this handler tracked is a
                        // release. A stray `Up` — a driver repeating one, or a
                        // stream that a focus loss already cancelled — has no
                        // history to estimate from, so it would report a
                        // zero-velocity `PanEnd` and cancel the coast the real
                        // gesture just started.
                        if st.touch.is_none() {
                            ttrace!("[touch] LIFT without a contact: ignored");
                            continue;
                        }
                        // The finger lifted. Estimate the flick velocity from
                        // the last ~100 ms of the contact so the app can coast;
                        // a held-still finger's OLS slope is ~0 and starts
                        // nothing. Clear the history too, so a stray second
                        // `Up` cannot report a stale gesture.
                        let (vx, vy) = velocity(&st.touch_history);
                        ttrace!(
                            "[touch] LIFT: vx={vx:.3} vy={vy:.3} travel={:.0} promoted={} hist={}",
                            st.touch_travel,
                            st.touch_promoted,
                            st.touch_history.len()
                        );
                        st.touch_history.clear();
                        dispatch(st, hwnd, Event::PanEnd { vx, vy });
                        // A tap's promoted click was swallowed above, so issue
                        // one here. (When the OS did promote, it already
                        // delivered the click and we must not double it.)
                        if let Some((lx, ly)) = st.touch {
                            if !st.touch_promoted && st.touch_travel <= TAP_SLOP {
                                dispatch(
                                    st,
                                    hwnd,
                                    Event::MouseDown {
                                        x: lx,
                                        y: ly,
                                        button: MouseButton::Left,
                                    },
                                );
                                dispatch(
                                    st,
                                    hwnd,
                                    Event::MouseUp {
                                        x: lx,
                                        y: ly,
                                        button: MouseButton::Left,
                                    },
                                );
                            }
                        }
                        st.touch = None;
                    }
                }
            }
            close_touch_input_handle(hinput);
            0
        }
        WM_SETTINGCHANGE => {
            // Theme flips arrive as "ImmersiveColorSet"; re-read the registry
            // and let the app decide (it ignores manual Ctrl+T overrides).
            if system_prefers_dark() != st.handler_prefers_dark() {
                let dark = system_prefers_dark();
                st.handler_dark = dark;
                dispatch(st, hwnd, Event::ThemeChanged { dark });
            }
            def_window_proc_w(hwnd, msg, wp, lp)
        }
        WM_TIMER => {
            dispatch(st, hwnd, timer_event(wp));
            0
        }
        WM_APP_ANIMATION => {
            // Start (1) or stop (0) the animation frame timer. Arrives from
            // `WinHost::set_animating`, which runs under `&mut State` and so
            // cannot touch it — the request comes back through the queue.
            if wp == 1 {
                // A live clock re-arms only: stopping and recreating the timer
                // on every gliding wheel notch would drop a beat.
                if st.frame_timer.is_none() {
                    ttrace!("[touch] WM_APP_ANIMATION start: creating frame timer");
                    st.frame_timer = create_frame_timer();
                }
            } else if let Some(t) = st.frame_timer.take() {
                ttrace!("[touch] WM_APP_ANIMATION stop: closing frame timer");
                close_handle(t);
            }
            0
        }
        WM_COPYDATA => {
            // Another instance of editor.exe was started with a file; its
            // argv gave this window a path and died before it drew anything.
            // Open it as a new tab — exactly what a drag onto the window does
            // (Event::FileOpen → app.open_path, which handles recent-list and
            // session persistence).
            //
            // lParam is a WM_COPYDATA CopyDataStruct: the kernel has already
            // copied the sender's buffer into our address space for the
            // duration of this call, so dereferencing it is safe HERE and
            // only here — never after the handler returns. A NULL lparam or a
            // mismatched dwData is not ours; ignore rather than guess.
            if lp != 0 {
                let cds = &*(lp as *const CopyDataStruct);
                if cds.dw_data == HANDOFF_TAG as usize && cds.size.is_multiple_of(2) {
                    let units = std::slice::from_raw_parts(
                        cds.data as *const u16,
                        cds.size as usize / 2, // byte count → UTF-16 units
                    );
                    // The sender's `wide()` writes a NUL terminator, and it is
                    // part of `size`. Everything past the first NUL is padding,
                    // and a path carrying one would fail at the Win32 boundary
                    // with "strings passed to WinAPI cannot contain NULs" —
                    // which is exactly what happened before this truncation.
                    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                    // One path per line (see `handoff_to_running`): a launch
                    // that asked for several files opens each as its own tab.
                    let payload = String::from_utf16_lossy(&units[..len]);
                    for line in payload.split('\n').filter(|l| !l.is_empty()) {
                        dispatch(st, hwnd, Event::FileOpen(std::path::PathBuf::from(line)));
                    }
                }
            }
            0
        }
        WM_DROPFILES => {
            // Open every dropped file as a tab (last one ends up active).
            let drop = wp as Handle;
            let count = drag_query_file_w(drop, 0xFFFF_FFFF, null_mut(), 0);
            for i in 0..count {
                let len = drag_query_file_w(drop, i, null_mut(), 0);
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len as usize + 1];
                drag_query_file_w(drop, i, buf.as_mut_ptr(), buf.len() as u32);
                let path = String::from_utf16_lossy(&buf[..len as usize]);
                dispatch(st, hwnd, Event::FileOpen(std::path::PathBuf::from(path)));
            }
            drag_finish(drop);
            0
        }
        WM_PAINT => {
            paint(hwnd, st);
            0
        }
        WM_ERASEBKGND => 1, // we paint every pixel; avoids flicker
        WM_SIZE => {
            // Anything but a minimize is a real geometry change — including a
            // maximize the app never asked for — so `report_geometry` reads the
            // rect and the maximized state back off the window.
            if wp != SIZE_MINIMIZED {
                let (w, h) = (loword(lp) as usize, hiword(lp) as usize);
                if w > 0 && h > 0 {
                    st.canvas.resize(w, h);
                    let scale = dpi_scale(hwnd);
                    dispatch(
                        st,
                        hwnd,
                        Event::Resized {
                            width: w,
                            height: h,
                            scale,
                        },
                    );
                    invalidate_rect(hwnd, null(), 0);
                }
                report_geometry(st, hwnd);
            }
            0
        }
        WM_MOVE => {
            report_geometry(st, hwnd);
            0
        }
        WM_DPICHANGED => {
            // lParam points to the OS-suggested new window rect; adopt it (triggers WM_SIZE).
            let r = *(lp as *const Rect);
            set_window_pos(
                hwnd,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let mods = modifiers();
            if let Some(key) = map_key(wp as u32, mods) {
                dispatch(st, hwnd, Event::KeyDown { key, mods });
                // Let Alt+key reach DefWindowProc (system menu, Alt+F4) unless we consumed a chord.
                if msg == WM_KEYDOWN {
                    return 0;
                }
            }
            def_window_proc_w(hwnd, msg, wp, lp)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let mods = modifiers();
            if let Some(key) = map_key(wp as u32, mods) {
                dispatch(st, hwnd, Event::KeyUp { key, mods });
            }
            0
        }
        WM_CHAR => {
            let unit = wp as u16;
            let ch = if (0xD800..0xDC00).contains(&unit) {
                st.high_surrogate = Some(unit);
                None
            } else if (0xDC00..0xE000).contains(&unit) {
                st.high_surrogate
                    .take()
                    .and_then(|hi| char::decode_utf16([hi, unit]).next().and_then(|r| r.ok()))
            } else {
                char::from_u32(unit as u32)
            };
            if let Some(c) = ch {
                // Skip control codes (Enter/Backspace/Tab/Esc come through KeyDown) and DEL.
                if !c.is_control() {
                    dispatch(st, hwnd, Event::Text(c.to_string()));
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            st.last_mouse = (x, y);
            if !st.mouse_tracking {
                let mut track = TrackMouseEventStruct {
                    cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                    flags: TME_LEAVE,
                    hwnd_track: hwnd,
                    hover_time: 0,
                };
                // SAFETY: the struct is local, sized as Win32 requires and carries a valid hwnd.
                if unsafe { TrackMouseEvent(&mut track) } != 0 {
                    st.mouse_tracking = true;
                }
            }
            dispatch(st, hwnd, Event::MouseMove { x, y });
            0
        }
        WM_MOUSELEAVE => {
            st.mouse_tracking = false;
            dispatch(st, hwnd, Event::MouseLeave);
            0
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let (x, y) = xy(lp);
            let button = match msg {
                WM_LBUTTONDOWN => MouseButton::Left,
                WM_RBUTTONDOWN => MouseButton::Right,
                _ => MouseButton::Middle,
            };
            st.last_mouse = (x, y);
            if button == MouseButton::Left {
                // Hold the mouse for the gesture. A borderless window gets no
                // implicit capture, so without this a drag that leaves the
                // client area loses its release and the app's thumb stays
                // glued to the pointer (see `end_gesture`).
                st.left_down = true;
                set_capture(hwnd);
            }
            dispatch(st, hwnd, Event::MouseDown { x, y, button });
            0
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = xy(lp);
            let button = match msg {
                WM_LBUTTONUP => MouseButton::Left,
                WM_RBUTTONUP => MouseButton::Right,
                _ => MouseButton::Middle,
            };
            st.last_mouse = (x, y);
            if button == MouseButton::Left {
                // The real release: off the books before capture goes back, or
                // the `WM_CAPTURECHANGED` that follows would fulfil the
                // gesture a second time.
                st.left_down = false;
            }
            dispatch(st, hwnd, Event::MouseUp { x, y, button });
            if button == MouseButton::Left {
                release_capture();
            }
            0
        }
        WM_CAPTURECHANGED => {
            // The release will be delivered elsewhere: fulfil it now so the
            // app is not left holding a thumb.
            end_gesture(st, hwnd);
            def_window_proc_w(hwnd, msg, wp, lp)
        }
        WM_KILLFOCUS => {
            // A touch stream that never saw its `TOUCHEVENTF_UP` (contact lost,
            // window deactivated mid-touch) would hold `st.touch` forever, and
            // with it swallow every mouse message — the mouse is dead until the
            // app is restarted. Losing focus cancels the stream, so the same
            // applies to the button it is holding.
            st.touch = None;
            st.touch_promoted = false;
            end_gesture(st, hwnd);
            def_window_proc_w(hwnd, msg, wp, lp)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            // HIWORD(wParam) is a signed delta in multiples of 120 (WHEEL_DELTA)
            // — one notch for a real wheel, a fraction of one for a precision
            // touchpad's continuous reports.
            let notches = ((wp >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
            // Three lines per notch, Windows' own default, measured in the
            // text the app is showing: a fixed pixel count would move fewer
            // and fewer lines as the user zoomed in. A precision touchpad's
            // fraction of a notch scales with it, so its travel is the same
            // three-lines-per-notch it is everywhere else.
            let step = WHEEL_LINES_PER_NOTCH * st.handler.line_step_px();
            let (dx, dy) = if msg == WM_MOUSEWHEEL {
                (0.0, notches * step)
            } else {
                (notches * step, 0.0)
            };
            dispatch(
                st,
                hwnd,
                Event::Scroll {
                    dx,
                    dy,
                    // A real wheel: discrete notches, the app may glide.
                    precise: false,
                },
            );
            0
        }
        WM_CLOSE => {
            // App decides (e.g. unsaved-changes prompt later); it calls host.quit() -> destroy_window.
            dispatch(st, hwnd, Event::CloseRequested);
            0
        }
        WM_QUERYENDSESSION => {
            // Not a question we get to answer "no" to: returning FALSE vetoes
            // the machine's shutdown. Leaving through the same path as the
            // close button writes the session first, so the next launch
            // reopens the window it had. Windows re-sends this as WM_CLOSE if
            // the shutdown is cancelled, which the destroyed window never sees.
            dispatch(st, hwnd, Event::QuitRequested);
            1
        }
        WM_APP_TRAY => {
            // Tray notifications arrive as an app message; lParam is the
            // original mouse message (button up / double click).
            match lp as u32 {
                ffi::WM_LBUTTONUP | ffi::WM_LBUTTONDBLCLK => {
                    show_window(hwnd, SW_RESTORE);
                    ffi::set_foreground_window(hwnd);
                    dispatch(st, hwnd, Event::TrayAction(TrayAction::Open));
                }
                ffi::WM_RBUTTONUP => tray_menu(st, hwnd),
                _ => {}
            }
            0
        }
        WM_COMMAND => match wp & 0xffff {
            TRAY_OPEN => {
                show_window(hwnd, SW_RESTORE);
                ffi::set_foreground_window(hwnd);
                dispatch(st, hwnd, Event::TrayAction(TrayAction::Open));
                0
            }
            TRAY_PAUSE => {
                dispatch(st, hwnd, Event::TrayAction(TrayAction::Pause));
                0
            }
            TRAY_QUIT => {
                dispatch(st, hwnd, Event::TrayAction(TrayAction::Quit));
                0
            }
            _ => def_window_proc_w(hwnd, msg, wp, lp),
        },
        WM_DESTROY => {
            let _ = st.tray.take();
            tray_delete(hwnd);
            post_quit_message(0);
            0
        }
        _ => def_window_proc_w(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- entry

/// Build the window icon from the portable atlas-rendered pixels: a 32bpp
/// top-down DIB for color plus an empty mask, wrapped by `CreateIconIndirect`.
/// The system copies the bitmaps, so they are freed immediately after.
unsafe fn make_icon() -> Handle {
    let px = crate::gfx::icon::argb32();
    let mut bmi: BitmapInfo = mem::zeroed();
    bmi.header.size = mem::size_of::<BitmapInfoHeader>() as u32;
    bmi.header.width = 32;
    bmi.header.height = -32; // top-down rows
    bmi.header.planes = 1;
    bmi.header.bit_count = 32;
    bmi.header.compression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let hdc = get_dc(null_mut());
    let color = create_dib_section(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    release_dc(null_mut(), hdc);
    if color.is_null() || bits.is_null() {
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(px.as_ptr() as *const c_void, bits, px.len() * 4);
    let mask = create_bitmap(32, 32, 1, 1, null());
    let icon = create_icon_indirect(&IconInfo {
        f_icon: 1,
        x_hotspot: 0,
        y_hotspot: 0,
        hbm_mask: mask,
        hbm_color: color,
    });
    delete_object(color);
    delete_object(mask);
    icon
}

/// ERROR_ALREADY_EXISTS, from `GetLastError` after `CreateMutexW` finds the
/// mutex already owned by another instance.
const ERROR_ALREADY_EXISTS: u32 = 183;
/// The tag a handoff carries inside its WM_COPYDATA payload, and the app-
/// defined check the receiver makes before trusting `lp`. See `ffi::
/// HANDOFF_TAG`.
use ffi::HANDOFF_TAG;

/// Single-instance handoff: if an editor window of this class is already
/// running, hand it the file this process was started with and exit before
/// ever creating a second window. Returns `Ok(true)` when the handoff
/// happened (the caller must not continue), `Ok(false)` when we are the
/// first instance (and now hold the mutex marker for future ones).
pub(crate) unsafe fn handoff_to_running(files: &[std::path::PathBuf]) -> Result<bool> {
    // Named mutex keyed by the class name; ownership lasts only until the
    // first instance releases it at exit, so a crashed one frees future ones.
    let marker = wide("EditorWindow.Instance");
    let mutex = create_mutex_w(null_mut(), 0, marker.as_ptr());
    if !mutex.is_null() && get_last_error() == ERROR_ALREADY_EXISTS {
        // Someone else holds it: find their window and forward. WM_COPYDATA
        // (never a raw lparam pointer!) is the only safe way to pass a buffer
        // across processes with SendMessage: the kernel marshals a snapshot
        // of `arg` into the receiver for the call, so the sender may free or
        // exit the instant send_message_w returns — which the second process
        // does immediately after. `dwData` tags the payload so junk messages
        // (or another app's WM_COPYDATA to a shared window) are rejected.
        //
        // The payload is `wide`'s UTF-16 buffer *including* its NUL terminator,
        // and `size` counts those bytes; the receiver truncates at the NUL.
        let class = wide("EditorWindow");
        let target = find_window_w(class.as_ptr(), null());
        if !target.is_null() {
            // Every file, one path per line — a Win32 path cannot contain a
            // newline (control characters are invalid there), so the split is
            // unambiguous and the receiver needs no length-prefix protocol.
            // A bare launch sends an empty payload, which is the "just focus"
            // handoff.
            let joined = files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\n");
            let arg = if joined.is_empty() {
                std::vec::Vec::new()
            } else {
                wide(&joined)
            };
            let payload = arg.as_ptr() as *const c_void;
            let cds = ffi::CopyDataStruct {
                dw_data: HANDOFF_TAG as usize,
                size: (arg.len() * 2) as u32, // bytes, NUL included by `wide`
                data: payload,
            };
            // wParam is nominally the sender's window; the second instance
            // has none (it exits before creating one), and the receiver only
            // trusts the tag + payload shape, so null it is.
            send_message_w(
                target,
                ffi::WM_COPYDATA,
                0,
                &cds as *const ffi::CopyDataStruct as Lparam,
            );
            // A tray-hidden window is not iconic, so check visibility too.
            if is_iconic(target) != 0 || is_window_visible(target) == 0 {
                show_window(target, SW_RESTORE);
            }
            // Whatever started this second process wanted the *existing*
            // window: an "open with Editor", a Start-menu click, or the
            // installer's restart action finding the old instance still
            // running. Bring it forward — and when Windows refuses the
            // foreground (the launcher was not the foreground process, which
            // is exactly the installer's case), blink its taskbar button, so
            // "the app came back" is visible either way.
            come_to_the_front(target);
            return Ok(true);
        }
        // Mutex present but no window (startup race, or the window is
        // mid-close): proceed as first — Windows frees the mutex when the
        // other process exits anyway.
    }
    Ok(false)
}

/// Per-window margins for `DwmExtendFrameIntoClientArea` (dwmapi).
/// -1 on all sides removes the DWM-drawn non-client sheet entirely while
/// keeping resize and snap: the documented borderless idiom.
#[repr(C)]
struct Margins {
    cx_left_width: i32,
    cx_right_width: i32,
    cy_top_height: i32,
    cy_bottom_height: i32,
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmExtendFrameIntoClientArea(hwnd: Hwnd, margins: *mut Margins) -> i32;
}

pub fn run(handler: Box<dyn Handler>) -> Result<()> {
    // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
    unsafe {
        // Best effort: fails harmlessly on pre-1703 Windows 10. With the
        // manifest embedded (F14: RT_MANIFEST with dpiAwareness), this
        // returns ERROR_ACCESS_DENIED on every recent Windows — the
        // process already declared its DPI mode at load — and the result
        // stays discarded by design: the manifest is the declaration, and
        // this call is only the old-OS fallback.
        set_process_dpi_awareness_context(DPI_PER_MONITOR_V2);

        let hinst = get_module_handle_w(null());
        let class = wide("EditorWindow");
        let icon = make_icon();
        let wc = WndClassExW {
            cb_size: mem::size_of::<WndClassExW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            wnd_proc: Some(wndproc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: hinst,
            icon,
            cursor: load_cursor_w(null_mut(), IDC_ARROW as *const u16),
            background: null_mut(),
            menu_name: null(),
            class_name: class.as_ptr(),
            icon_sm: icon,
        };
        if register_class_ex_w(&wc) == 0 {
            return Err(Error::Platform("RegisterClassExW failed".into()));
        }

        // Where to open: the rect the last session was closed at when the
        // monitors we have now can still show it, else centered on the primary
        // screen (CW_USEDEFAULT parks a WS_POPUP window in the top-left
        // corner). Read before the handler moves into `State`.
        let asked = handler.initial_window();
        let start_hidden = handler.start_hidden();
        let maximized = asked.is_some_and(|g| g.maximized);
        let (sx, sy) = (
            get_system_metrics(SM_CXSCREEN),
            get_system_metrics(SM_CYSCREEN),
        );
        let (win_w, win_h) = super::default_size(sx, sy);
        let centered = if sx > 0 && sy > 0 {
            ((sx - win_w) / 2, (sy - win_h) / 2, win_w, win_h)
        } else {
            (
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                super::DEFAULT_SIZE.0 as i32,
                super::DEFAULT_SIZE.1 as i32,
            )
        };
        let desktop = (
            get_system_metrics(SM_XVIRTUALSCREEN),
            get_system_metrics(SM_YVIRTUALSCREEN),
            get_system_metrics(SM_CXVIRTUALSCREEN),
            get_system_metrics(SM_CYVIRTUALSCREEN),
        );
        let (x, y, win_w, win_h) = super::open_at(asked, desktop, centered);

        let title = handler.title();
        let title_w = wide(&title);
        let state = Box::into_raw(Box::new(State {
            handler,
            canvas: Canvas::new(0, 0),
            last_title: title,
            high_surrogate: None,
            frame_timer: None,
            touch: None,
            touch_travel: 0.0,
            touch_promoted: false,
            touch_history: Vec::new(),
            left_down: false,
            last_mouse: (0.0, 0.0),
            mouse_tracking: false,
            handler_dark: system_prefers_dark(),
            tray: None,
        }));

        let hwnd = create_window_ex_w(
            0,
            class.as_ptr(),
            title_w.as_ptr(),
            // Borderless with a custom-drawn title bar: resize frame + min/max
            // + system menu, no OS caption.
            WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
            x,
            y,
            win_w,
            win_h,
            null_mut(),
            null_mut(),
            hinst,
            state as *mut c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state));
            return Err(Error::Platform("CreateWindowExW failed".into()));
        }
        drag_accept_files(hwnd, 1);
        register_touch_window(hwnd, 0);
        // Kill the DWM non-client sheet: with WS_THICKFRAME the first DWM
        // composition draws the OS frame around the still-blank surface — the
        // "white window with a thick gray border" a double-clicked file opens
        // into while the first client paint catches up. Margins of -1 drop
        // every non-client visual; resize and snap keep working (the resize
        // edges stay because WM_NCHITTEST claims them, not the frame).
        let mut margins = Margins {
            cx_left_width: -1,
            cx_right_width: -1,
            cy_top_height: -1,
            cy_bottom_height: -1,
        };
        DwmExtendFrameIntoClientArea(hwnd, &mut margins);
        // First frame before first sight: size the canvas, tell the app the
        // geometry (its WM_SIZE has not fired yet — the window is still
        // hidden), and let it paint through UpdateWindow. When ShowWindow
        // finally composes, the redirection surface already holds the
        // document: no white flash, and nothing left for the border-stripping
        // NCCALCSIZE pass to mix a bare frame in front of.
        (*state).canvas.resize(win_w as usize, win_h as usize);
        dispatch(
            &mut *state,
            hwnd,
            Event::Resized {
                width: win_w as usize,
                height: win_h as usize,
                scale: dpi_scale(hwnd),
            },
        );
        invalidate_rect(hwnd, null(), 0);
        update_window(hwnd);
        set_timer(hwnd, TIMER_TICK, 40, null());
        if !icon.is_null() {
            // The class icon covers most of the shell; WM_SETICON is what the
            // taskbar and Alt-Tab actually read.
            send_message_w(hwnd, WM_SETICON, ICON_SMALL, icon as isize);
            send_message_w(hwnd, WM_SETICON, ICON_BIG, icon as isize);
        }
        (*state).tray = tray_add(hwnd, icon);
        // A session that ended maximized opens maximized — at the normal rect,
        // so un-maximizing lands where the user left it (and the rect the app
        // keeps for the next restore is never the work area). The maximized
        // resize fires its own WM_SIZE on show; the pre-painted frame holds
        // until the resized one lands.
        if start_hidden {
            show_window(hwnd, SW_HIDE);
        } else {
            show_window(hwnd, if maximized { SW_MAXIMIZE } else { SW_SHOW });
        }
        // …but that first call is *ignored* when the process was started with
        // `STARTF_USESHOWWINDOW` set: Windows uses the `STARTUPINFO`'s
        // `wShowWindow` for it, not our argument. An installer, a restart
        // action, a shortcut marked "Minimized" and a scheduler task can all
        // start a program that way, and the result is an app that is running
        // with no window to show for it — the report behind this check (an
        // update relaunched Editor *minimized*, and an install that "did not
        // launch" it at all: the process was up, hidden). Every later
        // `ShowWindow` honours its argument, so recovering is just doing it
        // again now that the flag's one free shot is spent. Hidden and
        // minimized are both wrong here and are both undone.
        if !start_hidden {
            if is_iconic(hwnd) != 0 {
                show_window(hwnd, SW_RESTORE);
            }
            if is_iconic(hwnd) != 0 || is_window_visible(hwnd) == 0 {
                show_window(hwnd, if maximized { SW_MAXIMIZE } else { SW_SHOW });
            }
        }
        // Published before the first frame: an update prompt that is waiting for
        // the window to own itself to can proceed the moment it is up.
        MAIN_HWND.store(hwnd as isize, std::sync::atomic::Ordering::Relaxed);
        if !start_hidden {
            come_to_the_front(hwnd);
        }

        let mut msg: Msg = mem::zeroed();
        loop {
            // The animation frame: signalled here, before anything else, so a
            // stall in a handler can never push a *later* frame off the beat.
            // The timeout does double duty as the frame pacing: a signal that
            // has not arrived yet costs one timeout, and a whole interval is
            // one wait either way. The pulse itself delivers an `Event::Frame`
            // directly — the timer is a kernel object, not a window message,
            // so without this nothing would consume the signal.
            if let Some(t) = (*state).frame_timer {
                // Wait only when the queue is empty: the pump must never sit
                // on a timer beat with a click waiting behind it (up to one
                // period of added input latency otherwise).
                if peek_message_w(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) == 0 {
                    wait_for_single_object(t, FRAME_PERIOD_MS);
                }
                dispatch(&mut *state, hwnd, Event::Frame);
            }
            if get_message_w(&mut msg, null_mut(), 0, 0) <= 0 {
                break;
            }
            translate_message(&msg);
            dispatch_message_w(&msg);
        }
        if let Some(t) = (*state).frame_timer.take() {
            close_handle(t);
        }
        if (*state).tray.take().is_some() {
            tray_delete(hwnd);
        }
        drop(Box::from_raw(state));
        Ok(())
    }
}

/// Register or remove the per-user autostart entry. No admin rights are needed: HKCU Run.
pub fn set_launch_at_login(enabled: bool) -> std::result::Result<(), String> {
    use std::ffi::c_void;
    const HKEY_CURRENT_USER: isize = 0x8000_0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    extern "system" {
        fn RegOpenKeyExW(
            key: isize,
            subkey: *const u16,
            options: u32,
            desired: u32,
            result: *mut isize,
        ) -> i32;
        fn RegSetValueExW(
            key: isize,
            name: *const u16,
            reserved: u32,
            value_type: u32,
            data: *const u8,
            length: u32,
        ) -> i32;
        fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }
    // SAFETY: the registry key handle is local, the wide strings are NUL-terminated and live
    // for the calls, and the byte buffer's length matches its UTF-16 byte count. No pointer
    // escapes this block and the key is closed on every path.
    unsafe {
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let mut key = 0isize;
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        );
        if rc != 0 {
            return Err(format!(
                "could not open autostart registry key (error {rc})"
            ));
        }
        let name = wide("manager");
        let rc = if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let mut value: Vec<u16> = exe.to_string_lossy().encode_utf16().collect();
            value.push(0);
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr() as *const c_void as *const u8,
                (value.len() * 2) as u32,
            )
        } else {
            RegDeleteValueW(key, name.as_ptr())
        };
        RegCloseKey(key);
        if enabled && rc != 0 {
            return Err(format!(
                "could not write autostart registry value (error {rc})"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ffi::*;
    use super::{
        create_frame_timer, end_gesture, maximize_metrics, nc_code, timer_event, touch_action,
        State, TouchAction, TIMER_TICK,
    };
    use crate::platform::{Handler, Host};
    use crate::ui::event::{CursorShape, Event, MouseButton};
    use crate::ui::titlebar::TitleHit;
    use std::ptr::null_mut;

    /// Stands in for `App`: records what the platform hands over, and never
    /// touches a window (the tests below pass a null handle, which a real
    /// `WinHost` call would choke on).
    #[derive(Clone, Default)]
    struct Recorder(std::rc::Rc<std::cell::RefCell<Vec<Event>>>);

    impl Handler for Recorder {
        fn on_event(&mut self, ev: Event, _host: &mut dyn Host) {
            self.0.borrow_mut().push(ev);
        }
        fn paint(&mut self, _canvas: &mut crate::gfx::canvas::Canvas) {}
        fn title(&self) -> String {
            // Matches `State::last_title`, so `dispatch` never calls
            // `SetWindowTextW` on the null handle.
            String::new()
        }
        fn title_hit(&self, _x: f32, _y: f32) -> TitleHit {
            TitleHit::Client
        }
        fn cursor_at(&self, _x: f32, _y: f32) -> CursorShape {
            CursorShape::Arrow
        }
    }

    // ------------------------------------------------------------ F21

    /// The maximize button is the only title-bar point that reports an OS
    /// button code. Its value is Win32's own — pinned so a typo in the
    /// constant fails here instead of shipping a flyout that never opens.
    #[test]
    fn the_maximize_button_claims_its_os_code_and_nothing_else_does() {
        assert_eq!(HTMAXBUTTON, 9, "Win32's real value, not a local one");
        assert_eq!(nc_code(TitleHit::Maximize), Some(HTMAXBUTTON));
        // Everything else app-drawn stays a client point — the pre-F21
        // behavior — and the drag area is still undecided here because the
        // band tests first.
        assert_eq!(nc_code(TitleHit::Minimize), Some(HTCLIENT));
        assert_eq!(nc_code(TitleHit::Close), Some(HTCLIENT));
        assert_eq!(nc_code(TitleHit::Search), Some(HTCLIENT));
        assert_eq!(nc_code(TitleHit::Shield), Some(HTCLIENT));
        assert_eq!(nc_code(TitleHit::Tab(0)), Some(HTCLIENT));
        assert_eq!(nc_code(TitleHit::TabClose(0)), Some(HTCLIENT));
        assert_eq!(nc_code(TitleHit::Drag), None);
        assert_eq!(nc_code(TitleHit::Client), None);
    }

    /// The touch phases (F? none — this predates the audit): flags captured
    /// from a live window, decoded with `touch_action`.
    #[test]
    fn touch_contacts_decode_to_the_phase_they_are() {
        // The flags a real touchscreen sends, captured from a live window: a
        // contact arrives as `0x1A` (PRIMARY|INRANGE|DOWN), each move as
        // `0x19` (PRIMARY|INRANGE|MOVE) and lift-off as `0x14` (PRIMARY|UP).
        // With DOWN and MOVE swapped a finger drag dispatched nothing and
        // ended in a click, which is how this was found.
        assert_eq!(touch_action(0x1A), TouchAction::Down);
        assert_eq!(touch_action(0x19), TouchAction::Move);
        assert_eq!(touch_action(0x14), TouchAction::Up);
        // Contact geometry without a phase (a hover, a palm) is not a gesture.
        assert_eq!(touch_action(0x8), TouchAction::Ignore);
        assert_eq!(touch_action(0x10), TouchAction::Ignore);
        assert_eq!(touch_action(0), TouchAction::Ignore);
        // A down that also carries other bits is still the start of a gesture.
        assert_eq!(touch_action(0x1A | 0x8), TouchAction::Down);
        // The values are Win32's, not the order the names read in.
        assert_eq!(TOUCHEVENTF_MOVE, 0x1);
        assert_eq!(TOUCHEVENTF_DOWN, 0x2);
        assert_eq!(TOUCHEVENTF_UP, 0x4);
        assert_eq!(TOUCHEVENTF_PRIMARY, 0x10);
    }

    fn state() -> (State, Recorder) {
        let rec = Recorder::default();
        let st = State {
            handler: Box::new(rec.clone()),
            canvas: crate::gfx::canvas::Canvas::new(8, 8),
            last_title: String::new(),
            high_surrogate: None,
            frame_timer: None,
            touch: None,
            touch_travel: 0.0,
            touch_promoted: false,
            touch_history: Vec::new(),
            left_down: false,
            last_mouse: (0.0, 0.0),
            mouse_tracking: false,
            handler_dark: false,
            tray: None,
        };
        (st, rec)
    }

    #[test]
    fn a_lost_release_is_delivered_exactly_once() {
        // A press on the scrollbar holds the mouse, so a `WM_LBUTTONUP` that
        // changes hands (another window grabs capture) or never comes (the
        // window is deactivated mid-drag) has to be fulfilled here: the app's
        // drags end on `MouseUp` and on nothing else, and a stranded thumb
        // then follows the pointer for the rest of the session.
        let (mut st, log) = state();
        st.left_down = true;
        st.last_mouse = (12.0, 34.0);
        end_gesture(&mut st, null_mut());
        let seen = log.0.borrow().clone();
        assert_eq!(seen.len(), 1, "one release for one press: {seen:?}");
        match seen[0] {
            Event::MouseUp { x, y, button } => {
                assert_eq!(
                    (x, y, button),
                    (12.0, 34.0, MouseButton::Left),
                    "the release lands where the pointer was last seen"
                );
            }
            ref other => panic!("expected the release, got {other:?}"),
        }
        // Both WM_KILLFOCUS and WM_CAPTURECHANGED fire for one Alt+Tab, and
        // `release_capture` re-enters the window proc: the app must not have to
        // defend against a second release for the same press.
        end_gesture(&mut st, null_mut());
        assert_eq!(log.0.borrow().len(), 1, "the release is owed only once");
        // Nothing is owed when no press is on the books — an ordinary click
        // ends on its own `WM_LBUTTONUP`.
        end_gesture(&mut st, null_mut());
        assert_eq!(log.0.borrow().len(), 1, "idle: nothing to deliver");
    }

    #[test]
    fn wm_timer_means_heartbeat_only() {
        // Frame pacing is a waitable timer signalled in `run`, never a user
        // timer: a `WM_TIMER` with a 1 ms request coalesces to the 15.6 ms
        // system tick, which is half a display frame late per beat. So the one
        // user timer is the app's 40 ms heartbeat, and every id of it means
        // `Tick`.
        assert!(matches!(timer_event(TIMER_TICK), Event::Tick));
        assert!(matches!(timer_event(99), Event::Tick));
    }

    #[test]
    fn the_frame_timer_is_a_high_resolution_waitable() {
        // The animation clock must exist and be periodic: created on demand,
        // pulsed every FRAME_PERIOD_MS, and closed again when the coast ends.
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            let t = create_frame_timer().expect("waitable timers exist on this Windows");
            // One beat arrives within a couple of periods.
            let t0 = std::time::Instant::now();
            assert_eq!(
                wait_for_single_object(t, 500),
                0u32 /* WAIT_OBJECT_0 */
            );
            let dt = t0.elapsed();
            close_handle(t);
            assert!(
                dt >= std::time::Duration::from_millis(1),
                "the first pulse waits for the period, not 0 ms: {dt:?}"
            );
            assert!(
                dt < std::time::Duration::from_millis(200),
                "the first pulse arrives near the period: {dt:?}"
            );
        }
    }

    #[test]
    fn predefined_cursors_load() {
        // WM_SETCURSOR hands these to SetCursor; a NULL here would make the
        // mouse pointer disappear over the app.
        // SAFETY: hand-bound OS call copied from editor commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae; its FFI is audited in docs/EDITOR_FINDINGS.md.
        unsafe {
            for id in [IDC_ARROW, IDC_IBEAM, IDC_HAND] {
                let cur = load_cursor_w(null_mut(), id as *const u16);
                assert!(!cur.is_null(), "cursor {id} failed to load");
            }
        }
    }

    #[test]
    fn maximize_lands_the_client_on_the_work_area() {
        // Regression: a borderless WS_POPUP window maximized to the whole
        // monitor, burying the taskbar. Maximize must clamp to the monitor
        // work area, expressed so that our maximized WM_NCCALCSIZE inset
        // (frame on every side) leaves the client exactly on the work area.
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040, // 40 px taskbar along the bottom
        };
        let (fx, fy) = (8, 8);
        let (position, size) = maximize_metrics(monitor, work, fx, fy);
        // Client origin = max position + one frame, measured from the monitor.
        assert_eq!(position.x + fx, work.left - monitor.left);
        assert_eq!(position.y + fy, work.top - monitor.top);
        // Client size = window size minus a frame on each side: the work area,
        // so the bottom frame never reaches into the taskbar.
        assert_eq!(size.x - 2 * fx, work.right - work.left);
        assert_eq!(size.y - 2 * fy, work.bottom - work.top);
        assert!(position.y + size.y - fy <= work.bottom - monitor.top);
    }

    #[test]
    fn maximize_is_monitor_relative_on_a_secondary_screen() {
        // A second monitor to the left of the primary has a negative origin;
        // ptMaxPosition is relative to that monitor, not the virtual screen.
        let monitor = Rect {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 880,
        };
        let work = Rect {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 840,
        };
        let (position, size) = maximize_metrics(monitor, work, 8, 8);
        assert_eq!(position.x, -8);
        assert_eq!(position.y, -8);
        assert_eq!(size.x, 1920 + 16);
        assert_eq!(size.y, 1040 + 16);
    }

    #[test]
    fn touch_input_layout_matches_win32() {
        // Regression: a TOUCHINPUT that drops a member (dwID) has the wrong
        // cbSize, and GetTouchInputInfo then fails outright — every touch
        // silently fell through to promoted mouse input, so a finger drag
        // selected text instead of panning.
        let (size, flags_off) = if std::mem::size_of::<usize>() == 8 {
            (48, 20)
        } else {
            (40, 16)
        };
        assert_eq!(std::mem::size_of::<TouchInput>(), size);
        // `flags` must be dwFlags — i.e. sit after hSource *and* dwID.
        assert_eq!(std::mem::offset_of!(TouchInput, flags), flags_off);
    }
}
