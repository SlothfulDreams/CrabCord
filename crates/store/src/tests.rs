use super::*;
use crabcord_api::Permissions;
use crabcord_gateway::Event;
use serde_json::value::RawValue;

fn event(name: &str, json: &str) -> Event {
    Event::parse(name, RawValue::from_string(json.to_owned()).unwrap()).unwrap()
}

fn ready_store() -> Store {
    let mut store = Store::new();
    store.apply(event(
        "READY",
        r#"{
            "user": {"id": "1", "username": "me", "discriminator": "0"},
            "users": [{"id": "2", "username": "friend", "global_name": "Friend", "discriminator": "0"}],
            "guilds": [{
                "id": "10", "member_count": 2, "joined_at": "2020-01-01T00:00:00+00:00",
                "properties": {"id": "10", "name": "Crab Club", "owner_id": "2"},
                "channels": [
                    {"id": "11", "type": 0, "name": "general", "position": 1, "parent_id": "15", "last_message_id": "900000000000000000"},
                    {"id": "12", "type": 0, "name": "rules", "position": 0, "parent_id": "15"},
                    {"id": "13", "type": 2, "name": "Voice", "position": 0, "parent_id": "15"},
                    {"id": "14", "type": 0, "name": "secret", "position": 2, "parent_id": "15",
                     "permission_overwrites": [{"id": "10", "type": 0, "allow": "0", "deny": "1024"}]},
                    {"id": "15", "type": 4, "name": "Text", "position": 0}
                ],
                "roles": [
                    {"id": "10", "name": "@everyone", "permissions": "3072", "position": 0},
                    {"id": "16", "name": "mod", "permissions": "0", "position": 1, "color": 255}
                ]
            }],
            "merged_members": [[{"user_id": "1", "roles": ["16"], "nick": "Crabby"}]],
            "private_channels": [{"id": "20", "type": 1, "recipient_ids": ["2"], "last_message_id": "5"}],
            "relationships": [{"id": "2", "type": 1, "user_id": "2"}],
            "read_state": {"entries": [{"id": "11", "last_message_id": "800000000000000000", "mention_count": 0}], "partial": false, "version": 1},
            "user_guild_settings": {"entries": [], "partial": false, "version": 1},
            "session_id": "s", "resume_gateway_url": "wss://r"
        }"#,
    ));
    store
}

#[test]
fn ready_populates_store() {
    let store = ready_store();
    assert_eq!(store.my_id(), Snowflake(1));
    assert_eq!(store.guilds_in_order().count(), 1);
    assert_eq!(
        store.display_name(Some(Snowflake(10)), Snowflake(1)),
        "Crabby"
    );
    assert_eq!(store.display_name(None, Snowflake(2)), "Friend");
    assert_eq!(store.member_color(Snowflake(10), Snowflake(1)), Some(255));
    assert_eq!(
        store.private_channel_name(&store.channels[&Snowflake(20)]),
        "Friend"
    );
    assert_eq!(store.friends().count(), 1);
}

#[test]
fn channel_groups_are_sorted_and_filtered() {
    let store = ready_store();
    let groups = store.channel_groups(Snowflake(10));
    assert_eq!(groups.len(), 2);
    assert!(groups[0].channels.is_empty());
    let names: Vec<_> = groups[1]
        .channels
        .iter()
        .map(|c| c.name.as_deref().unwrap())
        .collect();
    // Text before voice, by position; the hidden channel is filtered out.
    assert_eq!(names, ["rules", "general", "Voice"]);
}

