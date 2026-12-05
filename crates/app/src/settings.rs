//! Client preferences stored in the config directory (separate from the
//! account settings Discord syncs).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crabcord_api::Snowflake;
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Discord calls it Ash.
    #[default]
    Dark,
    Light,
    /// Discord calls it Dark.
    Darker,
    /// Discord calls it Onyx.
    Midnight,
}

impl ThemeChoice {
    /// Switches both CrabCord's palette and gpui-kit's component theme, to
    /// this theme or the Nitro colour theme `client`, which takes its place.
    pub fn apply(self, client: Option<u32>, cx: &mut App) {
        let preset = client.and_then(crate::theme::client::find);
        crate::theme::set_theme(self, preset);
        let light = preset.map_or(self == Self::Light, |p| p.light);
        let mode = if light {
            gpui_kit::component::ThemeMode::Light
        } else {
            gpui_kit::component::ThemeMode::Dark
        };
        gpui_kit::component::Theme::change(mode, None, cx);
        match light {
            false => gpui_kit::component::Theme::update(cx, discord_dark),
            true => {
                // Primary buttons, switches and sliders take the accent.
                let accent = crate::theme::palette().accent;
                gpui_kit::component::Theme::update(cx, |theme| {
                    theme.primary = accent;
                    theme.primary_hover = accent.opacity(0.9);
                    theme.primary_active = accent.opacity(0.8);
                    theme.primary_foreground = gpui_kit::white();
                    theme.button_primary = accent;
                    theme.button_primary_hover = accent.opacity(0.9);
                    theme.button_primary_active = accent.opacity(0.8);
                    theme.button_primary_foreground = gpui_kit::white();
                    theme.slider_bar = accent;
                    theme.switch_thumb = gpui_kit::white();
                    theme.slider_thumb = gpui_kit::white();
                });
            }
        }
    }
}

