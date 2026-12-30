mod common;
use common::*;
use oxidezap_core::VisibleMessage;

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
                .len(),
            1
        );
        assert!(
            store
                .mark_visible_read(&jid(chat), targets)
                .await
                .unwrap()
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
    let post = |seq: u64| oxidezap_chat_store::StoredChannelPost {
        message_id: seq.to_string(),
        server_id: seq,
        timestamp_ms: (1_700_000_000 + seq as i64) * 1000,
        is_from_me: false,
        kind: "text".into(),
        text: Some(seq.to_string()),
        proto: None,
        views_count: None,
        revoked: false,
        edited_at_ms: None,
        reactions: vec![],
    };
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
    assert_eq!(
        store
            .mark_visible_read(
                &chat,
                vec![VisibleMessage {
                    id: "4".into(),
                    sender: chat.to_string()
                }]
            )
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, 1);
    let mut revoked = post(5);
    revoked.revoked = true;
    store
        .store_channel_messages(chat.to_string(), vec![revoked])
        .unwrap();
    store.flush().await.unwrap();
    assert_eq!(store.chat(&chat).await.unwrap().unwrap().unread_count, 0);
}
