//! In-chat pinned message materialization (`pinInChatMessage`).

use diesel::prelude::*;

use crate::materialize::{PinInChatOp, PinOpKind};
use crate::schema;
use crate::store::writer::ChangeSet;

pub(super) struct PinInChatRowWrite<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) pin_msg_id: &'a str,
    pub(super) sender_jid: &'a str,
    pub(super) fallback_ts_ms: i64,
    pub(super) op: &'a PinInChatOp,
}

pub(super) fn apply_pin_in_chat(
    conn: &mut SqliteConnection,
    device_id: i32,
    write: PinInChatRowWrite<'_>,
    cs: &mut ChangeSet,
) -> QueryResult<bool> {
    use schema::pin_in_chat_message::dsl;
    let PinInChatRowWrite {
        chat_jid,
        pin_msg_id,
        sender_jid,
        fallback_ts_ms,
        op,
    } = write;

    let pinned_at_ms = op.sender_ts_ms.unwrap_or(fallback_ts_ms);
    let pinned = match op.pin_type {
        PinOpKind::Pin => 1,
        PinOpKind::Unpin => 0,
    };
    let expires_at_ms = match op.pin_type {
        PinOpKind::Pin => op
            .duration_secs
            .filter(|&secs| secs > 0)
            .map(|secs| pinned_at_ms.saturating_add(i64::from(secs).saturating_mul(1000))),
        PinOpKind::Unpin => None,
    };

    let existing: Option<(i64, i32, Option<i64>)> = dsl::pin_in_chat_message
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq(chat_jid))
                .and(dsl::target_msg_id.eq(&op.target_msg_id)),
        )
        .select((dsl::pinned_at_ms, dsl::pinned, dsl::expires_at_ms))
        .first(conn)
        .optional()?;

    if let Some((existing_ts, existing_pinned, existing_expires)) = existing {
        // Monotonic last-writer-wins: history replay must never overwrite a
        // newer pin or unpin.
        if pinned_at_ms < existing_ts {
            return Ok(false);
        }
        if pinned_at_ms == existing_ts
            && existing_pinned == pinned
            && existing_expires == expires_at_ms
        {
            return Ok(false);
        }
    }

    diesel::insert_into(dsl::pin_in_chat_message)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(chat_jid),
            dsl::target_msg_id.eq(&op.target_msg_id),
            dsl::pin_msg_id.eq(pin_msg_id),
            dsl::sender_jid.eq(sender_jid),
            dsl::pinned.eq(pinned),
            dsl::pinned_at_ms.eq(pinned_at_ms),
            dsl::expires_at_ms.eq(expires_at_ms),
        ))
        .on_conflict((dsl::device_id, dsl::chat_jid, dsl::target_msg_id))
        .do_update()
        .set((
            dsl::pin_msg_id.eq(pin_msg_id),
            dsl::sender_jid.eq(sender_jid),
            dsl::pinned.eq(pinned),
            dsl::pinned_at_ms.eq(pinned_at_ms),
            dsl::expires_at_ms.eq(expires_at_ms),
        ))
        .execute(conn)?;

    cs.chats = true;
    cs.message_chats.insert(chat_jid.to_owned());
    Ok(true)
}

pub(super) struct EventResponseRowWrite<'a> {
    pub chat_jid: &'a str,
    pub event_id: &'a str,
    pub responder_jid: &'a str,
    pub enc_payload: &'a [u8],
    pub enc_iv: &'a [u8],
    pub sender_ts_ms: i64,
}

