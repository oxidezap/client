//! Regression tests for:
//! - Stale `DeleteChatUpdate` preserving pinned chats and their messages.
//! - `delete_msg_secrets` cleaning up orphaned `msg_secrets` on delete/clear.
//! - Reactions and stub notices (`group_membership`) not bumping chat order.
//! - `newest_msg_secret_anchor` fallback for history backfill.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;
use wacore::store::traits::{MsgSecretEntry, MsgSecretStore};
use wacore::types::events::{DeleteChatUpdate, PinUpdate};
use waproto::protobuf::MessageField;

fn pin_event(chat: &str, pinned: bool, ts_secs: i64) -> Event {
    let mut action: wa::sync_action_value::PinAction = Default::default();
    action.pinned = Some(pinned);
    Event::PinUpdate(
        PinUpdate::builder()
            .jid(jid(chat))
            .timestamp(sdk_timestamp(ts(ts_secs)))
            .action(Box::new(action))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build(),
    )
}

fn delete_chat_event(chat: &str, ts_secs: i64, range_ts_secs: Option<i64>) -> Event {
    let mut action: wa::sync_action_value::DeleteChatAction = Default::default();
    if let Some(last_ts) = range_ts_secs {
        let mut range: wa::sync_action_value::SyncActionMessageRange = Default::default();
        range.last_message_timestamp = Some(last_ts);
        action.message_range = MessageField::some(range);
    }
    Event::DeleteChatUpdate(
        DeleteChatUpdate::builder()
            .jid(jid(chat))
            .timestamp(sdk_timestamp(ts(ts_secs)))
            .action(Box::new(action))
            .delete_media(true)
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build(),
    )
}

#[tokio::test]
async fn stale_unranged_delete_chat_preserves_pinned_chat_and_messages() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("hello"),
                incoming_info(PEER, PEER, "MSG-1", 1_700_000_010),
            ),
            pin_event(PEER, true, 1_700_000_200),
            delete_chat_event(PEER, 1_700_000_100, None),
        ],
    )
    .await;

    let entry = chat_store
        .chat(&chat)
        .await
        .unwrap()
        .expect("chat survives");
    assert_eq!(entry.pinned_at, Some(ts(1_700_000_200)));
    let msgs = chat_store.messages(&chat, None, 10).await.unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].id, "MSG-1");
}

#[tokio::test]
async fn stale_ranged_delete_chat_keeps_pinned_row_even_when_all_messages_deleted() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("old"),
                incoming_info(PEER, PEER, "MSG-OLD", 1_700_000_010),
            ),
            pin_event(PEER, true, 1_700_000_200),
            delete_chat_event(PEER, 1_700_000_100, Some(1_700_000_050)),
        ],
    )
    .await;

    let entry = chat_store
        .chat(&chat)
        .await
        .unwrap()
        .expect("pinned chat row survives ranged stale delete");
    assert_eq!(entry.pinned_at, Some(ts(1_700_000_200)));
    let msgs = chat_store.messages(&chat, None, 10).await.unwrap();
    assert!(msgs.is_empty());
    assert_eq!(entry.unread_count, 0);
    assert!(entry.last_message_preview.is_none());
}

#[tokio::test]
async fn newer_delete_chat_removes_pinned_chat_and_cleans_msg_secrets() {
    let (store, chat_store) = test_store().await;
    let chat = jid(PEER);
    let sender = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("bye"),
                incoming_info(PEER, PEER, "MSG-DEL", 1_700_000_010),
            ),
            pin_event(PEER, true, 1_700_000_050),
        ],
    )
    .await;
    store
        .put_msg_secrets(vec![MsgSecretEntry::new(
            &chat,
            &sender,
            "MSG-DEL",
            [7u8; 32].into(),
            0,
            1_700_000_010,
        )])
        .await
        .unwrap();
    assert!(
        chat_store
            .newest_msg_secret_anchor(&chat)
            .await
            .unwrap()
            .is_some()
    );

    feed(&chat_store, [delete_chat_event(PEER, 1_700_000_100, None)]).await;

    assert!(chat_store.chat(&chat).await.unwrap().is_none());
    assert!(
        chat_store
            .newest_msg_secret_anchor(&chat)
            .await
            .unwrap()
            .is_none(),
        "msg_secrets for deleted chat should be removed"
    );
}

