// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.
/// Modifier keys held during a key or mouse event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    ModifierCtrl,
    ModifierAlt,
    ModifierShift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Where and how big the window is, in physical px, plus whether it is
/// maximized. The platform owns all of it (the OS moves and maximizes the
/// window); the app only *remembers* it, so the next session can reopen exactly
/// where this one was left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowGeometry {
    /// Client-area origin in screen coordinates.
    pub x: i32,
    pub y: i32,
    /// Client size (the canvas), physical px.
    pub width: u32,
    pub height: u32,
    /// Maximized *now*. A maximized window's rect is not where it goes back to,
    /// so the app keeps the last non-maximized one alongside this.
    pub maximized: bool,
}

/// Mouse cursor shapes the app can ask for (I-beam over text, hand over
/// clickable things). Platforms map these to their system cursors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Arrow,
    IBeam,
    Hand,
}

/// Platform-neutral events delivered by `platform::run`.
///
/// The vocabulary is the *union* of what the hosts can produce, and a variant
/// exists only where a host can produce it — the backends differ (only Windows
/// has pointer touch, only Windows and macOS receive a file from the host
/// window, only Windows hears about the OS theme flipping, and only Windows and
/// X11 run a sub-heartbeat frame clock). Gating the variant says that at compile
/// time: the app's exhaustive match then carries no handler for an event the
/// host cannot emit, and a platform that grows the capability opts in here and
/// in the match, in one place each.
///
/// `test` is in every gate so the tests that drive platform-shaped input keep
/// running on every host, not just the one that can produce it.
/// Commands from the system tray icon. Only Windows has a tray backend today;
/// the variant is test-visible everywhere so app behaviour stays verifiable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Pause,
    Quit,
}

#[derive(Clone, Debug)]
pub enum Event {
    Resized {
        width: usize,
        height: usize,
        scale: f32,
    },
    KeyDown {
        key: Key,
        mods: Modifiers,
    },
    /// Key release. Needed for held-modifier gestures (Ctrl-to-freeze, Shift+click).
    KeyUp {
        key: Key,
        mods: Modifiers,
    },
    /// Text input (after IME/layout), distinct from KeyDown.
    Text(String),
    MouseDown {
        x: f32,
        y: f32,
        button: MouseButton,
    },
    MouseUp {
        x: f32,
        y: f32,
        button: MouseButton,
    },
    MouseMove {
        x: f32,
        y: f32,
    },
    /// The pointer left the window: clear hover freezes and hover highlights immediately.
    MouseLeave,
    /// A scroll step in physical px. `precise` separates its two very
    /// different arrivals: **false** is a *discrete* wheel notch or tilt —
    /// coarse by nature, so the app may glide to the new position instead of
    /// jumping; **true** is a precision-touchpad delta (macOS's
    /// `hasPreciseScrollingDeltas`, with the pad's own phase bits riding
    /// along): it is applied the instant it lands and never accumulates a
    /// glide, because the pad reports its own momentum after the lift and an
    /// app-side glide would double it.
    Scroll {
        dx: f32,
        dy: f32,
        /// Precision-touchpad semantics (see above) versus a discrete wheel.
        precise: bool,
    },
    /// Continuous manipulation: a finger (or pen) dragging the content. This
    /// tracks the input exactly — a glide in the way of a finger reads as lag
    /// — and on release hands over to [`Event::PanEnd`].
    ///
    /// `x`/`y` carry the contact's own position (client px): a gesture is
    /// located at the finger, not at wherever a mouse last roamed, and the
    /// app uses it to decide which pane the gesture belongs to.
    #[cfg(any(target_os = "windows", test))]
    Pan {
        dx: f32,
        dy: f32,
        /// Finger position, client px. Optional: synthesized pans in tests
        /// may omit it.
        x: f32,
        y: f32,
    },
    /// The finger came up, with its velocity across the last ~100 ms in client
    /// px/ms. A quick flick coasts from there; a release after the finger held
    /// still reports ~0 and stops dead.
    #[cfg(any(target_os = "windows", test))]
    PanEnd {
        vx: f32,
        vy: f32,
    },
    /// A file opened by the host: drag-and-drop (anywhere on the window) or a
    /// macOS open-file message. The app opens it as a tab.
    #[cfg(any(target_os = "windows", target_os = "macos", test))]
    FileOpen(std::path::PathBuf),
    /// Periodic host heartbeat (e.g. Win32 WM_TIMER) for drag auto-scroll.
    Tick,
    /// One animation frame, while the app has asked the host for them
    /// (`Host::set_animating`): the heartbeat is far too slow to look smooth,
    /// so the platform runs a faster clock for as long as something is moving.
    /// AppKit has no such clock here, and the app steps its animations from
    /// the heartbeat instead — see the default `Host::set_animating`.
    #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos")), test))]
    Frame,
    /// The OS light/dark preference changed (e.g. WM_SETTINGCHANGE).
    #[cfg(any(target_os = "windows", test))]
    ThemeChanged {
        dark: bool,
    },
    /// The window moved, resized, or was maximized/restored. Sent on every such
    /// change, including the ones the OS makes on its own (a drag of the title
    /// bar, a maximize by the WM).
    WindowGeometry(WindowGeometry),
    /// A tray icon was clicked or one of its menu items was chosen.
    #[cfg(any(target_os = "windows", test))]
    TrayAction(TrayAction),
    /// OS shutdown / explicit "Quit Manager". Unlike [`Event::CloseRequested`]
    /// this must exit, not hide to the tray.
    QuitRequested,
    CloseRequested,
}