#[test]
fn unread_and_mentions() {
    let mut store = ready_store();
    assert!(store.is_unread(Snowflake(11)));
    assert!(store.guild_unread(Snowflake(10)));

    store.messages_mut(Snowflake(11)).set_latest(Vec::new(), 50);
    store.apply(event(
        "MESSAGE_CREATE",
        r#"{"id": "950000000000000000", "channel_id": "11", "guild_id": "10",
            "author": {"id": "2", "username": "friend"}, "content": "hi <@1>",
            "timestamp": "2026-01-01T00:00:00+00:00",
            "mentions": [{"id": "1", "username": "me"}]}"#,
    ));
    assert_eq!(store.mention_count(Snowflake(11)), 1);
    assert_eq!(store.guild_mentions(Snowflake(10)), 1);
    assert_eq!(store.messages(Snowflake(11)).unwrap().len(), 1);

    assert_eq!(
        store.mark_read(Snowflake(11)),
        Some(Snowflake(950000000000000000))
    );
    assert!(!store.is_unread(Snowflake(11)));
    assert_eq!(store.mention_count(Snowflake(11)), 0);
}

#[test]
fn late_copy_of_own_message_keeps_newer_mentions() {
    let mut store = ready_store();
    let mine = r#"{"id": "950000000000000000", "channel_id": "11", "guild_id": "10",
        "author": {"id": "1", "username": "me"}, "content": "sent",
        "timestamp": "2026-01-01T00:00:00+00:00"}"#;
    store.apply(event("MESSAGE_CREATE", mine));
    store.apply(event(
        "MESSAGE_CREATE",
        r#"{"id": "950000000000000001", "channel_id": "11", "guild_id": "10",
            "author": {"id": "2", "username": "friend"}, "content": "hi <@1>",
            "timestamp": "2026-01-01T00:00:01+00:00",
            "mentions": [{"id": "1", "username": "me"}]}"#,
    ));
    // The send's API reply lands after the reply to it.
    store.apply(event("MESSAGE_CREATE", mine));
    assert_eq!(store.mention_count(Snowflake(11)), 1);
    assert_eq!(
        store.channels[&Snowflake(11)].last_message_id,
        Some(Snowflake(950000000000000001))
    );
}

#[test]
fn dm_moves_to_top_on_message() {
    let mut store = ready_store();
    store.apply(event(
        "CHANNEL_CREATE",
        r#"{"id": "21", "type": 3, "name": "group", "recipients": [{"id": "3", "username": "x"}]}"#,
    ));
    assert_eq!(store.private_channels[0], Snowflake(21));
    store.apply(event(
        "MESSAGE_CREATE",
        r#"{"id": "6", "channel_id": "20", "author": {"id": "2", "username": "friend"},
            "content": "yo", "timestamp": "2026-01-01T00:00:00+00:00"}"#,
    ));
    assert_eq!(store.private_channels[0], Snowflake(20));
    // DMs always count as mentions.
    assert_eq!(store.mention_count(Snowflake(20)), 1);
    assert!(store.user(Snowflake(3)).is_some());
}

#[test]
fn typing_is_cleared_by_message() {
    let mut store = ready_store();
    let now = Utc::now().timestamp();
    store.apply(event(
        "TYPING_START",
        &format!(r#"{{"channel_id": "20", "user_id": "2", "timestamp": {now}}}"#),
    ));
    assert_eq!(store.typing_users(Snowflake(20)), vec![Snowflake(2)]);
    store.apply(event(
        "MESSAGE_CREATE",
        r#"{"id": "7", "channel_id": "20", "author": {"id": "2", "username": "friend"},
            "content": "done", "timestamp": "2026-01-01T00:00:00+00:00"}"#,
    ));
    assert!(store.typing_users(Snowflake(20)).is_empty());
}

