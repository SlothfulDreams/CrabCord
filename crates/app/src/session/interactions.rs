//! Apps in chat: slash commands, message components and modals.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use anyhow::Context as _;

use chrono::Utc;
use crabcord_api::Snowflake;
use crabcord_api::commands::CommandEntry;
use crabcord_api::interactions::{ComponentUse, InteractionTarget};
use crabcord_store::Change;
use gpui_kit::*;

use super::{Session, SessionEvent, on_tokio};

impl Session {
    /// The slash commands usable in `channel`: the server's (or the DM's)
    /// and your own apps'. Starts fetching any index not loaded yet.
    pub fn commands(&mut self, channel: Snowflake, cx: &mut Context<Self>) -> Vec<CommandEntry> {
        let mut commands = Vec::new();
        for scope in self.command_scopes(channel) {
            match self.command_indexes.get(&scope) {
                Some(entries) => commands.extend(entries.iter().cloned()),
                None => self.fetch_command_index(scope, cx),
            }
        }
        commands
    }

    /// Where `channel`'s commands come from: its server (or DM) and your
    /// own apps.
    fn command_scopes(&self, channel: Snowflake) -> [String; 2] {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let place = match guild {
            Some(guild) => format!("/guilds/{guild}"),
            None => format!("/channels/{channel}"),
        };
        [place, "/users/@me".to_owned()]
    }

    /// Whether every index for `channel` has loaded or given up.
    fn commands_settled(&self, channel: Snowflake) -> bool {
        self.command_scopes(channel).iter().all(|scope| {
            self.command_indexes.contains_key(scope) || self.failed_indexes.contains(scope)
        })
    }

