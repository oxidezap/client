//! Scheduled messages: the sealed envelope a peer's scheduled message
//! arrives as, the reveal that opens it at its scheduled time, and the
//! cancellation that retires it before then.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;
use wacore::scheduled::{ScheduledMessageMetadata, ScheduledRevealKey};
use wacore::types::events::{EventKind, ScheduledMessageRevealed};

const T0: i64 = 1_700_000_000;
const AT: i64 = 1_700_003_600;

/// The engine's AES-GCM vector envelope: opens to the text "hey" under
/// [`reveal_key`], reveal key id "vector-key".
fn envelope() -> wa::Message {
    use wa::message::conditional_reveal_message::ConditionalRevealMessageType;
    let mut constructed: wa::Message = Default::default();
    constructed.conditional_reveal_message = MessageField::some({
        let mut reveal: wa::message::ConditionalRevealMessage = Default::default();
        reveal.conditional_reveal_message_type =
            Some(ConditionalRevealMessageType::SCHEDULED_MESSAGE);
        reveal.reveal_key_id = Some("vector-key".into());
        reveal.enc_iv = Some(vec![0x5a; 12]);
        reveal.enc_payload = Some(vec![
            0x8d, 0x33, 0x8c, 0x3b, 0xcb, 0x28, 0x6b, 0x3e, 0x8b, 0xa2, 0xda, 0x1a, 0x3e, 0x1a,
            0x8e, 0xa7, 0xf4, 0x69, 0x99, 0x6d, 0xd3,
        ]);
        reveal
    });
    constructed
}

fn reveal_key() -> ScheduledRevealKey {
    ScheduledRevealKey::from_bytes(std::array::from_fn(|i| i as u8))
}

fn reveal_event(reveal_key_id: &str, scheduled_at: Option<i64>) -> Event {
    Event::ScheduledMessageRevealed(Box::new(
        ScheduledMessageRevealed::builder()
            .reveal_key_id(reveal_key_id.into())
            .reveal_key(reveal_key())
            .maybe_chat(Some(jid(PEER)))
            .maybe_scheduled_at(
                scheduled_at
                    .and_then(|at| u64::try_from(at).ok())
                    .filter(|&at| at > 0),
            )
            .build(),
    ))
}

/// A sender cancelling the scheduled message named by `target_id`.
fn unschedule(target_id: &str) -> wa::Message {
    let mut constructed: wa::Message = Default::default();
    constructed.protocol_message = MessageField::some({
        let mut constructed: wa::message::ProtocolMessage = Default::default();
        constructed.key = MessageField::some({
            let mut constructed: wa::MessageKey = Default::default();
            constructed.id = Some(target_id.into());
            constructed.from_me = Some(true);
            constructed
        });
        constructed.r#type = Some(wa::message::protocol_message::Type::MESSAGE_UNSCHEDULE);
        constructed
    });
    constructed
}

async fn only_row(chat_store: &ChatStore) -> oxidezap_chat_store::StoredMessage {
    let rows = chat_store.messages(&jid(PEER), None, 10).await.unwrap();
    assert_eq!(rows.len(), 1, "rows: {rows:?}");
    rows.into_iter().next().unwrap()
}

async fn unread(chat_store: &ChatStore) -> i32 {
    let chats = chat_store.chats(false, 10).await.unwrap();
    chats
        .iter()
        .find(|chat| chat.jid == jid(PEER))
        .unwrap()
        .unread_count
}

#[tokio::test]
async fn pending_envelope_is_stored_not_unknown_and_never_badges() {
    let (_store, chat_store) = test_store().await;
    // The engine releases the key only to a subscribed handler: without
    // this interest a store-only host would never see the reveal.
    assert!(
        chat_store
            .handler()
            .interest()
            .wants(EventKind::ScheduledMessageRevealed)
    );

    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert!(row.text.is_none());
    assert!(!row.revoked);
    assert_eq!(unread(&chat_store).await, 0);
}