/// gpui-kit's components in Discord's dark theme: borderless filled buttons,
/// faint outlines, 8px corners and no shadows. Translucent greys are
/// Discord's own overlays, so they read the same on any surface.
fn discord_dark(theme: &mut gpui_kit::component::Theme) {
    use crate::theme::hex;
    let palette = crate::theme::palette();
    let grey = |alpha: f32| hex(0x97979f).opacity(alpha);
    let brand = palette.accent;
    let brand_hover = hex(0x4450bb);
    let brand_active = hex(0x3a43a2);
    let critical = hex(0xd22d39);

    theme.background = palette.chat;
    theme.foreground = palette.text;
    // gpui-kit's menu separators are 2px; at 8% they read like Discord's
    // 1px 12% lines, and 1px outlines stay visible.
    theme.border = grey(0.08);
    theme.input = grey(0.2);
    theme.ring = brand;
    theme.caret = palette.text;
    theme.selection = brand.opacity(0.4);
    theme.muted = palette.input;
    theme.muted_foreground = palette.text_muted;
    theme.accent = grey(0.12);
    theme.accent_foreground = palette.text;
    theme.popover = palette.card;
    theme.popover_foreground = palette.text;
    theme.overlay = gpui_kit::black().opacity(0.7);
    theme.link = palette.link;
    theme.link_hover = palette.link;
    theme.link_active = palette.link;

    theme.primary = brand;
    theme.primary_hover = brand_hover;
    theme.primary_active = brand_active;
    theme.primary_foreground = gpui_kit::white();
    theme.button_primary = brand;
    theme.button_primary_hover = brand_hover;
    theme.button_primary_active = brand_active;
    theme.button_primary_foreground = gpui_kit::white();
    theme.secondary = grey(0.12);
    theme.secondary_hover = grey(0.16);
    theme.secondary_active = grey(0.2);
    theme.secondary_foreground = palette.text;
    theme.button = grey(0.12);
    theme.button_hover = grey(0.16);
    theme.button_active = grey(0.2);
    theme.button_foreground = palette.text;
    theme.button_secondary = grey(0.12);
    theme.button_secondary_hover = grey(0.16);
    theme.button_secondary_active = grey(0.2);
    theme.button_secondary_foreground = palette.text;
    // Discord's green "success" buttons.
    let positive = hex(0x248046);
    theme.success = positive;
    theme.success_hover = hex(0x1a6334);
    theme.success_active = hex(0x15562b);
    theme.success_foreground = gpui_kit::white();
    theme.button_success = positive;
    theme.button_success_hover = hex(0x1a6334);
    theme.button_success_active = hex(0x15562b);
    theme.button_success_foreground = gpui_kit::white();
    theme.danger = critical;
    theme.danger_hover = critical.opacity(0.9);
    theme.danger_active = critical.opacity(0.8);
    theme.danger_foreground = gpui_kit::white();
    theme.button_danger = critical;
    theme.button_danger_hover = critical.opacity(0.9);
    theme.button_danger_active = critical.opacity(0.8);
    theme.button_danger_foreground = gpui_kit::white();

    theme.colors.list = gpui_kit::transparent_black();
    theme.list_hover = grey(0.12);
    theme.list_active = grey(0.2);
    theme.list_active_border = gpui_kit::transparent_black();
    theme.switch = gpui_kit::black().opacity(0.3);
    theme.switch_thumb = gpui_kit::white();
    theme.slider_bar = brand;
    theme.slider_thumb = gpui_kit::white();
    theme.scrollbar = gpui_kit::transparent_black();
    theme.scrollbar_thumb = hex(0x7b7c85).opacity(0.6);
    theme.scrollbar_thumb_hover = hex(0x7b7c85);
    theme.tab_bar = gpui_kit::transparent_black();
    theme.tab = gpui_kit::transparent_black();
    theme.tab_active = grey(0.2);
    theme.tab_foreground = palette.text_muted;
    theme.tab_active_foreground = palette.text;
    theme.title_bar = palette.rail;
    theme.title_bar_border = gpui_kit::transparent_black();
    theme.window_border = grey(0.12);
    theme.radius = gpui_kit::px(8.);
    theme.radius_lg = gpui_kit::px(12.);
    theme.shadow = false;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    #[default]
    VoiceActivity,
    PushToTalk,
}

/// Which messages are read aloud as they arrive, besides /tts ones: like
/// Discord's text-to-speech notifications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsNotifications {
    #[default]
    Never,
    /// Every message in the channel you have open.
    OpenChannel,
    /// Every message you'd be notified about, wherever it is, and every
    /// message in the channel you have open.
    AllChannels,
}

/// Message text size unless you pick another.
pub const DEFAULT_CHAT_FONT_SIZE: f32 = 16.0;

/// The clock setting, where code that formats times can see it without
/// the app at hand.
static CLOCK_24H: AtomicBool = AtomicBool::new(false);

/// The role-colour setting, likewise.
static ROLE_COLORS: AtomicBool = AtomicBool::new(true);

/// Whether names show in their role's colour.
pub fn role_colors() -> bool {
    ROLE_COLORS.load(Ordering::Relaxed)
}

static SHOW_EMBEDS: AtomicBool = AtomicBool::new(true);
static INLINE_MEDIA: AtomicBool = AtomicBool::new(true);
static ANIMATE_EMOJI: AtomicBool = AtomicBool::new(true);
static ANIMATE_AVATARS: AtomicBool = AtomicBool::new(true);
static SKIN_TONE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether embeds and link previews show under messages.
pub fn show_embeds() -> bool {
    SHOW_EMBEDS.load(Ordering::Relaxed)
}

/// Whether pictures and videos show in chat rather than as files.
pub fn inline_media() -> bool {
    INLINE_MEDIA.load(Ordering::Relaxed)
}

/// Whether animated emoji move.
pub fn animate_emoji() -> bool {
    ANIMATE_EMOJI.load(Ordering::Relaxed)
}