#[test]
fn member_list_ops() {
    let mut store = ready_store();
    store.apply(event(
        "GUILD_MEMBER_LIST_UPDATE",
        r#"{"guild_id": "10", "id": "everyone", "member_count": 2, "online_count": 1,
            "groups": [{"id": "online", "count": 1}, {"id": "offline", "count": 1}],
            "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                {"group": {"id": "online", "count": 1}},
                {"member": {"user": {"id": "2", "username": "friend"}, "roles": [], "presence": {"status": "online", "user": {"id": "2"}}}},
                {"group": {"id": "offline", "count": 1}},
                {"member": {"user": {"id": "1", "username": "me"}, "roles": []}}
            ]}]}"#,
    ));
    let list = &store.member_lists[&Snowflake(10)];
    assert_eq!(list.entries.len(), 4);
    assert_eq!(list.entries[1], Some(MemberListEntry::Member(Snowflake(2))));
    assert_eq!(store.status(Snowflake(2)), Status::Online);

    store.apply(event(
        "GUILD_MEMBER_LIST_UPDATE",
        r#"{"guild_id": "10", "id": "everyone", "groups": [], "ops": [
            {"op": "DELETE", "index": 3},
            {"op": "INSERT", "index": 1, "item": {"member": {"user": {"id": "3", "username": "new"}, "roles": []}}},
            {"op": "INVALIDATE", "range": [0, 0]}
        ]}"#,
    ));
    let list = &store.member_lists[&Snowflake(10)];
    assert_eq!(list.entries[0], None);
    assert_eq!(list.entries[1], Some(MemberListEntry::Member(Snowflake(3))));
    assert_eq!(list.entries.len(), 4);
}

#[test]
fn folders_order_the_rail() {
    use crabcord_api::proto::{GuildFolder, UserSettings};
    let mut store = ready_store();
    // A second guild joined later.
    store.apply(event(
        "GUILD_CREATE",
        r#"{"id": "30", "properties": {"id": "30", "name": "New", "owner_id": "1"}}"#,
    ));
    store.settings = UserSettings {
        guild_folders: vec![GuildFolder {
            id: Some(5),
            name: Some("Stuff".into()),
            color: None,
            guild_ids: vec![Snowflake(10)],
        }],
        ..Default::default()
    };
    store.apply_guild_order();
    assert_eq!(store.guild_order, vec![Snowflake(30), Snowflake(10)]);
    assert_eq!(
        store.rail_entries(),
        vec![
            RailEntry::Guild(Snowflake(30)),
            RailEntry::Folder {
                id: 5,
                name: Some("Stuff".into()),
                color: None,
                guilds: vec![Snowflake(10)],
            },
        ]
    );
}

#[test]
fn notification_rules() {
    let mut store = ready_store();
    let message = |channel: &str, content: &str, mention: bool| -> Message {
        let mentions = if mention {
            r#"[{"id": "1", "username": "me"}]"#
        } else {
            "[]"
        };
        serde_json::from_str(&format!(
            r#"{{"id": "990000000000000000", "channel_id": "{channel}", "guild_id": "10",
                "author": {{"id": "2", "username": "friend"}}, "content": "{content}",
                "timestamp": "2026-01-01T00:00:00+00:00", "mentions": {mentions}}}"#
        ))
        .unwrap()
    };
    // Guild default is "all messages" (0).
    assert!(store.should_notify(&message("11", "hi", false)));

    // Only mentions for the guild.
    store.apply(event(
        "USER_GUILD_SETTINGS_UPDATE",
        r#"{"guild_id": "10", "message_notifications": 1, "channel_overrides": []}"#,
    ));
    assert!(!store.should_notify(&message("11", "hi", false)));
    assert!(store.should_notify(&message("11", "hi", true)));

    // Muted channel never notifies.
    store.apply(event(
        "USER_GUILD_SETTINGS_UPDATE",
        r#"{"guild_id": "10", "message_notifications": 0,
            "channel_overrides": [{"channel_id": "11", "muted": true, "message_notifications": 3}]}"#,
    ));
    assert!(!store.should_notify(&message("11", "hi", true)));

    // DMs notify unless the user is on Do Not Disturb.
    let mut dm = message("20", "yo", false);
    dm.guild_id = None;
    assert!(store.should_notify(&dm));
    // A conversation set to "nothing" stays quiet without being muted.
    store.apply(event(
        "USER_GUILD_SETTINGS_UPDATE",
        r#"{"guild_id": null, "channel_overrides": [{"channel_id": "20", "message_notifications": 2}]}"#,
    ));
    assert!(!store.should_notify(&dm));
    store.apply(event(
        "USER_GUILD_SETTINGS_UPDATE",
        r#"{"guild_id": null, "channel_overrides": []}"#,
    ));
    assert!(store.should_notify(&dm));
    store.settings.status = Some("dnd".into());
    assert!(!store.should_notify(&dm));
}

