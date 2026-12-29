//! The unread badge and everything that clears it: a read receipt from
//! another of the reader's own devices, a ranged mark-read from app-state
//! sync, a delete-for-me, and the mute that is not a read at all.
//!
//! The recurring shape is a stale or out-of-order instruction — one whose
//! range predates messages that arrived since — which must not reinflate a
//! badge nor clear one it does not cover.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;

#[tokio::test]
async fn mark_chat_as_read_resets_unread_count() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("a"),
                incoming_info(PEER, PEER, "MSG-A", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("b"),
                incoming_info(PEER, PEER, "MSG-B", 1_700_000_001),
            ),
        ],
    )
    .await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, 2);
    assert_eq!(chat_store.unread_total().await.unwrap(), 2);

    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_100)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, 0);
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn pdo_recovery_does_not_double_count_unread() {
    let (_store, chat_store) = test_store().await;

    let info = incoming_info(PEER, PEER, "MSG-DC", 1_700_000_000);
    feed(
        &chat_store,
        [Event::UndecryptableMessage(
            wacore::types::events::UndecryptableMessage::builder()
                .info(Arc::new(info.clone()))
                .is_unavailable(false)
                .unavailable_type(wacore::types::events::UnavailableType::Unknown)
                .decrypt_fail_mode(wacore::types::events::DecryptFailMode::Show)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);

    // PDO recovery replaces the placeholder under the same id: same message,
    // must not count twice.
    feed(
        &chat_store,
        [message_event(wa::Message::text("recovered"), info)],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn delete_for_me_cleans_satellites_and_recomputes_preview() {
    let (_store, chat_store) = test_store().await;
    let group = jid(GROUP);
    let alice = "559900000002@s.whatsapp.net";

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("keep me"),
            incoming_info(GROUP, PEER, "MSG-K", 1_700_000_000),
        )],
    )
    .await;
    chat_store
        .record_outgoing(
            &group,
            "MSG-D",
            &wa::Message::text("delete me"),
            ts(1_700_000_100),
        )
        .unwrap();
    feed(
        &chat_store,
        [Event::Receipt(
            Receipt::builder()
                .source(MessageSource {
                    chat: group.clone(),
                    sender: jid(alice),
                    is_group: true,
                    ..Default::default()
                })
                .message_ids(vec!["MSG-D".into()])
                .timestamp(sdk_timestamp(ts(1_700_000_110)))
                .r#type(ReceiptType::Read)
                .offline(false)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.receipts(&group, "MSG-D").await.unwrap().len(), 1);

    feed(
        &chat_store,
        [delete_for_me(
            group.clone(),
            "MSG-D",
            true,
            ts(1_700_000_200),
        )],
    )
    .await;

    assert!(chat_store.message(&group, "MSG-D").await.unwrap().is_none());
    assert!(
        chat_store
            .receipts(&group, "MSG-D")
            .await
            .unwrap()
            .is_empty()
    );
    // The chat-list preview falls back to the newest remaining message.
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("keep me"));
}

#[tokio::test]
async fn forever_mute_is_not_reported_as_unmuted() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("hi"),
                incoming_info(PEER, PEER, "MSG-M", 1_700_000_000),
            ),
            Event::MuteUpdate(
                wacore::types::events::MuteUpdate::builder()
                    .jid(jid(PEER))
                    .timestamp(sdk_timestamp(ts(1_700_000_100)))
                    // muted with no end timestamp = muted forever
                    .action(Box::new({
                        let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                        constructed.muted = Some(true);
                        constructed.mute_end_timestamp = Some(-1);
                        constructed
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;

    let chats = chat_store.chats(false, 10).await.unwrap();
    let muted_until = chats[0].muted_until.expect("forever mute must be Some");
    assert!(muted_until > oxidezap_core::time::now_utc());
    assert_eq!(muted_until, chrono::DateTime::<Utc>::MAX_UTC);
}

#[tokio::test]
async fn clear_chat_reflects_surviving_starred_messages() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("starred survivor"),
                incoming_info(PEER, PEER, "MSG-S1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("cleared away"),
                incoming_info(PEER, PEER, "MSG-S2", 1_700_000_100),
            ),
            Event::StarUpdate(
                wacore::types::events::StarUpdate::builder()
                    .chat_jid(chat.clone())
                    .message_id("MSG-S1".to_string())
                    .from_me(false)
                    .timestamp(sdk_timestamp(ts(1_700_000_200)))
                    .action(Box::new({
                        let mut constructed: wa::sync_action_value::StarAction = Default::default();
                        constructed.starred = Some(true);
                        constructed
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(chat.clone())
                    .delete_starred(false)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(1_700_000_300)))
                    .action(Box::new(wa::sync_action_value::ClearChatAction::default()))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;

    // The starred message survives and becomes the preview (not a blank one
    // with the deleted message's stale kind).
    assert!(chat_store.message(&chat, "MSG-S1").await.unwrap().is_some());
    assert!(chat_store.message(&chat, "MSG-S2").await.unwrap().is_none());
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(
        chats[0].last_message_preview.as_deref(),
        Some("starred survivor")
    );
    assert_eq!(chats[0].last_message_kind, Some(MessageKind::Text));
    assert_eq!(chats[0].unread_count, 0);
}

#[tokio::test]
async fn mark_read_range_preserves_newer_unread() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("covered"),
                incoming_info(PEER, PEER, "MSG-C1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("newer than the replayed read"),
                incoming_info(PEER, PEER, "MSG-C2", 1_700_000_100),
            ),
        ],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 2);

    // A delayed mark-read whose range ends at the first message must not
    // swallow the second one's unread state.
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_050)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = range_up_to(1_700_000_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

/// The unread tail is the chat's newest incoming rows, so a caller paging
/// back past them must be told the tail is spent rather than marking a second
/// copy of it on every older page.
#[tokio::test]
async fn the_unread_tail_does_not_repeat_on_an_older_page() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        (0..4).map(|n| {
            message_event(
                wa::Message::text("oi"),
                incoming_info(PEER, PEER, &format!("MSG-U{n}"), 1_700_000_000 + n),
            )
        }),
    )
    .await;
    // Two of the four read from another device, so the tail is the two newest.
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_050)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = range_up_to(1_700_000_001);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 2);

    let (newest, unread) = chat_store
        .page_with_unread(&jid(PEER), None, 2)
        .await
        .unwrap();
    assert_eq!(unread, 2, "the newest page carries the whole tail");

    let cursor = MessageCursor::from(newest.last().unwrap());
    let (older, owed) = chat_store
        .page_with_unread(&jid(PEER), Some(cursor), 2)
        .await
        .unwrap();
    assert_eq!(older.len(), 2);
    assert_eq!(owed, 0, "the page behind the tail owes no receipts");
}