/// The skin tone chosen for emoji, 0 (none) to 5 (dark).
pub fn skin_tone() -> u8 {
    SKIN_TONE.load(Ordering::Relaxed)
}

/// Whether avatars play when hovered.
pub fn animate_avatars() -> bool {
    ANIMATE_AVATARS.load(Ordering::Relaxed)
}

/// How to write a time of day, as `strftime` takes it, in the clock you
/// chose; with seconds if `seconds`.
pub fn time_format(seconds: bool) -> &'static str {
    match (CLOCK_24H.load(Ordering::Relaxed), seconds) {
        (true, false) => "%H:%M",
        (true, true) => "%H:%M:%S",
        (false, false) => "%-I:%M %p",
        (false, true) => "%-I:%M:%S %p",
    }
}

impl AppSettings {
    /// How loud `user` plays in calls, mute included.
    pub fn user_volume(&self, user: Snowflake) -> f32 {
        if self.muted_users.contains(&user) {
            0.0
        } else {
            self.user_volumes
                .get(&user.to_string())
                .copied()
                .unwrap_or(1.0)
        }
    }
}

/// How many emoji Frequently Used remembers.
pub const FREQUENT_EMOJI: usize = 27;

impl AppSettings {
    /// Puts `emoji` first in Frequently Used.
    pub fn note_emoji(&mut self, emoji: &crabcord_api::models::PartialEmoji) {
        let key = emoji.reaction_key();
        self.frequent_emoji.retain(|e| e.reaction_key() != key);
        self.frequent_emoji.insert(0, emoji.clone());
        self.frequent_emoji.truncate(FREQUENT_EMOJI);
    }
}

impl TtsNotifications {
    /// Whether a message is read: one in the open channel if `open`, and
    /// one that would show a notification if `notifies`.
    pub fn reads(self, open: bool, notifies: bool) -> bool {
        match self {
            Self::Never => false,
            Self::OpenChannel => open,
            Self::AllChannels => open || notifies,
        }
    }
}

/// The main window's place and size when not maximized, and whether it
/// was maximized.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeChoice,
    /// A Nitro colour theme's preset id, drawn instead of `theme`.
    pub client_theme: Option<u32>,
    /// The account's theme and colour theme when last seen, so a change
    /// made in another client is followed but a choice made here is kept.
    pub account_theme: Option<(u32, Option<u32>)>,
    pub desktop_notifications: bool,
    pub developer_mode: bool,
    pub show_member_list: bool,
    pub start_minimized: bool,
    /// Closing the window leaves CrabCord running in the tray.
    pub close_to_tray: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// 0.0..=2.0
    pub input_volume: f32,
    /// 0.0..=2.0
    pub output_volume: f32,
    pub input_mode: InputMode,
    /// Voice activity threshold in dBFS.
    pub vad_threshold_db: f32,
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub automatic_gain_control: bool,
    /// Shows your camera before it's turned on in a call.
    pub always_preview_video: bool,
    /// Whether to play interface sounds: messages, calls, mute and so on.
    pub play_sounds: bool,
    /// Sites whose masked links open without asking.
    pub trusted_domains: Vec<String>,
    /// The channel open when CrabCord last closed, reopened on start.
    pub last_channel: Option<Snowflake>,
    /// The voice channel you were in when CrabCord last closed, offered
    /// again on start as Discord does.
    pub last_voice_channel: Option<Snowflake>,
    /// Where the window was when CrabCord last closed, to open there again
    /// as Discord does.
    pub window: Option<SavedWindow>,
    /// Shortcuts you've changed: action name to keystroke ("ctrl-shift-m").
    pub keybinds: BTreeMap<String, String>,
    pub streamer_mode: bool,
    pub streamer: StreamerOptions,
    /// Underline misspelled words in the composer.
    pub spellcheck: bool,
    /// The languages spelling is checked in, by [`crate::spell::LANGUAGES`]
    /// code.
    pub spellcheck_languages: Vec<String>,
    /// Read /tts messages aloud in the open channel, and allow sending them.
    pub tts: bool,
    pub tts_notifications: TtsNotifications,
    pub stream_quality: StreamQuality,
    /// Send what the computer is playing along with a Go Live stream.
    pub stream_audio: bool,
    /// Blur what's behind you on camera.
    pub background_blur: bool,
    /// Words added to the dictionary, lowercase.
    pub dictionary: Vec<String>,
    /// How loud each person plays in calls, by user ID, where it isn't 1.
    pub user_volumes: BTreeMap<String, f32>,
    /// People muted in calls for you alone.
    pub muted_users: Vec<Snowflake>,
    /// Emoji picked lately, most recent first: the picker's Frequently
    /// Used row and the quick reactions over a hovered message.
    pub frequent_emoji: Vec<crabcord_api::models::PartialEmoji>,
    /// The skin tone emoji are picked in, 0 (none) to 5 (dark), as the
    /// picker's hand chooses it.
    pub emoji_skin_tone: u8,
    /// Messages without avatars, a line each.
    pub compact: bool,
    /// The size of message text, in pixels.
    pub chat_font_size: f32,
    /// How large everything is drawn: 1 is as designed.
    pub zoom: f32,
    /// Times as 18:30 rather than 6:30 PM.
    pub clock_24h: bool,
    /// Names in the colour of their highest coloured role.
    pub role_colors: bool,
    /// Link previews and embeds under messages.
    pub show_embeds: bool,
    /// Pictures and videos shown in chat, rather than as files to open.
    pub inline_media: bool,
    /// Animated emoji move; otherwise they show still.
    pub animate_emoji: bool,
    /// Less movement: still emoji, and avatars that don't play on hover.
    pub reduced_motion: bool,
}

