//! Nitro colour themes ("client themes"): a gradient behind the whole app,
//! the app's frame and chat laid over it as translucent black (white for the
//! light ones), and every other colour pulled toward the gradient's own.
//! Presets and formulas are Discord's web client's (read 2026-12-04).

use std::sync::Arc;

use gpui_kit::*;

use super::{Palette, hexa};

pub struct Preset {
    /// Its `background_gradient_preset_id` in the settings protobuf.
    pub id: u32,
    pub name: &'static str,
    /// Drawn over the light theme rather than Ash.
    pub light: bool,
    /// CSS `linear-gradient` angle, in degrees clockwise from up.
    angle: f32,
    /// Colours and their positions along the gradient, in percent.
    stops: &'static [(u32, f32)],
    /// Scales the overlays' opacity; only the limited-time theme lowers it.
    overlay: f32,
}

const fn preset(
    id: u32,
    name: &'static str,
    light: bool,
    angle: f32,
    stops: &'static [(u32, f32)],
) -> Preset {
    Preset {
        id,
        name,
        light,
        angle,
        stops,
        overlay: 1.0,
    }
}

/// In the order Discord's picker shows them.
#[rustfmt::skip]
pub const PRESETS: &[Preset] = &[
    preset(0, "Mint Apple", true, 180., &[(0x56b69f, 6.15), (0x63bc61, 48.7), (0x9eca67, 93.07)]),
    preset(1, "Citrus Sherbert", true, 180., &[(0xf3b336, 31.1), (0xee8558, 67.09)]),
    preset(2, "Retro Raincloud", true, 148.71, &[(0x3a7ca1, 5.64), (0x7f7eb9, 26.38), (0x7f7eb9, 49.92), (0x3a7ca1, 73.12)]),
    preset(3, "Hanami", true, 38.08, &[(0xefaab3, 3.56), (0xefd696, 35.49), (0xa6daa2, 68.78)]),
    preset(4, "Sunrise", true, 154.19, &[(0x9f4175, 8.62), (0xc49064, 48.07), (0xa6953d, 76.04)]),
    preset(5, "Cotton Candy", true, 180.14, &[(0xf4abb8, 8.5), (0xb1c2fc, 94.28)]),
    preset(6, "Lofi Vibes", true, 179.52, &[(0xa4c0f7, 7.08), (0xa9e4e8, 34.94), (0xb0e2b8, 65.12), (0xcfdfa2, 96.23)]),
    preset(7, "Desert Khaki", true, 38.99, &[(0xe7dbd0, 12.92), (0xdfd0b2, 32.92), (0xe0d6a3, 52.11)]),
    preset(8, "Sunset", false, 141.68, &[(0x48288c, 27.57), (0xdb7f4b, 71.25)]),
    preset(9, "Chroma Glow", false, 128.92, &[(0x0eb5bf, 3.94), (0x4c0ce0, 26.1), (0xa308a7, 39.82), (0x9a53ff, 56.89), (0x218be0, 76.45)]),
    preset(10, "Forest", false, 162.27, &[(0x142215, 11.2), (0x2d4d39, 29.93), (0x454c32, 48.64), (0x5a7c58, 67.85), (0xa98e4b, 83.54)]),
    preset(11, "Crimson Moon", false, 64.92, &[(0x950909, 16.17), (0x000000, 72.)]),
    preset(12, "Midnight Blurple", false, 48.17, &[(0x5348ca, 11.21), (0x140730, 61.92)]),
    preset(13, "Mars", false, 170.82, &[(0x895240, 14.61), (0x8f4343, 74.62)]),
    preset(14, "Dusk", false, 180., &[(0x665069, 12.84), (0x91a3d1, 85.99)]),
    preset(15, "Under the Sea", false, 179.14, &[(0x647962, 1.91), (0x588575, 48.99), (0x6a8482, 96.35)]),
    preset(17, "Retro Storm", false, 148.71, &[(0x3a7ca1, 5.64), (0x58579a, 26.38), (0x58579a, 49.92), (0x3a7ca1, 73.12)]),
    preset(18, "Neon Nights", false, 180., &[(0x01a89e, 0.), (0x7d60ba, 50.), (0xb43898, 100.)]),
    preset(20, "Strawberry Lemonade", false, 161.03, &[(0xaf1a6c, 18.79), (0xc26b20, 49.76), (0xe7a525, 80.72)]),
    preset(21, "Aurora", false, 239.16, &[(0x062053, 10.39), (0x191fbb, 26.87), (0x13929a, 48.31), (0x218573, 64.98), (0x051a81, 92.5)]),
    preset(19, "Sepia", false, 69.98, &[(0x857664, 14.14), (0x5b4421, 60.35)]),
    preset(22, "Blurple Twilight", false, 47.61, &[(0x2c3fe7, 11.18), (0x261d83, 64.54)]),
    Preset {
        overlay: 0.8,
        ..preset(23, "Hexagon", false, 135., &[(0x4645ff, 0.), (0xaf01f3, 33.33), (0xff6698, 66.67), (0xf89a03, 100.)])
    },
];

