// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.
//! The only module that talks to the OS. Everything else is portable.
use crate::{
    error::Result,
    gfx::canvas::Canvas,
    ui::{
        event::{CursorShape, Event, WindowGeometry},
        titlebar::TitleHit,
    },
};

/// Upper bound for the default window: taller than wide, but not larger than
/// this. The real default is derived from the screen at launch (see
/// [`default_size`]) so short displays still get a usable, centered window.
pub const DEFAULT_SIZE: (usize, usize) = (800, 800);

/// A screen-aware default: as tall as fits, always taller than wide, with a
/// margin so the taskbar/menu bar never covers the window. `screen` is in the
/// same units the backend will create the window with.
pub fn default_size(screen_w: i32, screen_h: i32) -> (i32, i32) {
    let margin = 40;
    let h = DEFAULT_SIZE.1 as i32;
    let h = h.min((screen_h - margin).max(240));
    let w = DEFAULT_SIZE.0 as i32;
    let w = w.min((screen_w - margin).max(240)).min((h - 60).max(240));
    (w.max(240), h.max(240))
}

/// Lines a wheel notch scrolls — Windows' own default, and what every
/// mainstream app does, so a notch here moves the page by as much as a notch
/// anywhere else on the machine. Backends multiply it by
/// [`Handler::line_step_px`], never by a fixed pixel count: text size,
/// DPI and zoom all belong to the app, and a hardcoded 48 px notch quietly
/// became two lines the moment the font grew.
pub(crate) const WHEEL_LINES_PER_NOTCH: f32 = 3.0;

/// A small program icon: `(width, height, 0xAARRGGBB pixels, top-down)`.
pub type IconBitmap = (usize, usize, Vec<u32>);

/// Best-effort real program icon. Windows-only; every other OS returns `None`
/// so the caller falls back to the deterministic emoji/letter badge.
#[cfg(any(target_os = "windows", manager_check_win))]
pub fn process_icon(path: &str) -> Option<IconBitmap> {
    windows::process_icon(path)
}

#[cfg(not(any(target_os = "windows", manager_check_win)))]
pub fn process_icon(_path: &str) -> Option<IconBitmap> {
    None
}

// The `editor_check_*` cfgs (RUSTFLAGS) type-check one backend from another
// OS: `manager_check_win` the Win32 backend, `manager_check_linux` the X11
// one, `manager_check_macos` the AppKit one. Dev-only: they never link the
// foreign GUI libraries (which is also why a `cargo check`, not a build, is
// what they are for). Each selects *exactly* one module as `backend`, and the
// CI jobs for the other two OSes are what a local check stands in for.
//
// Anything every backend implements is reached through `backend::`, so the
// selection cannot drift from these cfgs. Where the set of backends differs
// (`print_*`) the arm has to name a module directly, and then its cfg must
// *imply* that module's cfg — the `windows::print_out` arms are gated on
// `any(target_os = "windows", manager_check_win)` plus the other two check
// cfgs, which is exactly what compiles `mod windows` in the first place.
#[cfg(any(
    all(
        unix,
        not(target_os = "macos"),
        not(manager_check_win),
        not(manager_check_macos)
    ),
    manager_check_linux
))]
mod linux;
#[cfg(all(
    any(target_os = "macos", manager_check_macos),
    not(manager_check_win),
    not(manager_check_linux)
))]
pub(crate) mod macos;
#[cfg(any(target_os = "windows", manager_check_win))]
mod windows;

// TEMPORARY DIAGNOSTIC — remove after the touch-inertia hunt.
#[cfg(any(target_os = "windows", manager_check_win))]
pub use self::windows::{touch_log, touch_trace_on};
#[cfg(not(any(target_os = "windows", manager_check_win)))]
pub fn touch_trace_on() -> bool {
    false
}
#[cfg(not(any(target_os = "windows", manager_check_win)))]
pub fn touch_log(_line: String) {}