#[tokio::test]
async fn reaction_updates_preview_without_bumping_last_message_ts() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("original"),
            incoming_info(PEER, PEER, "MSG-R1", 1_700_000_010),
        )],
    )
    .await;

    let mut reaction: wa::message::ReactionMessage = Default::default();
    let mut key: wa::MessageKey = Default::default();
    key.remote_jid = Some(PEER.to_string());
    key.id = Some("MSG-R1".to_string());
    key.from_me = Some(false);
    reaction.key = MessageField::some(key);
    reaction.text = Some("🙏".to_string());
    reaction.sender_timestamp_ms = Some(1_700_000_999_000);
    let mut msg: wa::Message = Default::default();
    msg.reaction_message = MessageField::some(reaction);

    feed(
        &chat_store,
        [message_event(
            msg,
            incoming_info(PEER, PEER, "RX-1", 1_700_000_999),
        )],
    )
    .await;

    let entry = chat_store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(
        entry.last_message_at,
        Some(ts(1_700_000_010)),
        "reaction must not bump last_message_ts"
    );
    assert_eq!(
        entry.last_message_kind.as_ref().map(|k| k.as_str()),
        Some("reaction")
    );
}

#[tokio::test]
async fn newest_msg_secret_anchor_returns_latest_entry_when_messages_empty() {
    let (store, chat_store) = test_store().await;
    let chat = jid(PEER);
    let sender = jid(PEER);

    store
        .put_msg_secrets(vec![
            MsgSecretEntry::new(&chat, &sender, "OLD-ID", [1u8; 32].into(), 0, 1_700_000_010),
            MsgSecretEntry::new(&chat, &sender, "NEW-ID", [2u8; 32].into(), 0, 1_700_000_999),
        ])
        .await
        .unwrap();

    let anchor = chat_store
        .newest_msg_secret_anchor(&chat)
        .await
        .unwrap()
        .expect("anchor exists");
    assert_eq!(anchor.0, "NEW-ID");
    assert_eq!(anchor.1, PEER);
    assert_eq!(anchor.2, 1_700_000_999_000);
}