    fn fetch_command_index(&mut self, scope: String, cx: &mut Context<Self>) {
        if !self.fetching_indexes.insert(scope.clone()) {
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            for _ in 0..COMMAND_INDEX_ATTEMPTS {
                let (client, path) = (client.clone(), scope.clone());
                match on_tokio(async move { client.command_index(&path).await }).await {
                    Ok(index) if !index.is_null() => {
                        let entries = Rc::new(crabcord_api::commands::entries(&index));
                        this.update(cx, |this, _| {
                            this.fetching_indexes.remove(&scope);
                            this.failed_indexes.remove(&scope);
                            this.command_indexes.insert(scope, entries);
                        })
                        .ok();
                        return;
                    }
                    // Still being built: Discord asks to try again shortly.
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!(%scope, "command index failed: {err}");
                        break;
                    }
                }
                cx.background_executor().timer(COMMAND_INDEX_RETRY).await;
            }
            this.update(cx, |this, _| {
                this.fetching_indexes.remove(&scope);
                this.failed_indexes.insert(scope);
            })
            .ok();
        })
        .detach();
    }

    /// Runs `text` as a slash command if it names one. Ok(false) means it
    /// isn't a command and should be sent as a message.
    pub fn run_command(
        &mut self,
        channel: Snowflake,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        let commands = self.commands(channel, cx);
        let Some((entry, args)) = crabcord_api::commands::resolve(&commands, text) else {
            // It may name a command that hasn't loaded yet; don't post it.
            anyhow::ensure!(
                self.commands_settled(channel),
                "Commands are still loading. Try again in a moment."
            );
            return Ok(false);
        };
        let options = crabcord_api::commands::parse_options(entry, args)?;
        let session_id = self
            .store
            .session_id
            .clone()
            .context("Not connected to Discord")?;
        let guild_id = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let body = crabcord_api::commands::command_interaction(
            InteractionTarget {
                application_id: entry.application_id,
                channel_id: channel,
                guild_id,
                session_id: &session_id,
                nonce: interaction_nonce(),
            },
            entry,
            options,
        );
        self.fire(cx, |client| async move { client.interact(body).await });
        Ok(true)
    }

    /// Sends a button press or menu choice on `message` to its app. The
    /// component shows as working until the gateway says how it went.
    pub fn use_component(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        used: ComponentUse,
        cx: &mut Context<Self>,
    ) {
        let in_flight = self.component_pending(message, &used.custom_id);
        let Some(session_id) = self.store.session_id.clone() else {
            return;
        };
        let Some(found) = self.store.messages(channel).and_then(|c| c.find(message)) else {
            return;
        };
        if in_flight {
            return;
        }
        let Some(application_id) = found
            .application_id
            .or_else(|| found.author.bot.then_some(found.author.id))
        else {
            return;
        };
        let flags = found.flags;
        let guild_id = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let nonce = interaction_nonce();
        let body = crabcord_api::interactions::component_interaction(
            InteractionTarget {
                application_id,
                channel_id: channel,
                guild_id,
                session_id: &session_id,
                nonce,
            },
            message,
            flags,
            &used,
        );
        let nonce = nonce.to_string();
        self.pending_interactions.insert(
            nonce.clone(),
            PendingInteraction {
                channel,
                message,
                custom_id: used.custom_id,
            },
        );
        self.failed_interactions.remove(&message);
        cx.emit(SessionEvent::Changed(Change::Messages(channel)));
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.interact(body).await }).await;
            if result.is_ok() {
                cx.background_executor().timer(INTERACTION_TIMEOUT).await;
            }
            // Settling twice does nothing, so this only catches replies that
            // never came.
            this.update(cx, |this, cx| {
                this.settle_interaction_nonce(&nonce, true, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Whether a component on `message` is waiting on its app.
    pub fn component_pending(&self, message: Snowflake, custom_id: &str) -> bool {
        self.pending_interactions
            .values()
            .any(|p| p.message == message && p.custom_id == custom_id)
    }

    /// Whether the last component used on `message` failed.
    pub fn interaction_failed(&self, message: Snowflake) -> bool {
        self.failed_interactions.contains(&message)
    }

    pub(super) fn settle_interaction(
        &mut self,
        status: &crabcord_gateway::InteractionStatus,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(nonce) = &status.nonce {
            self.settle_interaction_nonce(nonce, failed, cx);
        }
    }

    pub(super) fn settle_interaction_nonce(
        &mut self,
        nonce: &str,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_interactions.remove(nonce) else {
            return;
        };
        if failed {
            self.failed_interactions.insert(pending.message);
        }
        cx.emit(SessionEvent::Changed(Change::Messages(pending.channel)));
    }

    /// Submits an app's form with `values` by input `custom_id`.
    pub fn submit_modal(
        &mut self,
        modal: &crabcord_gateway::InteractionModal,
        values: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.store.session_id.clone() else {
            return;
        };
        let guild_id = self
            .store
            .channels
            .get(&modal.channel_id)
            .and_then(|c| c.guild_id);
        let components: Vec<_> = modal
            .components
            .iter()
            .map(|c| crabcord_api::interactions::modal_answer(c, values))
            .collect();
        let body = crabcord_api::interactions::modal_submit(
            InteractionTarget {
                application_id: modal.application.id,
                channel_id: modal.channel_id,
                guild_id,
                session_id: &session_id,
                nonce: interaction_nonce(),
            },
            modal.id,
            &modal.custom_id,
            &components,
        );
        self.fire(cx, |client| async move { client.interact(body).await });
    }

    /// Fetches the names of apps with activities running, once each.
    pub(super) fn load_app_names(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<(Snowflake, Option<Snowflake>)> = self
            .store
            .activities
            .values()
            .flatten()
            .filter(|a| self.requested_app_names.insert(a.application_id))
            .map(|a| (a.application_id, a.location.guild_id))
            .collect();
        for (app, guild) in missing {
            let client = self.client.clone();
            cx.spawn(async move |this, cx| {
                let name = on_tokio(async move { client.application_name(app).await }).await;
                let Ok(name) =
                    name.inspect_err(|err| tracing::debug!(%app, "app name lookup failed: {err}"))
                else {
                    return;
                };
                this.update(cx, |this, cx| {
                    this.store.app_names.insert(app, name);
                    cx.emit(SessionEvent::Changed(Change::Channels(guild)));
                })
                .ok();
            })
            .detach();
        }
    }
}

/// A nonce for an interaction: a snowflake for now, as the web client uses.
fn interaction_nonce() -> Snowflake {
    Snowflake::from_timestamp_ms(Utc::now().timestamp_millis().max(0) as u64)
}

/// Tries at fetching a slash command index Discord is still building.
const COMMAND_INDEX_ATTEMPTS: usize = 4;

const COMMAND_INDEX_RETRY: Duration = Duration::from_secs(5);

/// How long a button or menu waits for its app before showing it failed.
/// Apps must answer within 3 seconds, after which Discord reports failure
/// itself, so a longer silence means the gateway's reply was lost.
const INTERACTION_TIMEOUT: Duration = Duration::from_secs(15);

/// A component interaction sent from this session, until Discord answers.
pub(super) struct PendingInteraction {
    channel: Snowflake,
    message: Snowflake,
    custom_id: String,
}