#[tokio::test]
async fn ranged_clear_and_delete_keep_newer_messages() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    // Ranged clear: only rows up to the boundary go away.
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("old"),
                incoming_info(PEER, PEER, "MSG-O", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("newer than the action"),
                incoming_info(PEER, PEER, "MSG-N", 1_700_000_100),
            ),
        ],
    )
    .await;
    feed(
        &chat_store,
        [Event::ClearChatUpdate(
            wacore::types::events::ClearChatUpdate::builder()
                .jid(chat.clone())
                .delete_starred(true)
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_050)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ClearChatAction =
                        Default::default();
                    constructed.message_range = range_up_to(1_700_000_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert!(chat_store.message(&chat, "MSG-O").await.unwrap().is_none());
    assert!(chat_store.message(&chat, "MSG-N").await.unwrap().is_some());
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(
        chats[0].last_message_preview.as_deref(),
        Some("newer than the action")
    );

    // Ranged delete-chat: newer rows keep the chat alive.
    feed(
        &chat_store,
        [Event::DeleteChatUpdate(
            wacore::types::events::DeleteChatUpdate::builder()
                .jid(chat.clone())
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_060)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::DeleteChatAction =
                        Default::default();
                    constructed.message_range = range_up_to(1_700_000_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert!(chat_store.message(&chat, "MSG-N").await.unwrap().is_some());
    assert_eq!(chat_store.chats(false, 10).await.unwrap().len(), 1);

    // Unranged delete-chat: everything goes.
    feed(
        &chat_store,
        [Event::DeleteChatUpdate(
            wacore::types::events::DeleteChatUpdate::builder()
                .jid(chat.clone())
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_070)))
                .action(Box::new(wa::sync_action_value::DeleteChatAction::default()))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert!(chat_store.chats(false, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn range_boundary_covers_the_whole_wire_second() {
    let (_store, chat_store) = test_store().await;

    // 500 ms into the boundary second: the wire range (whole seconds) covers
    // it, so a mark-read up to that second must clear it.
    let mut info = incoming_info(PEER, PEER, "MSG-SUB", 1_700_000_000);
    info.timestamp = wacore::Timestamp::from_millis(1_700_000_000_500).unwrap();
    feed(
        &chat_store,
        [message_event(wa::Message::text("sub-second"), info)],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);

    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_001)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = range_up_to(1_700_000_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn keyed_range_spares_unlisted_same_second_siblings() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    // Two messages inside the SAME wire second.
    for (id, text) in [("MSG-IN", "covered"), ("MSG-OUT", "not in the range")] {
        feed(
            &chat_store,
            [message_event(
                wa::Message::text(text),
                incoming_info(PEER, PEER, id, 1_700_000_000),
            )],
        )
        .await;
    }

    // The action enumerates only MSG-IN at the boundary.
    let range = MessageField::some({
        let mut constructed: wa::sync_action_value::SyncActionMessageRange = Default::default();
        constructed.last_message_timestamp = Some(1_700_000_000);
        constructed.messages = vec![{
            let mut constructed: wa::sync_action_value::SyncActionMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-IN".into());
                constructed.remote_jid = Some(PEER.into());
                constructed
            });
            constructed.timestamp = Some(1_700_000_000);
            constructed
        }];
        constructed
    });
    feed(
        &chat_store,
        [Event::ClearChatUpdate(
            wacore::types::events::ClearChatUpdate::builder()
                .jid(chat.clone())
                .delete_starred(true)
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_001)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ClearChatAction =
                        Default::default();
                    constructed.message_range = range;
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;

    // Only the enumerated sibling went away; the other survives, still unread.
    assert!(chat_store.message(&chat, "MSG-IN").await.unwrap().is_none());
    assert!(
        chat_store
            .message(&chat, "MSG-OUT")
            .await
            .unwrap()
            .is_some()
    );
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, 1);
    assert_eq!(
        chats[0].last_message_preview.as_deref(),
        Some("not in the range")
    );
}

#[tokio::test]
async fn ranged_clear_keeps_unread_survivors_counted() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("cleared"),
                incoming_info(PEER, PEER, "MSG-CL", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("unread survivor"),
                incoming_info(PEER, PEER, "MSG-UN", 1_700_000_100),
            ),
        ],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 2);

    feed(
        &chat_store,
        [Event::ClearChatUpdate(
            wacore::types::events::ClearChatUpdate::builder()
                .jid(chat.clone())
                .delete_starred(true)
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_050)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ClearChatAction =
                        Default::default();
                    constructed.message_range = range_up_to(1_700_000_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;

    // The survivor is still there AND still counted as unread.
    assert!(chat_store.message(&chat, "MSG-UN").await.unwrap().is_some());
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn delayed_read_self_keeps_newer_unread() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("read on the phone"),
                incoming_info(PEER, PEER, "MSG-RS1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("arrived after the read"),
                incoming_info(PEER, PEER, "MSG-RS2", 1_700_000_100),
            ),
        ],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 2);

    // Offline-delayed read-self covering only the FIRST message: the second
    // one keeps its badge.
    feed(
        &chat_store,
        [offline_receipt(
            jid(PEER),
            jid(PEER),
            &["MSG-RS1"],
            ReceiptType::ReadSelf,
            ts(1_700_000_050),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn read_self_spares_unlisted_same_timestamp_siblings() {
    let (_store, chat_store) = test_store().await;

    // Two incoming rows at the SAME stored timestamp; the receipt names one.
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("named"),
                incoming_info(PEER, PEER, "MSG-RSA", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("same instant, not named"),
                incoming_info(PEER, PEER, "MSG-RSB", 1_700_000_000),
            ),
        ],
    )
    .await;
    feed(
        &chat_store,
        [receipt(
            jid(PEER),
            jid(PEER),
            &["MSG-RSA"],
            ReceiptType::ReadSelf,
            ts(1_700_000_050),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn stale_read_self_does_not_reinflate_the_badge() {
    let (_store, chat_store) = test_store().await;

    let read_self = |ids: &[&str], ts_secs: i64| {
        offline_receipt(
            jid(PEER),
            jid(PEER),
            ids,
            ReceiptType::ReadSelf,
            ts(ts_secs),
        )
    };

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("first"),
                incoming_info(PEER, PEER, "MSG-B1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("second"),
                incoming_info(PEER, PEER, "MSG-B2", 1_700_000_100),
            ),
        ],
    )
    .await;

    // Newest receipt clears everything...
    feed(
        &chat_store,
        [read_self(&["MSG-B1", "MSG-B2"], 1_700_000_150)],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    // ...and a stale replay covering only the FIRST message must not
    // resurrect the badge for the second.
    feed(&chat_store, [read_self(&["MSG-B1"], 1_700_000_050)]).await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn stale_ranged_mark_read_respects_the_read_cursor() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("first"),
                incoming_info(PEER, PEER, "MSG-RC1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("second"),
                incoming_info(PEER, PEER, "MSG-RC2", 1_700_000_100),
            ),
        ],
    )
    .await;

    // A read-self covering everything clears the badge and advances the cursor.
    feed(
        &chat_store,
        [receipt(
            jid(PEER),
            jid(PEER),
            &["MSG-RC1", "MSG-RC2"],
            ReceiptType::ReadSelf,
            ts(1_700_000_150),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    // A STALE ranged mark-read (covers only the first message) replays later:
    // it must not resurrect the second message's badge.
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_050)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = range_up_to(1_700_000_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn keyed_mark_read_spares_unlisted_same_second_sibling() {
    let (_store, chat_store) = test_store().await;

    // Two incoming rows in the SAME wire second; the mark-read names only one.
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("named"),
                incoming_info(PEER, PEER, "MSG-KA", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("unnamed sibling"),
                incoming_info(PEER, PEER, "MSG-KB", 1_700_000_000),
            ),
        ],
    )
    .await;

    let range = MessageField::some({
        let mut constructed: wa::sync_action_value::SyncActionMessageRange = Default::default();
        constructed.last_message_timestamp = Some(1_700_000_000);
        constructed.messages = vec![{
            let mut constructed: wa::sync_action_value::SyncActionMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-KA".into());
                constructed.remote_jid = Some(PEER.into());
                constructed
            });
            constructed.timestamp = Some(1_700_000_000);
            constructed
        }];
        constructed
    });
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_001)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = range;
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn late_materialized_old_message_does_not_badge_after_read() {
    let (_store, chat_store) = test_store().await;

    // Unranged mark-read on an EMPTY chat: the cursor must advance off the
    // action's own timestamp.
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_100)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;

    // An OLDER message materializes afterwards (offline drain): already read,
    // must not badge.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("late but old"),
            incoming_info(PEER, PEER, "MSG-LATE", 1_700_000_000),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    // While a genuinely NEW message still badges.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("genuinely new"),
            incoming_info(PEER, PEER, "MSG-NEW", 1_700_000_200),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn late_same_instant_sibling_still_badges_after_read_self() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("named"),
            incoming_info(PEER, PEER, "MSG-SI1", 1_700_000_000),
        )],
    )
    .await;
    feed(
        &chat_store,
        [receipt(
            jid(PEER),
            jid(PEER),
            &["MSG-SI1"],
            ReceiptType::ReadSelf,
            ts(1_700_000_050),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    // An unlisted sibling at the SAME instant materializes later (offline
    // drain): the receipt didn't cover it, so it must badge.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("same instant, uncovered"),
            incoming_info(PEER, PEER, "MSG-SI2", 1_700_000_000),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn delete_for_me_drops_the_victims_badge() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("stays unread"),
                incoming_info(PEER, PEER, "MSG-U1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("deleted while unread"),
                incoming_info(PEER, PEER, "MSG-U2", 1_700_000_100),
            ),
        ],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 2);

    feed(
        &chat_store,
        [delete_for_me(
            chat.clone(),
            "MSG-U2",
            false,
            ts(1_700_000_200),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn keyed_read_covers_a_message_that_materializes_later() {
    let (_store, chat_store) = test_store().await;

    // The keyed mark-read arrives BEFORE the message it names (read on
    // another device, local drain lagging).
    let range = MessageField::some({
        let mut constructed: wa::sync_action_value::SyncActionMessageRange = Default::default();
        constructed.last_message_timestamp = Some(1_700_000_000);
        constructed.messages = vec![{
            let mut constructed: wa::sync_action_value::SyncActionMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-FUT".into());
                constructed.remote_jid = Some(PEER.into());
                constructed
            });
            constructed.timestamp = Some(1_700_000_000);
            constructed
        }];
        constructed
    });
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_001)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = range;
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;

    // The named message materializes afterwards: covered, no badge...
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("read elsewhere before arriving"),
            incoming_info(PEER, PEER, "MSG-FUT", 1_700_000_000),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    // ...while an unnamed same-second sibling still badges.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("uncovered sibling"),
            incoming_info(PEER, PEER, "MSG-SIB", 1_700_000_000),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn wire_indefinite_mute_value_reads_as_forever() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("hi"),
                incoming_info(PEER, PEER, "MSG-IM", 1_700_000_000),
            ),
            Event::MuteUpdate(
                wacore::types::events::MuteUpdate::builder()
                    .jid(jid(PEER))
                    .timestamp(sdk_timestamp(ts(1_700_000_100)))
                    // The wire's indefinite-mute sentinel (what the library's
                    // own mute_chat() sends).
                    .action(Box::new({
                        let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                        constructed.muted = Some(true);
                        constructed.mute_end_timestamp = Some(-1);
                        constructed
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;

    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].muted_until, Some(chrono::DateTime::<Utc>::MAX_UTC));
}

/// Alert policy must use durable conversation metadata, including rows the
/// GUI has never paged in. A new committed chat is allowed; no row is not.
#[tokio::test]
async fn notification_policy_is_fail_closed_and_follows_mute_and_archive() {
    let (_store, chat_store) = test_store().await;
    assert!(
        chat_store
            .notification_metadata(&jid(GROUP))
            .await
            .unwrap()
            .is_none()
    );

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("first"),
            incoming_info(GROUP, PEER, "MSG-ALERT", 1_700_000_000),
        )],
    )
    .await;
    chat_store
        .set_chat_name(&jid(GROUP), "Example group")
        .unwrap();
    chat_store.flush().await.unwrap();
    let metadata = chat_store
        .notification_metadata(&jid(GROUP))
        .await
        .unwrap()
        .unwrap();
    assert!(metadata.allowed);
    assert_eq!(metadata.name.as_deref(), Some("Example group"));

    feed(
        &chat_store,
        [Event::MuteUpdate(
            wacore::types::events::MuteUpdate::builder()
                .jid(jid(GROUP))
                .timestamp(sdk_timestamp(ts(1_700_000_100)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                    constructed.muted = Some(true);
                    constructed.mute_end_timestamp = Some(-1);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert!(
        !chat_store
            .notification_metadata(&jid(GROUP))
            .await
            .unwrap()
            .unwrap()
            .allowed
    );

    feed(
        &chat_store,
        [Event::MuteUpdate(
            wacore::types::events::MuteUpdate::builder()
                .jid(jid(GROUP))
                .timestamp(sdk_timestamp(ts(1_700_000_200)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                    constructed.muted = Some(false);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert!(
        chat_store
            .notification_metadata(&jid(GROUP))
            .await
            .unwrap()
            .unwrap()
            .allowed
    );

    // An expired mute is stored metadata but no longer suppresses an alert.
    feed(
        &chat_store,
        [Event::MuteUpdate(
            wacore::types::events::MuteUpdate::builder()
                .jid(jid(GROUP))
                .timestamp(sdk_timestamp(ts(1_700_000_250)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                    constructed.muted = Some(true);
                    constructed.mute_end_timestamp = Some(1_700_000_200_000);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    let metadata = chat_store
        .notification_metadata(&jid(GROUP))
        .await
        .unwrap()
        .unwrap();
    assert!(!metadata.muted);
    assert!(metadata.allowed);

    feed(
        &chat_store,
        [Event::ArchiveUpdate(
            wacore::types::events::ArchiveUpdate::builder()
                .jid(jid(GROUP))
                .timestamp(sdk_timestamp(ts(1_700_000_300)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ArchiveChatAction =
                        Default::default();
                    constructed.archived = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    assert!(
        !chat_store
            .notification_metadata(&jid(GROUP))
            .await
            .unwrap()
            .unwrap()
            .allowed
    );
}

#[tokio::test]
async fn notification_policy_checks_both_unmerged_peer_aliases() {
    let (store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("phone side"),
                incoming_info(PEER, PEER, "MSG-PN", 1_700_000_000),
            ),
            Event::MuteUpdate(
                wacore::types::events::MuteUpdate::builder()
                    .jid(jid(PEER))
                    .timestamp(sdk_timestamp(ts(1_700_000_050)))
                    .action(Box::new({
                        let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                        constructed.muted = Some(true);
                        constructed.mute_end_timestamp = Some(-1);
                        constructed
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            message_event(
                wa::Message::text("newer LID side"),
                incoming_info(PEER_LID, PEER_LID, "MSG-LID", 1_700_000_100),
            ),
        ],
    )
    .await;
    add_lid_mapping(&store).await;

    assert!(
        !chat_store
            .notification_metadata(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .allowed
    );
    assert!(
        !chat_store
            .notification_metadata(&jid(PEER_LID))
            .await
            .unwrap()
            .unwrap()
            .allowed
    );
}

#[tokio::test]
async fn noop_mark_read_clears_manual_unread_marker() {
    let (_store, chat_store) = test_store().await;

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("oi"),
            incoming_info(PEER, PEER, "MSG-MU", 1_700_000_000),
        )],
    )
    .await;
    feed(&chat_store, [mark_read_event(PEER, true, 1_700_000_010)]).await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    // Manually mark unread, then read the chat again: the cursor can't move
    // (nothing new arrived), but the marker must still clear.
    feed(&chat_store, [mark_read_event(PEER, false, 1_700_000_020)]).await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, -1);

    feed(&chat_store, [mark_read_event(PEER, true, 1_700_000_030)]).await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, 0);
}

#[tokio::test]
async fn noop_read_self_clears_manual_unread_marker() {
    let (_store, chat_store) = test_store().await;

    let read_self = |ts_secs: i64| {
        receipt(
            jid(PEER),
            jid(PEER),
            &["MSG-RS"],
            ReceiptType::ReadSelf,
            ts(ts_secs),
        )
    };

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("oi"),
            incoming_info(PEER, PEER, "MSG-RS", 1_700_000_000),
        )],
    )
    .await;
    feed(&chat_store, [read_self(1_700_000_010)]).await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);

    feed(&chat_store, [mark_read_event(PEER, false, 1_700_000_020)]).await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, -1);

    // Re-reading on the phone re-sends the same boundary: a no-op for the
    // cursor, but the marker must still clear.
    feed(&chat_store, [read_self(1_700_000_030)]).await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].unread_count, 0);
}

#[tokio::test]
async fn notification_read_query_respects_aliases_and_keyed_boundary_seconds() {
    let (store, chat_store) = test_store().await;
    add_lid_mapping(&store).await;
    let covered = {
        let mut constructed: wa::sync_action_value::SyncActionMessage = Default::default();
        constructed.key = MessageField::some({
            let mut constructed: wa::MessageKey = Default::default();
            constructed.id = Some("COVERED".into());
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        [Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(jid(PEER))
                .timestamp(sdk_timestamp(ts(1_700_000_100)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed.message_range = MessageField::some({
                        let mut constructed: wa::sync_action_value::SyncActionMessageRange =
                            Default::default();
                        constructed.last_message_timestamp = Some(1_700_000_000);
                        constructed.messages = vec![covered];
                        constructed
                    });
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;
    for address in [PEER, PEER_LID] {
        for (id, time, read) in [
            ("OLDER", 1_700_000_000 - 1, true),
            ("COVERED", 1_700_000_000, true),
            ("SIBLING", 1_700_000_000, false),
            ("NEWER", 1_700_000_001, false),
        ] {
            assert_eq!(
                chat_store
                    .message_is_read(&jid(address), id, ts(time))
                    .await
                    .unwrap(),
                read,
                "{address} {id}"
            );
        }
    }
    assert!(
        !chat_store
            .message_is_read(&jid(GROUP), "COVERED", ts(1_700_000_000))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn read_self_covering_a_thousand_ids_before_their_messages_keeps_every_one_read() {
    let (_store, chat_store) = test_store().await;
    // The long-offline shape: the read verdict for a whole backlog drains
    // before the messages it covers materialize, far past any fixed
    // boundary-id list.
    let ids: Vec<String> = (0..1000).map(|i| format!("BACKLOG-{i}")).collect();
    let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    feed(
        &chat_store,
        [offline_receipt(
            jid(PEER),
            jid(PEER),
            &id_refs,
            ReceiptType::ReadSelf,
            ts(1_700_001_000),
        )],
    )
    .await;
    // Every row sits at the receipt instant, where the scalar watermark
    // stops one millisecond short: only the retained ids cover them, so
    // dropping any of the thousand badges it.
    feed(
        &chat_store,
        ids.iter().map(|id| {
            message_event(
                wa::Message::text("backlog"),
                incoming_info(PEER, PEER, id, 1_700_001_000),
            )
        }),
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn mark_read_without_range_before_the_drain_covers_earlier_messages() {
    let (_store, chat_store) = test_store().await;
    // App-state overtakes the drain: the read lands on an empty chat, then
    // the messages it read materialize with earlier timestamps.
    feed(&chat_store, [mark_read_event(PEER, true, 1_700_000_500)]).await;
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("read on the phone"),
                incoming_info(PEER, PEER, "EARLIER", 1_700_000_100),
            ),
            message_event(
                wa::Message::text("after the read"),
                incoming_info(PEER, PEER, "LATER", 1_700_000_900),
            ),
        ],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn offline_sync_completed_recounts_a_drifted_badge() {
    let (db, chat_store) = test_store().await;
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("a"),
                incoming_info(PEER, PEER, "MSG-A", 1_700_000_000),
            ),
            mark_read_event(PEER, true, 1_700_000_100),
        ],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
    // Drift the denormalized count the way a lost recount leaves it; the
    // read evidence is intact, so the drain's end must settle the badge.
    db.shared()
        .run(|conn| {
            diesel::sql_query("UPDATE chats SET unread_count = 999 WHERE jid = ?")
                .bind::<diesel::sql_types::Text, _>(PEER)
                .execute(conn)
                .map_err(db_err)
        })
        .await
        .unwrap();
    feed(
        &chat_store,
        [Event::OfflineSyncCompleted(
            wacore::types::events::OfflineSyncCompleted::builder()
                .count(1)
                .build(),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
}

/// A ranged clear deletes satellites of the messages it covers, but a pin or
/// vote that synced ahead of its (newer) message body is outside the range
/// and must survive for when that message loads.
#[tokio::test]
async fn ranged_clear_keeps_pins_and_votes_for_unloaded_newer_messages() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("old"),
                incoming_info(PEER, PEER, "MSG-OLD", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("newer"),
                incoming_info(PEER, PEER, "MSG-NEW", 1_700_001_000),
            ),
        ],
    )
    .await;

    // Pin and vote for messages that have not loaded yet, both newer than
    // the clear boundary below; plus covered ones on the old message.
    for (target, pin_id, at) in [
        ("MSG-OLD", "PIN-OLD", 1_700_000_010),
        ("MSG-FUTURE", "PIN-FUTURE", 1_700_000_900),
    ] {
        chat_store
            .record_pin_in_chat(oxidezap_chat_store::PinInChatWrite {
                chat: chat.clone(),
                target_msg_id: target.into(),
                pin_msg_id: pin_id.into(),
                sender: PEER.into(),
                pinned: true,
                duration_secs: None,
                timestamp: ts(at),
            })
            .unwrap();
    }
    for (poll, at_ms) in [
        ("MSG-OLD", 1_700_000_010_000),
        ("POLL-FUTURE", 1_700_000_900_000),
    ] {
        chat_store
            .record_poll_vote(
                chat.clone(),
                poll.into(),
                chat.clone(),
                vec![1],
                vec![2],
                at_ms,
            )
            .unwrap();
    }
    chat_store.flush().await.unwrap();

    feed(
        &chat_store,
        [Event::ClearChatUpdate(
            wacore::types::events::ClearChatUpdate::builder()
                .jid(chat.clone())
                .delete_starred(true)
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_100)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ClearChatAction =
                        Default::default();
                    constructed.message_range = range_up_to(1_700_000_100);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;

    assert!(
        chat_store
            .message(&chat, "MSG-OLD")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chat_store
            .message(&chat, "MSG-NEW")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        chat_store
            .poll_votes(&chat, "MSG-OLD")
            .await
            .unwrap()
            .is_empty(),
        "covered vote should be cleared"
    );
    assert_eq!(
        chat_store
            .poll_votes(&chat, "POLL-FUTURE")
            .await
            .unwrap()
            .len(),
        1,
        "vote for an unloaded newer poll must survive a ranged clear"
    );

    // The future message loads: its pin is still there, the old pin is not.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("future"),
            incoming_info(PEER, PEER, "MSG-FUTURE", 1_700_000_800),
        )],
    )
    .await;
    let pins = chat_store
        .pinned_messages(PEER, 1_700_001_000_000)
        .await
        .unwrap();
    assert_eq!(
        pins.iter()
            .map(|p| p.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["MSG-FUTURE"]
    );
}

/// A starred message named at the boundary of a keyed ranged clear is
/// spared by `delete_starred = false`, and its satellites are spared with
/// it — the keyed orphan cleanup must not strip a survivor by id alone.
/// Orphans the boundary names still go.
#[tokio::test]
async fn keyed_ranged_clear_keeps_starred_boundary_satellites() {
    let (store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("old"),
                incoming_info(PEER, PEER, "MSG-OLD", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("starred boundary"),
                incoming_info(PEER, PEER, "MSG-STAR", 1_700_000_100),
            ),
        ],
    )
    .await;
    store
        .shared()
        .run(|conn| {
            diesel::sql_query("UPDATE messages SET starred = 1 WHERE msg_id = 'MSG-STAR'")
                .execute(conn)
                .map_err(db_err)?;
            // A receipt on the survivor; the clear must not take it either.
            diesel::sql_query(
                "INSERT INTO message_receipts \
                 (device_id, chat_jid, msg_id, user_jid, receipt_type, ts_ms) \
                 VALUES (1, ?, 'MSG-STAR', ?, 'read', 1700000110000)",
            )
            .bind::<diesel::sql_types::Text, _>(PEER)
            .bind::<diesel::sql_types::Text, _>(PEER)
            .execute(conn)
            .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();

    let target = {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(PEER.into());
        constructed.from_me = Some(false);
        constructed.id = Some("MSG-STAR".into());
        constructed.participant = Some(PEER.into());
        constructed
    };
    chat_store
        .record_reaction(&chat, &target, "👍", ts(1_700_000_110))
        .unwrap();
    // Pin and vote on the survivor, plus a pin and vote for an orphan the
    // boundary also names: the orphan's satellites are covered and go.
    for (target_id, pin_id) in [("MSG-STAR", "PIN-STAR"), ("MSG-GONE", "PIN-GONE")] {
        chat_store
            .record_pin_in_chat(oxidezap_chat_store::PinInChatWrite {
                chat: chat.clone(),
                target_msg_id: target_id.into(),
                pin_msg_id: pin_id.into(),
                sender: PEER.into(),
                pinned: true,
                duration_secs: None,
                timestamp: ts(1_700_000_110),
            })
            .unwrap();
        chat_store
            .record_poll_vote(
                chat.clone(),
                target_id.into(),
                chat.clone(),
                vec![1],
                vec![2],
                1_700_000_110_000,
            )
            .unwrap();
    }
    chat_store.flush().await.unwrap();

    let mut range = range_up_to(1_700_000_100);
    for id in ["MSG-STAR", "MSG-GONE"] {
        let mut key: wa::MessageKey = Default::default();
        key.id = Some(id.into());
        let mut boundary: wa::sync_action_value::SyncActionMessage = Default::default();
        boundary.key = MessageField::some(key);
        range.as_option_mut().unwrap().messages.push(boundary);
    }
    feed(
        &chat_store,
        [Event::ClearChatUpdate(
            wacore::types::events::ClearChatUpdate::builder()
                .jid(chat.clone())
                .delete_starred(false)
                .delete_media(false)
                .timestamp(sdk_timestamp(ts(1_700_000_200)))
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ClearChatAction =
                        Default::default();
                    constructed.message_range = range;
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )],
    )
    .await;

    assert!(
        chat_store
            .message(&chat, "MSG-OLD")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chat_store
            .message(&chat, "MSG-STAR")
            .await
            .unwrap()
            .is_some(),
        "starred boundary message survives"
    );
    let reactions = chat_store.reactions(&chat, "MSG-STAR").await.unwrap();
    assert_eq!(reactions.len(), 1, "survivor keeps its reaction");
    assert_eq!(
        chat_store
            .poll_votes(&chat, "MSG-STAR")
            .await
            .unwrap()
            .len(),
        1,
        "survivor keeps its poll votes"
    );
    assert!(
        chat_store
            .poll_votes(&chat, "MSG-GONE")
            .await
            .unwrap()
            .is_empty(),
        "named orphan's vote is still cleared"
    );
    let pins = chat_store
        .pinned_messages(PEER, 1_700_001_000_000)
        .await
        .unwrap();
    assert_eq!(
        pins.iter()
            .map(|p| p.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["MSG-STAR"],
        "survivor keeps its pin; the named orphan's pin goes"
    );
    #[derive(diesel::QueryableByName)]
    struct Count {
        #[diesel(sql_type = diesel::sql_types::BigInt)]
        n: i64,
    }
    let receipts = store
        .shared()
        .run(|conn| {
            diesel::sql_query(
                "SELECT COUNT(*) AS n FROM message_receipts WHERE msg_id = 'MSG-STAR'",
            )
            .load::<Count>(conn)
            .map_err(db_err)
        })
        .await
        .unwrap();
    assert_eq!(receipts[0].n, 1, "survivor keeps its receipt");
}