pub(super) fn apply_event_response(
    conn: &mut SqliteConnection,
    device_id: i32,
    write: EventResponseRowWrite<'_>,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use diesel::sql_types::{BigInt, Binary, Integer, Text};
    let own;
    let responder = if write.responder_jid.is_empty() {
        own = super::message_identity::own_jid_for_chat(conn, device_id, write.chat_jid)?;
        own.as_deref().unwrap_or("")
    } else {
        write.responder_jid
    };
    let changed = diesel::sql_query(
        "INSERT INTO event_responses
            (device_id, chat_jid, event_id, responder_jid, enc_payload, enc_iv, sender_ts_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(device_id, chat_jid, event_id, responder_jid) DO UPDATE SET
            enc_payload = excluded.enc_payload,
            enc_iv = excluded.enc_iv,
            sender_ts_ms = excluded.sender_ts_ms
         WHERE excluded.sender_ts_ms >= event_responses.sender_ts_ms",
    )
    .bind::<Integer, _>(device_id)
    .bind::<Text, _>(write.chat_jid)
    .bind::<Text, _>(write.event_id)
    .bind::<Text, _>(responder)
    .bind::<Binary, _>(write.enc_payload)
    .bind::<Binary, _>(write.enc_iv)
    .bind::<BigInt, _>(write.sender_ts_ms)
    .execute(conn)?;
    if changed != 0 {
        cs.message_chats.insert(write.chat_jid.to_owned());
    }
    Ok(())
}

pub(super) struct PollVoteRowWrite<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) poll_msg_id: &'a str,
    pub(super) voter_jid: &'a str,
    pub(super) enc_payload: &'a [u8],
    pub(super) enc_iv: &'a [u8],
    pub(super) sender_ts_ms: i64,
}

