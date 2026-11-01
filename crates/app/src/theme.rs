//! CrabCord's own palette, layered over the gpui-kit theme.

use gpui_kit::*;

#[derive(Clone, Copy)]
pub struct Palette {
    /// The guild rail, the darkest surface.
    pub rail: Hsla,
    /// Channel list and member list.
    pub sidebar: Hsla,
    /// The chat area.
    pub chat: Hsla,
    /// Composer and inputs.
    pub input: Hsla,
    /// Hover background for rows.
    pub hover: Hsla,
    /// Selected row background.
    pub selected: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,
    pub accent: Hsla,
    pub mention_bg: Hsla,
    pub mention_text: Hsla,
    pub danger: Hsla,
    pub online: Hsla,
    pub idle: Hsla,
    pub dnd: Hsla,
    pub offline: Hsla,
    pub divider: Hsla,
    pub link: Hsla,
    pub unread_pill: Hsla,
    pub highlight_bg: Hsla,
}

impl Palette {
    pub const DARK: Palette = Palette {
        rail: hex(0x16171a),
        sidebar: hex(0x1d1e22),
        chat: hex(0x24252a),
        input: hex(0x2e3036),
        hover: hex(0x2c2e33),
        selected: hex(0x383a41),
        text: hex(0xe6e7ea),
        text_muted: hex(0xa3a6ad),
        text_faint: hex(0x74777f),
        accent: hex(0xe8603c),
        mention_bg: hex(0x3c3f6b),
        mention_text: hex(0xc9cdfb),
        danger: hex(0xe5484d),
        online: hex(0x3fb950),
        idle: hex(0xe3b341),
        dnd: hex(0xe5484d),
        offline: hex(0x7d8088),
        divider: hex(0x33353b),
        link: hex(0x58a6ff),
        unread_pill: hex(0xf2f3f5),
        highlight_bg: hex(0x3a3424),
    };
}

/// `0xRRGGBB` to [`Hsla`], usable in consts.
pub const fn hex(value: u32) -> Hsla {
    let r = ((value >> 16) & 0xff) as f32 / 255.0;
    let g = ((value >> 8) & 0xff) as f32 / 255.0;
    let b = (value & 0xff) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return Hsla {
            h: 0.0,
            s: 0.0,
            l,
            a: 1.0,
        };
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    Hsla {
        h: h / 6.0,
        s,
        l,
        a: 1.0,
    }
}

pub fn palette() -> &'static Palette {
    &Palette::DARK
}