#[tokio::test]
async fn live_own_inline_key_stays_pending_with_its_projection() {
    let (_store, chat_store) = test_store().await;
    let mut info = incoming_info(PEER, PEER, "SCHED-OWN-LIVE", T0);
    info.source.is_from_me = true;
    info.meta_info = Some(Box::new(wacore::types::message::MsgMetaInfo {
        scheduled: Some(Box::new(ScheduledMessageMetadata::new(
            "vector-key",
            AT as u64,
            reveal_key(),
        ))),
        ..Default::default()
    }));
    feed(&chat_store, [message_event(envelope(), info)]).await;

    let row = only_row(&chat_store).await;
    assert!(row.from_me);
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));
    assert_eq!(unread(&chat_store).await, 0);

    // A keyless redelivery of the same envelope keeps the projection.
    let mut info = incoming_info(PEER, PEER, "SCHED-OWN-LIVE", T0);
    info.source.is_from_me = true;
    feed(&chat_store, [message_event(envelope(), info)]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));
}

#[tokio::test]
async fn reveal_opens_the_envelope_at_its_scheduled_time() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::Text);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.timestamp, ts(AT));
    assert_eq!(unread(&chat_store).await, 1);
}

#[tokio::test]
async fn reveal_for_another_key_id_is_ignored() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(&chat_store, [reveal_event("someone-elses-key", Some(AT))]).await;

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert!(row.text.is_none());
    assert_eq!(unread(&chat_store).await, 0);
}

#[tokio::test]
async fn duplicate_reveal_and_envelope_redelivery_are_idempotent() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(
        &chat_store,
        [
            reveal_event("vector-key", Some(AT)),
            reveal_event("vector-key", Some(AT)),
        ],
    )
    .await;
    // The sealed stanza redelivered after its reveal must not re-seal the row.
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::Text);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.timestamp, ts(AT));
    assert_eq!(unread(&chat_store).await, 1);
}

#[tokio::test]
async fn cancel_retires_the_pending_envelope_and_reveal_cannot_resurrect_it() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(
        &chat_store,
        [message_event(
            unschedule("SCHED1"),
            incoming_info(PEER, PEER, "CANCEL1", T0 + 10),
        )],
    )
    .await;

    let row = only_row(&chat_store).await;
    assert!(row.revoked, "cancelled envelope is tombstoned: {row:?}");

    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    let row = only_row(&chat_store).await;
    assert!(row.revoked);
    assert!(row.text.is_none());
    assert_eq!(unread(&chat_store).await, 0);
}

#[tokio::test]
async fn cancel_retires_an_undecryptable_placeholder_without_resurrecting_it() {
    let (_store, chat_store) = test_store().await;
    // The envelope's first delivery fails to decrypt: a counted
    // undecryptable placeholder with no proto.
    feed(
        &chat_store,
        [Event::UndecryptableMessage(
            wacore::types::events::UndecryptableMessage::builder()
                .info(Arc::new(incoming_info(PEER, PEER, "SCHED1", T0)))
                .is_unavailable(false)
                .unavailable_type(wacore::types::events::UnavailableType::Unknown)
                .decrypt_fail_mode(wacore::types::events::DecryptFailMode::Show)
                .build(),
        )],
    )
    .await;
    assert_eq!(unread(&chat_store).await, 1);

    feed(
        &chat_store,
        [message_event(
            unschedule("SCHED1"),
            incoming_info(PEER, PEER, "CANCEL1", T0 + 10),
        )],
    )
    .await;
    let row = only_row(&chat_store).await;
    assert!(row.revoked, "cancelled placeholder is tombstoned: {row:?}");
    assert_eq!(unread(&chat_store).await, 0);

    // Neither a redelivery of the envelope nor its reveal resurrects it.
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    let row = only_row(&chat_store).await;
    assert!(row.revoked);
    assert!(row.text.is_none());
    assert_eq!(unread(&chat_store).await, 0);
}