/// Hidden from the picker, as in Discord, but drawn if the account has it.
pub const HIDDEN: u32 = 16;

pub fn find(id: u32) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

type Rgb = [f32; 3];

fn rgb(color: u32) -> Rgb {
    [
        ((color >> 16) & 0xff) as f32 / 255.,
        ((color >> 8) & 0xff) as f32 / 255.,
        (color & 0xff) as f32 / 255.,
    ]
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1. / 2.4) - 0.055
    }
}

fn oklab([r, g, b]: Rgb) -> Rgb {
    let [r, g, b] = [to_linear(r), to_linear(g), to_linear(b)];
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn from_oklab([l, a, b]: Rgb) -> Rgb {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        from_linear(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_).clamp(0., 1.),
        from_linear(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_).clamp(0., 1.),
        from_linear(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_).clamp(0., 1.),
    ]
}

fn hsla_rgb(color: Hsla) -> Rgb {
    let rgba = color.to_rgb();
    [rgba.r, rgba.g, rgba.b]
}

fn rgb_hsla([r, g, b]: Rgb, alpha: f32) -> Hsla {
    Rgba { r, g, b, a: alpha }.into()
}

/// CSS `color-mix(in oklab, color 100%, with amount%)`.
fn mix(color: Hsla, with: Rgb, amount: f32) -> Hsla {
    let weight = amount / (100. + amount);
    let [a, b] = [oklab(hsla_rgb(color)), oklab(with)];
    let mixed = std::array::from_fn(|i| a[i] * (1. - weight) + b[i] * weight);
    rgb_hsla(from_oklab(mixed), color.a)
}

/// WCAG relative luminance, as chroma.js measures it.
fn luminance(color: Rgb) -> f32 {
    let [r, g, b] = color.map(to_linear);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// `color` at full saturation and lightness `l`.
fn saturated(color: Rgb, l: f32) -> Rgb {
    let color = rgb_hsla(color, 1.);
    hsla_rgb(hsla(color.h, 1., l, 1.))
}

/// The colours a theme pulls backgrounds and text toward: from the
/// gradient's lightest and darkest ends.
fn base_and_text(preset: &Preset) -> (Rgb, Rgb) {
    let first = rgb(preset.stops.first().map_or(0, |s| s.0));
    let last = rgb(preset.stops.last().map_or(0, |s| s.0));
    let (light, mut dark) = if luminance(first) > luminance(last) {
        (first, last)
    } else {
        (last, first)
    };
    let dark_hue = rgb_hsla(dark, 1.).h;
    if dark_hue == 0. || dark_hue.is_nan() {
        dark = light;
    }
    let text = if preset.light { dark } else { light };
    let hue = rgb_hsla(text, 1.).h * 360.;
    let blue = (200. ..=300.).contains(&hue);
    let text_l = match (preset.light, blue) {
        (false, true) => 0.8,
        (false, false) => 0.95,
        (true, true) => 0.25,
        (true, false) => 0.15,
    };
    if preset.light {
        (saturated(light, 0.9), saturated(text, text_l))
    } else {
        (saturated(dark, 0.05), saturated(text, text_l))
    }
}

/// `base` as it looks under `preset`.
pub fn tint(base: &Palette, preset: &Preset) -> Palette {
    let (base_color, text_color) = base_and_text(preset);
    let surface = |color: Hsla| mix(color, base_color, 50.);
    let text = |color: Hsla| mix(color, text_color, 38.);
    let grey = |alpha: f32| hexa(0x97979f, alpha);
    // The window's root lays the frame's wash over the gradient (see
    // `frame_wash`); the chat darkens it further, to its own opacity.
    let (colour, frame, chat) = washes(preset);
    let chat_over_frame = 1. - (1. - chat) / (1. - frame).max(f32::EPSILON);
    Palette {
        rail: surface(base.rail),
        sidebar: surface(base.sidebar),
        chat: surface(base.chat),
        frame: transparent_black(),
        chat_bg: hexa(colour, chat_over_frame.clamp(0., 1.)),
        panel: grey(0.12),
        card: surface(base.card),
        input: grey(0.12),
        hover: grey(0.12),
        selected: grey(0.2),
        text: text(base.text),
        strong: text(base.strong),
        text_muted: text(base.text_muted),
        text_subtle: text(base.text_subtle),
        text_faint: text(base.text_faint),
        muted_channel: text(base.muted_channel),
        mention_bg: hexa(0x5865f2, 0.24),
        divider: grey(0.12),
        unread_pill: text(base.unread_pill),
        ..*base
    }
}

/// The wash colour and the frame's and chat's opacities over the gradient,
/// Discord's for client themes.
fn washes(preset: &Preset) -> (u32, f32, f32) {
    let (colour, frame, chat) = if preset.light {
        (0xffffff, 0.65, 0.85)
    } else {
        (0x000000, 0.70, 0.80)
    };
    (colour, frame * preset.overlay, chat * preset.overlay)
}

/// Laid over the whole gradient: the app's frame, which everything sits on.
pub fn frame_wash(preset: &Preset) -> Hsla {
    let (colour, frame, _) = washes(preset);
    hexa(colour, frame)
}

fn colour_at(preset: &Preset, t: f32) -> Rgb {
    let t = t * 100.;
    let stops = preset.stops;
    let Some(&(first, first_at)) = stops.first() else {
        return [0.; 3];
    };
    if t <= first_at {
        return rgb(first);
    }
    for pair in stops.windows(2) {
        let [(from, from_at), (to, to_at)] = [pair[0], pair[1]];
        if t <= to_at {
            let f = if to_at > from_at {
                (t - from_at) / (to_at - from_at)
            } else {
                1.
            };
            let [a, b] = [rgb(from), rgb(to)];
            return std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f);
        }
    }
    rgb(stops.last().map_or(first, |s| s.0))
}

