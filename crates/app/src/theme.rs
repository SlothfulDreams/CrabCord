//! CrabCord's own palette, layered over the gpui-kit theme.

use std::sync::{LazyLock, PoisonError, RwLock};

use crate::settings::ThemeChoice;

use gpui_kit::*;

/// The font emoji are drawn with. It has no emoji at all, which is the point:
/// GPUI won't use a colour emoji font as a text's primary font, and it only
/// falls back to one for characters the primary font lacks. The UI font has
/// monochrome glyphs for many emoji (⚠, ☺, keycaps), so emoji ranges are set
/// in this nearly empty font to send every emoji to the colour fallback.
pub const EMOJI_FONT: &str = "CrabCord Emoji Fallback";

/// [`EMOJI_FONT`]'s data: just `m` (GPUI requires it of primary fonts) and a
/// space.
pub const EMOJI_FONT_DATA: &[u8] = include_bytes!("../fonts/emoji-fallback.ttf");

/// Blank glyphs for the invisible fillers people put in Discord names
/// (U+1CBC, U+3164, U+2800 and the like), which no installed font covers.
const BLANK_FONT: &str = "CrabCord Blank";

pub const BLANK_FONT_DATA: &[u8] = include_bytes!("../fonts/blank.ttf");

/// Symbols and decorative scripts (`➤`, `𐙚`, `ᐢ`, `᥀`) that only fonts
/// without Latin letters cover, and GPUI won't take those as fallbacks. A
/// subset of Noto fonts, emoji excluded so they stay in colour; see
/// `fonts/OFL.txt`.
const SYMBOLS_FONT: &str = "CrabCord Symbols";

pub const SYMBOLS_FONT_DATA: &[u8] = include_bytes!("../fonts/symbols.ttf");

/// Fonts tried, in order, for characters the UI font lacks, ahead of the
/// text system's own fallback. That one searches every installed font for a
/// character none of its presets cover, loading each: a frame-long stall and
/// hundreds of megabytes on systems with thousands of fonts. The list mirrors
/// its presets, which come first anyway, and adds the bundled symbols, the
/// locale's CJK font and the blank font. GPUI drops entries without a Latin
/// `m`, so symbol and script-only fonts can't be listed; missing families
/// are skipped. Twemoji, once loaded, comes first, so emoji are drawn as
/// Discord draws them.
pub fn font_fallbacks() -> FontFallbacks {
    static FALLBACKS: LazyLock<Vec<String>> = LazyLock::new(|| {
        [
            "Noto Sans",
            "DejaVu Sans",
            "FreeSans",
            "Noto Sans Symbols",
            "Noto Sans Math",
            SYMBOLS_FONT,
            cjk_font(&crabcord_api::properties::system_locale()),
            BLANK_FONT,
        ]
        .map(String::from)
        .into()
    });
    let twemoji = crate::twemoji::family().map(String::from);
    FontFallbacks::from_fonts(
        twemoji
            .into_iter()
            .chain(FALLBACKS.iter().cloned())
            .collect(),
    )
}

/// Works out which installed faces match the fonts and weights most text
/// uses, off the main thread while the gateway connects. Done on demand, each
/// match reads every installed font file and stalls the first frame that
/// needs it. One font at a time, so text drawn meanwhile waits for one at
/// most; rarer fonts (bold, italic, monospace) are still matched on demand.
pub fn prewarm_fonts(cx: &App) {
    let theme = component::ActiveTheme::theme(cx);
    let font = |family: SharedString, weight| Font {
        family,
        features: FontFeatures::default(),
        fallbacks: Some(font_fallbacks()),
        weight,
        style: FontStyle::Normal,
    };
    let fonts = [
        font(theme.font_family.clone(), FontWeight::NORMAL),
        font(EMOJI_FONT.into(), FontWeight::NORMAL),
        font(theme.font_family.clone(), FontWeight::SEMIBOLD),
        font(theme.font_family.clone(), FontWeight::MEDIUM),
    ];
    let text_system = cx.text_system().clone();
    cx.background_spawn(async move {
        for font in fonts {
            text_system.prewarm_fonts(std::slice::from_ref(&font));
        }
    })
    .detach();
}