#[tokio::test]
async fn cancel_after_reveal_leaves_the_posted_message_alone() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    feed(
        &chat_store,
        [message_event(
            unschedule("SCHED1"),
            incoming_info(PEER, PEER, "CANCEL1", AT + 10),
        )],
    )
    .await;

    let row = only_row(&chat_store).await;
    assert!(!row.revoked);
    assert_eq!(row.text.as_deref(), Some("hey"));
}

#[tokio::test]
async fn reveal_before_the_envelope_is_stored_opens_nothing() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    assert!(
        chat_store
            .messages(&jid(PEER), None, 10)
            .await
            .unwrap()
            .is_empty()
    );

    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
}

fn history_with(message: wa::WebMessageInfo) -> Event {
    history_sync_event({
        let mut constructed: wa::HistorySync = Default::default();
        constructed.sync_type = wa::history_sync::HistorySyncType::RECENT;
        constructed.conversations = vec![{
            let mut constructed: wa::Conversation = Default::default();
            constructed.id = PEER.into();
            constructed.conversation_timestamp = Some(T0 as u64);
            constructed.messages = vec![{
                let mut constructed: wa::HistorySyncMsg = Default::default();
                constructed.message = MessageField::some(message);
                constructed
            }];
            constructed
        }];
        constructed
    })
}

fn history_envelope(from_me: bool, inline_key: bool) -> wa::WebMessageInfo {
    let mut constructed: wa::WebMessageInfo = Default::default();
    constructed.key = MessageField::some({
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(PEER.into());
        constructed.from_me = Some(from_me);
        constructed.id = Some("HIST-SCHED".into());
        constructed
    });
    constructed.message = MessageField::from_box(Box::new(envelope()));
    constructed.message_timestamp = Some(T0 as u64);
    constructed.status = Some(wa::web_message_info::Status::READ);
    if inline_key {
        let metadata = constructed
            .scheduled_message_metadata
            .get_or_insert_default();
        metadata.reveal_key_id = Some("vector-key".into());
        metadata.reveal_key = Some((0..32).map(|i| i as u8).collect());
        metadata.scheduled_time = Some(AT as u64);
    }
    constructed
}

#[tokio::test]
async fn history_inline_key_keeps_the_envelope_pending_with_its_projection() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [history_with(history_envelope(true, true))]).await;

    // Own pending row: still sealed and cancellable, with the inner text
    // and reveal time as the sender's projection — not a posted message.
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));
    assert_eq!(row.timestamp, ts(T0));
    assert!(
        row.message
            .as_deref()
            .is_some_and(|proto| proto.conditional_reveal_message.is_set()),
        "the envelope proto is retained for the reveal: {row:?}"
    );
    // The projection is not posted content: neither the chat-list preview
    // nor full-text search may quote it before its time.
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert!(
        chats
            .iter()
            .all(|chat| chat.last_message_preview.as_deref() != Some("hey")),
        "preview leaked the pending text: {chats:?}"
    );
    assert!(
        chat_store
            .search_messages("hey", 10)
            .await
            .unwrap()
            .is_empty(),
        "search leaked the pending text"
    );

    // The reveal posts it in place and clears the pending facts.
    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::Text);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, None);
    assert_eq!(row.timestamp, ts(AT));
    assert_eq!(
        chat_store.search_messages("hey", 10).await.unwrap().len(),
        1,
        "revealed text is searchable"
    );
}

fn history_cancel(target_id: &str) -> wa::WebMessageInfo {
    let mut constructed: wa::WebMessageInfo = Default::default();
    constructed.key = MessageField::some({
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(PEER.into());
        constructed.from_me = Some(true);
        constructed.id = Some("HIST-CANCEL".into());
        constructed
    });
    constructed.message = MessageField::from_box(Box::new(unschedule(target_id)));
    constructed.message_timestamp = Some(T0 as u64 + 10);
    constructed
}

