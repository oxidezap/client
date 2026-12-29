//! Synthetic notification persistence and account boundaries.
mod common;
use common::*;
use wacore::stanza::groups::{GroupNotificationAction, GroupParticipantInfo};
use wacore::types::events::GroupUpdate;

fn notice(id: &str, index: u32) -> Event {
    Event::GroupUpdate(
        GroupUpdate::builder()
            .group_jid(jid(GROUP))
            .notification_id(id.to_owned())
            .action_index(index)
            .participant(jid(PEER))
            .timestamp(sdk_timestamp(ts(1_700_000_000)))
            .addressing_mode(wacore::types::message::AddressingMode::Lid)
            .action(Box::new(
                GroupNotificationAction::add()
                    .participants(vec![
                        GroupParticipantInfo::builder()
                            .jid(jid(PEER_LID))
                            .maybe_phone_number(Some(jid(PEER)))
                            .maybe_display_name(Some("Synthetic member".to_owned()))
                            .build(),
                    ])
                    .build(),
            ))
            .build(),
    )
}
#[tokio::test]
async fn membership_facts_survive_reload_without_unread_or_duplicate_rows() {
    let (store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [
            notice("MEMBERS", 0),
            notice("MEMBERS", 0),
            notice("MEMBERS", 1),
        ],
    )
    .await;
    let page = chat_store.messages(&jid(GROUP), None, 20).await.unwrap();
    assert_eq!(page.len(), 2);
    assert!(
        page.iter()
            .all(|row| !row.from_me && row.status == MessageStatus::Read)
    );
    let event = page[0].group_membership.as_ref().unwrap();
    assert_eq!(event.actor.as_ref().unwrap().jid, PEER);
    assert_eq!(event.participants[0].jid, PEER_LID);
    assert_eq!(event.participants[0].phone_jid.as_deref(), Some(PEER));
    assert!(event.participants[0].label.is_none());
    assert_eq!(
        chat_store.chats(false, 20).await.unwrap()[0].unread_count,
        0
    );
    drop(chat_store);
    let reopened = ChatStore::new(&store).await.unwrap();
    let reloaded = reopened.messages(&jid(GROUP), None, 20).await.unwrap();
    assert_eq!(reloaded.len(), 2);
    assert!(
        reloaded
            .iter()
            .all(|row| !row.from_me && row.status == MessageStatus::Read)
    );
    assert_eq!(reloaded[0].group_membership.as_ref(), Some(event));
    let other_store = store.database().create_device().await.unwrap();
    let other = ChatStore::new(&other_store).await.unwrap();
    assert!(
        other
            .messages(&jid(GROUP), None, 20)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn membership_facts_do_not_attach_to_another_authors_same_id_message() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("synthetic peer message"),
                incoming_info(GROUP, PEER, "group-MEMBERS-0", 1_700_000_001),
            ),
            notice("MEMBERS", 0),
        ],
    )
    .await;
    let rows = chat_store.messages(&jid(GROUP), None, 20).await.unwrap();
    assert_eq!(rows.len(), 2);
    let peer = rows.iter().find(|row| row.sender_jid == jid(PEER)).unwrap();
    assert_eq!(peer.text.as_deref(), Some("synthetic peer message"));
    assert!(peer.message.is_some());
    assert!(peer.group_membership.is_none());
    let system = rows
        .iter()
        .find(|row| row.sender_jid == jid(GROUP))
        .unwrap();
    assert!(system.group_membership.is_some());
    let chats = chat_store.chats(false, 20).await.unwrap();
    assert_eq!(
        chats[0].last_message_preview.as_deref(),
        Some("synthetic peer message")
    );
}

#[tokio::test]
async fn deleting_a_newer_message_restores_the_membership_preview() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [notice("PREVIEW", 0)]).await;
    let before = chat_store.chats(false, 20).await.unwrap().remove(0);
    assert!(before.last_message_preview.is_some());
    let group = jid(GROUP);
    chat_store
        .record_outgoing(
            &group,
            "AFTER-NOTICE",
            &wa::Message::text("synthetic newer message"),
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    feed(
        &chat_store,
        [delete_for_me(
            group,
            "AFTER-NOTICE",
            true,
            ts(1_700_000_020),
        )],
    )
    .await;
    let after = chat_store.chats(false, 20).await.unwrap().remove(0);
    assert_eq!(after.last_message_kind, Some(MessageKind::GroupMembership));
    assert_eq!(after.last_message_preview, before.last_message_preview);
}

