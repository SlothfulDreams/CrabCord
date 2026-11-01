use crabcord_api::Permissions;
use crabcord_api::models::*;

#[test]
fn deserializes_message() {
    let json = r#"{
        "id": "1100000000000000001",
        "channel_id": "1100000000000000002",
        "author": {"id": "1100000000000000003", "username": "crab", "discriminator": "0", "global_name": "Crab", "avatar": null},
        "content": "hello <@1100000000000000003>",
        "timestamp": "2026-01-01T12:00:00.000000+00:00",
        "edited_timestamp": null,
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [{"id": "1", "filename": "a.png", "size": 10, "url": "u", "proxy_url": "p", "content_type": "image/png", "width": 4, "height": 4}],
        "embeds": [{"type": "rich", "title": "t", "color": 16711680, "fields": [{"name": "n", "value": "v", "inline": true}]}],
        "reactions": [{"count": 2, "me": true, "emoji": {"id": null, "name": "👍"}}],
        "nonce": 123,
        "pinned": false,
        "type": 19,
        "flags": 0,
        "some_new_field": {"ignored": true}
    }"#;
    let message: Message = serde_json::from_str(json).unwrap();
    assert_eq!(message.kind, MessageType::Reply);
    assert_eq!(message.author.display_name(), "Crab");
    assert!(message.attachments[0].is_image());
    assert_eq!(message.reactions[0].emoji.reaction_key(), "👍");
    assert_eq!(message.nonce, Some(Nonce::Number(123)));
}

#[test]
fn deserializes_channel_and_role() {
    let channel: Channel = serde_json::from_str(
        r#"{"id": "5", "type": 15, "guild_id": "6", "name": "forum",
            "permission_overwrites": [{"id": "6", "type": 0, "allow": "1024", "deny": "2048"}]}"#,
    )
    .unwrap();
    assert_eq!(channel.kind, ChannelType::GuildForum);
    assert_eq!(
        channel.permission_overwrites[0].allow,
        Permissions::VIEW_CHANNEL
    );

    let role: Role = serde_json::from_str(
        r#"{"id": "6", "name": "@everyone", "color": 0, "position": 0, "permissions": "104324673"}"#,
    )
    .unwrap();
    assert!(role.permissions.contains(Permissions::SEND_MESSAGES));
    assert_eq!(role.primary_color(), None);

    let unknown: Channel = serde_json::from_str(r#"{"id": "7", "type": 99}"#).unwrap();
    assert_eq!(unknown.kind, ChannelType::Unknown(99));
}