/// The resolution and frame rate a Go Live stream is sent at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamQuality {
    /// Frame height: 720, 1080 or 1440, or 0 for the screen's own size.
    pub resolution: u32,
    pub fps: u32,
}

impl Default for StreamQuality {
    fn default() -> Self {
        Self {
            resolution: 720,
            fps: 30,
        }
    }
}

impl StreamQuality {
    pub const RESOLUTIONS: [u32; 4] = [720, 1080, 1440, 0];
    pub const FRAME_RATES: [u32; 3] = [15, 30, 60];

    /// Without Nitro, Discord streams at up to 720p and 30 frames a second.
    pub fn allowed(self, nitro: bool) -> bool {
        nitro || (self.resolution == 720 && self.fps <= 30)
    }

    pub fn resolution_label(resolution: u32) -> String {
        match resolution {
            0 => "Source".to_owned(),
            height => format!("{height}p"),
        }
    }

    /// The quality to send at, falling back to the default when this one
    /// needs Nitro the account doesn't have.
    pub fn video(self, nitro: bool) -> crabcord_voice::VideoQuality {
        let quality = if self.allowed(nitro) {
            self
        } else {
            Self::default()
        };
        let (width, height) = match quality.resolution {
            // Big enough for any screen up to 4K.
            0 => (3840, 2160),
            height => (height * 16 / 9, height),
        };
        crabcord_voice::VideoQuality::new(width, height, quality.fps)
    }
}

/// What Streamer Mode hides or silences while it's on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamerOptions {
    /// Your email, phone number and linked accounts.
    pub hide_personal_info: bool,
    /// Invite links you create, and server invite codes.
    pub hide_invite_links: bool,
    pub disable_sounds: bool,
    pub disable_notifications: bool,
}

