// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.
//! Custom title bar: one small tab per open file, plus window buttons.
//! All painting is portable; the platform layer only maps `TitleHit::Drag`
//! to native window dragging (and the OS resize borders).

use crate::{
    gfx::{
        canvas::{Canvas, TextSpec},
        color::Color,
        font::{FontStyle, FontSystem},
        geom::Rect,
    },
    layout::theme::Theme,
};

/// Title bar height in logical px.
pub const HEIGHT: f32 = 34.0;
/// Width of one window button (minimize / maximize / close), logical px.
const BTN_W: f32 = 44.0;
const SEARCH_W: f32 = 140.0;
const SEARCH_GAP: f32 = 8.0;
const TAB_H: f32 = 24.0;
const TAB_MAX_W: f32 = 180.0;
const TAB_MIN_W: f32 = 56.0;
/// Left edge of the first tab: no wordmark, so tabs start at the padding.
const TABS_X: f32 = 12.0;
/// The tab's own chrome, in logical px. A tab is `name  save  ×`, so its
/// width is the label's inset, the label, the air before the buttons, and the
/// buttons — the save square only counts while it is there.
const TAB_PAD_L: f32 = 10.0;
const TAB_PAD_R: f32 = 4.0;
/// Square footprint of the "new tab" + (browser-style, after the last tab)
/// and the air between it and that tab. Both scale with `scale`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleHit {
    /// Empty bar area: the platform turns this into a window drag.
    Drag,
    /// Below the bar: ordinary content, not the title bar's business.
    Client,
    Tab(usize),
    TabSave(usize),
    TabClose(usize),
    /// The filter box on the right side of the bar.
    Search,
    /// Relaunch with administrator privileges (UAC shield).
    Shield,
    Minimize,
    Maximize,
    Close,
}

/// Where everything sits (physical px), shared by paint and hit testing.
pub struct Layout {
    pub bar: Rect,
    pub tabs: Vec<Rect>,
    /// Save button per tab: `Some` only while that tab has unsaved edits.
    pub saves: Vec<Option<Rect>>,
    pub closes: Vec<Rect>,
    /// The + that opens a file in a new tab.
    pub search: Rect,
    /// Elevation (UAC shield) button, left of the window controls.
    pub shield: Rect,
    pub min: Rect,
    pub max: Rect,
    pub close: Rect,
}

/// Tab labels: `(name, dirty)`.
pub fn layout(fonts: &FontSystem, names: &[(String, bool)], width: f32, scale: f32) -> Layout {
    let bar_h = HEIGHT * scale;
    let size = 12.0 * scale;
    let cluster_x = width - 4.0 * BTN_W * scale;
    let search_w = (SEARCH_W * scale).min((width * 0.24).max(56.0));
    let search_x = (cluster_x - SEARCH_GAP * scale - search_w).max(0.0);
    let search = Rect::new(
        search_x,
        ((bar_h - 22.0 * scale) / 2.0).round(),
        search_w,
        22.0 * scale,
    );
    let right = (search_x - SEARCH_GAP * scale).max(TABS_X * scale);
    let avail = (right - TABS_X * scale).max(0.0);
    let ideal: Vec<f32> = names
        .iter()
        .map(|(name, _)| {
            fonts.measure(FontStyle::Regular, name, size) + (TAB_PAD_L + TAB_PAD_R) * scale
        })
        .collect();
    let sum: f32 = ideal.iter().sum();
    let shrink = if sum > avail && sum > 0.0 {
        avail / sum
    } else {
        1.0
    };
    let tab_y = ((bar_h - TAB_H * scale) / 2.0).round();
    let mut tabs = Vec::with_capacity(names.len());
    let mut x = TABS_X * scale;
    for w in ideal {
        let mut w = if shrink < 1.0 {
            (w * shrink).floor().max(24.0 * scale)
        } else {
            w.clamp(TAB_MIN_W * scale, TAB_MAX_W * scale)
        };
        if x + w > right + 0.5 {
            break;
        }
        w = w.min(right - x);
        tabs.push(Rect::new(x, tab_y, w, TAB_H * scale));
        x += w;
    }
    Layout {
        bar: Rect::new(0.0, 0.0, width, bar_h),
        tabs,
        saves: Vec::new(),
        closes: Vec::new(),
        search,
        shield: Rect::new(width - 4.0 * BTN_W * scale, 0.0, BTN_W * scale, bar_h),
        min: Rect::new(width - 3.0 * BTN_W * scale, 0.0, BTN_W * scale, bar_h),
        max: Rect::new(width - 2.0 * BTN_W * scale, 0.0, BTN_W * scale, bar_h),
        close: Rect::new(width - BTN_W * scale, 0.0, BTN_W * scale, bar_h),
    }
}

