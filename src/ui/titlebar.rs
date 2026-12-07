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
const LABEL_GAP: f32 = 8.0;
const TAB_BTN: f32 = 20.0;
const TAB_BTN_GAP: f32 = 2.0;
/// Square footprint of the "new tab" + (browser-style, after the last tab)
/// and the air between it and that tab. Both scale with `scale`.
const PLUS_BTN: f32 = 24.0;
const PLUS_GAP: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleHit {
    /// Empty bar area: the platform turns this into a window drag.
    Drag,
    /// Below the bar: ordinary content, not the title bar's business.
    Client,
    Tab(usize),
    TabSave(usize),
    TabClose(usize),
    /// The + after the last tab: opens the file dialog, exactly what the
    /// status bar's Open button does.
    NewTab,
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
    pub plus: Rect,
    pub min: Rect,
    pub max: Rect,
    pub close: Rect,
}

/// Tab labels: `(name, dirty)`.
pub fn layout(fonts: &FontSystem, names: &[(String, bool)], width: f32, scale: f32) -> Layout {
    let bar_h = HEIGHT * scale;
    let size = 12.0 * scale;
    // The new-tab + keeps its own pocket before the window buttons: the tabs
    // spend everything else, but the + is the one affordance that must stay
    // one click away no matter how many tabs squeeze for it.
    let plus_w = (PLUS_BTN + PLUS_GAP) * scale;
    let avail = (width - TABS_X * scale - plus_w - 3.0 * BTN_W * scale).max(0.0);
    let ideal: Vec<f32> = names
        .iter()
        .map(|(n, dirty)| {
            fonts.measure(FontStyle::Regular, n, size)
                + (TAB_PAD_L + LABEL_GAP + TAB_BTN + TAB_PAD_R) * scale
                + if *dirty {
                    (TAB_BTN + TAB_BTN_GAP) * scale
                } else {
                    0.0
                }
        })
        .collect();
    let sum: f32 = ideal.iter().sum();
    let shrink = if sum > avail && sum > 0.0 {
        avail / sum
    } else {
        1.0
    };
    let tab_y = ((bar_h - TAB_H * scale) / 2.0).round();
    // The right edge the tabs must stay left of: the + pocket and the
    // window buttons.
    let tabs_limit = TABS_X * scale + avail;
    let mut tabs = Vec::with_capacity(names.len());
    let mut saves = Vec::with_capacity(names.len());
    let mut closes = Vec::with_capacity(names.len());
    let mut x = TABS_X * scale;
    for (i, w) in ideal.into_iter().enumerate() {
        // When tabs overflow, shrink proportionally down to a small floor so
        // they always fit before the window buttons.
        let mut w = if shrink < 1.0 {
            // Floor so the FP sum can never spill past the window buttons.
            (w * shrink).floor().max(24.0 * scale)
        } else {
            w.clamp(TAB_MIN_W * scale, TAB_MAX_W * scale)
        };
        if x + w > tabs_limit + 0.5 {
            // A bar too narrow for every tab's floor: the tabs that fit stay,
            // the rest yield their click. An invisible tab is still open and
            // still switchable (Ctrl+Tab), a tab painted over the window
            // buttons is a paint-and-drag trap. Chrome scrolls; this
            // truncates — with an already-chrome + at the end of the row.
            break;
        }
        w = w.min(tabs_limit - x);
        tabs.push(Rect::new(x, tab_y, w, TAB_H * scale));
        // Close/save squares: one button wide and the tab's full height, so a
        // finger that lands high or low still hits them (the painted mark
        // stays centred). The save button sits just left of the close × and
        // only exists for a tab with unsaved edits.
        let cs = TAB_BTN * scale;
        let close = Rect::new(x + w - TAB_PAD_R * scale - cs, tab_y, cs, TAB_H * scale);
        saves.push(if names[i].1 {
            Some(Rect::new(
                close.x - TAB_BTN_GAP * scale - cs,
                tab_y,
                cs,
                TAB_H * scale,
            ))
        } else {
            None
        });
        closes.push(close);
        x += w;
    }
    // The + parks just right of the last tab's own rect — not its close
    // button, which a 24-px squeezed tab puts flush left — browser-style;
    // when tabs are squeezed, that still lands it against the window
    // buttons' pocket. With no tabs at all it hugs the left edge.
    // Editor finding U6: clamp to the window-button pocket so + can never overlap it.
    let plus_pocket = width - 3.0 * BTN_W * scale - (PLUS_BTN + PLUS_GAP) * scale;
    let plus_x = tabs
        .last()
        .map_or(TABS_X * scale, |r| r.right() + PLUS_GAP * scale)
        .min(plus_pocket)
        .max(0.0)
        .round();
    let plus = Rect::new(plus_x, tab_y, PLUS_BTN * scale, TAB_H * scale);
    Layout {
        bar: Rect::new(0.0, 0.0, width, bar_h),
        tabs,
        saves,
        closes,
        plus,
        min: Rect::new(width - 3.0 * BTN_W * scale, 0.0, BTN_W * scale, bar_h),
        max: Rect::new(width - 2.0 * BTN_W * scale, 0.0, BTN_W * scale, bar_h),
        close: Rect::new(width - BTN_W * scale, 0.0, BTN_W * scale, bar_h),
    }
}

