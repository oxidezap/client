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
            .from_full_sync(false)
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
            .from_full_sync(false)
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
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].id, "MSG-OLD");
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
            [7u8; 32],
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
            MsgSecretEntry::new(&chat, &sender, "OLD-ID", [1u8; 32], 0, 1_700_000_010),
            MsgSecretEntry::new(&chat, &sender, "NEW-ID", [2u8; 32], 0, 1_700_000_999),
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
