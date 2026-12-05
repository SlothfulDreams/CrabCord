//! Messages: reading, sending, editing, reactions, pins, search, read state
//! and saved messages.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wreq::Method;

use super::{Body, Client, encode_path};
use crate::Snowflake;
use crate::error::{Error, Result};
use crate::models::*;

impl Client {
    /// A page of your saved messages, most recently saved first, starting
    /// after the `before` cursor of the page before.
    pub async fn saved_messages(&self, before: Option<&str>) -> Result<SavedPage> {
        let mut path = "/users/@me/saved-messages/bookmarks?limit=25".to_owned();
        if let Some(before) = before {
            path.push_str(&format!("&before={}", encode_path(before)));
        }
        match self.get::<serde_json::Value>(&path).await {
            Ok(body) => Ok(SavedPage::from_json(&body)),
            // Discord's answer while nothing has been saved yet.
            Err(Error::Api { status: 404, .. }) => Ok(SavedPage::default()),
            Err(err) => Err(err),
        }
    }

    /// Saves a message for later, as the message menu does.
    pub async fn save_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/users/@me/saved-messages/{channel}/{message}"),
            serde_json::json!({ "source": "context_menu" }),
        )
        .await
    }

    pub async fn unsave_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/users/@me/saved-messages/{channel}/{message}"),
        )
        .await
    }

    pub async fn messages(&self, channel: Snowflake, query: MessagesQuery) -> Result<Vec<Message>> {
        let mut path = format!(
            "/channels/{channel}/messages?limit={}",
            query.limit.clamp(1, 100)
        );
        match query.anchor {
            Some(Anchor::Before(id)) => path.push_str(&format!("&before={id}")),
            Some(Anchor::After(id)) => path.push_str(&format!("&after={id}")),
            Some(Anchor::Around(id)) => path.push_str(&format!("&around={id}")),
            None => {}
        }
        self.get(&path).await
    }

    pub async fn create_message(
        &self,
        channel: Snowflake,
        message: CreateMessage,
    ) -> Result<Message> {
        self.create_message_with(channel, message, None).await
    }

    /// [`Self::create_message`], sent again with the captcha Discord
    /// demanded for it, once solved.
    pub async fn create_message_with(
        &self,
        channel: Snowflake,
        message: CreateMessage,
        captcha: Option<&crate::error::CaptchaAnswer>,
    ) -> Result<Message> {
        let path = format!("/channels/{channel}/messages");
        let proof = captcha.map_or(super::Proof::None, super::Proof::Captcha);
        if message.files.is_empty() {
            let body = Body::Json(serde_json::to_value(&message)?);
            let bytes = self
                .request_raw_with_mfa(Method::POST, &path, body, proof)
                .await?;
            return super::parse_reply(&bytes);
        }
        let message = Arc::new(message);
        let form = move || {
            let mut form = wreq::multipart::Form::new().text(
                "payload_json",
                serde_json::to_string(&*message).expect("message serializes"),
            );
            for (index, file) in message.files.iter().enumerate() {
                let mut part = wreq::multipart::Part::stream(file.data.clone())
                    .file_name(file.filename.clone());
                if let Some(mime) = file.content_type {
                    part = part.mime_str(mime).expect("content types are valid");
                }
                form = form.part(format!("files[{index}]"), part);
            }
            form
        };
        let bytes = self
            .request_raw_with_mfa(Method::POST, &path, Body::Multipart(Box::new(form)), proof)
            .await?;
        super::parse_reply(&bytes)
    }

    pub async fn edit_message(
        &self,
        channel: Snowflake,
        message: Snowflake,
        content: &str,
    ) -> Result<Message> {
        self.send_json(
            Method::PATCH,
            &format!("/channels/{channel}/messages/{message}"),
            serde_json::json!({ "content": content }),
        )
        .await
    }

    pub async fn delete_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}/messages/{message}"),
        )
        .await
    }

    pub async fn pinned_messages(&self, channel: Snowflake) -> Result<Vec<Message>> {
        self.get(&format!("/channels/{channel}/pins")).await
    }

    pub async fn pin_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(Method::PUT, &format!("/channels/{channel}/pins/{message}"))
            .await
    }

    pub async fn unpin_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}/pins/{message}"),
        )
        .await
    }

    /// Votes for `answers` on a message's poll; an empty list takes the
    /// vote back. The web client sends answer IDs as strings.
    pub async fn vote_poll(
        &self,
        channel: Snowflake,
        message: Snowflake,
        answers: &[u64],
    ) -> Result<()> {
        let answer_ids: Vec<String> = answers.iter().map(u64::to_string).collect();
        self.send_json_discard(
            Method::PUT,
            &format!("/channels/{channel}/polls/{message}/answers/@me"),
            serde_json::json!({ "answer_ids": answer_ids }),
        )
        .await
    }

    pub async fn add_reaction(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
        burst: bool,
    ) -> Result<()> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/@me?location=Message&type={}",
            encode_path(&emoji.reaction_key()),
            u8::from(burst)
        );
        self.send_empty(Method::PUT, &path).await
    }

    pub async fn remove_reaction(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
        burst: bool,
    ) -> Result<()> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/{}/@me?location=Message",
            encode_path(&emoji.reaction_key()),
            u8::from(burst)
        );
        self.send_empty(Method::DELETE, &path).await
    }

    /// Who reacted to a message with `emoji` (the first 100), as a super
    /// reaction if `burst`.
    pub async fn reactors(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
        burst: bool,
    ) -> Result<Vec<User>> {
        self.get(&format!(
            "/channels/{channel}/messages/{message}/reactions/{}?limit=100&type={}",
            encode_path(&emoji.reaction_key()),
            u8::from(burst)
        ))
        .await
    }

    /// Publishes a message in an announcement channel to the servers
    /// following it.
    pub async fn crosspost(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/messages/{message}/crosspost"),
            serde_json::json!({}),
        )
        .await
    }

    pub async fn trigger_typing(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(Method::POST, &format!("/channels/{channel}/typing"))
            .await
    }

    /// Marks a channel as read up to `message`.
    pub async fn ack_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/messages/{message}/ack"),
            serde_json::json!({ "token": null }),
        )
        .await
    }

    /// Searches a guild (or, with `scope` set to a DM, a private channel).
    pub async fn search_messages(
        &self,
        scope: SearchScope,
        query: &SearchQuery,
    ) -> Result<SearchResults> {
        let mut path = match scope {
            SearchScope::Guild(guild) => format!("/guilds/{guild}/messages/search?"),
            SearchScope::Channel(channel) => format!("/channels/{channel}/messages/search?"),
        };
        let mut params = Vec::new();
        let mut param = |key: &str, value: &str| {
            params.push(format!("{key}={}", encode_path(value)));
        };
        if !query.content.is_empty() {
            param("content", &query.content);
        }
        for has in &query.has {
            param("has", has);
        }
        for author in &query.author_ids {
            param("author_id", &author.to_string());
        }
        for user in &query.mentions {
            param("mentions", &user.to_string());
        }
        for channel in &query.channel_ids {
            param("channel_id", &channel.to_string());
        }
        if query.offset > 0 {
            param("offset", &query.offset.to_string());
        }
        param("include_nsfw", "true");
        path.push_str(&params.join("&"));
        self.get(&path).await
    }

    /// Recent messages that mention the current user.
    pub async fn recent_mentions(&self, before: Option<Snowflake>) -> Result<Vec<Message>> {
        let mut path = "/users/@me/mentions?limit=25&roles=true&everyone=true".to_owned();
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        self.get(&path).await
    }

    /// Marks many channels read at once (e.g. a whole server).
    pub async fn ack_bulk(&self, acks: &[(Snowflake, Snowflake)]) -> Result<()> {
        let read_states: Vec<_> = acks
            .iter()
            .map(|(channel, message)| {
                serde_json::json!({ "channel_id": channel, "message_id": message, "read_state_type": 0 })
            })
            .collect();
        self.send_json_discard(
            Method::POST,
            "/read-states/ack-bulk",
            serde_json::json!({ "read_states": read_states }),
        )
        .await
    }

    /// Moves the read marker back so `message` and later are unread.
    pub async fn mark_unread(
        &self,
        channel: Snowflake,
        before: Snowflake,
        mention_count: u32,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/messages/{before}/ack"),
            serde_json::json!({ "manual": true, "mention_count": mention_count }),
        )
        .await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScope {
    Guild(Snowflake),
    Channel(Snowflake),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub content: String,
    /// `link`, `embed`, `file`, `video`, `image`, `sound`, `sticker`, `poll`...
    pub has: Vec<String>,
    pub author_ids: Vec<Snowflake>,
    pub channel_ids: Vec<Snowflake>,
    /// Messages mentioning these users.
    pub mentions: Vec<Snowflake>,
    pub offset: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchResults {
    pub total_results: u32,
    /// Each hit is wrapped in a one-element array.
    pub messages: Vec<Vec<Message>>,
    /// Set while Discord is still indexing (HTTP 202).
    pub doing_deep_historical_index: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Anchor {
    Before(Snowflake),
    After(Snowflake),
    Around(Snowflake),
}

#[derive(Debug, Clone, Copy)]
pub struct MessagesQuery {
    pub limit: u8,
    pub anchor: Option<Anchor>,
}

impl Default for MessagesQuery {
    fn default() -> Self {
        Self {
            limit: 50,
            anchor: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CreateMessage {
    pub content: String,
    pub nonce: Option<String>,
    pub tts: bool,
    pub flags: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_reference: Option<MessageReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_mentions: Option<AllowedMentions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sticker_ids: Vec<Snowflake>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<serde_json::Value>,
    #[serde(skip)]
    pub files: Vec<UploadFile>,
}

impl CreateMessage {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            nonce: Some(Snowflake::nonce().to_string()),
            ..Default::default()
        }
    }

    /// Gives the file attached last its alt text.
    pub fn described(mut self, description: &str) -> Self {
        if let Some(meta) = self.attachments.last_mut()
            && !description.trim().is_empty()
        {
            meta.description = Some(description.trim().to_owned());
        }
        self
    }

    pub fn attach(mut self, filename: String, data: Vec<u8>, spoiler: bool) -> Self {
        let filename = if spoiler && !filename.starts_with("SPOILER_") {
            format!("SPOILER_{filename}")
        } else {
            filename
        };
        self.attachments.push(AttachmentMeta {
            id: self.files.len() as u32,
            filename: filename.clone(),
            ..Default::default()
        });
        self.files.push(UploadFile {
            filename,
            data: data.into(),
            content_type: None,
        });
        self
    }

    /// A poll, as the web client makes one: an empty message with the
    /// question, text answers, how many hours it runs, and whether more
    /// than one answer may be picked.
    pub fn poll(question: &str, answers: &[String], hours: u32, multiselect: bool) -> Self {
        let answers: Vec<serde_json::Value> = answers
            .iter()
            .map(|text| serde_json::json!({ "poll_media": { "text": text.trim() } }))
            .collect();
        Self {
            nonce: Some(Snowflake::nonce().to_string()),
            poll: Some(serde_json::json!({
                "question": { "text": question.trim() },
                "answers": answers,
                "allow_multiselect": multiselect,
                "duration": hours,
                "layout_type": 1,
            })),
            ..Default::default()
        }
    }

    /// Forwards `message` from `channel` (in `guild`, if any), as the web
    /// client does: an empty message referring to it.
    pub fn forward(guild: Option<Snowflake>, channel: Snowflake, message: Snowflake) -> Self {
        Self {
            nonce: Some(Snowflake::nonce().to_string()),
            message_reference: Some(MessageReference {
                kind: MessageReference::KIND_FORWARD,
                message_id: Some(message),
                channel_id: Some(channel),
                guild_id: guild,
                fail_if_not_exists: None,
            }),
            ..Default::default()
        }
    }

    /// A voice message: an Ogg Opus clip with its length and waveform
    /// (levels 0-255), as the web client sends one.
    pub fn voice_message(ogg: Vec<u8>, duration_secs: f64, waveform: &[u8]) -> Self {
        use base64::Engine as _;
        let filename = "voice-message.ogg".to_owned();
        Self {
            content: String::new(),
            nonce: Some(Snowflake::nonce().to_string()),
            flags: Message::FLAG_IS_VOICE_MESSAGE,
            attachments: vec![AttachmentMeta {
                id: 0,
                filename: filename.clone(),
                duration_secs: Some(duration_secs),
                waveform: Some(base64::engine::general_purpose::STANDARD.encode(waveform)),
                description: None,
            }],
            files: vec![UploadFile {
                filename,
                data: ogg.into(),
                content_type: Some("audio/ogg"),
            }],
            ..Default::default()
        }
    }
}

/// A page of saved messages.
#[derive(Debug, Clone, Default)]
pub struct SavedPage {
    /// The saved messages Discord still has; deleted ones are left out.
    pub messages: Vec<Message>,
    /// Every saved message's channel and ID, deleted ones included.
    pub saved: Vec<(Snowflake, Snowflake)>,
    /// Where the next page starts.
    pub next_before: Option<String>,
    pub has_more: bool,
}

impl SavedPage {
    fn from_json(body: &serde_json::Value) -> Self {
        let results = body["results"].as_array().map_or(&[][..], Vec::as_slice);
        Self {
            messages: results
                .iter()
                .filter_map(|r| serde_json::from_value(r["message"].clone()).ok())
                .collect(),
            saved: results.iter().filter_map(saved_ids).collect(),
            next_before: results
                .last()
                .and_then(|r| r["save_data"]["saved_at"].as_str())
                .map(str::to_owned),
            has_more: body["has_more"].as_bool().unwrap_or(false),
        }
    }
}

/// The channel and message a saved-message payload refers to, wherever
/// the payload keeps them.
pub fn saved_ids(value: &serde_json::Value) -> Option<(Snowflake, Snowflake)> {
    [
        value,
        &value["save_data"],
        &value["saved_message"],
        &value["saved_message"]["save_data"],
    ]
    .into_iter()
    .find_map(|v| {
        let id = |key: &str| v[key].as_str()?.parse::<u64>().ok().map(Snowflake);
        Some((id("channel_id")?, id("message_id")?))
    })
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AllowedMentions {
    pub parse: Vec<String>,
    pub replied_user: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AttachmentMeta {
    pub id: u32,
    pub filename: String,
    /// Alt text: what the picture shows, for those who can't see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waveform: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UploadFile {
    pub filename: String,
    /// Shared, since the upload is built again for each attempt.
    pub data: bytes::Bytes,
    /// Sent as the part's type; otherwise Discord goes by the extension.
    pub content_type: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::encode_path;
    use super::*;

    #[test]
    fn encodes_unicode_emoji() {
        assert_eq!(encode_path("👍"), "%F0%9F%91%8D");
        assert_eq!(encode_path("blob:123"), "blob:123");
    }

    #[test]
    fn create_message_payload() {
        let msg = CreateMessage::text("hi").attach("a.png".into(), vec![1], true);
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["content"], "hi");
        assert_eq!(json["attachments"][0]["filename"], "SPOILER_a.png");
        assert!(json["attachments"][0].get("description").is_none());
        assert!(json.get("files").is_none());

        let msg = CreateMessage::text("hi")
            .attach("cat.png".into(), vec![1], false)
            .described("  a cat asleep ");
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["attachments"][0]["description"], "a cat asleep");
    }

    #[test]
    fn an_attached_file_is_shared_rather_than_copied() {
        let data = vec![1, 2, 3];
        let start = data.as_ptr();
        let msg = CreateMessage::text("hi").attach("a.png".into(), data, false);
        assert_eq!(msg.files[0].data.clone().as_ptr(), start);
    }

    #[test]
    fn saved_pages_keep_ids_and_the_next_cursor() {
        let page = SavedPage::from_json(&serde_json::json!({
            "results": [
                { "message": null,
                  "save_data": { "channel_id": "1", "message_id": "2", "saved_at": "t1" } },
                { "message": null,
                  "save_data": { "channel_id": "3", "message_id": "4", "saved_at": "t2" } },
            ],
            "has_more": true,
        }));
        assert_eq!(
            (page.saved, page.next_before, page.has_more),
            (
                vec![(Snowflake(1), Snowflake(2)), (Snowflake(3), Snowflake(4))],
                Some("t2".to_owned()),
                true
            )
        );
    }

    #[test]
    fn polls_send_their_question_answers_and_duration() {
        let msg = CreateMessage::poll(" Lunch? ", &["Tacos".into(), "Crab".into()], 24, false);
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            (json["content"].clone(), json["poll"].clone()),
            (
                serde_json::json!(""),
                serde_json::json!({
                    "question": { "text": "Lunch?" },
                    "answers": [
                        { "poll_media": { "text": "Tacos" } },
                        { "poll_media": { "text": "Crab" } },
                    ],
                    "allow_multiselect": false,
                    "duration": 24,
                    "layout_type": 1,
                })
            )
        );
    }

    #[test]
    fn forwards_refer_to_the_original_message() {
        let msg = CreateMessage::forward(None, Snowflake(2), Snowflake(3));
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            (json["content"].clone(), json["message_reference"].clone()),
            (
                serde_json::json!(""),
                serde_json::json!({ "type": 1, "message_id": "3", "channel_id": "2" })
            )
        );
    }

    #[test]
    fn voice_messages_carry_their_length_and_waveform() {
        let msg = CreateMessage::voice_message(vec![1], 2.5, &[0, 255]);
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            (
                json["flags"].clone(),
                json["attachments"][0].clone(),
                msg.files[0].content_type
            ),
            (
                serde_json::json!(8192),
                serde_json::json!({
                    "id": 0,
                    "filename": "voice-message.ogg",
                    "duration_secs": 2.5,
                    "waveform": "AP8=",
                }),
                Some("audio/ogg")
            )
        );
    }
}
