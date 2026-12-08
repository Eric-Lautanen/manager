//! Shared popup and table chrome. Every panel in manager uses the same header,
//! section captions, key badges, switches, cards and graphs so the surfaces read
//! as one app. Everything here is immediate-mode and uses only canvas rects,
//! segments and text, so it costs nothing beyond what is drawn.

use crate::gfx::canvas::{Canvas, TextSpec};
use crate::gfx::color::Color;
use crate::gfx::font::{FontStyle, FontSystem};
use crate::gfx::geom::Rect;
use crate::layout::theme::Theme;

/// Height of the title strip of a panel, in unscaled pixels. The close button
/// sits in this strip, so hit regions and painting must agree on it.
pub const HEADER_H: f32 = 34.0;

/// Everything a graph card needs to plot one series. `ceiling` is the value at
/// the top of the plot; `top_label` is drawn beside it.
pub struct Series<'a> {
    pub values: &'a [f32],
    pub ceiling: f32,
    pub color: Color,
    pub top_label: &'a str,
}

pub struct Painter<'a> {
    pub canvas: &'a mut Canvas,
    pub fonts: &'a FontSystem,
    pub theme: &'a Theme,
    pub scale: f32,
}

impl Painter<'_> {
    pub fn text(&mut self, text: &str, x: f32, y: f32, size: f32, bold: bool, color: Color) {
        self.canvas.draw_text(
            self.fonts,
            text,
            x,
            y,
            TextSpec {
                size: size * self.scale,
                style: if bold {
                    FontStyle::Bold
                } else {
                    FontStyle::Regular
                },
                color,
            },
        );
    }

    pub fn measure(&self, text: &str, size: f32, bold: bool) -> f32 {
        self.fonts.measure(
            if bold {
                FontStyle::Bold
            } else {
                FontStyle::Regular
            },
            text,
            size * self.scale,
        )
    }

    /// Rounded panel, accent rule, bold title and a separator. Returns the y at
    /// which content starts.
    pub fn panel(&mut self, r: Rect, title: &str) -> f32 {
        let s = self.scale;
        self.canvas
            .fill_rounded_rect(r, 8.0 * s, self.theme.code_bg);
        self.canvas.fill_rect(
            Rect::new(r.x + 8.0 * s, r.y, r.w - 16.0 * s, 2.0 * s),
            self.theme.accent,
        );
        self.text(
            title,
            r.x + 14.0 * s,
            r.y + 23.0 * s,
            12.0,
            true,
            self.theme.fg,
        );
        self.canvas.fill_rect(
            Rect::new(r.x, r.y + HEADER_H * s, r.w, 1.0 * s),
            self.theme.rule,
        );
        r.y + HEADER_H * s + 1.0 * s
    }

    /// Uppercase section caption with a trailing hairline. Returns the next y.
    pub fn section(&mut self, x: f32, right: f32, y: f32, label: &str) -> f32 {
        let s = self.scale;
        let w = self.measure(label, 10.0, true);
        self.text(label, x, y, 10.0, true, self.theme.muted);
        if x + w + 8.0 * s < right {
            self.canvas.fill_rect(
                Rect::new(
                    x + w + 8.0 * s,
                    y - 4.0 * s,
                    right - x - w - 8.0 * s,
                    1.0 * s,
                ),
                self.theme.rule,
            );
        }
        y + 20.0 * s
    }

    /// Rounded key badge. Returns its width.
    pub fn key_badge(&mut self, key: &str, x: f32, y: f32) -> f32 {
        let s = self.scale;
        let w = self.measure(key, 10.0, true) + 14.0 * s;
        self.canvas
            .fill_rounded_rect(Rect::new(x, y, w, 19.0 * s), 4.0 * s, self.theme.sel);
        self.text(key, x + 7.0 * s, y + 13.5 * s, 10.0, true, self.theme.fg);
        w
    }

    /// An on/off switch with a sliding knob.
    pub fn toggle(&mut self, x: f32, y: f32, on: bool) {
        let s = self.scale;
        let (w, h) = (32.0 * s, 18.0 * s);
        self.canvas.fill_rounded_rect(
            Rect::new(x, y, w, h),
            h / 2.0,
            if on {
                self.theme.accent
            } else {
                self.theme.rule
            },
        );
        let knob = 14.0 * s;
        self.canvas.fill_rounded_rect(
            Rect::new(
                if on {
                    x + w - knob - 2.0 * s
                } else {
                    x + 2.0 * s
                },
                y + 2.0 * s,
                knob,
                knob,
            ),
            knob / 2.0,
            self.theme.bg,
        );
    }

    /// A subtle hover / alternating background for a table row.
    pub fn row(&mut self, r: Rect, hovered: bool, alternate: bool) {
        if hovered {
            self.canvas.fill_rect(r, self.theme.sel);
        } else if alternate {
            self.canvas.fill_rect(r, self.theme.code_bg);
        }
    }

    /// Small status pill. Returns its width.
    pub fn pill(&mut self, text: &str, x: f32, y: f32, bg: Color, fg: Color) -> f32 {
        let s = self.scale;
        let w = self.measure(text, 10.0, true) + 14.0 * s;
        self.canvas
            .fill_rounded_rect(Rect::new(x, y, w, 18.0 * s), 9.0 * s, bg);
        self.text(text, x + 7.0 * s, y + 12.5 * s, 10.0, true, fg);
        w
    }

    /// A thin rounded progress bar, `fraction` in 0..1.
    pub fn bar(&mut self, x: f32, y: f32, w: f32, h: f32, fraction: f32, color: Color) {
        self.canvas
            .fill_rounded_rect(Rect::new(x, y, w, h), h / 2.0, self.theme.rule);
        let filled = (w * fraction.clamp(0.0, 1.0)).max(h);
        self.canvas
            .fill_rounded_rect(Rect::new(x, y, filled, h), h / 2.0, color);
    }

    /// A headline metric card: label, big value, sublabel and progress bar.
    pub fn metric_card(
        &mut self,
        r: Rect,
        label: &str,
        value: &str,
        sub: &str,
        fraction: f32,
        color: Color,
    ) {
        let s = self.scale;
        self.canvas
            .fill_rounded_rect(r, 8.0 * s, self.theme.code_bg);
        self.canvas.fill_rect(
            Rect::new(r.x + 8.0 * s, r.y, r.w - 16.0 * s, 2.0 * s),
            color,
        );
        self.text(
            label,
            r.x + 12.0 * s,
            r.y + 20.0 * s,
            10.0,
            true,
            self.theme.muted,
        );
        self.text(
            value,
            r.x + 12.0 * s,
            r.y + 46.0 * s,
            20.0,
            true,
            self.theme.fg,
        );
        self.text(
            sub,
            r.x + 12.0 * s,
            r.y + 64.0 * s,
            10.0,
            false,
            self.theme.muted,
        );
        self.bar(
            r.x + 12.0 * s,
            r.y + r.h - 12.0 * s,
            r.w - 24.0 * s,
            5.0 * s,
            fraction,
            color,
        );
    }

    /// A time-series card: grid, translucent area and a line.
    pub fn graph(&mut self, r: Rect, title: &str, value: &str, series: &Series<'_>) {
        let s = self.scale;
        let values = series.values;
        let ceiling = series.ceiling;
        let color = series.color;
        self.canvas
            .fill_rounded_rect(r, 8.0 * s, self.theme.code_bg);
        self.text(
            title,
            r.x + 12.0 * s,
            r.y + 20.0 * s,
            11.0,
            true,
            self.theme.muted,
        );
        let vw = self.measure(value, 16.0, true);
        self.text(
            value,
            (r.right() - 12.0 * s - vw).max(r.x + 12.0 * s),
            r.y + 22.0 * s,
            16.0,
            true,
            self.theme.fg,
        );
        let gx = r.x + 34.0 * s;
        let gy = r.y + 34.0 * s;
        let gw = (r.w - 46.0 * s).max(10.0 * s);
        let gh = (r.h - 52.0 * s).max(10.0 * s);
        for i in 0..=2 {
            let yy = gy + gh * i as f32 / 2.0;
            self.canvas
                .fill_rect(Rect::new(gx, yy, gw, 1.0 * s), self.theme.rule);
        }
        self.canvas.set_clip(Some(Rect::new(gx, gy, gw, gh)));
        if values.len() >= 2 {
            let step = gw / (values.len() - 1) as f32;
            let area = Color::rgba(color.r, color.g, color.b, 30);
            let mut previous = None;
            for (i, v) in values.iter().enumerate() {
                let f = (v / ceiling.max(1e-6)).clamp(0.0, 1.0);
                let px = gx + i as f32 * step;
                let py = gy + gh - f * gh;
                self.canvas.fill_rect(
                    Rect::new(px, py, step.max(1.0 * s), (gy + gh - py).max(1.0 * s)),
                    area,
                );
                if let Some((qx, qy)) = previous {
                    self.canvas.stroke_segment(qx, qy, px, py, 2.0 * s, color);
                }
                previous = Some((px, py));
            }
        }
        self.canvas.set_clip(None);
        self.text(
            series.top_label,
            r.x + 6.0 * s,
            gy + 9.0 * s,
            9.0,
            false,
            self.theme.muted,
        );
        self.text(
            "0",
            r.x + 6.0 * s,
            gy + gh + 2.0 * s,
            9.0,
            false,
            self.theme.muted,
        );
        self.text(
            "now",
            r.right() - 28.0 * s,
            gy + gh + 12.0 * s,
            9.0,
            false,
            self.theme.muted,
        );
    }

    /// One compact per-core bar with its index and usage. `None` draws an empty
    /// track instead of a misleading zero-height bar.
    pub fn core_bar(&mut self, r: Rect, index: usize, usage: Option<f32>, color: Color) {
        let s = self.scale;
        let label = format!("C{index}");
        self.text(&label, r.x, r.y + 11.0 * s, 9.0, false, self.theme.muted);
        let bx = r.x + 24.0 * s;
        let bw = r.w - 24.0 * s;
        let bh = 8.0 * s;
        self.canvas.fill_rounded_rect(
            Rect::new(bx, r.y + 3.0 * s, bw, bh),
            bh / 2.0,
            self.theme.rule,
        );
        if let Some(value) = usage {
            let filled = bw * (value / 100.0).clamp(0.0, 1.0);
            if filled > 0.0 {
                self.canvas.fill_rounded_rect(
                    Rect::new(bx, r.y + 3.0 * s, filled, bh),
                    bh / 2.0,
                    color,
                );
            }
        }
    }
}