#[tokio::test]
async fn keyed_history_upgrades_a_row_keyless_history_sealed() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [history_with(history_envelope(true, false))]).await;
    assert_eq!(
        only_row(&chat_store).await.kind,
        MessageKind::ScheduledMessage
    );

    // The keyed copy carries the projection, but history inserts with
    // overwrite:false, so the sealed row must be upgraded in place —
    // still pending, now with its text and reveal time.
    feed(&chat_store, [history_with(history_envelope(true, true))]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));

    // A keyless copy afterwards must not erase the projection.
    feed(&chat_store, [history_with(history_envelope(true, false))]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));
}

#[tokio::test]
async fn failed_redelivery_does_not_erase_a_sealed_envelope() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    assert_eq!(
        only_row(&chat_store).await.kind,
        MessageKind::ScheduledMessage
    );

    // A live redelivery that fails to decrypt arrives as an undecryptable
    // placeholder with no proto; it must not clear the saved envelope.
    let info = incoming_info(PEER, PEER, "SCHED1", T0);
    feed(
        &chat_store,
        [Event::UndecryptableMessage(
            wacore::types::events::UndecryptableMessage::builder()
                .info(Arc::new(info))
                .is_unavailable(false)
                .unavailable_type(wacore::types::events::UnavailableType::Unknown)
                .decrypt_fail_mode(wacore::types::events::DecryptFailMode::Show)
                .build(),
        )],
    )
    .await;
    assert_eq!(
        only_row(&chat_store).await.kind,
        MessageKind::ScheduledMessage,
        "the sealed row survives a failed redelivery"
    );

    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    assert_eq!(only_row(&chat_store).await.text.as_deref(), Some("hey"));
}

#[tokio::test]
async fn keyed_history_does_not_resurrect_a_cancelled_sealed_row() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [history_with(history_envelope(true, false))]).await;
    feed(&chat_store, [history_with(history_cancel("HIST-SCHED"))]).await;
    assert!(only_row(&chat_store).await.revoked);

    feed(&chat_store, [history_with(history_envelope(true, true))]).await;
    let row = only_row(&chat_store).await;
    assert!(row.revoked);
    assert!(row.text.is_none());
}

#[tokio::test]
async fn envelope_recovery_of_a_counted_placeholder_does_not_double_count() {
    let (_store, chat_store) = test_store().await;
    let info = incoming_info(PEER, PEER, "SCHED1", T0);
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
    assert_eq!(
        chat_store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );

    // Recovery replaces the counted placeholder with the sealed envelope:
    // the placeholder's badge goes away instead of surviving to meet the
    // reveal's own count.
    feed(&chat_store, [message_event(envelope(), info)]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(
        chat_store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        0
    );

    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    assert_eq!(only_row(&chat_store).await.text.as_deref(), Some("hey"));
    assert_eq!(
        chat_store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
}

#[tokio::test]
async fn startup_repair_of_a_counted_unknown_envelope_drops_its_badge() {
    let (store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    chat_store.close().await.expect("close first writer");

    // Put the row back the way a pre-fix store left it: classified
    // `unknown`, counted once, repair marker gone. Reopening reruns the
    // repair, which reclassifies it sealed and must drop the old count.
    store
        .shared()
        .run(|conn| {
            diesel::sql_query("UPDATE messages SET kind = 'unknown' WHERE msg_id = 'SCHED1'")
                .execute(conn)
                .map_err(oxidezap_chat_store::db_err)?;
            diesel::sql_query("UPDATE chats SET unread_count = 1 WHERE jid = ?")
                .bind::<diesel::sql_types::Text, _>(PEER)
                .execute(conn)
                .map_err(oxidezap_chat_store::db_err)?;
            diesel::sql_query("DELETE FROM chat_store_meta WHERE key = 'message_kind_classifier'")
                .execute(conn)
                .map_err(oxidezap_chat_store::db_err)?;
            Ok::<(), wacore::store::error::StoreError>(())
        })
        .await
        .expect("rewrite the row as a legacy store left it");
    let chat_store = ChatStore::new(&store).await.expect("reopen runs repair");

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(
        chat_store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        0
    );

    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    assert_eq!(
        chat_store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .unread_count,
        1
    );
}

#[tokio::test]
async fn cancel_before_the_envelope_stays_sealed_and_unread_free() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            unschedule("SCHED1"),
            incoming_info(PEER, PEER, "CANCEL1", T0),
        )],
    )
    .await;

    let row = only_row(&chat_store).await;
    assert!(row.revoked);
    assert_eq!(row.kind, MessageKind::ScheduledMessage);

    // The envelope redelivered after the cancel must not resurrect, and
    // neither must the reveal.
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0),
        )],
    )
    .await;
    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    let row = only_row(&chat_store).await;
    assert!(row.revoked);
    assert!(row.text.is_none());
    let counted = chat_store
        .chat(&jid(PEER))
        .await
        .unwrap()
        .map_or(0, |chat| chat.unread_count);
    assert_eq!(counted, 0);
}