/// The main window's handle, or null if there is not one yet.
///
/// Exists for one caller: `update::win_dialog` owns the update prompt to this
/// window, because a message box with no owner mixes with the app's own window
/// in z-order and can open *behind* it — which looks exactly like no prompt at
/// all. That caller is Windows-only, so this is too: the null-returning stub
/// the other two backends used to get was never called by anything (dead code
/// under `-D warnings`), and a handle that is always null is not an API worth
/// carrying. Linux and macOS drive their prompts through the desktop's own
/// dialog helper, which places them itself.
#[cfg(all(
    any(target_os = "windows", manager_check_win),
    not(manager_check_linux),
    not(manager_check_macos)
))]
pub fn main_window() -> *mut std::ffi::c_void {
    windows::main_window()
}

#[cfg(any(
    all(
        unix,
        not(target_os = "macos"),
        not(manager_check_win),
        not(manager_check_macos)
    ),
    manager_check_linux
))]
use linux as backend;
#[cfg(all(
    any(target_os = "macos", manager_check_macos),
    not(manager_check_win),
    not(manager_check_linux)
))]
use macos as backend;
#[cfg(all(
    any(target_os = "windows", manager_check_win),
    not(manager_check_linux),
    not(manager_check_macos)
))]
use windows as backend;

/// Services the app can ask of the host window. All three backends
/// implement it; there is no deferred milestone on any of them.
pub trait Host {
    fn request_redraw(&mut self);
    fn set_title(&mut self, title: &str);
    fn clipboard_get(&mut self) -> Option<String>;
    fn clipboard_set(&mut self, text: &str);
    /// Modal file-open dialog; `None` = cancelled/unsupported.
    fn open_file_dialog(&mut self) -> Option<std::path::PathBuf>;
    /// Modal save-as dialog, pre-filled with `default_name` and opening in the
    /// user's Documents folder; `None` = cancelled/unsupported. The caller is
    /// responsible for writing the buffer to the returned path.
    fn save_file_dialog(&mut self, default_name: &str) -> Option<std::path::PathBuf>;
    /// Open `url` in the OS default browser (ShellExecute / xdg-open / open).
    fn open_url(&mut self, url: &str);
    fn minimize(&mut self);
    fn toggle_maximize(&mut self);
    fn quit(&mut self);
    /// Hide the window without quitting (close-to-tray). Default is a no-op for
    /// backends without a tray.
    fn hide(&mut self) {}
    /// Reveal a hidden window (tray "Open"). Default is a no-op.
    fn show(&mut self) {}
    /// Whether the main window is currently visible. Tray-only starts are
    /// hidden; alerts then need a separate visible surface.
    fn is_visible(&self) -> bool {
        true
    }

    /// Relaunch the app with administrator privileges. `Ok(())` means a new
    /// elevated instance was started (the caller should then quit this one);
    /// `Err` explains why it did not happen — a declined UAC prompt, or an OS
    /// where we deliberately do not attempt a privileged relaunch.
    fn elevate(&mut self) -> std::result::Result<(), String>;
    /// Whether this process already holds an elevated token.
    fn is_elevated(&self) -> bool;

    /// Ask for animation frames ([`Event::Frame`]) while `on`, and to stop when
    /// `off`. The heartbeat is a ~25 Hz clock — fine for a caret blink, far too
    /// slow for a glide — so a platform that can run a faster one should, and
    /// only while something is actually moving.
    ///
    /// A platform that does not implement this is not broken: the app also
    /// advances animations from the heartbeat, just at 25 Hz.
    fn set_animating(&mut self, _on: bool) {}
}

/// Implemented by `App`.
#[cfg(target_os = "macos")]
pub use macos::native_alert;

/// Register or remove the per-user launch-at-login entry. Windows uses the HKCU Run key;
/// Linux and macOS use standard autostart files. No elevation or background service.
#[cfg(target_os = "windows")]
pub fn set_launch_at_login(enabled: bool) -> std::result::Result<(), String> {
    windows::set_launch_at_login(enabled)
}

