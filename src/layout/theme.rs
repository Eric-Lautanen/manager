// Copied from Eric-Lautanen/editor at commit ea6672b78ebdf168c55c42338df7cebbd4a6a6ae.
// Manager-specific fixes are recorded in docs/EDITOR_FINDINGS.md.
use crate::gfx::color::Color;

/// Composite `fg` over `bg` using `fg`'s alpha, returning an opaque colour.
pub fn over(fg: Color, bg: Color) -> Color {
    let a = f32::from(fg.a) / 255.0;
    let mix = |f: u8, b: u8| (f32::from(f) * a + f32::from(b) * (1.0 - a)).round() as u8;
    Color {
        r: mix(fg.r, bg.r),
        g: mix(fg.g, bg.g),
        b: mix(fg.b, bg.b),
        a: 255,
    }
}

/// WCAG 2.1 contrast ratio between two opaque colours (1.0 .. 21.0).
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    fn luminance(c: Color) -> f32 {
        let channel = |value: u8| {
            let v = f32::from(value) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub bg: Color,
    pub fg: Color,
    pub muted: Color,
    pub accent: Color,
    pub code_bg: Color,
    pub rule: Color,
    pub quote_bar: Color,
    pub json_key: Color,
    pub json_string: Color,
    pub json_number: Color,
    pub json_literal: Color,
    pub error: Color,
    pub sel: Color,
    pub base_size: f32,
    /// Ceiling (logical px) for the centered reading column — the widest the
    /// text is allowed to get on a very wide window, so a maximized ultrawide
    /// screen does not end up with 250-character lines. The column itself is
    /// responsive below this: see [`super::column`].
    pub content_max_width: f32,
}

impl Theme {
    pub fn light() -> Self {
        Self {
            bg: Color::hex(0xFFFFFF),
            fg: Color::hex(0x24292F),
            muted: Color::hex(0x57606A),
            accent: Color::hex(0x0969DA),
            code_bg: Color::hex(0xF6F8FA),
            rule: Color::hex(0xD0D7DE),
            quote_bar: Color::hex(0xD0D7DE),
            json_key: Color::hex(0x0550AE),
            json_string: Color::hex(0x0A3069),
            json_number: Color::hex(0x953800),
            json_literal: Color::hex(0x8250DF),
            error: Color::hex(0xCF222E),
            sel: Color::rgba(9, 105, 218, 56),
            base_size: 16.0,
            content_max_width: 1500.0,
        }
    }
    /// A balanced "dimmed dark" theme: GitHub Dark Dimmed's canvas / surface /
    /// blue, with text softened to avoid halation and a muted tone bright enough
    /// to stay legible on a selected row.
    pub fn medium() -> Self {
        Self {
            bg: Color::hex(0x22272E),
            fg: Color::hex(0xCDD9E5),
            muted: Color::hex(0xA9B5C1),
            accent: Color::hex(0x6CB6FF),
            code_bg: Color::hex(0x2D333B),
            rule: Color::hex(0x444C56),
            quote_bar: Color::hex(0x444C56),
            json_key: Color::hex(0x6CB6FF),
            json_string: Color::hex(0x96D0FF),
            json_number: Color::hex(0xF69D50),
            json_literal: Color::hex(0xDCBDFB),
            error: Color::hex(0xFF938A),
            sel: Color::rgba(108, 182, 255, 56),
            base_size: 16.0,
            content_max_width: 1500.0,
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: Color::hex(0x0D1117),
            fg: Color::hex(0xC9D1D9),
            muted: Color::hex(0xA0AAB5),
            accent: Color::hex(0x58A6FF),
            code_bg: Color::hex(0x161B22),
            rule: Color::hex(0x30363D),
            quote_bar: Color::hex(0x3D444D),
            json_key: Color::hex(0x79C0FF),
            json_string: Color::hex(0xA5D6FF),
            json_number: Color::hex(0xFFA657),
            json_literal: Color::hex(0xD2A8FF),
            error: Color::hex(0xFF7B72),
            sel: Color::rgba(88, 166, 255, 56),
            base_size: 16.0,
            content_max_width: 1500.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_legible(name: &str, theme: &Theme) {
        let surfaces = [
            ("window", theme.bg),
            ("raised", theme.code_bg),
            ("selected", over(theme.sel, theme.bg)),
        ];
        for (surface_name, surface) in surfaces {
            for (text_name, text) in [("body", theme.fg), ("secondary", theme.muted)] {
                let ratio = contrast_ratio(text, surface);
                assert!(
                    ratio >= 4.5,
                    "{name}: {text_name} on {surface_name} is {ratio:.2}:1, below WCAG AA 4.5:1"
                );
            }
        }
    }

    #[test]
    fn every_theme_keeps_text_above_wcag_aa() {
        assert_legible("light", &Theme::light());
        assert_legible("medium", &Theme::medium());
        assert_legible("dark", &Theme::dark());
    }

    #[test]
    fn dark_text_is_dimmed_enough_to_avoid_halation() {
        // Pure white on near-black is ~16:1 and makes light text bleed into
        // the background for astigmatic users. Keep body text in the 7-13 band.
        for theme in [Theme::medium(), Theme::dark()] {
            let ratio = contrast_ratio(theme.fg, theme.bg);
            assert!(
                (7.0..=13.0).contains(&ratio),
                "dark body text should be softened, got {ratio:.2}:1"
            );
        }
    }
}