#[tokio::test]
async fn deleting_a_pending_envelope_does_not_clear_another_badge() {
    let (_store, chat_store) = test_store().await;
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("real"),
            incoming_info(PEER, PEER, "MSG-REAL", T0),
        )],
    )
    .await;
    feed(
        &chat_store,
        [message_event(
            envelope(),
            incoming_info(PEER, PEER, "SCHED1", T0 + 10),
        )],
    )
    .await;
    assert_eq!(unread(&chat_store).await, 1);

    // The envelope contributed nothing, so deleting it drops nothing.
    feed(
        &chat_store,
        [delete_for_me(jid(PEER), "SCHED1", false, ts(T0 + 20))],
    )
    .await;
    assert_eq!(unread(&chat_store).await, 1);

    // Deleting the message that did count still drops its badge.
    feed(
        &chat_store,
        [delete_for_me(jid(PEER), "MSG-REAL", false, ts(T0 + 30))],
    )
    .await;
    assert_eq!(unread(&chat_store).await, 0);
}

#[tokio::test]
async fn history_without_an_inline_key_stays_pending_until_the_reveal() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [history_with(history_envelope(false, false))]).await;

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);

    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::Text);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.timestamp, ts(AT));
}

#[tokio::test]
async fn record_unschedule_retires_own_pending_envelope() {
    let (_store, chat_store) = test_store().await;
    // The envelope persisted before publishing, under its reserved id.
    chat_store
        .record_scheduled_outgoing(
            &jid(PEER),
            "SCHED-OWN",
            &envelope(),
            "hey",
            AT * 1000,
            ts(T0),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));
    assert!(!row.revoked);
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert!(
        chats
            .iter()
            .all(|chat| chat.last_message_preview.as_deref() != Some("hey")),
        "preview leaked the pending text: {chats:?}"
    );

    // The accepted cancel (or a conclusive publish rejection) retires it:
    // revoked, never a failed pending schedule, and the reveal cannot
    // resurrect it.
    chat_store
        .record_unschedule(&jid(PEER), "SCHED-OWN", ts(T0 + 10))
        .unwrap();
    chat_store.flush().await.unwrap();
    let row = only_row(&chat_store).await;
    assert!(row.revoked, "row: {row:?}");

    feed(&chat_store, [reveal_event("vector-key", Some(AT))]).await;
    let row = only_row(&chat_store).await;
    assert!(
        row.revoked,
        "reveal resurrected a retired envelope: {row:?}"
    );
    assert_ne!(row.text.as_deref(), Some("hey"));
}

fn posted_event(status: &str) -> Event {
    Event::ScheduledMessagePosted(
        wacore::types::events::ScheduledMessagePosted::builder()
            .reveal_key_id("vector-key".into())
            .status(status.into())
            .build(),
    )
}

