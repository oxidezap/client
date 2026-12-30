mod common;
use common::*;
use oxidezap_core::VisibleMessage;

fn channel_post(seq: u64, id: String) -> oxidezap_chat_store::StoredChannelPost {
    oxidezap_chat_store::StoredChannelPost {
        message_id: id.clone(),
        server_id: seq,
        timestamp_ms: (1_700_000_000 + seq as i64) * 1000,
        is_from_me: false,
        kind: "text".into(),
        text: Some(id),
        proto: None,
        views_count: None,
        revoked: false,
        edited_at_ms: None,
        reactions: vec![],
    }
}

#[tokio::test]
async fn linked_devices_get_a_boundary_only_after_the_unread_tail_is_seen() {
    let (_, store) = test_store().await;
    let chat = jid(GROUP);
    let other = "559900000002@s.whatsapp.net";
    feed(
        &store,
        [
            ("older", PEER, 1_700_000_001),
            ("same", PEER, 1_700_000_002),
            ("same", other, 1_700_000_002),
        ]
        .map(|(id, author, at)| {
            message_event(wa::Message::text(id), incoming_info(GROUP, author, id, at))
        }),
    )
    .await;
    let visible = |id: &str, author: &str| VisibleMessage {
        id: id.into(),
        sender: author.into(),
    };
    for author in [PEER, other] {
        let read = store
            .mark_visible_read(&chat, vec![visible("same", author)])
            .await
            .unwrap();
        assert_eq!(read.receipts, [visible("same", author)]);
        assert!(read.sync_boundary.is_none());
    }
    let read = store
        .mark_visible_read(&chat, vec![visible("older", PEER)])
        .await
        .unwrap();
    let (second, mut messages) = read.sync_boundary.unwrap();
    assert_eq!(second, 1_700_000_002);
    messages.sort();
    assert_eq!(
        messages,
        [
            ("same".into(), false, Some(PEER.into())),
            ("same".into(), false, Some(other.into())),
        ]
    );

    let replay = store
        .mark_visible_read(&chat, vec![visible("older", PEER)])
        .await
        .unwrap();
    assert!(replay.sync_boundary.is_none());
    assert!(replay.receipts.is_empty());
}