/// Truncate `text` to `max_w` with an ellipsis.
fn self_margin(scale: f32) -> f32 {
    scale
}

fn ellipsize(fonts: &FontSystem, text: &str, max_w: f32, size: f32) -> String {
    if fonts.measure(FontStyle::Regular, text, size) <= max_w {
        return text.to_string();
    }
    let mut s: String = text.to_string();
    while !s.is_empty() && fonts.measure(FontStyle::Regular, &s, size) > max_w {
        s.pop();
    }
    let mut s = s.trim_end().to_string();
    s.push('…');
    s
}

pub struct TabsSpec<'a> {
    pub names: &'a [(String, bool)],
    pub active: usize,
}

pub struct SearchSpec<'a> {
    pub text: &'a str,
    pub focused: bool,
    /// Headless renders must not consult OS emoji fonts (golden determinism).
    pub headless: bool,
    /// Opt in to the real emoji on a headless render (README screenshots), so
    /// they match the live window. Golden renders leave this off.
    pub native_shield: bool,
}

/// Paint the bar. `hover` drives subtle button/tab highlighting.
pub fn paint(
    canvas: &mut Canvas,
    fonts: &FontSystem,
    theme: &Theme,
    lay: &Layout,
    tabs: &TabsSpec<'_>,
    hover: Option<TitleHit>,
    search: &SearchSpec<'_>,
) {
    let scale = lay.bar.h / HEIGHT;
    let size = 12.0 * scale;
    canvas.set_clip(Some(lay.bar));
    canvas.fill_rect(lay.bar, theme.code_bg);
    let rule_h = scale.max(1.0).round();
    canvas.fill_rect(
        Rect::new(0.0, lay.bar.bottom() - rule_h, lay.bar.w, rule_h),
        theme.rule,
    );
    let m = fonts.metrics(FontStyle::Regular, size);
    // The old text-drawn × kept this for glyph baselines; the rect-drawn
    // buttons no longer need it, and neither do the tab labels (they use
    // bar_baseline).
    let bar_baseline = |r: Rect| (r.y + (r.h - m.height()) / 2.0 + m.ascent).round();

    // A bar too narrow for every tab's floor truncates the layout (see
    // `layout`), so paint only the tabs it emitted — a narrowed window must
    // hide the overflow, not panic over a rect that was never built.
    for (i, (name, _)) in tabs.names.iter().enumerate().take(lay.tabs.len()) {
        let r = lay.tabs[i];
        let is_active = i == tabs.active;
        let hovered = matches!(hover, Some(TitleHit::Tab(j)) if j == i);
        if is_active {
            canvas.fill_rounded_rect(r, 6.0 * scale, theme.bg);
            canvas.fill_rect(
                Rect::new(r.x, r.bottom() - 2.0 * scale, r.w, 2.0 * scale),
                theme.accent,
            );
        } else if hovered {
            canvas.fill_rounded_rect(
                r,
                6.0 * scale,
                Color::rgba(theme.rule.r, theme.rule.g, theme.rule.b, 90),
            );
        }
        // No dirty dot any more: the save button below is the edited marker.
        // The label gets exactly the room left of the first button, less the
        // air that keeps an ellipsis from touching it — never a guessed
        // reserve that let a long name run under the floppy.
        let label_right = r.right() - TAB_PAD_R * scale;
        let label = ellipsize(
            fonts,
            name,
            (label_right - (r.x + TAB_PAD_L * scale)).max(0.0),
            size,
        );
        canvas.draw_text(
            fonts,
            &label,
            r.x + TAB_PAD_L * scale,
            bar_baseline(r),
            TextSpec {
                size,
                style: FontStyle::Regular,
                color: if is_active { theme.fg } else { theme.muted },
            },
        );
    }

    // The filter lives in the title bar, close to the window buttons.
    let search_hover = hover == Some(TitleHit::Search);
    canvas.fill_rounded_rect(
        lay.search,
        6.0 * scale,
        if search_hover {
            theme.code_bg
        } else {
            theme.bg
        },
    );
    canvas.fill_rect(
        Rect::new(
            lay.search.x,
            lay.search.bottom() - scale.max(1.0),
            lay.search.w,
            scale.max(1.0),
        ),
        if search.focused {
            theme.accent
        } else {
            theme.rule
        },
    );
    let shown = if search.text.is_empty() && search.focused {
        "▌ filter  /".to_owned()
    } else if search.text.is_empty() {
        "filter  /".to_owned()
    } else if search.focused {
        format!("{}▌", search.text)
    } else {
        search.text.to_owned()
    };
    canvas.draw_text(
        fonts,
        &ellipsize(fonts, &shown, lay.search.w - 16.0 * scale, size),
        lay.search.x + 8.0 * self_margin(scale),
        (lay.search.y + (lay.search.h - m.height()) / 2.0 + m.ascent).round(),
        TextSpec {
            size,
            style: FontStyle::Regular,
            color: if search.text.is_empty() {
                theme.muted
            } else {
                theme.fg
            },
        },
    );

    // Window buttons: shapes drawn with rects (font-independent), × as a glyph.
    let hover_fill = Color::rgba(theme.fg.r, theme.fg.g, theme.fg.b, 26);
    if hover == Some(TitleHit::Minimize) {
        canvas.fill_rect(lay.min, hover_fill);
    }
    if hover == Some(TitleHit::Maximize) {
        canvas.fill_rect(lay.max, hover_fill);
    }
    if hover == Some(TitleHit::Close) {
        canvas.fill_rect(
            lay.close,
            Color::rgba(theme.error.r, theme.error.g, theme.error.b, 200),
        );
    }
    if hover == Some(TitleHit::Shield) {
        canvas.fill_rect(lay.shield, hover_fill);
    }
    let cy = lay.bar.h / 2.0;
    let t = scale.max(1.0).round();
    // minimize: horizontal dash
    canvas.fill_rect(
        Rect::new(lay.min.x + 16.0 * scale, cy, 11.0 * scale, t),
        theme.fg,
    );
    // maximize: square outline
    let s = 10.0 * scale;
    let (mx, my) = (lay.max.x + lay.max.w / 2.0 - s / 2.0, cy - s / 2.0);
    canvas.fill_rect(Rect::new(mx, my, s, t), theme.fg);
    canvas.fill_rect(Rect::new(mx, my + s - t, s, t), theme.fg);
    canvas.fill_rect(Rect::new(mx, my, t, s), theme.fg);
    canvas.fill_rect(Rect::new(mx + s - t, my, t, s), theme.fg);
    // close: × drawn from bars, like the dash and square above — the text
    // pipeline's "×" glyph is stroked thinner and sits off-centre (Liberation
    // puts it high and slightly right), so the three buttons did not read as
    // one row of chrome. `paint_x` is shared with the tab close.
    let close_color = if hover == Some(TitleHit::Close) {
        Color::hex(0xFFFFFF)
    } else {
        theme.fg
    };
    paint_x(canvas, lay.close, 10.0 * scale, t, close_color);
    // Admin button. Colour emoji come from the OS font on Windows; headless
    // renders and other OSes use the deterministic bar-drawn shield so golden
    // images never depend on which fonts the machine has installed.
    let shield_color = if hover == Some(TitleHit::Shield) {
        theme.accent
    } else {
        theme.fg
    };
    let bar_shield = (search.headless && !search.native_shield) || !cfg!(target_os = "windows");
    if bar_shield {
        let sx = lay.shield.x + lay.shield.w / 2.0;
        for i in 0..8 {
            let w = if i < 4 {
                12.0 * scale
            } else {
                (12.0 - (i - 3) as f32 * 3.0).max(1.0) * scale
            };
            canvas.fill_rect(
                Rect::new(
                    sx - w / 2.0,
                    cy - 8.0 * scale + i as f32 * 2.0 * scale,
                    w,
                    2.0 * scale,
                ),
                shield_color,
            );
        }
    } else {
        let glyph = "🛡️";
        let size = 15.0 * scale;
        let width = fonts.measure(FontStyle::Regular, glyph, size);
        canvas.draw_text(
            fonts,
            glyph,
            lay.shield.x + (lay.shield.w - width) / 2.0,
            cy + 6.0 * scale,
            TextSpec {
                size,
                style: FontStyle::Regular,
                color: shield_color,
            },
        );
    }
    canvas.set_clip(None);
}