impl Default for StreamerOptions {
    fn default() -> Self {
        Self {
            hide_personal_info: true,
            hide_invite_links: true,
            disable_sounds: true,
            disable_notifications: true,
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            client_theme: None,
            account_theme: None,
            desktop_notifications: true,
            developer_mode: false,
            show_member_list: true,
            start_minimized: false,
            close_to_tray: true,
            input_device: None,
            output_device: None,
            input_volume: 1.0,
            output_volume: 1.0,
            input_mode: InputMode::VoiceActivity,
            vad_threshold_db: -50.0,
            noise_suppression: true,
            echo_cancellation: true,
            automatic_gain_control: true,
            always_preview_video: true,
            play_sounds: true,
            trusted_domains: Vec::new(),
            last_channel: None,
            last_voice_channel: None,
            window: None,
            keybinds: BTreeMap::new(),
            streamer_mode: false,
            streamer: StreamerOptions::default(),
            spellcheck: true,
            spellcheck_languages: vec![crate::spell::US_ENGLISH.to_owned()],
            tts: true,
            tts_notifications: TtsNotifications::Never,
            stream_quality: StreamQuality::default(),
            stream_audio: true,
            background_blur: false,
            dictionary: Vec::new(),
            user_volumes: BTreeMap::new(),
            muted_users: Vec::new(),
            frequent_emoji: Vec::new(),
            emoji_skin_tone: 0,
            compact: false,
            chat_font_size: DEFAULT_CHAT_FONT_SIZE,
            zoom: 1.0,
            clock_24h: false,
            role_colors: true,
            show_embeds: true,
            inline_media: true,
            animate_emoji: true,
            reduced_motion: false,
        }
    }
}

impl Global for AppSettings {}

impl AppSettings {
    /// The voice processing stages switched on.
    pub fn voice_processing(&self) -> crabcord_voice::processing::Stages {
        crabcord_voice::processing::Stages {
            echo_cancellation: self.echo_cancellation,
            noise_suppression: self.noise_suppression,
            automatic_gain: self.automatic_gain_control,
        }
    }

    /// The Streamer Mode choices in effect, or None while it's off.
    fn streaming(&self) -> Option<StreamerOptions> {
        self.streamer_mode.then_some(self.streamer)
    }

    pub fn hide_personal_info(&self) -> bool {
        self.streaming().is_some_and(|s| s.hide_personal_info)
    }

    pub fn hide_invite_links(&self) -> bool {
        self.streaming().is_some_and(|s| s.hide_invite_links)
    }

    pub fn sounds_enabled(&self) -> bool {
        self.play_sounds && !self.streaming().is_some_and(|s| s.disable_sounds)
    }

