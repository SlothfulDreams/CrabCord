//! The soundboard, and the sounds the app itself makes.

use std::sync::Arc;
use std::time::Duration;

use crabcord_api::Snowflake;
use crabcord_api::models::SoundboardSound;
use crabcord_gateway::Command;
use crabcord_voice::sounds::Sound;
use gpui_kit::*;

use super::{Session, on_tokio};
use crate::settings::AppSettings;

impl Session {
    /// The sounds you can play, grouped and titled: the call's server
    /// first, then your other servers' (with Nitro), then Discord's own.
    /// Starts loading whatever isn't here yet.
    pub fn soundboard(&mut self, cx: &mut Context<Self>) -> Vec<(String, Vec<SoundboardSound>)> {
        if self.default_sounds.is_none() {
            self.default_sounds = Some(Arc::default());
            let client = self.client.clone();
            cx.spawn(async move |this, cx| {
                let sounds = on_tokio(async move { client.default_sounds().await }).await;
                this.update(cx, |this, cx| match sounds {
                    Ok(sounds) => {
                        this.default_sounds = Some(Arc::new(sounds));
                        cx.notify();
                    }
                    // Try again next time the soundboard opens.
                    Err(err) => {
                        tracing::debug!("default sounds failed: {err}");
                        this.default_sounds = None;
                    }
                })
                .ok();
            })
            .detach();
        }
        if !self.sounds_requested {
            self.sounds_requested = true;
            let guilds = self.store.guilds.keys().copied().collect();
            self.gateway.send(Command::RequestSoundboardSounds(guilds));
        }
        let call_guild = self.voice.as_ref().and_then(|c| c.guild_id);
        let nitro = self
            .store
            .me
            .as_ref()
            .is_some_and(|me| me.premium_type.unwrap_or(0) > 0);
        let mut groups = Vec::new();
        let mut guilds: Vec<Snowflake> = self.guild_sounds.keys().copied().collect();
        guilds.sort_by_key(|g| Some(*g) != call_guild);
        for guild in guilds {
            if Some(guild) != call_guild && !nitro {
                continue;
            }
            let sounds: Vec<SoundboardSound> = self.guild_sounds[&guild]
                .iter()
                .filter(|s| s.available)
                .cloned()
                .collect();
            let name = self
                .store
                .guilds
                .get(&guild)
                .map_or_default(|g| g.properties.name.clone());
            if !sounds.is_empty() {
                groups.push((name, sounds));
            }
        }
        if let Some(defaults) = self.default_sounds.as_ref().filter(|d| !d.is_empty()) {
            groups.push(("Default".to_owned(), defaults.to_vec()));
        }
        groups
    }

    /// Plays `sound` to your call, and to you.
    pub fn send_sound(&mut self, sound: SoundboardSound, cx: &mut Context<Self>) {
        let Some(channel) = self.voice.as_ref().map(|c| c.channel_id) else {
            return;
        };
        self.play_sound(sound.sound_id, sound.volume, cx);
        self.fire(cx, move |client| async move {
            client.send_sound(channel, &sound).await
        });
    }

    /// Someone else in your call played a sound.
    pub(super) fn on_voice_effect(
        &mut self,
        effect: &crabcord_gateway::VoiceChannelEffect,
        cx: &mut Context<Self>,
    ) {
        let in_call = self
            .voice
            .as_ref()
            .is_some_and(|c| c.channel_id == effect.channel_id);
        let Some(sound) = effect.sound_id else {
            return;
        };
        if !in_call || effect.user_id == self.store.my_id() || self.voice_settings.deafened() {
            return;
        }
        self.play_sound(sound, effect.sound_volume.unwrap_or(1.0), cx);
    }

    /// Plays a sound on your speakers, downloading it the first time.
    fn play_sound(&mut self, sound: Snowflake, volume: f32, cx: &mut Context<Self>) {
        self.playing_sounds.retain(|p| !p.finished());
        let settings = AppSettings::get(cx);
        let (output, volume) = (
            settings.output_device.clone(),
            volume * settings.output_volume,
        );
        let cached = self.decoded_sounds.get(&sound).cloned();
        cx.spawn(async move |this, cx| {
            let samples = match cached {
                Some(samples) => samples,
                None => {
                    let url = crabcord_api::cdn::soundboard_sound(sound);
                    let decoded = on_tokio(async move {
                        let bytes = crabcord_api::http::fetch_media(&url).await?;
                        let decoding = tokio::task::spawn_blocking(move || {
                            crabcord_voice::clip::decode_sound(bytes)
                        });
                        anyhow::Ok(decoding.await??)
                    })
                    .await;
                    let Ok(samples) = decoded.inspect_err(
                        |err| tracing::debug!(%sound, "soundboard sound failed: {err}"),
                    ) else {
                        return;
                    };
                    let samples: Arc<[f32]> = samples.into();
                    this.update(cx, |this, _| {
                        this.decoded_sounds.insert(sound, samples.clone());
                    })
                    .ok();
                    samples
                }
            };
            let length = Duration::from_secs_f64(
                samples.len() as f64 / f64::from(crabcord_voice::audio::SAMPLE_RATE),
            );
            // Deafening while it downloaded silences it.
            let deafened = this
                .update(cx, |this, _| this.voice_settings.deafened())
                .unwrap_or(true);
            if deafened {
                return;
            }
            let player = cx
                .background_executor()
                .spawn(async move {
                    crabcord_voice::clip::ClipPlayer::start(samples, 0, output, volume)
                })
                .await;
            let Ok(player) = player.inspect_err(
                |err| tracing::debug!(%sound, "couldn't play soundboard sound: {err}"),
            ) else {
                return;
            };
            this.update(cx, |this, _| this.playing_sounds.push(player))
                .ok();
            // Close the speakers once it's done, rather than at the next sound.
            cx.background_executor()
                .timer(length + Duration::from_millis(500))
                .await;
            this.update(cx, |this, _| this.playing_sounds.retain(|p| !p.finished()))
                .ok();
        })
        .detach();
    }

    /// Plays an interface sound, unless sounds are turned off.
    pub(super) fn play_ui_sound(&mut self, sound: Sound, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        if !settings.sounds_enabled() {
            return;
        }
        self.ui_sounds.retain(|p| !p.finished());
        let (output, volume) = (settings.output_device.clone(), settings.output_volume);
        let samples: Arc<[f32]> = crabcord_voice::sounds::samples(sound).into();
        cx.spawn(async move |this, cx| {
            let player = cx
                .background_executor()
                .spawn(async move {
                    crabcord_voice::clip::ClipPlayer::start(samples, 0, output, volume)
                })
                .await;
            match player {
                Ok(player) => {
                    this.update(cx, |this, _| this.ui_sounds.push(player)).ok();
                }
                Err(err) => tracing::debug!(?sound, "couldn't play interface sound: {err}"),
            }
        })
        .detach();
    }

    /// The server's own soundboard sounds, as far as they've arrived.
    pub fn guild_sounds(&self, guild: Snowflake) -> &[SoundboardSound] {
        self.guild_sounds.get(&guild).map_or(&[], Vec::as_slice)
    }
}