#[tokio::test]
async fn repair_only_removes_excess_badges_and_preserves_phone_seeds() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            message_event(
                wa::Message::text("real"),
                incoming_info(GROUP, PEER, "LIVE", 1_699_999_999),
            ),
            notice("MEMBERS", 0),
            message_event(
                revoke("UNKNOWN"),
                incoming_info(PEER, PEER, "DELETE", 1_700_000_001),
            ),
        ],
    )
    .await;
    drop(store);
    db.shared()
        .run(|conn| {
            diesel::sql_query("UPDATE chats SET unread_count = 2")
                .execute(conn)
                .map_err(db_err)?;
            diesel::sql_query("UPDATE chats SET unread_seed_ms = 1700000002000 WHERE jid = ?")
                .bind::<diesel::sql_types::Text, _>(PEER)
                .execute(conn)
                .map_err(db_err)?;
            diesel::sql_query("DELETE FROM chat_store_meta WHERE key = 'unread_non_messages'")
                .execute(conn)
                .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();
    let reopened = ChatStore::new(&db).await.unwrap();
    assert_eq!(
        reopened
            .chat(&jid(GROUP))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
    assert_eq!(
        reopened
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        2
    );
}

#[tokio::test]
async fn join_and_leave_around_a_revoke_leave_only_real_messages_unread() {
    let (db, store) = test_store().await;
    let Event::GroupUpdate(mut left) = notice("LEAVE", 0) else {
        unreachable!()
    };
    left.action = Box::new(
        GroupNotificationAction::remove()
            .participants(vec![GroupParticipantInfo::builder().jid(jid(PEER)).build()])
            .build(),
    );
    let group = jid(GROUP);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("keep"),
                incoming_info(GROUP, PEER, "KEEP", 1_699_999_998),
            ),
            message_event(
                wa::Message::text("gone"),
                incoming_info(GROUP, PEER, "GONE", 1_699_999_999),
            ),
            notice("JOIN", 0),
            Event::GroupUpdate(left),
            message_event(
                revoke("GONE"),
                incoming_info(GROUP, PEER, "R", 1_700_000_001),
            ),
        ],
    )
    .await;
    let (head, count) = store.page_with_unread(&group, None, 3).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        head.iter().filter(|m| m.group_membership.is_some()).count(),
        2
    );
    let (page, owed) = store
        .page_with_unread(&group, Some(head.last().unwrap().into()), 1)
        .await
        .unwrap();
    assert_eq!(page[0].id, "KEEP");
    assert_eq!(owed, 1);
    feed(
        &store,
        [offline_receipt(
            group.clone(),
            jid(PEER),
            &["KEEP"],
            ReceiptType::ReadSelf,
            ts(1_700_000_003),
        )],
    )
    .await;
    drop(store);
    let reopened = ChatStore::new(&db).await.unwrap();
    assert_eq!(
        reopened.chat(&group).await.unwrap().unwrap().unread_count,
        0
    );
}

#[tokio::test]
async fn notice_only_chat_has_no_history_anchor() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [notice("ONLY", 0)]).await;
    assert!(
        chat_store
            .oldest_message(&jid(GROUP))
            .await
            .unwrap()
            .is_none()
    );
    let rows = chat_store.messages(&jid(GROUP), None, 20).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, MessageKind::GroupMembership);
}