/// The gradient drawn for a `width` × `height` window, small: it's
/// stretched to the window, which keeps the angle right.
pub fn gradient(preset: &Preset, width: f32, height: f32) -> Arc<RenderImage> {
    let scale = 192. / width.max(height).max(1.);
    let w = ((width * scale).round() as u32).max(1);
    let h = ((height * scale).round() as u32).max(1);
    let angle = preset.angle.to_radians();
    let (dx, dy) = (angle.sin(), -angle.cos());
    let length = (w as f32 * dx).abs() + (h as f32 * dy).abs();
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5 - w as f32 / 2.;
            let py = y as f32 + 0.5 - h as f32 / 2.;
            let t = (px * dx + py * dy) / length + 0.5;
            let [r, g, b] = colour_at(preset, t).map(|c| (c * 255.).round() as u8);
            bgra.extend([b, g, r, 255]);
        }
    }
    let buffer = image::RgbaImage::from_raw(w, h, bgra).unwrap_or_default();
    Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// The swatch drawn in the picker: the gradient at its angle.
pub fn swatch(preset: &Preset) -> Arc<RenderImage> {
    gradient(preset, 48., 48.)
}

#[cfg(test)]
mod tests {
    use super::{PRESETS, Palette, colour_at, find, frame_wash, from_oklab, hexa, mix, rgb, tint};
    use crate::theme::hex;

    #[test]
    fn mixes_like_css() {
        // color-mix(in oklab, #ffffff 100%, #000000 100%) is the middle.
        let grey = mix(hex(0xffffff), [0.; 3], 100.);
        let middle = from_oklab([0.5, 0., 0.]);
        assert!((grey.to_rgb().r - middle[0]).abs() < 0.01);
        // No amount leaves it as it was.
        let same = mix(hex(0x5865f2), [0.; 3], 0.);
        assert!((same.to_rgb().b - rgb(0x5865f2)[2]).abs() < 0.01);
    }

    #[test]
    fn finds_presets_and_their_ends() {
        let sunset = find(8).unwrap();
        assert_eq!(sunset.name, "Sunset");
        assert_eq!(colour_at(sunset, 0.), rgb(0x48288c));
        assert_eq!(colour_at(sunset, 1.), rgb(0xdb7f4b));
        assert!(PRESETS.iter().all(|p| p.stops.len() >= 2));
    }

    #[test]
    fn dark_presets_wash_black_and_light_ones_white() {
        let sunset = find(8).unwrap();
        assert_eq!(frame_wash(sunset), hexa(0x000000, 0.7));
        // Over the frame's 70%, a third more makes the chat's 80%.
        let chat = tint(&Palette::DARK, sunset).chat_bg;
        assert!((1. - (1. - 0.7) * (1. - chat.a) - 0.8).abs() < 0.001);
        assert_eq!(frame_wash(find(0).unwrap()), hexa(0xffffff, 0.65));
    }
}