/// The CJK family for the locale, as the text system would pick it. Besides
/// Chinese, Japanese and Korean text it covers the full-width punctuation
/// (`｜`, `・`) common in server and channel names.
fn cjk_font(locale: &str) -> &'static str {
    match locale {
        l if l.starts_with("ja") => "Noto Sans CJK JP",
        l if l.starts_with("ko") => "Noto Sans CJK KR",
        "zh-HK" | "zh_HK" => "Noto Sans CJK HK",
        "zh-TW" | "zh_TW" => "Noto Sans CJK TC",
        _ => "Noto Sans CJK SC",
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    /// The guild rail, the darkest surface.
    pub rail: Hsla,
    /// Channel list and member list.
    pub sidebar: Hsla,
    /// The chat area.
    pub chat: Hsla,
    /// Behind the window's frame: title bar, server rail and channel list.
    /// [`Self::rail`] but under a Nitro colour theme, which shows its
    /// gradient there.
    pub frame: Hsla,
    /// Behind the chat, member list and other main panes: [`Self::chat`] but
    /// under a Nitro colour theme.
    pub chat_bg: Hsla,
    /// The floating user panel and other raised cards.
    pub panel: Hsla,
    /// Cards inside popouts, like pinned messages.
    pub card: Hsla,
    /// Composer and inputs.
    pub input: Hsla,
    /// Hover background for rows.
    pub hover: Hsla,
    /// Selected row background.
    pub selected: Hsla,
    pub text: Hsla,
    /// Text that stands out from `text`: the open channel, unread ones,
    /// names in headers.
    pub strong: Hsla,
    pub text_muted: Hsla,
    /// Icons and other secondary controls.
    pub text_subtle: Hsla,
    pub text_faint: Hsla,
    /// Muted channels in the channel list.
    pub muted_channel: Hsla,
    pub accent: Hsla,
    pub mention_bg: Hsla,
    pub mention_text: Hsla,
    pub danger: Hsla,
    /// Mention and unread-count badges.
    pub badge: Hsla,
    pub online: Hsla,
    pub idle: Hsla,
    pub dnd: Hsla,
    pub offline: Hsla,
    pub divider: Hsla,
    pub link: Hsla,
    pub unread_pill: Hsla,
    /// Behind messages that mention you; translucent, so it tints whatever
    /// is under it.
    pub highlight_bg: Hsla,
    /// [`Self::highlight_bg`] under the pointer, which Discord lightens.
    pub highlight_hover_bg: Hsla,
    /// Discord's "mod subtle" wash: reactions and other chips, translucent
    /// so they read on any background.
    pub chip: Hsla,
    /// A stronger wash, for server tags.
    pub chip_strong: Hsla,
    /// A chip you've picked, like your own reaction.
    pub chip_selected: Hsla,
}

impl Palette {
    /// Discord's Ash theme (`theme-dark` in its stylesheet), the default.
    pub const DARK: Self = Self {
        rail: hex(0x2c2d32),
        sidebar: hex(0x2c2d32),
        chat: hex(0x323339),
        frame: hex(0x2c2d32),
        chat_bg: hex(0x323339),
        panel: hex(0x36373e),
        card: hex(0x3c3d45),
        input: hex(0x393a41),
        hover: hex(0x393a3f),
        selected: hex(0x414248),
        text: hex(0xf3f3f4),
        strong: hex(0xffffff),
        text_muted: hex(0xabacb2),
        text_subtle: hex(0xc5c6ca),
        text_faint: hex(0x999aa1),
        muted_channel: hex(0x4f505a),
        accent: hex(0x5865f2),
        mention_bg: hex(0x3b3f65),
        mention_text: hex(0xcdd7ff),
        danger: hex(0xda3e44),
        badge: hex(0xd22d39),
        online: hex(0x3d9e60),
        idle: hex(0xfdb833),
        dnd: hex(0xda3e44),
        offline: hex(0x82838b),
        divider: hex(0x3e3f45),
        link: hex(0x76aff6),
        unread_pill: hex(0xf3f3f4),
        highlight_bg: hexa(0xf8a300, 0.08),
        highlight_hover_bg: hexa(0xf8a300, 0.04),
        chip: hexa(0x97979f, 0.12),
        chip_strong: hexa(0x97979f, 0.2),
        chip_selected: hexa(0x5865f2, 0.24),
    };
}

impl Palette {
    /// Discord's Dark theme (`theme-darker`).
    pub const DARKER: Self = Self {
        rail: hex(0x121214),
        sidebar: hex(0x121214),
        chat: hex(0x1a1a1e),
        frame: hex(0x121214),
        chat_bg: hex(0x1a1a1e),
        panel: hex(0x202024),
        card: hex(0x28282d),
        input: hex(0x242429),
        hover: hex(0x222225),
        selected: hex(0x2d2d30),
        text: hex(0xefeff1),
        strong: hex(0xfbfbfb),
        text_muted: hex(0x96979e),
        text_subtle: hex(0xabacb2),
        text_faint: hex(0x81828a),
        muted_channel: hex(0x4d505b),
        mention_bg: hex(0x292c51),
        mention_text: hex(0xa9bbff),
        divider: hex(0x29292e),
        link: hex(0x4d96ee),
        unread_pill: hex(0xefeff1),
        ..Self::DARK
    };