#[cfg(target_os = "linux")]
pub fn set_launch_at_login(enabled: bool) -> std::result::Result<(), String> {
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(".config/autostart");
    let file = dir.join("manager.desktop");
    if !enabled {
        return match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=manager\nExec={}\nHidden=false\nX-GNOME-Autostart-enabled=true\n",
        exe.display()
    );
    std::fs::write(file, text).map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
pub fn set_launch_at_login(enabled: bool) -> std::result::Result<(), String> {
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join("Library/LaunchAgents");
    let file = dir.join("com.manager.plist");
    if !enabled {
        return match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>Label</key><string>com.manager</string><key>ProgramArguments</key><array><string>{}</string></array><key>RunAtLoad</key><true/></dict></plist>\n",
        exe.display()
    );
    std::fs::write(file, text).map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub fn set_launch_at_login(_enabled: bool) -> std::result::Result<(), String> {
    Ok(())
}

pub trait Handler {
    fn on_event(&mut self, ev: Event, host: &mut dyn Host);
    fn paint(&mut self, canvas: &mut Canvas);
    fn title(&self) -> String;
    /// What lives at a client-space point in the custom title bar. The
    /// platform maps `Drag` to native window dragging; everything else stays
    /// a normal client click the app handles itself.
    fn title_hit(&self, x: f32, y: f32) -> TitleHit;
    /// Cursor shape for a client-space point (I-beam over text, hand over
    /// clickable things).
    fn cursor_at(&self, x: f32, y: f32) -> CursorShape;

    /// Height of one line of the text the app is showing, in physical px.
    ///
    /// The wheel is a *line* device: one notch should move three lines in
    /// this app exactly as it moves three lines in every other one, and the
    /// only layer that knows how tall a line is today — the window's DPI
    /// and the user's zoom both feed it — is the app. A backend that
    /// hardcodes a pixel count instead scrolls fewer lines the larger the
    /// text gets, which reads as a wheel that barely moves.
    ///
    /// The default is a line of the stock 13.5 px font at 100%:
    /// backends' own tests never lay text out.
    fn line_step_px(&self) -> f32 {
        21.0
    }

    /// Where to open the window, asked once before it exists: the geometry the
    /// last session was closed at (see [`Event::WindowGeometry`]). `None` — the
    /// default for anything that never persists a window — means the platform
    /// places the window itself. A rect this returns is a *request*: the
    /// backend still checks it against the screens it actually has, because a
    /// rect saved on a monitor that is no longer attached would otherwise open
    /// off-screen where it cannot be dragged back.
    fn initial_window(&self) -> Option<WindowGeometry> {
        None
    }

    /// Create the window hidden because a tray icon will own visibility. Only
    /// the Windows backend honours this today; other backends return `false`
    /// and the app still minimises on its first tick.
    fn start_hidden(&self) -> bool {
        false
    }

    /// Reflect pause state in the tray menu label. Default false for backends
    /// that do not expose a tray.
    fn is_paused(&self) -> bool {
        false
    }

    /// Resize strip (physical px) the platform may claim at client point
    /// `(x, y)`, given its own band `band`. Backends call this from their edge
    /// hit test so app-drawn things that live flush against a border —
    /// overlay scrollbars, window buttons — can hand the strip back and keep
    /// their pixels. Returning less than `band` makes that edge less
    /// resize-friendly, so only the points that need it should shrink it. The
    /// default claims the whole band, which is right for anything without
    /// content at the edge.
    fn grip_at(&self, _x: f32, _y: f32, band: f32) -> f32 {
        band
    }
}

/// Open the window and run the event loop until quit.
pub fn run(handler: impl Handler + 'static) -> Result<()> {
    backend::run(Box::new(handler))
}

/// Best-effort native notification. Returns a short, machine-readable delivery
/// label. On Windows this spawns a helper that draws our own custom-rendered
/// topmost popup — no shell, no console, no PowerShell. Other platforms use
/// their native helper and say when that is unavailable.
#[cfg(any(target_os = "windows", manager_check_win))]
pub fn notify(message: &str) -> &'static str {
    windows::notify(message)
}

#[cfg(not(any(target_os = "windows", manager_check_win)))]
pub fn notify(message: &str) -> &'static str {
    let safe = crate::model::sanitize(message, 180);
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Wait for the helper so the child is reaped and delivery is real.
        if std::process::Command::new("notify-send")
            .arg("manager")
            .arg(&safe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
        {
            return "notify-send";
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script =
            "on run argv\n  display notification (item 1 of argv) with title \"manager\"\nend run";
        if std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg(&safe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
        {
            return "osascript";
        }
    }
    eprintln!("manager alert: {safe}");
    "unavailable"
}

/// Spawn a detached helper of this same executable. On Windows the helper is
/// created with CREATE_NO_WINDOW so no console flashes; the helper itself may
/// open its own custom-drawn window if it needs one.
pub fn spawn_detached(args: &[String]) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut command = std::process::Command::new(exe);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command.spawn().is_ok()
}

/// Draw the custom notification window in a helper process (Windows only).
#[cfg(any(target_os = "windows", manager_check_win))]
pub fn show_notification_window(message: &str) {
    windows::show_notification_window(message);
}

/// Single-instance handoff where a backend supports it. `file` is the path
/// this process was started with; when an instance is already running, give
/// it the path and exit before opening anything. `Ok(true)` = handed off,
/// the caller stops; `Ok(false)` = we are the first instance, continue. With
/// no file argument the handoff still focuses the existing window instead of
/// opening a second one — clicking the taskbar icon while one is open does
/// the friendly thing rather than spawning a duplicate. `cli::run` calls
/// this right before `platform::run`.
pub fn forward_to_running(files: &[std::path::PathBuf]) -> Result<bool> {
    // F18: every launch takes the session lease before any backend logic
    // runs. On Windows the mutex/FindWindow handoff below stays the
    // authority — the answer is not consulted, and the lease's only effect
    // is that `session.txt` is guarded even when that handoff fails or the
    // process never reaches a backend (headless runs). Off Windows it is
    // the only single-instance signal there is yet.
    // manager deliberately does not do single-instance argv handoff yet; a second launch
    // simply opens its own window. The CLI writes the file and the GUI polls for changes.
    // Gated on the *selected backend*, not on the host: the `editor_check_*`
    // cfgs exist to type-check one backend from another OS, and a bare
    // `target_os = "windows"` arm would call `backend::handoff_to_running`
    // against the Linux or macOS module — which has no such function. The
    // cfg names below are exactly the ones that pick `windows as backend`
    // (see the `use ... as backend` block above), so the two cannot disagree.
    #[cfg(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    ))]
    {
        // SAFETY: the FFI here is the platform's own single-instance plumbing
        // (mutex + FindWindow + SendMessage), none of which touches Rust
        // invariants; see `windows::handoff_to_running`.
        unsafe { backend::handoff_to_running(files) }
    }
    #[cfg(not(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    )))]
    {
        // F18: the std-only half of the single-instance story lives here —
        // the first process takes the session lease for its whole run
        // (`settings::try_hold_session`, an advisory `File::try_lock`), so a
        // later launch learns from the same call whether one runs. What is
        // still owed is the handoff itself: argv forwarding into the running
        // window, which needs a listener — a socket in `$XDG_RUNTIME_DIR` or
        // a D-Bus name. Until that lands, a detected second launch keeps the
        // classic behavior and continues below, and the session file cannot
        // be corrupted by concurrent writes in the meantime (the scratch
        // stage name is per-process in `settings`). The lease itself was
        // taken above, before the backend gate.
        let _ = files;
        Ok(false)
    }
}

/// Physical px of a window's top strip that a restored rect is judged by: the
/// strip a borderless window is dragged from, so a remembered position that
/// leaves none of it on a screen would open a window the user cannot move.
const REACHABLE_TOP: i32 = 32;
/// How much of that strip must be on a screen: enough to aim at and drag.
const REACHABLE_MIN_W: i32 = 64;
const REACHABLE_MIN_H: i32 = 8;
/// Sizes below this are treated as garbage rather than as a preference.
const REACHABLE_MIN_SIZE: u32 = 64;

/// The rect to create the window at: the one the session asked for, when the
/// screens we have now can still show it, else `default` — the backend's own
/// placement. The per-OS parts are therefore only the default and the screen it
/// is measured against; the rule for *using* what was asked for is shared, so
/// all three backends open a restored session the same way.
///
/// The maximized flag is deliberately not part of the answer: a window opens at
/// its normal rect and is maximized after, which is what keeps the rect to
/// restore at intact (see [`Handler::initial_window`]).
pub(crate) fn open_at(
    asked: Option<WindowGeometry>,
    screen: (i32, i32, i32, i32),
    default: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    match asked {
        Some(g) if title_reachable(g.x, g.y, g.width, g.height, screen) => {
            (g.x, g.y, g.width as i32, g.height as i32)
        }
        _ => default,
    }
}

/// Is a remembered window rect usable on the screens available now?
///
/// `screen` is the whole desktop in physical px `(x, y, w, h)`: on Windows the
/// virtual screen of every monitor, on X11 the root window's size. Shared by
/// the backends because the rule is about *the user being able to reach the
/// window*, not about any one OS — only the screen it is measured against
/// differs. A rect that fails this is dropped and the platform falls back to
/// its own placement.
pub(crate) fn title_reachable(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    screen: (i32, i32, i32, i32),
) -> bool {
    if w < REACHABLE_MIN_SIZE || h < REACHABLE_MIN_SIZE {
        return false;
    }
    let (sx, sy, sw, sh) = screen;
    if sw <= 0 || sh <= 0 {
        return false;
    }
    let strip = REACHABLE_TOP.min(h as i32);
    let overlap_w = (x + w as i32).min(sx + sw) - x.max(sx);
    let overlap_h = (y + strip).min(sy + sh) - y.max(sy);
    overlap_w >= REACHABLE_MIN_W.min(w as i32) && overlap_h >= REACHABLE_MIN_H.min(strip)
}

/// Does the OS ask apps to reduce motion?
///
/// The accessibility switch by another name on each platform: macOS's Reduce
/// Motion, Windows' "Show animations in Windows", GNOME's `enable-animations`.
/// Read once at startup — like the theme preference, a change mid-session needs
/// a restart to be picked up.
///
/// Deliberately conservative: anything other than an explicit "reduce" answer
/// (an absent key, a desktop that is not GNOME, a probe that fails) reports
/// `false`, so the app only stops animating when it was actually asked to.
pub fn prefers_reduced_motion() -> bool {
    backend::prefers_reduced_motion()
}

/// Thickness (logical 96-dpi px) of the widest strip along each window border
/// that the platform reserves for interactive resizing — the maximum it offers,
/// scaled by the caller to physical px. On a borderless window the client area
/// reaches the very edge, so app-drawn overlay scrollbars stop at this strip or
/// a press on the bar starts a window resize instead; `Handler::grip_at` narrows
/// it to just the points where a bar needs the pixels, so the edge stays as
/// easy to grab as the platform allows everywhere else. `0.0` where the backend
/// has no edge grip.
pub fn edge_grip() -> f32 {
    backend::edge_grip()
}

/// The OS dark-mode preference right now (Windows: AppsUseLightTheme,
/// Linux: gsettings color-scheme, macOS: `AppleInterfaceStyle`).
pub fn system_prefers_dark() -> bool {
    backend::system_prefers_dark()
}

/// Map `path` read-only into the process and hand back its bytes for the life
/// of the process, or `None` where the backend cannot (a zero-length file, a
/// missing path, an unsupported platform) — callers fall back to reading it.
///
/// This exists for the *fallback fonts*. A document with one CJK character
/// otherwise pulls a ~20 MB font file into private memory and keeps it there
/// for the whole run, though only a fraction of a megabyte of tables and
/// glyphs is ever read. A mapping keeps every untouched page out of the
/// working set, lets the pages that *are* read be shared with any other
/// process using the same font and evicted under memory pressure, and costs
/// one address-range reservation — the same trade the native text stacks make.
///
/// The bytes are immutable for the process: the backend holds the file open
/// and never unmaps, so mutating the file underneath would be a bug there.
pub fn map_file(path: &std::path::Path) -> Option<&'static [u8]> {
    backend::map_file(path)
}