#[tokio::test]
async fn a_failed_scheduled_post_leaves_the_pending_state() {
    let (_store, chat_store) = test_store().await;
    assert!(
        chat_store
            .handler()
            .interest()
            .wants(EventKind::ScheduledMessagePosted)
    );
    let mut info = incoming_info(PEER, PEER, "SCHED-OWN-POST", T0);
    info.source.is_from_me = true;
    info.meta_info = Some(Box::new(wacore::types::message::MsgMetaInfo {
        scheduled: Some(Box::new(ScheduledMessageMetadata::new(
            "vector-key",
            AT as u64,
            reveal_key(),
        ))),
        ..Default::default()
    }));
    feed(&chat_store, [message_event(envelope(), info)]).await;

    // SUCCESS completes nothing by itself: the reveal (or a posted
    // history copy) is what posts the row.
    feed(&chat_store, [posted_event("SUCCESS")]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::ScheduledMessage);
    assert_eq!(row.scheduled_at_ms, Some(AT * 1000));

    // A non-SUCCESS verdict is terminal: failed, no longer pending, and
    // the sender's text stays on the row it failed to deliver.
    feed(&chat_store, [posted_event("FAILED")]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.status, MessageStatus::Error);
    assert_eq!(row.scheduled_at_ms, None);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert!(!row.revoked);

    // Authoritative posted content outranks the verdict: the history
    // copy that proves it posted clears the error with the envelope.
    let mut posted = history_envelope(true, false);
    posted.key.get_or_insert_default().id = Some("SCHED-OWN-POST".into());
    let mut message: wa::Message = Default::default();
    message.conversation = Some("hey".into());
    posted.message = MessageField::from_box(Box::new(message));
    posted.message_timestamp = Some(AT as u64);
    feed(&chat_store, [history_with(posted)]).await;
    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::Text);
    assert_ne!(row.status, MessageStatus::Error);
}

#[tokio::test]
async fn a_posted_history_copy_repairs_a_row_whose_reveal_was_missed() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [history_with(history_envelope(false, false))]).await;
    assert_eq!(
        only_row(&chat_store).await.kind,
        MessageKind::ScheduledMessage
    );

    // Offline for the reveal; the next history copy is the posted
    // message itself, an ordinary kind with a proto, and it must
    // replace the sealed row rather than be skipped as stale history.
    let mut posted = history_envelope(false, false);
    let mut message: wa::Message = Default::default();
    message.conversation = Some("hey".into());
    posted.message = MessageField::from_box(Box::new(message));
    posted.message_timestamp = Some(AT as u64);
    feed(&chat_store, [history_with(posted)]).await;

    let row = only_row(&chat_store).await;
    assert_eq!(row.kind, MessageKind::Text);
    assert_eq!(row.text.as_deref(), Some("hey"));
    assert_eq!(row.scheduled_at_ms, None);
    // Visible again, not just stored: search quotes the posted text.
    assert_eq!(
        chat_store.search_messages("hey", 10).await.unwrap().len(),
        1,
        "the repaired row is searchable"
    );
}

#[tokio::test]
async fn a_posted_history_copy_does_not_resurrect_a_cancelled_row() {
    let (_store, chat_store) = test_store().await;
    feed(&chat_store, [history_with(history_envelope(true, false))]).await;
    feed(&chat_store, [history_with(history_cancel("HIST-SCHED"))]).await;
    assert!(only_row(&chat_store).await.revoked);

    let mut posted = history_envelope(true, false);
    let mut message: wa::Message = Default::default();
    message.conversation = Some("hey".into());
    posted.message = MessageField::from_box(Box::new(message));
    posted.message_timestamp = Some(AT as u64);
    feed(&chat_store, [history_with(posted)]).await;

    let row = only_row(&chat_store).await;
    assert!(row.revoked, "posted copy resurrected a tombstone: {row:?}");
    assert!(row.text.is_none());
}