#[tokio::test]
async fn history_anchor_skips_notices_and_orders_messages_by_timestamp_then_arrival() {
    let (_store, chat_store) = test_store().await;
    let group = jid(GROUP);
    feed(&chat_store, [notice("BEFORE", 0)]).await;
    // Arrival order differs from timestamp order, and the first tied row's
    // stanza ID sorts last. Neither an ID prefix nor its lexical order is a key.
    for (id, at) in [
        ("NEWEST", 1_700_000_020),
        ("group-REAL-0", 1_700_000_010),
        ("AAA", 1_700_000_010),
    ] {
        chat_store
            .record_outgoing(&group, id, &wa::Message::text("synthetic message"), ts(at))
            .unwrap();
    }
    chat_store.flush().await.unwrap();
    let anchor = chat_store.oldest_message(&group).await.unwrap().unwrap();
    assert_eq!(anchor.id, "group-REAL-0");
    assert!(anchor.from_me);
    assert_eq!(anchor.timestamp, ts(1_700_000_010));
    assert_eq!(anchor.kind, MessageKind::Text);
    let rows = chat_store.messages(&group, None, 20).await.unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["NEWEST", "AAA", "group-REAL-0", "group-BEFORE-0"]
    );
    assert_eq!(rows.last().unwrap().kind, MessageKind::GroupMembership);
    let following = chat_store
        .messages_after(&group, (&anchor).into(), 20)
        .await
        .unwrap();
    assert_eq!(
        following
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["AAA", "NEWEST"]
    );
}

#[tokio::test]
async fn incoming_message_with_notice_id_remains_a_history_anchor() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [
            notice("COLLISION", 0),
            message_event(
                wa::Message::text("synthetic incoming message"),
                incoming_info(GROUP, PEER, "group-COLLISION-0", 1_700_000_001),
            ),
        ],
    )
    .await;
    let anchor = chat_store
        .oldest_message(&jid(GROUP))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(anchor.id, "group-COLLISION-0");
    assert_eq!(anchor.sender_jid, jid(PEER));
    assert!(!anchor.from_me);
    assert_eq!(anchor.timestamp, ts(1_700_000_001));
    assert_eq!(anchor.kind, MessageKind::Text);
}

#[tokio::test]
async fn confirmation_keeps_notice_preview_without_promoting_the_chat() {
    let (_store, chats) = test_store().await;
    let chat = jid(GROUP);
    chats
        .record_outgoing(&chat, "OUT", &wa::Message::text("sent"), ts(1_699_999_900))
        .unwrap();
    feed(
        &chats,
        [
            notice("NOTICE", 0),
            ack_at("OUT", chat.clone(), ts(1_699_999_950)),
        ],
    )
    .await;
    let row = chats.chat(&chat).await.unwrap().unwrap();
    assert_eq!(row.last_message_at, Some(ts(1_699_999_950)));
    assert_eq!(row.last_message_kind.unwrap().as_str(), "group_membership");
}

#[tokio::test]
async fn reaction_and_notice_arrival_order_never_changes_the_activity_cutoff() {
    for reaction_first in [true, false] {
        let (_db, store) = test_store().await;
        let mut msg = wa::Message::default();
        let mut reaction = wa::message::ReactionMessage::default();
        let mut key = wa::MessageKey::default();
        key.id = Some("M".into());
        reaction.key = MessageField::some(key);
        reaction.text = Some("🔥".into());
        msg.reaction_message = MessageField::some(reaction);
        let reaction = message_event(msg, incoming_info(GROUP, PEER, "RX", 1_699_999_950));
        let notice = notice("JOINED", 0);
        feed(
            &store,
            [message_event(
                wa::Message::text("original"),
                incoming_info(GROUP, PEER, "M", 1_699_999_900),
            )],
        )
        .await;
        feed(
            &store,
            if reaction_first {
                [reaction, notice]
            } else {
                [notice, reaction]
            },
        )
        .await;
        let chat = store.chat(&jid(GROUP)).await.unwrap().unwrap();
        assert_eq!(chat.last_message_at, Some(ts(1_699_999_900)));
        assert_eq!(
            chat.last_message_preview.as_deref(),
            Some("Someone reacted 🔥 to: \"original\"")
        );
        feed(
            &store,
            [message_event(
                wa::Message::text("backfill"),
                incoming_info(GROUP, PEER, "NEXT", 1_699_999_975),
            )],
        )
        .await;
        let row = store.chat(&jid(GROUP)).await.unwrap().unwrap();
        assert_eq!(row.last_message_at, Some(ts(1_699_999_975)));
        assert_eq!(row.last_message_kind.unwrap().as_str(), "group_membership");
    }
}
