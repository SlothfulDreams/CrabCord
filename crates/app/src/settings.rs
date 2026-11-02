//! Client preferences stored in the config directory (separate from the
//! account settings Discord syncs).

use std::path::PathBuf;

use crabcord_api::Snowflake;
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    Dark,
    Light,
}

impl ThemeChoice {
    /// Switches both CrabCord's palette and gpui-kit's component theme.
    pub fn apply(self, cx: &mut App) {
        crate::theme::set_light(self == ThemeChoice::Light);
        let mode = match self {
            ThemeChoice::Dark => gpui_kit::component::ThemeMode::Dark,
            ThemeChoice::Light => gpui_kit::component::ThemeMode::Light,
        };
        gpui_kit::component::Theme::change(mode, None, cx);
        // Primary buttons, switches and sliders take CrabCord's accent.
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    #[default]
    VoiceActivity,
    PushToTalk,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeChoice,
    pub desktop_notifications: bool,
    pub developer_mode: bool,
    pub show_member_list: bool,
    pub start_minimized: bool,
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
    /// The channel open when CrabCord last closed, reopened on start.
    pub last_channel: Option<Snowflake>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            desktop_notifications: true,
            developer_mode: false,
            show_member_list: true,
            start_minimized: false,
            input_device: None,
            output_device: None,
            input_volume: 1.0,
            output_volume: 1.0,
            input_mode: InputMode::VoiceActivity,
            vad_threshold_db: -50.0,
            noise_suppression: true,
            last_channel: None,
        }
    }
}

impl Global for AppSettings {}

impl AppSettings {
    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("crabcord").join("settings.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        let result = std::fs::create_dir_all(path.parent().expect("has parent")).and_then(|_| {
            std::fs::write(&path, serde_json::to_vec_pretty(self).unwrap_or_default())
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
        settings.theme.apply(cx);
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use super::AppSettings;

    #[test]
    fn missing_fields_use_defaults() {
        let settings: AppSettings = serde_json::from_str(r#"{"theme": "light"}"#).unwrap();
        assert_eq!(settings.theme, super::ThemeChoice::Light);
        assert!(settings.desktop_notifications);
        assert_eq!(settings.input_volume, 1.0);
    }
}