#[tokio::test]
async fn applying_the_viewport_boundary_preserves_late_arrivals() {
    use wa::sync_action_value::{MarkChatAsReadAction, SyncActionMessage, SyncActionMessageRange};
    use wacore::types::events::{AppStateSyncOrigin, MarkChatAsReadUpdate};

    let (_, store) = test_store().await;
    let chat = jid(PEER);
    let post = |id, at| message_event(wa::Message::text(id), incoming_info(PEER, PEER, id, at));
    feed(&store, [post("seen", 1_700_000_000)]).await;
    let read = store
        .mark_visible_read(
            &chat,
            vec![VisibleMessage {
                id: "seen".into(),
                sender: PEER.into(),
            }],
        )
        .await
        .unwrap();
    let (second, keys) = read.sync_boundary.unwrap();
    let mut range = SyncActionMessageRange::default();
    range.last_message_timestamp = Some(second);
    range.messages = keys
        .into_iter()
        .map(|(id, from_me, _)| {
            let mut key = wa::MessageKey::default();
            key.id = Some(id);
            key.from_me = Some(from_me);
            key.remote_jid = Some(PEER.into());
            let mut message = SyncActionMessage::default();
            message.key = MessageField::some(key);
            message.timestamp = Some(second);
            message
        })
        .collect();
    let mut action = MarkChatAsReadAction::default();
    action.read = Some(true);
    action.message_range = MessageField::some(range);
    let (_, linked_store) = test_store().await;
    feed(
        &linked_store,
        [
            post("seen", second),
            post("same-second arrival", second),
            post("newer arrival", second + 1),
            Event::MarkChatAsReadUpdate(
                MarkChatAsReadUpdate::builder()
                    .jid(chat.clone())
                    .timestamp(sdk_timestamp(ts(second + 2)))
                    .action(Box::new(action))
                    .sync_origin(AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;
    assert_eq!(
        linked_store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        2
    );
}

#[tokio::test]
async fn reopening_an_already_read_chat_syncs_the_manual_marker() {
    let (_, store) = test_store().await;
    let chat = jid(PEER);
    feed(
        &store,
        [message_event(
            wa::Message::text("seen"),
            incoming_info(PEER, PEER, "seen", 1_700_000_001),
        )],
    )
    .await;
    store
        .record_mark_chat_read(&chat, true, ts(1_700_000_001))
        .unwrap();
    store
        .record_mark_chat_read(&chat, false, ts(1_700_000_002))
        .unwrap();
    store.flush().await.unwrap();

    let read = store.mark_visible_read(&chat, vec![]).await.unwrap();
    assert!(read.receipts.is_empty());
    assert_eq!(
        read.sync_boundary,
        Some((
            1_700_000_001,
            vec![("seen".into(), false, Some(PEER.into()))]
        ))
    );
}

#[tokio::test]
async fn visible_read_is_durable_and_preserves_same_id_siblings_and_unseen_posts() {
    for chat in [GROUP, "120363000000000002@newsletter"] {
        let (db, store) = test_store().await;
        let other = if chat == GROUP {
            "559900000002@s.whatsapp.net"
        } else {
            chat
        };
        let sender = if chat == GROUP { PEER } else { chat };
        let unseen_id = if chat == GROUP { "same" } else { "next" };
        let rows = [
            ("older", sender, 1_700_000_001),
            ("same", sender, 1_700_000_002),
            (unseen_id, other, 1_700_000_002),
        ];
        feed(
            &store,
            rows.map(|(id, from, at)| {
                message_event(wa::Message::text(id), incoming_info(chat, from, id, at))
            }),
        )
        .await;
        let targets = vec![VisibleMessage {
            id: "same".into(),
            sender: sender.into(),
        }];
        assert_eq!(
            store
                .mark_visible_read(&jid(chat), targets.clone())
                .await
                .unwrap()
                .receipts
                .len(),
            1
        );
        assert!(
            store
                .mark_visible_read(&jid(chat), targets)
                .await
                .unwrap()
                .receipts
                .is_empty()
        );
        let publication = store
            .message_publication(&incoming_info(chat, sender, "same", 1_700_000_002))
            .await
            .unwrap();
        assert!(matches!(
            publication,
            oxidezap_chat_store::types::MessagePublication::Visible {
                viewport_read: true,
                ..
            }
        ));
        let publication = store
            .message_publication(&incoming_info(chat, other, unseen_id, 1_700_000_002))
            .await
            .unwrap();
        assert!(matches!(
            publication,
            oxidezap_chat_store::types::MessagePublication::Visible {
                viewport_read: false,
                ..
            }
        ));
        drop(store);
        let store = ChatStore::new_prepared(&db).await.unwrap();
        let (page, unread) = store.page_with_unread(&jid(chat), None, 10).await.unwrap();
        assert_eq!(unread, 2);
        assert_eq!(page.iter().filter(|m| m.is_unread_candidate()).count(), 2);
        let seen = page
            .iter()
            .find(|m| m.id == "same" && m.sender_jid == jid(sender))
            .unwrap();
        assert!(!seen.is_unread_candidate());
    }
}

#[tokio::test]
async fn a_channel_refresh_counts_new_posts_without_rereading_backfill() {
    let (_, store) = test_store().await;
    let chat = jid("120363000000000002@newsletter");
    let post = |seq: u64| channel_post(seq, seq.to_string());
    store
        .store_channel_messages(chat.to_string(), vec![post(2), post(3)])
        .unwrap();
    store.flush().await.unwrap();
    store
        .store_channel_messages(chat.to_string(), vec![post(1), post(2), post(4), post(5)])
        .unwrap();
    store.flush().await.unwrap();
    let (rows, unread) = store.page_with_unread(&chat, None, 10).await.unwrap();
    assert_eq!(unread, 2);
    assert_eq!(
        rows.iter().filter(|row| row.is_unread_candidate()).count(),
        2
    );
    let read = store
        .mark_visible_read(
            &chat,
            vec![VisibleMessage {
                id: "4".into(),
                sender: chat.to_string(),
            }],
        )
        .await
        .unwrap();
    assert_eq!(read.receipts.len(), 1);
    assert!(read.sync_boundary.is_none());
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, 1);
    let mut revoked = post(5);
    revoked.revoked = true;
    store
        .store_channel_messages(chat.to_string(), vec![revoked])
        .unwrap();
    store.flush().await.unwrap();
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, 0);
}

#[tokio::test]
async fn an_empty_viewport_read_clears_only_the_manual_marker() {
    let (_, store) = test_store().await;
    let chat = jid(PEER);
    feed(
        &store,
        [message_event(
            wa::Message::text("unseen"),
            incoming_info(PEER, PEER, "unseen", 1_700_000_001),
        )],
    )
    .await;
    store
        .record_mark_chat_read(&chat, false, ts(1_700_000_002))
        .unwrap();
    store.flush().await.unwrap();
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, -1);
    let read = store.mark_visible_read(&chat, vec![]).await.unwrap();
    assert!(read.receipts.is_empty());
    assert!(read.sync_boundary.is_none());
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, 1);
    assert!(store.messages(&chat, None, 1).await.unwrap()[0].is_unread_candidate());
}