/// Truncate `text` to `max_w` with an ellipsis.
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

/// Paint the bar. `hover` drives subtle button/tab highlighting.
pub fn paint(
    canvas: &mut Canvas,
    fonts: &FontSystem,
    theme: &Theme,
    lay: &Layout,
    names: &[(String, bool)],
    active: usize,
    hover: Option<TitleHit>,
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
    for (i, (name, _)) in names.iter().enumerate().take(lay.tabs.len()) {
        let r = lay.tabs[i];
        let is_active = i == active;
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
        let first_button = lay.saves[i].map_or(lay.closes[i].x, |sr| sr.x);
        let label_right = first_button - LABEL_GAP * scale;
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
        if let Some(sr) = lay.saves[i] {
            paint_save_icon(
                canvas,
                sr,
                theme,
                if is_active { theme.fg } else { theme.muted },
                matches!(hover, Some(TitleHit::TabSave(j)) if j == i),
                scale,
            );
        }
        // The tab's × is the same two-bar cross the window's close button
        // draws: the "×" glyph sits high and slightly right in Liberation, so
        // the tab × and the window × did not read as one row of chrome.
        let close_hover = matches!(hover, Some(TitleHit::TabClose(j)) if j == i);
        if close_hover {
            button_wash(canvas, lay.closes[i], theme);
        }
        paint_x(
            canvas,
            lay.closes[i],
            8.0 * scale,
            scale.max(1.0).round(),
            if close_hover { theme.fg } else { theme.muted },
        );
    }

    // The new-tab +: two rect-drawn bars, the same font-independent chrome
    // grammar as the window buttons it shares the row with.
    let plus_hover = hover == Some(TitleHit::NewTab);
    if plus_hover {
        button_wash(canvas, lay.plus, theme);
    }
    {
        let color = if plus_hover { theme.fg } else { theme.muted };
        let t = scale.max(1.0).round();
        let (cx, cy) = (lay.plus.x + lay.plus.w / 2.0, lay.plus.y + lay.plus.h / 2.0);
        // Horizontal arm first, then the vertical one through the middle.
        canvas.fill_rect(
            Rect::new(
                (cx - 6.0 * scale).round(),
                (cy - t / 2.0).round(),
                12.0 * scale,
                t,
            ),
            color,
        );
        canvas.fill_rect(
            Rect::new(
                (cx - t / 2.0).round(),
                (cy - 6.0 * scale).round(),
                t,
                12.0 * scale,
            ),
            color,
        );
    }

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
    canvas.set_clip(None);
}