#[tokio::test]
async fn ranged_clear_after_newer_pin_removes_alias_anchor_and_keeps_newer_messages() {
    let (store, chats) = test_store().await;
    let peer = jid(PEER);
    let lid = jid(PEER_LID);
    feed(
        &chats,
        [
            message_event(
                wa::Message::text("old"),
                incoming_info(PEER, PEER, "OLD", 100),
            ),
            message_event(
                wa::Message::text("new"),
                incoming_info(PEER_LID, PEER_LID, "NEW", 200),
            ),
        ],
    )
    .await;
    store
        .put_msg_secrets(vec![MsgSecretEntry::new(
            &peer,
            &peer,
            "OLD",
            [7; 32].into(),
            0,
            100,
        )])
        .await
        .unwrap();
    add_lid_mapping(&store).await;
    let mut range = wa::sync_action_value::SyncActionMessageRange::default();
    range.last_message_timestamp = Some(120);
    let mut action = wa::sync_action_value::ClearChatAction::default();
    action.message_range = MessageField::some(range);
    let clear = Event::ClearChatUpdate(
        wacore::types::events::ClearChatUpdate::builder()
            .jid(peer.clone())
            .action(Box::new(action))
            .timestamp(sdk_timestamp(ts(150)))
            .delete_starred(true)
            .delete_media(false)
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build(),
    );
    feed(&chats, [pin_event(PEER_LID, true, 250), clear]).await;
    let messages = chats.messages(&peer, None, 10).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, "NEW");
    assert_eq!(
        chats.chat(&lid).await.unwrap().unwrap().pinned_at,
        Some(ts(250))
    );
    assert!(
        chats
            .newest_msg_secret_anchor(&lid)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn bot_first_reply_history_and_alerts_share_the_phone_chat() {
    let (_store, chats) = test_store().await;
    let phone = jid("13135550002@s.whatsapp.net");
    let bot = "867051314767696@bot";
    feed(
        &chats,
        [message_event(
            wa::Message::text("first"),
            incoming_info(bot, bot, "FIRST", 100),
        )],
    )
    .await;
    assert_eq!(chats.messages(&phone, None, 10).await.unwrap().len(), 1);
    chats.record_mark_chat_read(&phone, true, ts(110)).unwrap();
    feed(&chats, [pin_event("13135550002@s.whatsapp.net", true, 120)]).await;
    for key in [bot, "13135550002@bot"] {
        assert!(
            chats
                .notification_metadata(&jid(key))
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            chats
                .message_is_read(&jid(key), "FIRST", ts(100))
                .await
                .unwrap()
        );
        assert_eq!(chats.messages(&jid(key), None, 10).await.unwrap().len(), 1);
    }
    assert_eq!(chats.chats(false, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn reopening_merges_legacy_bot_history_without_importing_stale_preferences() {
    let (store, chats) = test_store().await;
    let phone = oxidezap_core::META_AI_CHAT;
    feed(
        &chats,
        [
            message_event(
                wa::Message::text("current"),
                incoming_info(phone, phone, "PN", 100),
            ),
            message_event(
                wa::Message::text("legacy"),
                incoming_info(PEER, PEER, "BOT", 200),
            ),
            pin_event(PEER, true, 300),
        ],
    )
    .await;
    chats
        .record_mark_chat_read(&jid(PEER), true, ts(250))
        .unwrap();
    chats.flush().await.unwrap();
    drop(chats);
    store
        .shared()
        .run(move |conn| {
            for statement in [
                "UPDATE chats SET jid = ?, archived = 1 WHERE jid = ?",
                "UPDATE messages SET chat_jid = ? WHERE chat_jid = ?",
            ] {
                diesel::sql_query(statement)
                    .bind::<diesel::sql_types::Text, _>("867051314767696@bot")
                    .bind::<diesel::sql_types::Text, _>(PEER)
                    .execute(conn)
                    .map_err(db_err)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let chats = ChatStore::new(&store).await.unwrap();
    feed(
        &chats,
        [Event::OfflineSyncCompleted(
            wacore::types::events::OfflineSyncCompleted::builder()
                .count(1)
                .build(),
        )],
    )
    .await;
    assert!(
        chats
            .message_is_read(&jid(phone), "BOT", ts(200))
            .await
            .unwrap()
    );
    assert!(
        !chats
            .message_is_read(&jid(phone), "PN", ts(100))
            .await
            .unwrap()
    );
    let row = chats.chat(&jid(phone)).await.unwrap().unwrap();
    assert!(!row.archived);
    assert!(row.pinned_at.is_none());
    assert_eq!(row.unread_count, 1);
    assert_eq!(
        chats.messages(&jid(phone), None, 10).await.unwrap().len(),
        2
    );
    assert_eq!(chats.chats(true, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn delayed_bot_snapshot_cannot_replace_phone_preferences() {
    let (_db, chats) = test_store().await;
    let phone = oxidezap_core::META_AI_CHAT;
    feed(
        &chats,
        [
            message_event(
                wa::Message::text("current"),
                incoming_info(phone, phone, "PN", 100),
            ),
            pin_event(phone, true, 200),
        ],
    )
    .await;
    feed(
        &chats,
        [
            Event::MuteUpdate(
                wacore::types::events::MuteUpdate::builder()
                    .jid(jid(phone))
                    .timestamp(sdk_timestamp(ts(1_700_000_100)))
                    .action(Box::new({
                        let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                        constructed.muted = Some(false);
                        constructed
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            Event::ArchiveUpdate(
                wacore::types::events::ArchiveUpdate::builder()
                    .jid(jid(phone))
                    .timestamp(sdk_timestamp(ts(1_700_000_100)))
                    .action(Box::new({
                        let mut constructed: wa::sync_action_value::ArchiveChatAction =
                            Default::default();
                        constructed.archived = Some(false);
                        constructed
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;
    let mut conversation = wa::Conversation::default();
    conversation.id = "867051314767696@bot".into();
    conversation.conversation_timestamp = Some(90);
    conversation.archived = Some(true);
    conversation.unread_count = Some(0);
    conversation.mute_end_time = Some(1_900_000_000);
    let mut history = wa::HistorySync::default();
    history.sync_type = wa::history_sync::HistorySyncType::RECENT;
    history.conversations.push(conversation);
    feed(&chats, [history_sync_event(history)]).await;
    let row = chats.chat(&jid(phone)).await.unwrap().unwrap();
    assert!(!row.archived);
    assert!(
        chats
            .message_is_read(&jid(phone), "older", ts(80))
            .await
            .unwrap()
    );
    assert_eq!(row.unread_count, 1);
    assert_eq!(row.pinned_at, Some(ts(200)));
    assert!(row.muted_until.is_none());
}

#[tokio::test]
async fn first_bot_snapshot_fills_preferences_after_live_delivery() {
    let (_db, chats) = test_store().await;
    let phone = oxidezap_core::META_AI_CHAT;
    feed(
        &chats,
        [
            message_event(
                wa::Message::text("current"),
                incoming_info("13135550002@bot", "13135550002@bot", "PN", 100),
            ),
            pin_event(phone, true, 200),
        ],
    )
    .await;
    let mut conversation = wa::Conversation::default();
    conversation.id = "867051314767696@bot".into();
    conversation.conversation_timestamp = Some(300);
    conversation.archived = Some(true);
    conversation.unread_count = Some(0);
    conversation.mute_end_time = Some(1_900_000_000);
    let mut history = wa::HistorySync::default();
    history.sync_type = wa::history_sync::HistorySyncType::RECENT;
    history.conversations.push(conversation);
    feed(&chats, [history_sync_event(history)]).await;
    let row = chats.chat(&jid(phone)).await.unwrap().unwrap();
    assert!(row.archived);
    assert_eq!(row.unread_count, 0);
    assert!(
        chats
            .message_is_read(&jid(phone), "PN", ts(100))
            .await
            .unwrap()
    );
    assert_eq!(row.pinned_at, Some(ts(200)));
    assert!(row.muted_until.is_some());
}