    /// Discord's Onyx theme (`theme-midnight`): black, for OLED screens.
    pub const MIDNIGHT: Self = Self {
        rail: hex(0x000000),
        sidebar: hex(0x000000),
        chat: hex(0x000000),
        frame: hex(0x000000),
        chat_bg: hex(0x000000),
        panel: hex(0x000000),
        card: hex(0x121214),
        input: hex(0x0a0a0c),
        hover: hex(0x121213),
        selected: hex(0x242426),
        text: hex(0xd4d5d8),
        strong: hex(0xdcdcdf),
        text_muted: hex(0x81828a),
        text_subtle: hex(0x96979e),
        text_faint: hex(0x7a7b83),
        muted_channel: hex(0x4d505b),
        mention_bg: hex(0x15183a),
        mention_text: hex(0x8ca0fd),
        divider: hex(0x1e1e20),
        link: hex(0x2781e7),
        unread_pill: hex(0xd4d5d8),
        ..Self::DARK
    };
}

impl Palette {
    /// Discord's light theme (the 2025 visual refresh), from its stylesheet.
    pub const LIGHT: Self = Self {
        rail: hex(0xf3f3f4),
        sidebar: hex(0xf3f3f4),
        chat: hex(0xfbfbfb),
        frame: hex(0xf3f3f4),
        chat_bg: hex(0xfbfbfb),
        panel: hex(0xffffff),
        card: hex(0xfbfbfb),
        input: hex(0xffffff),
        hover: hex(0xe8e8ea),
        selected: hex(0xe1e1e3),
        text: hex(0x2e2e34),
        strong: hex(0x000000),
        text_muted: hex(0x6c6d76),
        text_subtle: hex(0x595a63),
        text_faint: hex(0x666770),
        muted_channel: hex(0xb4b5bb),
        accent: hex(0x5865f2),
        mention_bg: hex(0xd4d7f9),
        mention_text: hex(0x2e3c88),
        danger: hex(0xd6363f),
        badge: hex(0xd22d39),
        online: hex(0x269153),
        idle: hex(0xbb7300),
        dnd: hex(0xd6363f),
        offline: hex(0x80848e),
        divider: hex(0xe4e4e7),
        link: hex(0x006dd4),
        unread_pill: hex(0x2e2e34),
        highlight_bg: hexa(0xf8a300, 0.1),
        highlight_hover_bg: hexa(0xf8a300, 0.06),
        chip: hexa(0x5c5e66, 0.08),
        chip_strong: hexa(0x5c5e66, 0.14),
        chip_selected: hexa(0x5865f2, 0.16),
    };
}

/// `0xRRGGBB` to [`Hsla`], usable in consts.
pub const fn hex(value: u32) -> Hsla {
    let r = ((value >> 16) & 0xff) as f32 / 255.0;
    let g = ((value >> 8) & 0xff) as f32 / 255.0;
    let b = (value & 0xff) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = f32::midpoint(max, min);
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

/// `0xRRGGBB` at an opacity, usable in consts.
pub const fn hexa(value: u32, alpha: f32) -> Hsla {
    let mut color = hex(value);
    color.a = alpha;
    color
}

pub mod client;
mod code;

pub use code::CodeColors;

static CURRENT: RwLock<(&Palette, Option<&client::Preset>)> = RwLock::new((&Palette::DARK, None));
static CODE: RwLock<&CodeColors> = RwLock::new(&CodeColors::DARK);

/// Switches the palette to `theme`'s, or to a Nitro colour theme's over the
/// light theme or Ash.
pub fn set_theme(theme: ThemeChoice, client: Option<&'static client::Preset>) {
    let palette: &'static Palette = match (client, theme) {
        // Rare enough that keeping each tinted palette costs nothing.
        (Some(preset), _) => Box::leak(Box::new(client::tint(
            if preset.light {
                &Palette::LIGHT
            } else {
                &Palette::DARK
            },
            preset,
        ))),
        (None, ThemeChoice::Dark) => &Palette::DARK,
        (None, ThemeChoice::Light) => &Palette::LIGHT,
        (None, ThemeChoice::Darker) => &Palette::DARKER,
        (None, ThemeChoice::Midnight) => &Palette::MIDNIGHT,
    };
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = (palette, client);
    // A colour theme keeps the code colours of the theme it's drawn over.
    let code = match (client, theme) {
        (Some(preset), _) if preset.light => &CodeColors::LIGHT,
        (Some(_), _) | (None, ThemeChoice::Dark) => &CodeColors::DARK,
        (None, ThemeChoice::Light) => &CodeColors::LIGHT,
        (None, ThemeChoice::Darker) => &CodeColors::DARKER,
        (None, ThemeChoice::Midnight) => &CodeColors::MIDNIGHT,
    };
    *CODE.write().unwrap_or_else(PoisonError::into_inner) = code;
}

/// The current theme's code block colours.
pub fn code_colors() -> &'static CodeColors {
    *CODE.read().unwrap_or_else(PoisonError::into_inner)
}

pub fn palette() -> &'static Palette {
    CURRENT.read().unwrap_or_else(PoisonError::into_inner).0
}

/// The Nitro colour theme in use, if any.
pub fn client_theme() -> Option<&'static client::Preset> {
    CURRENT.read().unwrap_or_else(PoisonError::into_inner).1
}