/// The faint pill a tab button wears under the pointer — the save icon's
/// hover, reused by the close × so the two buttons answer alike.
fn button_wash(canvas: &mut Canvas, r: Rect, theme: &Theme) {
    let scale = (r.h / TAB_H).max(1.0).round();
    canvas.fill_rounded_rect(
        r,
        4.0 * scale,
        Color::rgba(theme.rule.r, theme.rule.g, theme.rule.b, 90),
    );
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

/// Paint the floppy-disk "save" affordance inside the square `r`.
///
/// Drawn from rects rather than a glyph: Liberation has no floppy/tray
/// codepoint (checked — no U+1F4BE, U+1F4E5, U+1F5AB), and the window
/// buttons already take this font-independent approach.
fn paint_save_icon(
    canvas: &mut Canvas,
    r: Rect,
    theme: &Theme,
    color: Color,
    hover: bool,
    scale: f32,
) {
    if hover {
        button_wash(canvas, r, theme);
    }
    let t = scale.max(1.0).round();
    let s = 10.0 * scale;
    let x = (r.x + (r.w - s) / 2.0).round();
    let y = (r.y + (r.h - s) / 2.0).round();
    // Body outline (the floppy shell).
    canvas.fill_rect(Rect::new(x, y, s, t), color);
    canvas.fill_rect(Rect::new(x, y + s - t, s, t), color);
    canvas.fill_rect(Rect::new(x, y, t, s), color);
    canvas.fill_rect(Rect::new(x + s - t, y, t, s), color);
    // Shutter: the solid metal slider at the top centre.
    canvas.fill_rect(Rect::new(x + s * 0.30, y + t, s * 0.40, s * 0.32), color);
    // Label: an outlined plate across the bottom.
    let (lx, lw) = (x + s * 0.22, s * 0.56);
    let (ly, lh) = (y + s * 0.58, s * 0.30);
    canvas.fill_rect(Rect::new(lx, ly, lw, t), color);
    canvas.fill_rect(Rect::new(lx, ly + lh - t, lw, t), color);
    canvas.fill_rect(Rect::new(lx, ly, t, lh), color);
    canvas.fill_rect(Rect::new(lx + lw - t, ly, t, lh), color);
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
    // The + answers before the tabs: it parks after the last tab, so it can
    // never overlap one, but asserting the order keeps it that way.
    if lay.plus.contains(p) {
        return TitleHit::NewTab;
    }
    for (i, r) in lay.closes.iter().enumerate().rev() {
        if r.contains(p) {
            return TitleHit::TabClose(i);
        }
    }
    for (i, r) in lay.saves.iter().enumerate().rev() {
        if r.is_some_and(|r| r.contains(p)) {
            return TitleHit::TabSave(i);
        }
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
    fn tabs_and_buttons_hit_test() {
        let fonts = FontSystem::load_embedded();
        let names = vec![("a.md".to_string(), false), ("b.json".to_string(), true)];
        let lay = layout(&fonts, &names, 800.0, 1.0);
        assert_eq!(lay.tabs.len(), 2);
        // Inside first tab, away from its close button.
        let hit = hit_test(&lay, lay.tabs[0].x + 4.0, lay.tabs[0].y + 4.0);
        assert_eq!(hit, TitleHit::Tab(0));
        // Close button of the second tab.
        let hit = hit_test(&lay, lay.closes[1].x + 2.0, lay.closes[1].y + 2.0);
        assert_eq!(hit, TitleHit::TabClose(1));
        // Only the dirty tab (index 1) carries a save button, left of its ×.
        assert!(lay.saves[0].is_none(), "clean tab has no save button");
        let save = lay.saves[1].expect("dirty tab has a save button");
        assert!(save.right() <= lay.closes[1].x + 0.5, "save sits left of ×");
        assert_eq!(
            hit_test(&lay, save.x + 2.0, save.y + 2.0),
            TitleHit::TabSave(1)
        );
        // Window buttons at the right edge.
        assert_eq!(hit_test(&lay, lay.close.x + 10.0, 10.0), TitleHit::Close);
        assert_eq!(hit_test(&lay, lay.max.x + 10.0, 10.0), TitleHit::Maximize);
        assert_eq!(hit_test(&lay, lay.min.x + 10.0, 10.0), TitleHit::Minimize);
        // Empty bar area drags the window; below the bar is plain content.
        // (x=4 sits in the left padding before the first tab, which now
        // starts at the edge since the wordmark is gone.)
        assert_eq!(hit_test(&lay, 4.0, 4.0), TitleHit::Drag);
        assert_eq!(
            hit_test(&lay, 60.0, lay.bar.bottom() + 4.0),
            TitleHit::Client
        );
    }

    #[test]
    fn a_dirty_tab_makes_room_for_its_name_and_both_buttons() {
        // The report: the floppy sat on top of the file name (the label's
        // "reserve" was a guess, and the ideal width ignored the button).
        let fonts = FontSystem::load_embedded();
        let names = vec![
            ("sample.md".to_string(), true),
            ("sample.md".to_string(), false),
        ];
        let lay = layout(&fonts, &names, 900.0, 1.0);
        let text = fonts.measure(FontStyle::Regular, "sample.md", 12.0);
        let save = lay.saves[0].expect("dirty tab");
        assert!(
            save.x - (lay.tabs[0].x + TAB_PAD_L) >= text + LABEL_GAP - 0.5,
            "the floppy leaves no gap after the whole name"
        );
        assert!(
            save.right() + TAB_BTN_GAP <= lay.closes[0].x + 0.5,
            "the floppy and the × overlap"
        );
        assert!(
            (lay.closes[0].right() - (lay.tabs[0].right() - TAB_PAD_R)).abs() <= 0.5,
            "the × is flush with the tab's right padding"
        );
        assert_eq!(save.h, lay.tabs[0].h, "the button is the tab's full height");
        // Only the extra button separates a dirty tab from a clean one.
        assert!(
            (lay.tabs[0].w - lay.tabs[1].w - (TAB_BTN + TAB_BTN_GAP)).abs() <= 0.5,
            "a dirty tab is one button wider: {} vs {}",
            lay.tabs[0].w,
            lay.tabs[1].w
        );
    }

    #[test]
    fn the_plus_opens_from_the_row_of_tabs() {
        let fonts = FontSystem::load_embedded();
        let names = vec![("a.md".to_string(), false), ("b.json".to_string(), true)];
        let lay = layout(&fonts, &names, 800.0, 1.0);
        // Browser-style: one pocket of air right of the last tab. The +
        // rounds to the pixel and the tab's right edge is fractional, so the
        // pocket holds to half a pixel either way.
        assert!(
            (lay.plus.x - (lay.tabs.last().unwrap().right() + PLUS_GAP)).abs() <= 0.5,
            "the + sits just right of the last tab: {} vs {}",
            lay.plus.x,
            lay.tabs.last().unwrap().right()
        );
        assert!(
            lay.plus.right() <= lay.min.x + 0.5,
            "the + stays off the window buttons"
        );
        assert_eq!(
            hit_test(&lay, lay.plus.x + 3.0, lay.plus.y + 3.0),
            TitleHit::NewTab
        );
        // No tabs at all: the + hugs the left edge and still hits.
        let lay = layout(&fonts, &[], 800.0, 1.0);
        assert_eq!(lay.plus.x, TABS_X);
        assert_eq!(
            hit_test(&lay, lay.plus.x + 3.0, lay.plus.y + 3.0),
            TitleHit::NewTab
        );
    }

    #[test]
    fn a_narrow_bar_truncates_tabs_rather_than_painting_over_buttons() {
        // Small window, maximally many tabs: even the 24-px floor cannot fit
        // all of them, so the tabs that fit stay and the rest yield their
        // click — nothing spills onto the + or the window buttons.
        let fonts = FontSystem::load_embedded();
        let names: Vec<(String, bool)> = (0..12)
            .map(|i| (format!("file-{i}-with-a-long-name.md"), i % 2 == 0))
            .collect();
        let lay = layout(&fonts, &names, 300.0, 1.0);
        assert!(
            lay.tabs.len() < names.len(),
            "this bar is too narrow for all 12 floors"
        );
        // Every rect the layout emits sits inside the bar and left of the
        // window buttons, and the per-tab button vecs follow the truncation.
        assert!(
            lay.plus.right() <= lay.min.x + 0.5,
            "the + reaches the buttons"
        );
        for (i, r) in lay.tabs.iter().enumerate() {
            assert!(r.right() <= lay.plus.x + 0.5, "tab {i} reaches the +");
            assert!(lay.closes[i] == *r || lay.closes[i].right() <= r.right() + 0.5);
        }
        assert_eq!(lay.closes.len(), lay.tabs.len());
    }

    #[test]
    fn many_tabs_shrink_to_fit() {
        let fonts = FontSystem::load_embedded();
        let names: Vec<(String, bool)> = (0..12)
            .map(|i| (format!("file-{i}-with-a-long-name.md"), false))
            .collect();
        let lay = layout(&fonts, &names, 800.0, 1.0);
        let rightmost = lay.tabs.last().unwrap().right();
        let buttons_left = 800.0 - 3.0 * BTN_W;
        assert!(
            rightmost <= buttons_left,
            "tabs overflow into window buttons: {rightmost} > {buttons_left}"
        );
        assert!(lay.tabs[0].w >= 24.0);
    }
}