/// Two crossed bars, `s` wide and `t` thick, centred in `r` — the same
/// font-independent × the window buttons and the tab close share.
fn paint_x(canvas: &mut Canvas, r: Rect, s: f32, t: f32, color: Color) {
    let (x0, y0) = (
        (r.x + (r.w - s) / 2.0).round(),
        (r.y + (r.h - s) / 2.0).round(),
    );
    for (ax, ay, bx, by) in [(x0, y0, x0 + s, y0 + s), (x0, y0 + s, x0 + s, y0)] {
        let steps = (s / t).ceil().max(1.0) as i32;
        for k in 0..=steps {
            let f = k as f32 / steps as f32;
            let px = (ax + (bx - ax) * f).round();
            let py = (ay + (by - ay) * f).round();
            canvas.fill_rect(Rect::new(px, py, t, t), color);
        }
    }
}

/// What a point in the window (client space) hits. Points below the bar
/// return `Client`; callers usually only ask about in-bar points.
pub fn hit_test(lay: &Layout, x: f32, y: f32) -> TitleHit {
    let p = crate::gfx::geom::Point { x, y };
    if !lay.bar.contains(p) {
        return TitleHit::Client;
    }
    if lay.close.contains(p) {
        return TitleHit::Close;
    }
    if lay.max.contains(p) {
        return TitleHit::Maximize;
    }
    if lay.min.contains(p) {
        return TitleHit::Minimize;
    }
    if lay.shield.contains(p) {
        return TitleHit::Shield;
    }
    // Tabs are switch-only: no close buttons and no new-tab plus.
    if lay.search.contains(p) {
        return TitleHit::Search;
    }
    for (i, r) in lay.tabs.iter().enumerate().rev() {
        if r.contains(p) {
            return TitleHit::Tab(i);
        }
    }
    TitleHit::Drag
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_are_switch_only_and_never_overlap_window_buttons() {
        let fonts = FontSystem::load_embedded();
        let names: Vec<(String, bool)> = ["Processes", "Performance", "Connections"]
            .iter()
            .map(|n| (n.to_string(), false))
            .collect();
        for width in [300.0, 500.0, 900.0, 1400.0] {
            let lay = layout(&fonts, &names, width, 1.0);
            for tab in &lay.tabs {
                assert!(
                    tab.right() <= lay.shield.x + 0.5,
                    "tab overlaps window buttons"
                );
                let hit = hit_test(&lay, tab.x + 4.0, tab.y + 4.0);
                assert!(
                    matches!(hit, TitleHit::Tab(_)),
                    "tab is not clickable: {hit:?}"
                );
            }
            // The tab row has no close or new-tab affordances.
            assert!(lay.closes.is_empty());
            assert!(lay.saves.is_empty());
            assert!(lay.search.w > 0.0);
        }
    }

    #[test]
    fn window_buttons_win_over_tabs() {
        let fonts = FontSystem::load_embedded();
        let names = vec![("Processes".to_string(), false)];
        let lay = layout(&fonts, &names, 900.0, 1.0);
        assert_eq!(
            hit_test(&lay, lay.close.x + 2.0, lay.close.y + 2.0),
            TitleHit::Close
        );
        assert_eq!(
            hit_test(&lay, lay.max.x + 2.0, lay.max.y + 2.0),
            TitleHit::Maximize
        );
        assert_eq!(
            hit_test(&lay, lay.min.x + 2.0, lay.min.y + 2.0),
            TitleHit::Minimize
        );
        assert_eq!(
            hit_test(&lay, lay.shield.x + 2.0, lay.shield.y + 2.0),
            TitleHit::Shield
        );
    }

    #[test]
    fn shield_sits_left_of_the_window_buttons_and_before_the_filter() {
        let fonts = FontSystem::load_embedded();
        let names: Vec<(String, bool)> = ["Processes", "Performance"]
            .iter()
            .map(|n| (n.to_string(), false))
            .collect();
        for width in [640.0, 900.0, 1280.0] {
            let lay = layout(&fonts, &names, width, 1.0);
            assert!(lay.shield.right() <= lay.min.x + 0.5);
            assert!(lay.search.right() <= lay.shield.x + 0.5);
            assert_eq!(
                hit_test(&lay, lay.shield.x + 2.0, lay.shield.y + 2.0),
                TitleHit::Shield
            );
        }
    }
}