/// Print a line to stdout. On Windows the GUI subsystem detaches the
/// console, so the backend attaches to the parent console first.
pub fn print_line(s: &str) {
    #[cfg(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    ))]
    {
        windows::print_out(&format!("{s}\n"));
    }
    #[cfg(not(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    )))]
    {
        println!("{s}");
    }
}

/// Print raw text (no trailing newline) to stdout; see `print_line`.
pub fn print_text(s: &str) {
    #[cfg(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    ))]
    {
        windows::print_out(s);
    }
    #[cfg(not(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    )))]
    {
        print!("{s}");
    }
}

/// Print a line to stderr; see `print_line`.
pub fn print_err_line(s: &str) {
    #[cfg(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    ))]
    {
        windows::print_err(&format!("{s}\n"));
    }
    #[cfg(not(all(
        any(target_os = "windows", manager_check_win),
        not(manager_check_linux),
        not(manager_check_macos)
    )))]
    {
        eprintln!("{s}");
    }
}

/// Host that does nothing — except hold clipboard text so copy/paste paths
/// are testable headlessly.
pub struct NullHost {
    pub quit_requested: bool,
    /// Last value passed to `set_animating`, so tests can see the app ask for
    /// frames (and stop asking for them).
    pub animating: bool,
    /// How many times it was asked, to catch a caller re-arming every frame.
    pub animate_calls: usize,
    pub clipboard: Option<String>,
    /// Returned by `open_file_dialog`; tests set it to simulate a pick.
    pub picked_file: Option<std::path::PathBuf>,
    /// Returned by `save_file_dialog`; tests set it to simulate a Save-As pick.
    pub save_file: Option<std::path::PathBuf>,
    /// Last URL passed to `open_url` (tests assert on it).
    pub opened_url: Option<String>,
    /// Simulated result of `elevate`; `None` means success.
    pub elevate_error: Option<String>,
    /// How many times `elevate` was called.
    pub elevate_calls: usize,
    /// Reported by `is_elevated`, so tests can cover the already-elevated path.
    pub elevated: bool,
    pub hide_calls: usize,
    pub show_calls: usize,
    pub visible: bool,
}