#[test]
fn fetched_messages_name_their_authors() {
    let mut store = ready_store();
    let page: Vec<Message> = serde_json::from_str(
        r#"[{
            "id": "30", "channel_id": "11", "content": "hi <@4>", "timestamp": "2026-01-01T00:00:00+00:00",
            "author": {"id": "3", "username": "stranger", "global_name": "Stranger", "discriminator": "0"},
            "mentions": [{"id": "4", "username": "pinged", "discriminator": "0"}],
            "referenced_message": {
                "id": "29", "channel_id": "11", "content": "first", "timestamp": "2026-01-01T00:00:00+00:00",
                "author": {"id": "5", "username": "replied", "discriminator": "0"}
            }
        }, {
            "id": "31", "channel_id": "11", "content": "hook", "timestamp": "2026-01-01T00:00:00+00:00",
            "webhook_id": "99", "author": {"id": "6", "username": "Captain Hook", "discriminator": "0"}
        }]"#,
    )
    .unwrap();
    assert_eq!(store.display_name(None, Snowflake(3)), "Unknown User");
    store.remember_users(&page);
    assert_eq!(store.display_name(None, Snowflake(3)), "Stranger");
    assert_eq!(store.display_name(None, Snowflake(4)), "pinged");
    assert_eq!(store.display_name(None, Snowflake(5)), "replied");
    assert_eq!(store.display_name(None, Snowflake(6)), "Unknown User");
}

#[test]
fn member_list_group_sizes_come_from_groups() {
    let mut store = ready_store();
    store.apply(event(
        "GUILD_MEMBER_LIST_UPDATE",
        r#"{"guild_id": "10", "id": "everyone", "member_count": 2, "online_count": 1,
            "groups": [{"id": "16", "count": 1}, {"id": "offline", "count": 1}],
            "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                {"group": {"id": "16"}},
                {"member": {"user": {"id": "1", "username": "me"}, "roles": ["16"]}},
                {"group": {"id": "offline"}},
                {"member": {"user": {"id": "2", "username": "friend"}, "roles": []}}
            ]}]}"#,
    ));
    let group =
        |store: &Store, index: usize| store.member_lists[&Snowflake(10)].entries[index].clone();
    assert_eq!(
        group(&store, 0),
        Some(MemberListEntry::Group {
            id: "16".into(),
            count: 1
        })
    );

    // A later update can resize a group without touching its row.
    store.apply(event(
        "GUILD_MEMBER_LIST_UPDATE",
        r#"{"guild_id": "10", "id": "everyone", "groups": [{"id": "16", "count": 0}, {"id": "offline", "count": 2}], "ops": []}"#,
    ));
    assert_eq!(
        group(&store, 2),
        Some(MemberListEntry::Group {
            id: "offline".into(),
            count: 2
        })
    );
}

#[test]
fn author_names_use_webhook_names_and_nicknames() {
    let store = ready_store();
    let message = |json: &str| -> Message { serde_json::from_str(json).unwrap() };
    // Fetched history has no guild_id; the nickname comes from the channel's guild.
    let mine = message(
        r#"{"id": "40", "channel_id": "11", "timestamp": "2026-01-01T00:00:00+00:00",
            "author": {"id": "1", "username": "me", "discriminator": "0"}}"#,
    );
    assert_eq!(store.author_name(&mine), "Crabby");
    let hook = message(
        r#"{"id": "41", "channel_id": "11", "timestamp": "2026-01-01T00:00:00+00:00", "webhook_id": "99",
            "author": {"id": "6", "username": "Community Updates", "discriminator": "0"}}"#,
    );
    assert_eq!(store.author_name(&hook), "Community Updates");
}