    pub fn notifications_enabled(&self) -> bool {
        self.desktop_notifications && !self.streaming().is_some_and(|s| s.disable_notifications)
    }

    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("crabcord").join("settings.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            // The first run has no settings file yet.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                tracing::warn!("could not read settings, using defaults: {err}");
                return Self::default();
            }
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            tracing::warn!("could not parse settings, using defaults: {err}");
            Self::default()
        })
    }

    /// Puts the look settings in effect: theme, zoom, clock and role
    /// colours.
    pub fn apply(&self, cx: &mut App) {
        CLOCK_24H.store(self.clock_24h, Ordering::Relaxed);
        SKIN_TONE.store(self.emoji_skin_tone.min(5), Ordering::Relaxed);
        ROLE_COLORS.store(self.role_colors, Ordering::Relaxed);
        let display = [
            (&SHOW_EMBEDS, self.show_embeds),
            (&INLINE_MEDIA, self.inline_media),
            (&ANIMATE_EMOJI, self.animate_emoji && !self.reduced_motion),
            (&ANIMATE_AVATARS, !self.reduced_motion),
        ];
        for (flag, on) in display {
            flag.store(on, Ordering::Relaxed);
        }
        self.theme.apply(self.client_theme, cx);
        crate::web_font::apply(cx);
        // Everything is sized in rems, which follow the theme's font size.
        let zoom = self.zoom.clamp(0.5, 2.0);
        gpui_kit::component::Theme::global_mut(cx).font_size = gpui_kit::px(16.0 * zoom);
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        let Some(dir) = path.parent() else {
            return;
        };
        // A settings file that failed to serialize is left as it was.
        let result = serde_json::to_vec_pretty(self)
            .map_err(std::io::Error::other)
            .and_then(|json| {
                std::fs::create_dir_all(dir)?;
                std::fs::write(&path, json)
            });
        if let Err(err) = result {
            tracing::warn!("could not save settings: {err}");
        }
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Remembers the open channel; nothing needs redrawing for it.
    pub fn remember_channel(cx: &mut App, channel: Snowflake) {
        let settings = cx.global_mut::<Self>();
        if settings.last_channel != Some(channel) {
            settings.last_channel = Some(channel);
            settings.save();
        }
    }

    /// Applies a change, persists it and refreshes windows.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let settings = cx.global_mut::<Self>();
        change(settings);
        settings.save();
        settings.clone().apply(cx);
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use super::{AppSettings, TtsNotifications};

    #[test]
    fn times_follow_the_clock_setting() {
        use chrono::NaiveTime;
        let evening = NaiveTime::from_hms_opt(18, 30, 5).unwrap();
        super::CLOCK_24H.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            evening.format(super::time_format(false)).to_string(),
            "18:30"
        );
        assert_eq!(
            evening.format(super::time_format(true)).to_string(),
            "18:30:05"
        );
        super::CLOCK_24H.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            evening.format(super::time_format(false)).to_string(),
            "6:30 PM"
        );
    }

    #[test]
    fn a_muted_user_plays_silently_whatever_their_volume() {
        use crabcord_api::Snowflake;
        let mut settings = AppSettings::default();
        assert_eq!(settings.user_volume(Snowflake(1)), 1.0);
        settings.user_volumes.insert("1".into(), 1.5);
        assert_eq!(settings.user_volume(Snowflake(1)), 1.5);
        settings.muted_users.push(Snowflake(1));
        assert_eq!(settings.user_volume(Snowflake(1)), 0.0);
    }

    #[test]
    fn tts_notifications_read_what_each_choice_says() {
        let read = |choice: TtsNotifications| {
            [(true, false), (false, true), (false, false)]
                .map(|(open, notifies)| choice.reads(open, notifies))
        };
        assert_eq!(read(TtsNotifications::Never), [false, false, false]);
        assert_eq!(read(TtsNotifications::OpenChannel), [true, false, false]);
        assert_eq!(read(TtsNotifications::AllChannels), [true, true, false]);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let settings: AppSettings = serde_json::from_str(r#"{"theme": "light"}"#).unwrap();
        assert_eq!(settings.theme, super::ThemeChoice::Light);
        assert!(settings.desktop_notifications);
        assert_eq!(settings.input_volume, 1.0);
    }

    #[test]
    fn streams_need_nitro_above_720p30() {
        use super::StreamQuality;
        let hd = StreamQuality {
            resolution: 1080,
            fps: 60,
        };
        assert_eq!(hd.video(true).max_height, 1080);
        assert_eq!(hd.video(true).fps, 60);
        assert_eq!(hd.video(false), StreamQuality::default().video(false));
        let slow = StreamQuality {
            resolution: 720,
            fps: 15,
        };
        assert!(slow.allowed(false));
        assert_eq!(slow.video(false).max_width, 1280);
    }

    #[test]
    fn streamer_mode_only_hides_what_it_is_set_to() {
        let mut settings = AppSettings::default();
        assert!(settings.sounds_enabled() && settings.notifications_enabled());
        assert!(!settings.hide_personal_info() && !settings.hide_invite_links());

        settings.streamer_mode = true;
        assert!(!settings.sounds_enabled() && !settings.notifications_enabled());
        assert!(settings.hide_personal_info() && settings.hide_invite_links());

        settings.streamer.disable_sounds = false;
        settings.play_sounds = false;
        assert!(
            !settings.sounds_enabled(),
            "the sounds switch still applies"
        );
        settings.play_sounds = true;
        assert!(settings.sounds_enabled());
    }
}