impl Default for NullHost {
    fn default() -> Self {
        Self {
            quit_requested: false,
            animating: false,
            animate_calls: 0,
            clipboard: None,
            picked_file: None,
            save_file: None,
            opened_url: None,
            elevate_error: None,
            elevate_calls: 0,
            elevated: false,
            hide_calls: 0,
            show_calls: 0,
            visible: true,
        }
    }
}

impl Host for NullHost {
    fn request_redraw(&mut self) {}
    fn set_title(&mut self, _title: &str) {}
    fn clipboard_get(&mut self) -> Option<String> {
        self.clipboard.clone()
    }
    fn clipboard_set(&mut self, text: &str) {
        self.clipboard = Some(text.to_string());
    }
    fn open_file_dialog(&mut self) -> Option<std::path::PathBuf> {
        self.picked_file.take()
    }
    fn save_file_dialog(&mut self, _default_name: &str) -> Option<std::path::PathBuf> {
        self.save_file.take()
    }
    fn open_url(&mut self, url: &str) {
        self.opened_url = Some(url.to_string());
    }
    fn minimize(&mut self) {}
    fn toggle_maximize(&mut self) {}
    fn quit(&mut self) {
        self.quit_requested = true;
    }
    fn hide(&mut self) {
        self.hide_calls += 1;
        self.visible = false;
    }
    fn show(&mut self) {
        self.show_calls += 1;
        self.visible = true;
    }
    fn is_visible(&self) -> bool {
        self.visible
    }
    fn elevate(&mut self) -> std::result::Result<(), String> {
        self.elevate_calls += 1;
        match &self.elevate_error {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }
    fn is_elevated(&self) -> bool {
        self.elevated
    }
    fn set_animating(&mut self, on: bool) {
        self.animating = on;
        self.animate_calls += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The desktop `title_reachable` is measured against in these tests: two
    /// 1920×1080 monitors side by side.
    fn desktop() -> (i32, i32, i32, i32) {
        (0, 0, 3840, 1080)
    }

    #[test]
    fn default_size_is_taller_than_wide_and_fits_the_screen() {
        let (w, h) = default_size(1920, 1080);
        assert!(h > w, "default should be taller than wide: {w}x{h}");
        assert!(w <= DEFAULT_SIZE.0 as i32 && h <= DEFAULT_SIZE.1 as i32);
        assert_eq!(h, 800, "cap should be 100 px shorter than before");
        let (w2, h2) = default_size(1024, 768);
        assert!(h2 <= 768 - 40, "must leave room for the taskbar");
        assert!(
            h2 > w2,
            "short screens still get a taller window: {w2}x{h2}"
        );
        let (w3, h3) = default_size(400, 300);
        assert!(w3 >= 240 && h3 >= 240);
    }

    #[test]
    fn a_remembered_rect_on_a_real_screen_is_kept() {
        assert!(title_reachable(100, 100, 1100, 800, desktop()));
        // Its right edge runs past the desktop and its title bar is half above
        // the top edge — still grabbable, so still kept: a window open at the
        // top-left corner is as far as this rule goes.
        assert!(title_reachable(3200, -20, 1100, 800, desktop()));
        assert!(title_reachable(-40, 0, 1100, 800, desktop()));
    }

    #[test]
    fn a_rect_off_every_screen_falls_back() {
        // Saved on a monitor that is no longer attached (or left of the
        // desktop, as a negative-origin layout can do): nothing to grab, so
        // the platform must place the window itself.
        assert!(!title_reachable(-1200, 100, 1100, 800, desktop()));
        assert!(!title_reachable(100, -900, 1100, 800, desktop()));
        assert!(!title_reachable(100, 5000, 1100, 800, desktop()));
        assert!(!title_reachable(4000, 100, 1100, 800, desktop()));
        // Barely overlapping isn't enough to aim at and drag.
        assert!(!title_reachable(-1080, 100, 1100, 800, desktop()));
    }

    #[test]
    fn a_restore_uses_the_saved_rect_only_when_it_is_still_showable() {
        let default = (10, 20, 1100, 800);
        // Hanging off the left edge of the desktop is ordinary (a monitor to
        // the left of the primary one) and still readable.
        let saved = WindowGeometry {
            x: -40,
            y: 60,
            width: 1100,
            height: 800,
            maximized: false,
        };
        assert_eq!(
            open_at(Some(saved), desktop(), default),
            (-40, 60, 1100, 800)
        );
        // A first run has nothing saved, and neither has a session whose
        // monitor is gone: both take the backend's placement.
        assert_eq!(open_at(None, desktop(), default), default);
        let gone = WindowGeometry {
            x: -3000,
            y: 60,
            ..saved
        };
        assert_eq!(open_at(Some(gone), desktop(), default), default);
        // A maximized session still opens at the normal rect (then maximizes).
        let maxed = WindowGeometry {
            maximized: true,
            ..saved
        };
        assert_eq!(
            open_at(Some(maxed), desktop(), default),
            (-40, 60, 1100, 800)
        );
    }

    #[test]
    fn a_degenerate_rect_falls_back() {
        assert!(!title_reachable(100, 100, 0, 800, desktop()));
        assert!(!title_reachable(100, 100, 1100, 0, desktop()));
        assert!(!title_reachable(100, 100, 10, 10, desktop()));
        // No screen at all (a display server that reports nothing).
        assert!(!title_reachable(100, 100, 1100, 800, (0, 0, 0, 0)));
    }

    #[test]
    fn a_small_window_is_judged_by_its_own_extent() {
        // The 64 px grab needs are capped by the window itself, so a 200 px
        // wide window that is fully on screen is not rejected for being
        // narrower than the minimum grab width.
        assert!(title_reachable(0, 0, 64, 64, desktop()));
        assert!(title_reachable(0, 0, 100, 80, desktop()));
    }
}