pub(super) fn apply_poll_vote(
    conn: &mut SqliteConnection,
    device_id: i32,
    write: PollVoteRowWrite<'_>,
    cs: &mut ChangeSet,
) -> QueryResult<bool> {
    use schema::poll_votes::dsl;
    // An empty voter is this account (outgoing direct history carries no
    // participant): file it under the account identity the chat addresses
    // us by, so it is one row with any live copy of the same vote instead
    // of a second, undecryptable one. Unknown identity keeps the sentinel;
    // the read side resolves it once the device row knows who we are.
    let resolved_voter;
    let voter_jid = if write.voter_jid.is_empty() {
        resolved_voter =
            super::message_identity::own_jid_for_chat(conn, device_id, write.chat_jid)?;
        resolved_voter.as_deref().unwrap_or("")
    } else {
        write.voter_jid
    };
    let existing_ts: Option<i64> = dsl::poll_votes
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq(write.chat_jid))
                .and(dsl::poll_msg_id.eq(write.poll_msg_id))
                .and(dsl::voter_jid.eq(voter_jid)),
        )
        .select(dsl::sender_ts_ms)
        .first(conn)
        .optional()?;
    if let Some(prev_ts) = existing_ts
        && write.sender_ts_ms < prev_ts
    {
        return Ok(false);
    }
    diesel::insert_into(dsl::poll_votes)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(write.chat_jid),
            dsl::poll_msg_id.eq(write.poll_msg_id),
            dsl::voter_jid.eq(voter_jid),
            dsl::enc_payload.eq(write.enc_payload),
            dsl::enc_iv.eq(write.enc_iv),
            dsl::sender_ts_ms.eq(write.sender_ts_ms),
        ))
        .on_conflict((
            dsl::device_id,
            dsl::chat_jid,
            dsl::poll_msg_id,
            dsl::voter_jid,
        ))
        .do_update()
        .set((
            dsl::enc_payload.eq(write.enc_payload),
            dsl::enc_iv.eq(write.enc_iv),
            dsl::sender_ts_ms.eq(write.sender_ts_ms),
        ))
        .execute(conn)?;
    cs.message_chats.insert(write.chat_jid.to_owned());
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, Utc};
    use diesel::prelude::*;
    use wacore::types::events::{
        BatchOrigin, Event, EventKind, FavoritesUpdate, InboundMessage, LabelAssociationUpdate,
        LabelEditUpdate, MessageBatch,
    };
    use wacore::types::message::MessageSource;
    use waproto::protobuf::MessageField;
    use waproto::whatsapp as wa;
    use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteStore};

    use crate::store::ChatStore;
    use crate::types::{ChatArchiveFilter, SharedMediaFilter};

    async fn open_test_store(name: &str) -> (SqliteStore, Arc<ChatStore>) {
        let url = format!(
            "file:{name}_{}?mode=memory&cache=shared",
            std::process::id()
        );
        let sqlite = SqliteStore::open(&url).await.unwrap();
        sqlite
            .database()
            .provision_device(sqlite.device_id())
            .await
            .unwrap();
        let store = ChatStore::new(&sqlite).await.unwrap();
        (sqlite, store)
    }

    fn text_inbound(
        chat: &str,
        sender: &str,
        id: &str,
        from_me: bool,
        ts_ms: i64,
        text: &str,
    ) -> InboundMessage {
        let info = wacore::types::message::MessageInfo {
            id: id.into(),
            timestamp: wacore::Timestamp::from_millis(ts_ms).unwrap(),
            source: MessageSource {
                chat: chat.parse().unwrap(),
                sender: sender.parse().unwrap(),
                is_from_me: from_me,
                ..Default::default()
            },
            ..Default::default()
        };
        let msg = {
            let mut msg = wa::Message::default();
            msg.conversation = Some(text.to_owned());
            msg
        };
        InboundMessage::builder()
            .info(Arc::new(info))
            .message(Arc::new(msg))
            .build()
    }

    struct TestPinSpec<'a> {
        chat: &'a str,
        sender: &'a str,
        pin_msg_id: &'a str,
        target_msg_id: &'a str,
        ts_ms: i64,
        sender_ts_ms: i64,
        pin: bool,
        duration_secs: Option<u32>,
    }

    fn pin_inbound(spec: TestPinSpec<'_>) -> InboundMessage {
        let info = wacore::types::message::MessageInfo {
            id: spec.pin_msg_id.into(),
            timestamp: wacore::Timestamp::from_millis(spec.ts_ms).unwrap(),
            source: MessageSource {
                chat: spec.chat.parse().unwrap(),
                sender: spec.sender.parse().unwrap(),
                is_from_me: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut msg = wa::Message::default();
        msg.pin_in_chat_message = MessageField::some({
            let mut p = wa::message::PinInChatMessage::default();
            p.key = MessageField::some({
                let mut k = wa::MessageKey::default();
                k.id = Some(spec.target_msg_id.to_owned());
                k
            });
            p.r#type = Some(if spec.pin {
                wa::message::pin_in_chat_message::Type::PIN_FOR_ALL
            } else {
                wa::message::pin_in_chat_message::Type::UNPIN_FOR_ALL
            });
            p.sender_timestamp_ms = Some(spec.sender_ts_ms);
            p
        });
        if let Some(secs) = spec.duration_secs {
            msg.message_context_info = MessageField::some({
                let mut ctx = wa::MessageContextInfo::default();
                ctx.message_add_on_duration_in_secs = Some(secs);
                ctx
            });
        }
        InboundMessage::builder()
            .info(Arc::new(info))
            .message(Arc::new(msg))
            .build()
    }

    #[tokio::test]
    async fn pin_in_chat_materializes_enforces_monotonic_ts_and_filters_expiry() {
        let (_sqlite, store) = open_test_store("pin_in_chat").await;
        let handler = store.handler();
        let peer = "559900000001@s.whatsapp.net";
        let peer_jid = peer.parse().unwrap();

        let base_ts = wacore::time::now_millis();
        let batch = MessageBatch::builder()
            .messages(Arc::from(vec![
                text_inbound(peer, peer, "M1", false, base_ts, "first message"),
                text_inbound(peer, peer, "M2", false, base_ts + 1000, "second message"),
                pin_inbound(TestPinSpec {
                    chat: peer,
                    sender: peer,
                    pin_msg_id: "PIN1",
                    target_msg_id: "M1",
                    ts_ms: base_ts + 2000,
                    sender_ts_ms: base_ts + 2000,
                    pin: true,
                    duration_secs: Some(86_400),
                }),
                pin_inbound(TestPinSpec {
                    chat: peer,
                    sender: peer,
                    pin_msg_id: "PIN2",
                    target_msg_id: "M2",
                    ts_ms: base_ts + 3000,
                    sender_ts_ms: base_ts + 3000,
                    pin: true,
                    duration_secs: Some(0), // Always
                }),
            ]))
            .origin(BatchOrigin::Live)
            .build();
        handler.handle_event(Arc::new(Event::Messages(batch)));
        store.flush().await.unwrap();

        // Both active at base_ts + 10_000 (newest pin first).
        let active = store.pinned_messages(peer, base_ts + 10_000).await.unwrap();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].message_id, "M2");
        assert_eq!(active[0].preview, "second message");
        assert_eq!(active[0].expires_at_ms, None);
        assert_eq!(active[1].message_id, "M1");
        assert_eq!(active[1].preview, "first message");
        assert_eq!(
            active[1].expires_at_ms,
            Some(base_ts + 2000 + 86_400 * 1000)
        );

        // After 24h, M1 expires while M2 (Always) remains.
        let after_24h = store
            .pinned_messages(peer, base_ts + 2000 + 86_400 * 1000)
            .await
            .unwrap();
        assert_eq!(after_24h.len(), 1);
        assert_eq!(after_24h[0].message_id, "M2");

        // Stale unpin (older sender_ts_ms) must NOT unpin M2.
        let stale_unpin = MessageBatch::builder()
            .messages(Arc::from(vec![pin_inbound(TestPinSpec {
                chat: peer,
                sender: peer,
                pin_msg_id: "UNPIN_STALE",
                target_msg_id: "M2",
                ts_ms: base_ts + 500,
                sender_ts_ms: base_ts + 500,
                pin: false,
                duration_secs: None,
            })]))
            .origin(BatchOrigin::Live)
            .build();
        handler.handle_event(Arc::new(Event::Messages(stale_unpin)));
        store.flush().await.unwrap();
        assert_eq!(
            store
                .pinned_messages(peer, base_ts + 10_000)
                .await
                .unwrap()
                .len(),
            2
        );

        // Newer unpin removes M2.
        let newer_unpin = MessageBatch::builder()
            .messages(Arc::from(vec![pin_inbound(TestPinSpec {
                chat: peer,
                sender: peer,
                pin_msg_id: "UNPIN_NEW",
                target_msg_id: "M2",
                ts_ms: base_ts + 5000,
                sender_ts_ms: base_ts + 5000,
                pin: false,
                duration_secs: None,
            })]))
            .origin(BatchOrigin::Live)
            .build();
        handler.handle_event(Arc::new(Event::Messages(newer_unpin)));
        store.flush().await.unwrap();
        let remaining = store.pinned_messages(peer, base_ts + 10_000).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].message_id, "M1");

        // Batch hydration on ChatEntry surfaces pinned_messages.
        let chats = store
            .chats_page(ChatArchiveFilter::All, None, 10)
            .await
            .unwrap();
        assert_eq!(chats.len(), 1);
        let chat = store.chat(&peer_jid).await.unwrap().unwrap();
        assert_eq!(chat.pinned_messages.len(), 1);
        assert_eq!(chat.pinned_messages[0].message_id, "M1");
    }

    #[tokio::test]
    async fn app_state_favorites_and_labels_persist_and_hydrate() {
        let (_sqlite, store) = open_test_store("app_state_fav_lbl").await;
        let handler = store.handler();
        let interest = handler.interest();
        assert!(interest.wants(EventKind::FavoritesUpdate));
        assert!(interest.wants(EventKind::LabelEditUpdate));
        assert!(interest.wants(EventKind::LabelAssociationUpdate));

        let peer_a = "559900000001@s.whatsapp.net";
        let peer_b = "559900000002@s.whatsapp.net";
        let ts = wacore::Timestamp::from_millis(1_700_000_000_000).unwrap();

        // Create chats & save contact A in address book (only push_name on B).
        let batch = MessageBatch::builder()
            .messages(Arc::from(vec![
                text_inbound(peer_a, peer_a, "MA", false, 1_700_000_001_000, "hi a"),
                text_inbound(peer_b, peer_b, "MB", false, 1_700_000_002_000, "hi b"),
            ]))
            .origin(BatchOrigin::Live)
            .build();
        handler.handle_event(Arc::new(Event::Messages(batch)));
        handler.handle_event(Arc::new(Event::ContactUpdate(
            wacore::types::events::ContactUpdate::builder()
                .jid(peer_a.parse().unwrap())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::ContactAction::default();
                    a.full_name = Some("Saved Peer A".into());
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));

        // FavoritesUpdate
        handler.handle_event(Arc::new(Event::FavoritesUpdate(
            FavoritesUpdate::builder()
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::FavoritesAction::default();
                    a.favorites = vec![{
                        let mut f = wa::sync_action_value::favorites_action::Favorite::default();
                        f.id = Some(peer_a.into());
                        f
                    }];
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));

        // Labels
        handler.handle_event(Arc::new(Event::LabelEditUpdate(
            LabelEditUpdate::builder()
                .label_id("lbl-work".into())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::LabelEditAction::default();
                    a.name = Some("Work".into());
                    a.color = Some(3);
                    a.predefined_id = Some(1);
                    a.deleted = Some(false);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        handler.handle_event(Arc::new(Event::LabelEditUpdate(
            LabelEditUpdate::builder()
                .label_id("lbl-old".into())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::LabelEditAction::default();
                    a.name = Some("Deleted".into());
                    a.deleted = Some(true);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        handler.handle_event(Arc::new(Event::LabelAssociationUpdate(
            LabelAssociationUpdate::builder()
                .label_id("lbl-work".into())
                .chat_jid(peer_a.parse().unwrap())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::LabelAssociationAction::default();
                    a.labeled = Some(true);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        handler.handle_event(Arc::new(Event::LabelAssociationUpdate(
            LabelAssociationUpdate::builder()
                .label_id("lbl-old".into())
                .chat_jid(peer_a.parse().unwrap())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::LabelAssociationAction::default();
                    a.labeled = Some(true);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        store.flush().await.unwrap();

        assert_eq!(store.favorites().await.unwrap(), vec![peer_a]);
        let labels = store.all_labels().await.unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].id, "lbl-work");
        assert_eq!(labels[0].name, "Work");
        assert_eq!(labels[0].color, 3);
        assert_eq!(
            store.chat_label_ids(peer_a).await.unwrap(),
            vec!["lbl-work"]
        );

        let page = store
            .chats_page(ChatArchiveFilter::All, None, 10)
            .await
            .unwrap();
        let entry_a = page.iter().find(|c| c.jid.to_string() == peer_a).unwrap();
        let entry_b = page.iter().find(|c| c.jid.to_string() == peer_b).unwrap();
        assert!(entry_a.is_saved_contact);
        assert!(entry_a.is_favorite);
        assert_eq!(entry_a.label_ids, vec!["lbl-work"]);
        assert!(!entry_b.is_saved_contact);
        assert!(!entry_b.is_favorite);
        assert!(entry_b.label_ids.is_empty());

        // Disassociate label
        handler.handle_event(Arc::new(Event::LabelAssociationUpdate(
            LabelAssociationUpdate::builder()
                .label_id("lbl-work".into())
                .chat_jid(peer_a.parse().unwrap())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::LabelAssociationAction::default();
                    a.labeled = Some(false);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        store.flush().await.unwrap();
        assert!(store.chat_label_ids(peer_a).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn shared_media_starred_in_chat_common_groups_and_local_mutations() {
        let (_sqlite, store) = open_test_store("queries_and_mutations").await;
        let handler = store.handler();
        let peer = "559900000001@s.whatsapp.net";
        let group_with = "120363000000000001@g.us";
        let group_without = "120363000000000002@g.us";
        let other = "559900000009@s.whatsapp.net";

        let img_msg = {
            let mut m = wa::Message::default();
            m.image_message = MessageField::some(wa::message::ImageMessage::default());
            m
        };
        let doc_msg = {
            let mut m = wa::Message::default();
            m.document_message = MessageField::some(wa::message::DocumentMessage::default());
            m
        };
        let make_custom = |chat: &str, sender: &str, id: &str, ts_ms: i64, msg: wa::Message| {
            let info = wacore::types::message::MessageInfo {
                id: id.into(),
                timestamp: wacore::Timestamp::from_millis(ts_ms).unwrap(),
                source: MessageSource {
                    chat: chat.parse().unwrap(),
                    sender: sender.parse().unwrap(),
                    is_from_me: false,
                    ..Default::default()
                },
                ..Default::default()
            };
            InboundMessage::builder()
                .info(Arc::new(info))
                .message(Arc::new(msg))
                .build()
        };

        let batch = MessageBatch::builder()
            .messages(Arc::from(vec![
                make_custom(peer, peer, "IMG1", 1_700_000_001_000, img_msg),
                make_custom(peer, peer, "DOC1", 1_700_000_002_000, doc_msg),
                text_inbound(
                    peer,
                    peer,
                    "LINK1",
                    false,
                    1_700_000_003_000,
                    "check https://example.com/docs",
                ),
                text_inbound(
                    peer,
                    peer,
                    "NOTLINK",
                    false,
                    1_700_000_004_000,
                    "foowww.notalink",
                ),
                text_inbound(group_with, peer, "G1", false, 1_700_000_005_000, "in group"),
                text_inbound(
                    group_without,
                    other,
                    "G2",
                    false,
                    1_700_000_006_000,
                    "other",
                ),
            ]))
            .origin(BatchOrigin::Live)
            .build();
        handler.handle_event(Arc::new(Event::Messages(batch)));
        store.flush().await.unwrap();

        let media = store
            .shared_media(peer, SharedMediaFilter::Media, None, None, 10)
            .await
            .unwrap();
        assert_eq!(
            media.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["IMG1"]
        );

        let docs = store
            .shared_media(peer, SharedMediaFilter::Docs, None, None, 10)
            .await
            .unwrap();
        assert_eq!(
            docs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["DOC1"]
        );

        let links = store
            .shared_media(peer, SharedMediaFilter::Links, None, None, 10)
            .await
            .unwrap();
        assert_eq!(
            links.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["LINK1"]
        );

        let common = store.common_groups(peer).await.unwrap();
        assert_eq!(
            common.iter().map(|c| c.jid.to_string()).collect::<Vec<_>>(),
            vec![group_with]
        );

        // Local mutations commit immediately on flush.
        let now: DateTime<Utc> = oxidezap_core::time::now_utc();
        let peer_jid = peer.parse().unwrap();
        store
            .record_star_message(&peer_jid, "LINK1", false, None, true, now)
            .unwrap();
        store.record_pin_chat(&peer_jid, true, now).unwrap();
        store
            .record_pin_in_chat(crate::types::PinInChatWrite {
                chat: peer_jid.clone(),
                target_msg_id: "LINK1".into(),
                pin_msg_id: "LOCAL_PIN".into(),
                sender: String::new(),
                pinned: true,
                duration_secs: Some(604_800),
                timestamp: now,
            })
            .unwrap();
        store.flush().await.unwrap();

        let starred = store
            .starred_messages_in_chat(peer, None, 10)
            .await
            .unwrap();
        assert_eq!(starred.len(), 1);
        assert_eq!(starred[0].id, "LINK1");
        assert!(starred[0].starred);
        assert!(starred[0].pinned_until_ms.is_some());

        let chat_entry = store.chat(&peer_jid).await.unwrap().unwrap();
        assert!(chat_entry.pinned_at.is_some());
        assert_eq!(chat_entry.pinned_messages.len(), 1);
        assert_eq!(chat_entry.pinned_messages[0].message_id, "LINK1");
    }

    #[tokio::test]
    async fn app_state_and_pins_cascade_on_device_delete() {
        let url = format!(
            "file:app_state_cascade_{}?mode=memory&cache=shared",
            std::process::id()
        );
        let store_a = SqliteStore::open(&url).await.unwrap();
        let store_b = SqliteDatabase::open(&url, Default::default())
            .await
            .unwrap()
            .store(2);
        store_a
            .database()
            .provision_device(store_a.device_id())
            .await
            .unwrap();
        store_b
            .database()
            .provision_device(store_b.device_id())
            .await
            .unwrap();
        ChatStore::new(&store_a).await.unwrap();

        store_a
            .shared()
            .run(|conn| {
                for sql in [
                    "INSERT INTO pin_in_chat_message (device_id, chat_jid, target_msg_id, pin_msg_id, sender_jid, pinned, pinned_at_ms) VALUES (1, 'a@s.whatsapp.net', 'm1', 'p1', 'a@s.whatsapp.net', 1, 100), (2, 'b@s.whatsapp.net', 'm2', 'p2', 'b@s.whatsapp.net', 1, 100)",
                    "INSERT INTO app_favorites (device_id, chat_jid, position, updated_ms) VALUES (1, 'a@s.whatsapp.net', 0, 100), (2, 'b@s.whatsapp.net', 0, 100)",
                    "INSERT INTO app_labels (device_id, label_id, name, color, deleted, updated_ms) VALUES (1, 'l1', 'L1', 1, 0, 100), (2, 'l2', 'L2', 2, 0, 100)",
                    "INSERT INTO chat_label_associations (device_id, label_id, chat_jid, updated_ms) VALUES (1, 'l1', 'a@s.whatsapp.net', 100), (2, 'l2', 'b@s.whatsapp.net', 100)",
                    "INSERT INTO poll_votes (device_id, chat_jid, poll_msg_id, voter_jid, enc_payload, enc_iv, sender_ts_ms) VALUES (1, 'a@s.whatsapp.net', 'p1', 'v1@s.whatsapp.net', X'01', X'02', 100), (2, 'b@s.whatsapp.net', 'p2', 'v2@s.whatsapp.net', X'01', X'02', 100)",
                ] {
                    diesel::sql_query(sql)
                        .execute(conn)
                        .map_err(crate::error::db_err)?;
                }
                diesel::sql_query("DELETE FROM device WHERE id = 1")
                    .execute(conn)
                    .map(|_| ())
                    .map_err(crate::error::db_err)
            })
            .await
            .unwrap();

        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            count: i64,
        }
        for table in [
            "pin_in_chat_message",
            "app_favorites",
            "app_labels",
            "chat_label_associations",
            "poll_votes",
        ] {
            let counts: (i64, i64) = store_a
                .shared()
                .read(move |conn| {
                    let a = diesel::sql_query(format!(
                        "SELECT count(*) AS count FROM {table} WHERE device_id = 1"
                    ))
                    .get_result::<Count>(conn)
                    .map(|r| r.count)
                    .map_err(crate::error::db_err)?;
                    let b = diesel::sql_query(format!(
                        "SELECT count(*) AS count FROM {table} WHERE device_id = 2"
                    ))
                    .get_result::<Count>(conn)
                    .map(|r| r.count)
                    .map_err(crate::error::db_err)?;
                    Ok((a, b))
                })
                .await
                .unwrap();
            assert_eq!(counts, (0, 1), "unexpected cascade counts in {table}");
        }
    }

    #[tokio::test]
    async fn call_log_sync_upserts_ongoing_and_updates_to_connected() {
        let sqlite = SqliteStore::open(&format!(
            "file:call_log_sync_test_{}?mode=memory&cache=shared",
            std::process::id()
        ))
        .await
        .unwrap();
        sqlite
            .database()
            .provision_device(sqlite.device_id())
            .await
            .unwrap();
        let store = ChatStore::new(&sqlite).await.unwrap();
        let handler = store.handler();
        // Production subscribes through `interest()`: calling `handle_event`
        // directly must not be the only path that reaches the store.
        assert!(handler.interest().wants(EventKind::CallLogSync));
        assert!(handler.interest().wants(EventKind::CallLogHistory));
        let group: wacore_binary::jid::Jid = "120363000000000088@g.us".parse().unwrap();
        let creator: wacore_binary::jid::Jid = "10000000001@s.whatsapp.net".parse().unwrap();

        let make_record = |result: wa::call_log_record::CallResult, dur: Option<i64>| {
            let mut rec = wa::CallLogRecord::default();
            rec.group_jid = Some(group.to_string());
            rec.call_id = Some("CALL-1".into());
            rec.call_result = Some(result);
            rec.is_video = Some(false);
            rec.start_time = Some(1_798_362_360);
            rec.duration = dur;
            Box::new(rec)
        };

        let ts = wacore::Timestamp::from_millis(1_798_362_360_000).unwrap();
        handler.handle_event(Arc::new(Event::CallLogSync(
            wacore::types::events::CallLogSync::builder()
                .call_creator_jid(creator.clone())
                .call_id("CALL-1".to_string())
                .from_me(false)
                .timestamp(ts)
                .record(make_record(wa::call_log_record::CallResult::ONGOING, None))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        store.flush().await.unwrap();

        let chat = store.chat(&group).await.unwrap().expect("group chat");
        assert_eq!(
            chat.last_message_kind.as_ref().map(|k| k.as_str()),
            Some("call")
        );
        assert_eq!(
            chat.last_message_preview.as_deref(),
            Some("Group call · In call")
        );
        assert_eq!(
            chat.last_message_at.map(|at| at.timestamp_millis()),
            Some(1_798_362_360_000)
        );

        handler.handle_event(Arc::new(Event::CallLogSync(
            wacore::types::events::CallLogSync::builder()
                .call_creator_jid(creator)
                .call_id("CALL-1".to_string())
                .from_me(false)
                .timestamp(ts)
                .record(make_record(
                    wa::call_log_record::CallResult::CONNECTED,
                    Some(42),
                ))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
        store.flush().await.unwrap();

        let chat_after = store.chat(&group).await.unwrap().expect("group chat");
        assert_eq!(
            chat_after.last_message_preview.as_deref(),
            Some("Group call (42s)")
        );
        let msgs = store.messages(&group, None, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
    }
}