#[test]
fn updates_to_other_member_lists_keep_the_shown_one() {
    let mut store = ready_store();
    let sync = |id: &str| {
        format!(
            r#"{{"guild_id": "10", "id": "{id}", "groups": [], "ops": [{{"op": "SYNC", "range": [0, 99], "items": [
                {{"member": {{"user": {{"id": "2", "username": "friend"}}, "roles": []}}}}
            ]}}]}}"#
        )
    };
    store.apply(event("GUILD_MEMBER_LIST_UPDATE", &sync("forum")));
    // A stale incremental update for a list we no longer show.
    store.apply(event(
        "GUILD_MEMBER_LIST_UPDATE",
        r#"{"guild_id": "10", "id": "everyone", "groups": [], "ops": [{"op": "DELETE", "index": 0}]}"#,
    ));
    let list = &store.member_lists[&Snowflake(10)];
    assert_eq!(list.id, "forum");
    assert_eq!(list.entries.len(), 1);

    // Switching channels syncs the other list, which then takes over.
    store.apply(event("GUILD_MEMBER_LIST_UPDATE", &sync("everyone")));
    assert_eq!(store.member_lists[&Snowflake(10)].id, "everyone");
}

#[test]
fn dm_permissions_exclude_moderation() {
    let mut store = ready_store();
    let dm = Snowflake(20);
    let permissions = store.permissions_in(dm);
    assert!(permissions.contains(Permissions::SEND_MESSAGES));
    assert!(!permissions.contains(Permissions::MANAGE_MESSAGES));

    // Discord's system account can't be replied to.
    store.users.get_mut(&Snowflake(2)).unwrap().system = true;
    assert!(
        !store
            .permissions_in(dm)
            .contains(Permissions::SEND_MESSAGES)
    );
}

#[test]
fn only_recent_channels_keep_history() {
    let mut store = Store::new();
    for id in 0..=MAX_CACHED_CHANNELS as u64 {
        store.messages_mut(Snowflake(id)).loaded = true;
        store.touch_channel(Snowflake(id));
    }
    // The first channel opened is now the least recent and was dropped.
    assert!(store.messages(Snowflake(0)).is_none());
    assert!(store.messages(Snowflake(1)).is_some());
    assert_eq!(store.messages.len(), MAX_CACHED_CHANNELS);
}

#[test]
fn threads_need_their_own_send_permission() {
    let mut store = ready_store();
    store.apply(event(
        "THREAD_CREATE",
        r#"{"id": "30", "type": 11, "guild_id": "10", "parent_id": "11", "name": "thread"}"#,
    ));
    // @everyone may post in #general but not in its threads.
    assert!(
        store
            .permissions_in(Snowflake(11))
            .contains(Permissions::SEND_MESSAGES)
    );
    assert!(
        !store
            .permissions_in(Snowflake(30))
            .contains(Permissions::SEND_MESSAGES)
    );
}