#[tokio::test]
async fn visible_incoming_under_a_manual_marker_still_owes_a_receipt() {
    let (_, store) = test_store().await;
    let chat = jid(PEER);
    store
        .record_mark_chat_read(&chat, false, ts(1_700_000_000))
        .unwrap();
    feed(
        &store,
        [message_event(
            wa::Message::text("incoming"),
            incoming_info(PEER, PEER, "new", 1_700_000_001),
        )],
    )
    .await;
    let key = VisibleMessage {
        id: "new".into(),
        sender: PEER.into(),
    };
    assert_eq!(
        store
            .mark_visible_read(&chat, vec![key.clone()])
            .await
            .unwrap()
            .receipts,
        [key]
    );
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, 0);
}

#[tokio::test]
async fn legacy_fetched_channel_rows_cannot_consume_a_live_badge() {
    use diesel::connection::SimpleConnection as _;
    let (db, store) = test_store().await;
    let chat = "120363000000000004@newsletter";
    feed(
        &store,
        [message_event(
            wa::Message::text("live"),
            incoming_info(chat, chat, "live", 1_700_000_002),
        )],
    )
    .await;
    db.shared().run(move |conn| {
        let sql=format!("INSERT INTO messages(device_id,chat_jid,msg_id,sender_jid,from_me,timestamp_ms,kind,status,unread_live) SELECT id,'{chat}','fetched','{chat}',FALSE,1700000001000,'text',4,TRUE FROM device");
        diesel::sql_query(sql).execute(conn).map_err(db_err)?;
        conn.batch_execute(include_str!("../migrations/2026-12-30-130000_visible_read/down.sql")).map_err(db_err)?;
        conn.batch_execute(include_str!("../migrations/2026-12-30-130000_visible_read/up.sql")).map_err(db_err)
    }).await.unwrap();
    let (messages, count) = store.page_with_unread(&jid(chat), None, 8).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        messages
            .iter()
            .filter(|row| row.is_unread_candidate())
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["live"]
    );
    let mut fetched = channel_post(1, "fetched".into());
    fetched.revoked = true;
    store
        .store_channel_messages(chat.into(), vec![fetched])
        .unwrap();
    store.flush().await.unwrap();

    let (messages, count) = store.page_with_unread(&jid(chat), None, 8).await.unwrap();
    assert_eq!(count, 1);
    assert!(messages.iter().any(|m| m.id == "fetched" && m.revoked));
    assert!(
        messages
            .iter()
            .any(|m| m.id == "live" && m.is_unread_candidate())
    );
}