#[test]
fn activities_end_when_their_last_participant_leaves() {
    let mut store = ready_store();
    let activity = |participants: &str| {
        event(
            "EMBEDDED_ACTIVITY_UPDATE_V2",
            &format!(
                r#"{{"application_id": "5", "instance_id": "9",
                    "location": {{"channel_id": "12", "guild_id": "10"}},
                    "participants": [{participants}]}}"#
            ),
        )
    };
    store.apply(activity(r#"{"user_id": "2"}"#));
    let started = store.activities.get(&Snowflake(12)).map_or(0, Vec::len);
    store.apply(activity(""));
    assert_eq!(
        (started, store.activities.contains_key(&Snowflake(12))),
        (1, false)
    );
}

#[test]
fn send_targets_list_dms_then_channels_you_can_post_in() {
    let store = ready_store();
    let targets: Vec<Snowflake> = store.send_targets().iter().map(|c| c.id).collect();
    assert_eq!(targets, [Snowflake(20), Snowflake(12), Snowflake(11)]);
}

#[test]
fn servers_move_before_one_another_and_into_folders() {
    use crabcord_api::proto::{GuildFolder, UserSettings};
    let mut store = ready_store();
    for id in ["30", "40"] {
        store.apply(event(
            "GUILD_CREATE",
            &format!(
                r#"{{"id": "{id}", "properties": {{"id": "{id}", "name": "G", "owner_id": "1"}}}}"#
            ),
        ));
    }
    store.settings = UserSettings {
        guild_folders: vec![GuildFolder {
            id: Some(5),
            name: None,
            color: None,
            guild_ids: vec![Snowflake(10), Snowflake(30)],
        }],
        ..Default::default()
    };
    store.apply_guild_order();
    // 40 alone, then the folder of 10 and 30.
    assert_eq!(
        store.guild_order,
        [Snowflake(40), Snowflake(10), Snowflake(30)]
    );

    // Onto a server in the folder: it joins the folder.
    store.move_guild(Snowflake(40), Snowflake(30)).unwrap();
    assert_eq!(
        store.guild_order,
        [Snowflake(10), Snowflake(40), Snowflake(30)]
    );
    assert_eq!(store.settings.guild_folders.len(), 1);

    // Within the folder.
    let folders = store.move_guild(Snowflake(40), Snowflake(10)).unwrap();
    assert_eq!(folders.len(), 1, "still the one folder");
    // Onto a loose server: it leaves the folder.
    store.apply(event(
        "GUILD_CREATE",
        r#"{"id": "50", "properties": {"id": "50", "name": "G", "owner_id": "1"}}"#,
    ));
    let folders = store.move_guild(Snowflake(30), Snowflake(50)).unwrap();
    assert_eq!(folders[0].guild_ids, [Snowflake(30)]);
    assert_eq!(folders[0].id, None);
    assert_eq!(folders[1].guild_ids, [Snowflake(50)]);
    assert_eq!(folders[2].guild_ids, [Snowflake(40), Snowflake(10)]);
}

#[test]
fn a_folder_moves_as_a_whole() {
    use crabcord_api::proto::{GuildFolder, UserSettings};
    let mut store = ready_store();
    store.apply(event(
        "GUILD_CREATE",
        r#"{"id": "30", "properties": {"id": "30", "name": "G", "owner_id": "1"}}"#,
    ));
    store.settings = UserSettings {
        guild_folders: vec![
            GuildFolder {
                guild_ids: vec![Snowflake(30)],
                ..Default::default()
            },
            GuildFolder {
                id: Some(5),
                guild_ids: vec![Snowflake(10)],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    store.apply_guild_order();
    store.guild_order = vec![Snowflake(30), Snowflake(10)];
    let folders = store.move_folder(5, Snowflake(30)).unwrap();
    assert_eq!(folders[0].id, Some(5));
    assert_eq!(store.guild_order, [Snowflake(10), Snowflake(30)]);

    // A server dropped on the folder goes before it, not into it.
    let folders = store.move_guild_before_folder(Snowflake(30), 5).unwrap();
    assert_eq!(folders[0].guild_ids, [Snowflake(30)]);
    assert_eq!(folders[1].id, Some(5));
}

#[test]
fn a_channel_moves_before_another_in_its_category() {
    let mut store = ready_store();
    // Text channels in category 15: rules (0), general (1); secret is hidden.
    let moved = store.move_channel(Snowflake(11), Snowflake(12)).unwrap();
    let order: Vec<Snowflake> = moved.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(order[..2], [Snowflake(11), Snowflake(12)]);
    assert!(
        moved
            .iter()
            .all(|(_, _, parent)| *parent == Some(Snowflake(15)))
    );
    assert_eq!(store.channels[&Snowflake(11)].position, 0);
    assert_eq!(store.channels[&Snowflake(12)].position, 1);
    // A channel can't go among the categories.
    assert!(store.move_channel(Snowflake(11), Snowflake(15)).is_none());
}

#[test]
fn finds_the_event_under_way() {
    let events = vec![
        serde_json::json!({ "id": "1", "name": "Later", "status": 1 }),
        serde_json::json!({
            "id": "2",
            "name": "Now",
            "status": 2,
            "entity_metadata": { "location": "The park" },
        }),
    ];
    let event = crate::LiveEvent::find(&events).unwrap();
    assert_eq!(event.id, Snowflake(2));
    assert_eq!(event.name, "Now");
    assert_eq!(event.location.as_deref(), Some("The park"));
    assert_eq!(crate::LiveEvent::find(&events[..1]), None);
}
