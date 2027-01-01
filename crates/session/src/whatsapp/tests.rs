//! Tests for the session's WhatsApp client.

use std::collections::HashMap;

use super::calls::CallRegistry;
use super::history::{
    LoadedHistory, ReloadScope, apply_status_views, merge_alias_history_messages,
    should_publish_catalog,
};
use super::paging::{
    ReadBoundary, chat_cursor, message_cursor, parse_chat_cursor, parse_message_cursor,
    read_message_range,
};
use super::{ChatStore, Client, NameBook, SqliteStore, WhatsAppClient};
use crate::StoreRegistry;
use oxidezap_chat_store::{ChatEntry, StoreChange};
use oxidezap_core::{Chat, ChatMessage, MessageStatus, fallback_chat_name};
use std::sync::Arc;
use whatsapp_rust::PresencePolicy;
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt;
use whatsapp_rust::wacore::types::events::{Event, ServerAck};
use whatsapp_rust::wacore_binary::Jid;
use whatsapp_rust::waproto::whatsapp as wa;

#[test]
fn a_status_reply_preserves_the_broadcast_source_in_its_quote() {
    let quote = oxidezap_core::QuotedMessage {
        remote_jid: Some(oxidezap_core::STATUS_BROADCAST_JID.to_owned()),
        message_id: "status-id".to_owned(),
        sender: TEST_PEER.to_owned(),
        sender_name: String::new(),
        preview: "An update".to_owned(),
        kind: None,
        thumbnail: None,
        duration_secs: None,
        is_animated: false,
    };
    let mut reply = wa::Message::default();
    let mut body = wa::message::ExtendedTextMessage::default();
    body.text = Some("A private reply".to_owned());
    body.context_info = MessageField::some(super::convert::quote_context(&quote));
    reply.extended_text_message = MessageField::some(body);

    assert_eq!(crate::quoting::quoted_from(&reply), Some(quote));
}

/// A media quote's thumbnail, duration and animation flag survive the
/// round trip through the outgoing context: they are the preview the
/// recipient draws, and dropping them here is what left quoted voice
/// notes and videos as bare labels.
#[test]
fn a_media_quote_keeps_its_preview_fields() {
    for (kind, thumbnail, duration_secs, is_animated) in [
        (
            oxidezap_core::QuotedKind::Video,
            Some(vec![1u8, 2, 3]),
            Some(42),
            false,
        ),
        (oxidezap_core::QuotedKind::Audio, None, Some(7), false),
        (
            oxidezap_core::QuotedKind::Sticker,
            Some(vec![9u8]),
            None,
            true,
        ),
    ] {
        let quote = oxidezap_core::QuotedMessage {
            remote_jid: None,
            message_id: "media-id".to_owned(),
            sender: TEST_PEER.to_owned(),
            sender_name: String::new(),
            preview: String::new(),
            kind: Some(kind),
            thumbnail,
            duration_secs,
            is_animated,
        };
        let mut reply = wa::Message::default();
        let mut body = wa::message::ExtendedTextMessage::default();
        body.text = Some("olha isso".to_owned());
        body.context_info = MessageField::some(super::convert::quote_context(&quote));
        reply.extended_text_message = MessageField::some(body);
        assert_eq!(crate::quoting::quoted_from(&reply), Some(quote), "{kind:?}");
    }
}

#[tokio::test]
async fn status_pages_use_each_updates_watched_state_across_cursors() {
    let (store, client) = test_session("status-page-watched-state").await;
    let jid = "status@broadcast";
    for (id, time) in [
        ("old", 1_700_000_000),
        ("watched", 1_700_000_001),
        ("new", 1_700_000_002),
    ] {
        feed(
            &store,
            from(jid, TEST_PEER, Some("Ana"), wa::Message::text(id), id, time),
        )
        .await;
    }
    store
        .mark_status_watched(&jid.parse().unwrap(), vec!["watched".into()])
        .unwrap();
    store.flush().await.unwrap();
    let mut before = None;
    let mut seen = Vec::new();
    loop {
        let page = WhatsAppClient::message_page(
            &store,
            &client,
            &book_with(&store),
            jid.into(),
            before,
            1,
        )
        .await
        .unwrap();
        seen.extend(
            page.items
                .into_iter()
                .map(|message| (message.id, message.is_read)),
        );
        before = page.next;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(
        seen,
        vec![
            ("new".into(), false),
            ("watched".into(), true),
            ("old".into(), false)
        ]
    );
}

#[test]
/// Offline history cannot displace connection or on-demand history events.
fn offline_history_burst_does_not_fill_control_mailbox() {
    use whatsapp_rust::wacore::types::events::{Connected, EventHandler, LazyHistorySync};
    let (handler, incoming, stats) = super::interested_channel(super::CONTROL_EVENT_KINDS, 64);
    for _ in 0..512 {
        handler.handle_event(Arc::new(Event::HistorySync(Box::new(
            LazyHistorySync::new(Vec::<u8>::new().into(), 0, 0, None, None),
        ))));
    }
    handler.handle_event(Arc::new(Event::Connected(Connected::builder().build())));
    handler.handle_event(Arc::new(Event::HistorySync(Box::new(
        LazyHistorySync::new(Vec::<u8>::new().into(), 0, 0, None, None)
            .with_peer_data_request_session_id(Some("synthetic-request".into())),
    ))));
    assert_eq!(
        stats.stats().dropped_full,
        0,
        "history chunks must not displace control events"
    );
    assert!(matches!(
        &*incoming.try_recv().unwrap(),
        Event::Connected(_)
    ));
    assert!(
        matches!(&*incoming.try_recv().unwrap(), Event::HistorySync(sync) if sync.peer_data_request_session_id() == Some("synthetic-request"))
    );
    assert!(incoming.try_recv().is_err());
    assert_eq!(stats.stats().dropped_full, 0);
}

/// The control subscription is only one observer of history sync. Filtering it
/// must not prevent the independent store subscriber from materializing a row.
#[tokio::test]
async fn offline_history_still_reaches_store_when_control_filters_it() {
    use whatsapp_rust::wacore::types::events::{CoreEventBus, LazyHistorySync};
    let (store, _) = test_session("history-control-independent-store").await;
    let bus = CoreEventBus::new();
    let (control, incoming, _) = super::interested_channel(super::CONTROL_EVENT_KINDS, 64);
    let _control = bus.subscribe_handler(control);
    let _store = bus.subscribe_handler(store.handler());
    // Zlib-compressed synthetic HistorySync{RECENT, conversation{id:TEST_PEER,
    // name:"Synthetic"}}. It contains no user data.
    let compressed: Vec<u8> = vec![
        120, 156, 227, 96, 22, 210, 224, 146, 54, 53, 181, 180, 52, 128, 0, 67, 135, 98, 189, 242,
        140, 196, 146, 226, 196, 130, 2, 189, 188, 212, 146, 44, 206, 224, 202, 188, 146, 140, 212,
        146, 204, 100, 0, 225, 140, 12, 180,
    ];
    bus.dispatch(Event::HistorySync(Box::new(LazyHistorySync::new(
        compressed.into(),
        44,
        3,
        None,
        None,
    ))));
    store.flush().await.expect("commit synthetic history");
    let jid = TEST_PEER.parse().expect("synthetic JID");
    assert!(
        store.chat(&jid).await.unwrap().is_some(),
        "the store materializes the history"
    );
    assert!(
        incoming.try_recv().is_err(),
        "the no-op control copy was filtered"
    );
}

#[tokio::test]
async fn a_remote_delete_failure_skips_local_writes() {
    let result = super::mutations::delete_and_record(
        async { Err::<(), _>("synthetic remote failure") },
        || panic!("a refused remote delete must not update the local store"),
        async { panic!("a refused remote delete must not flush the local store") },
    )
    .await;

    assert_eq!(result, Err("synthetic remote failure".to_string()));
}

#[tokio::test]
async fn a_sent_delete_succeeds_when_the_local_writer_has_stopped() {
    let (chat_store, _) = test_session("sent-delete-stopped-writer").await;
    chat_store.close().await.expect("stop local writer");
    let chat: Jid = TEST_PEER.parse().expect("synthetic chat");

    let result = super::mutations::delete_and_record(
        async { Ok::<_, String>(()) },
        || chat_store.record_revoke(&chat, "SENT-DELETE", oxidezap_core::time::now_utc()),
        async { panic!("an unqueued delete must not await a flush") },
    )
    .await;

    assert_eq!(result, Ok(()));
}

#[tokio::test]
async fn a_sent_delete_succeeds_when_the_local_batch_fails() {
    use std::cell::Cell;

    let recorded = Cell::new(false);
    let result = super::mutations::delete_and_record(
        async { Ok::<_, String>(()) },
        || {
            recorded.set(true);
            Ok(())
        },
        async {
            assert!(recorded.get(), "flush must follow the queued local update");
            Err(oxidezap_chat_store::ChatStoreError::WriteBatchFailed(
                "synthetic rollback".to_string(),
            ))
        },
    )
    .await;

    assert_eq!(result, Ok(()));
}

#[tokio::test]
async fn a_delete_waits_for_the_remote_answer_then_the_local_flush() {
    use std::cell::Cell;

    let remotely_deleted = Cell::new(false);
    let flushed = Cell::new(false);
    let result = super::mutations::delete_and_record(
        async {
            remotely_deleted.set(true);
            Ok::<_, String>(())
        },
        || {
            assert!(
                remotely_deleted.get(),
                "local writes must follow remote success"
            );
            Ok(())
        },
        async {
            flushed.set(true);
            Ok(())
        },
    )
    .await;

    assert_eq!(result, Ok(()));
    assert!(
        flushed.get(),
        "successful local persistence must finish before returning"
    );
}

#[test]
fn live_nonrenderable_fallback_uses_the_shared_message_kind() {
    let poll = {
        let mut constructed: wa::Message = Default::default();
        constructed.poll_creation_message_v5 = MessageField::some(Default::default());
        constructed
    };
    let album = {
        let mut constructed: wa::Message = Default::default();
        constructed.album_message = MessageField::some(Default::default());
        constructed
    };
    let product = {
        let mut constructed: wa::Message = Default::default();
        constructed.product_message = MessageField::some(Default::default());
        constructed
    };

    assert_eq!(
        super::live_content_fallback(&poll, false),
        "This poll is not supported yet. Open it in WhatsApp on your phone."
    );
    assert_eq!(
        super::live_content_fallback(&album, false),
        "Media album. Open it in WhatsApp on your phone."
    );
    assert_eq!(
        super::live_content_fallback(&product, false),
        "Product. Open it in WhatsApp on your phone."
    );
    assert_eq!(
        super::live_content_fallback(&wa::Message::default(), false),
        "This message is not supported yet. Open it in WhatsApp on your phone."
    );
    assert_eq!(super::live_content_fallback(&product, true), "");
}

/// A name book with nothing behind its handle: the history paths hand the
/// store in with every call, and only the live paths read it from there.
fn book() -> NameBook {
    NameBook::new(None)
}

/// A name book that can reach the address book, the way the live paths do.
fn book_with(store: &Arc<ChatStore>) -> NameBook {
    NameBook::new(Some(store.clone()))
}

#[tokio::test]
async fn persistent_companion_uses_manual_presence() {
    let store = SqliteStore::open("file:oxidezap-presence-policy?mode=memory&cache=shared")
        .await
        .expect("in-memory store");
    let bot = super::persistent_companion(whatsapp_rust::bot::Bot::builder())
        .with_backend(store)
        .build()
        .await
        .expect("offline bot");

    assert_eq!(bot.client().presence_policy(), PresencePolicy::Manual);
}

/// A previously available session must explicitly retract that state on
/// reconnect; `Manual` alone prevents future automatic announcements but does
/// not retract presence already known to the server.
#[cfg(feature = "test-support")]
#[tokio::test]
async fn connected_companion_announces_unavailable() {
    let fixture = whatsapp_rust::test_support::CallFixture::new()
        .await
        .expect("synthetic connected session");
    let before = fixture.outgoing_stanzas().expect("outbound stanzas").len();

    super::announce_background_presence(fixture.client())
        .await
        .expect("unavailable presence");

    let sent = fixture.outgoing_stanzas().expect("outbound stanzas");
    assert!(
        sent[before..].iter().any(|node| {
            let stanza = node.as_node_ref();
            stanza.tag == "presence"
                && stanza.attrs().optional_string("type").as_deref() == Some("unavailable")
        }),
        "reconnect must retract an older available state"
    );
    fixture.shutdown().await.expect("fixture shutdown");
}

#[test]
fn the_live_data_lane_subscribes_to_server_acks() {
    assert!(
        super::DATA_EVENT_KINDS
            .contains(&whatsapp_rust::wacore::types::events::EventKind::ServerAck)
    );
}

#[test]
fn transport_disconnections_reach_the_control_feed() {
    use whatsapp_rust::wacore::types::events::{Disconnected, EventHandler};
    let (handler, receiver, _) = super::interested_channel(super::CONTROL_EVENT_KINDS, 8);
    handler.handle_event(Arc::new(Event::Disconnected(
        Disconnected::builder()
            .reason(wacore::net::DisconnectReason::ReadError(
                "synthetic network failure".into(),
            ))
            .build(),
    )));
    assert!(matches!(
        &*receiver.try_recv().unwrap(),
        Event::Disconnected(_)
    ));
}

#[test]
fn the_identity_lane_subscribes_to_contact_updates() {
    assert!(
        super::IDENTITY_EVENT_KINDS
            .contains(&whatsapp_rust::wacore::types::events::EventKind::ContactUpdate)
    );
    assert!(
        !super::CONTROL_EVENT_KINDS
            .contains(&whatsapp_rust::wacore::types::events::EventKind::ContactUpdate),
        "a contact full sync must not block latency-sensitive control events"
    );
}

#[test]
fn a_contact_sync_burst_is_not_dropped_at_identity_ingress() {
    use whatsapp_rust::wacore::types::events::{ContactUpdate, EventHandler};

    let (handler, receiver, stats) = super::interested_unbounded_channel(&[
        whatsapp_rust::wacore::types::events::EventKind::ContactUpdate,
    ]);
    let update = Arc::new(Event::ContactUpdate(
        ContactUpdate::builder()
            .jid(TEST_PEER.parse().expect("test PN"))
            .timestamp(
                whatsapp_rust::wacore::time::from_secs(1_700_000_100).expect("test timestamp"),
            )
            .action(Box::new({
                let mut constructed: wa::sync_action_value::ContactAction = Default::default();
                constructed.lid_jid = Some(TEST_AUTHOR.to_string());
                constructed
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::FullSync)
            .build(),
    ));

    for _ in 0..256 {
        handler.handle_event(update.clone());
    }

    assert_eq!(stats.stats().dropped_full, 0);
    assert_eq!(receiver.len(), 256);
}

#[test]
fn a_server_ack_uses_its_chats_recoverable_lane() {
    let ack = Event::ServerAck(
        ServerAck::builder()
            .id("ACKED-LANE".to_string())
            .class("message".to_string())
            .from(TEST_PEER.parse().expect("test JID"))
            .build(),
    );

    assert!(super::lanes::recoverable(&ack));
    assert_eq!(
        super::lanes::event_subject(&ack)
            .map(|subject| subject.as_written())
            .as_deref(),
        Some(TEST_PEER)
    );
}

/// A positive message ack is the first delivery state after the optimistic
/// clock. It must travel live rather than wait for the history reloader's
/// quiet window, which a continuous history sync may never reach.
#[tokio::test]
async fn a_server_ack_publishes_a_live_sent_receipt() {
    let (chat_store, client) = test_session("live-server-ack").await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let ack = Event::ServerAck(
        ServerAck::builder()
            .id("ACKED-1".to_string())
            .class("message".to_string())
            .from(TEST_PEER.parse().expect("test JID"))
            .build(),
    );

    WhatsAppClient::handle_event(
        Arc::new(ack),
        client,
        ui_tx,
        CallRegistry::default(),
        Arc::new(book_with(&chat_store)),
        None,
        None,
        None,
        0,
    )
    .await;

    assert_eq!(
        ui_rx.try_recv(),
        Ok(oxidezap_core::UiEvent::ReceiptReceived {
            chat_jid: TEST_PEER.to_string(),
            message_ids: vec!["ACKED-1".to_string()],
            receipt_type: oxidezap_core::ReceiptType::Sent,
        })
    );
}

/// A stanza ack is not necessarily a successful outgoing message. Publishing
/// either of these as `Sent` would replace an honest clock/failure with a lie.
#[tokio::test]
async fn a_nack_or_non_message_ack_does_not_publish_sent() {
    for (class, error) in [("message", Some("500")), ("receipt", None)] {
        let (chat_store, client) = test_session(&format!("ignored-ack-{class}-{error:?}")).await;
        let (ui_tx, mut ui_rx) = super::ui_queue::channel(
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(super::ui_queue::HistoryBudget::new()),
        );
        let ack = Event::ServerAck(
            ServerAck::builder()
                .id("NOT-SENT".to_string())
                .class(class.to_string())
                .from(TEST_PEER.parse().expect("test JID"))
                .maybe_error(error.map(str::to_string))
                .build(),
        );

        WhatsAppClient::handle_event(
            Arc::new(ack),
            client,
            ui_tx,
            CallRegistry::default(),
            Arc::new(book_with(&chat_store)),
            None,
            None,
            None,
            0,
        )
        .await;

        assert!(
            ui_rx.try_recv().is_err(),
            "{class} {error:?} published Sent"
        );
    }
}

/// The store can resolve a chatless ack by looking for a unique outgoing row;
/// the live path cannot guess that ownership and leaves this rare shape to the
/// durable recovery path.
#[tokio::test]
async fn a_chatless_ack_does_not_guess_a_live_destination() {
    let (chat_store, client) = test_session("chatless-ack").await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let ack = Event::ServerAck(
        ServerAck::builder()
            .id("CHATLESS-1".to_string())
            .class("message".to_string())
            .build(),
    );

    WhatsAppClient::handle_event(
        Arc::new(ack),
        client,
        ui_tx,
        CallRegistry::default(),
        Arc::new(book_with(&chat_store)),
        None,
        None,
        None,
        0,
    )
    .await;

    assert!(ui_rx.try_recv().is_err());
}

/// A store-hydrated chat list must label a photo the way the live path
/// does. The store's preview column holds the newest message's TEXT, and a
/// photo with no caption has none — the bubble does, and a row rendered
/// from the empty column reads as "No messages" over a chat that plainly
/// has one.
#[tokio::test]
async fn hydrated_preview_labels_a_captionless_photo() {
    let (chat_store, client) = test_session("preview-photo").await;
    let photo = {
        let mut constructed: wa::Message = Default::default();
        constructed.image_message = MessageField::some({
            let mut constructed: wa::message::ImageMessage = Default::default();
            constructed.mimetype = Some("image/jpeg".into());
            constructed.jpeg_thumbnail = Some(vec![1, 2, 3]);
            constructed
        });
        constructed
    };
    feed(&chat_store, incoming(photo, "MSG-IMG", 1_700_000_000)).await;

    let LoadedHistory {
        chats, complete, ..
    } = WhatsAppClient::load_history(&chat_store, &client, &book())
        .await
        .expect("history loads");
    assert!(complete);
    assert_eq!(chats[0].last_message.as_deref(), Some("📷 Photo"));
}

/// Same gap at the other end: a revoked newest message clears the store's
/// preview, and the thread shows a tombstone bubble. The list has to agree
/// with it rather than claim the chat is empty.
#[tokio::test]
async fn hydrated_preview_labels_a_revoked_newest_message() {
    let (chat_store, client) = test_session("preview-revoked").await;
    feed(
        &chat_store,
        incoming(wa::Message::text("oops"), "MSG-R", 1_700_000_000),
    )
    .await;
    let revoke = {
        let mut constructed: wa::Message = Default::default();
        constructed.protocol_message = MessageField::some({
            let mut constructed: wa::message::ProtocolMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-R".into());
                constructed
            });
            constructed.r#type = Some(wa::message::protocol_message::Type::REVOKE);
            constructed
        });
        constructed
    };
    feed(&chat_store, incoming(revoke, "MSG-R2", 1_700_000_010)).await;

    let LoadedHistory { chats, .. } = WhatsAppClient::load_history(&chat_store, &client, &book())
        .await
        .expect("history loads");
    assert_eq!(chats[0].last_message.as_deref(), Some("[Message deleted]"));
}

#[tokio::test]
async fn parity_call_alerts_match_the_stored_unread_count() {
    use wa::message::call_log_message::CallOutcome;
    let (store, client) = test_session("live-call-alerts").await;
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    for (id, outcome) in [
        ("done", CallOutcome::CONNECTED),
        ("missed", CallOutcome::MISSED),
    ] {
        let mut msg = wa::Message::default();
        msg.call_log_messsage.get_or_insert_default().call_outcome = Some(outcome);
        feed(&store, incoming(msg.clone(), id, 100)).await;
        let info = live_info(TEST_PEER, TEST_PEER, None, id, 100);
        WhatsAppClient::handle_inbound_message(&msg, &info, &client, &tx, &book_with(&store), true)
            .await;
        let Ok(oxidezap_core::UiEvent::MessageReceived {
            message,
            notification_allowed,
            ..
        }) = rx.try_recv()
        else {
            panic!("missing call")
        };
        assert_eq!(notification_allowed, outcome == CallOutcome::MISSED);
        assert_eq!(message.is_unread_incoming(), notification_allowed);
    }
}

#[tokio::test]
async fn replay_of_a_revoked_message_never_publishes_a_fresh_bubble() {
    let (store, client) = test_session("revoked-replay").await;
    let mut target = wa::MessageKey::default();
    target.id = Some("GONE".into());
    target.participant = Some(TEST_PEER.into());
    let group = TEST_GROUP.parse().unwrap();
    store
        .record_revoke_target(
            &group,
            &target,
            oxidezap_core::time::from_sdk(wacore::time::from_secs(101).unwrap()),
        )
        .unwrap();
    store.flush().await.unwrap();
    let names = book_with(&store);
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let body = wa::Message::text("late original");
    for eager in [true, false] {
        let info = live_info(TEST_GROUP, TEST_PEER, None, "GONE", 100);
        WhatsAppClient::handle_inbound_message_with_read(
            &body,
            &info,
            &client,
            &tx,
            &names,
            eager,
            (!eager).then_some(Some(false)),
            None,
        )
        .await;
        assert!(rx.try_recv().is_err());
    }
    let other = live_info(TEST_GROUP, "559900000088@s.whatsapp.net", None, "GONE", 100);
    WhatsAppClient::handle_inbound_message(&body, &other, &client, &tx, &names, true).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(oxidezap_core::UiEvent::MessageReceived { .. })
    ));
}

/// The store's own text still wins where it has one.
#[tokio::test]
async fn hydrated_preview_prefers_the_stored_text() {
    let (chat_store, client) = test_session("preview-text").await;
    feed(
        &chat_store,
        incoming(wa::Message::text("bom dia"), "MSG-T", 1_700_000_000),
    )
    .await;

    let LoadedHistory { chats, .. } = WhatsAppClient::load_history(&chat_store, &client, &book())
        .await
        .expect("history loads");
    assert_eq!(chats[0].last_message.as_deref(), Some("bom dia"));
}

/// A page opened on a chat nobody has read comes back saying every row in
/// it has been read, so the read the front end then asks for names
/// messages the daemon was told were already seen and no receipt goes out.
#[tokio::test]
async fn a_page_of_an_unread_chat_comes_back_unread() {
    let (chat_store, client) = test_session("page-unread").await;
    for (n, id) in ["MSG-P1", "MSG-P2", "MSG-P3"].iter().enumerate() {
        feed(
            &chat_store,
            incoming(wa::Message::text("oi"), id, 1_700_000_000 + n as i64),
        )
        .await;
    }

    let page = WhatsAppClient::message_page(
        &chat_store,
        &client,
        &book(),
        TEST_PEER.to_string(),
        None,
        50,
    )
    .await
    .expect("page loads");

    assert_eq!(page.items.len(), 3);
    assert!(
        page.items.iter().all(|m| !m.is_read),
        "nothing in the chat has been read, so nothing in its page may say it was"
    );
}

/// A mention arrives as `@` plus the user part, and a reloaded bubble used
/// to draw exactly that: `@559900000002` where a phone says `@Bia`. The
/// hydrated row is rewritten from the proto's mention list through the same
/// book that names its sender.
#[tokio::test]
async fn a_hydrated_mention_names_the_contact_not_the_digits() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    const MENTIONED: &str = "559900000002@s.whatsapp.net";
    let (chat_store, client) = test_session("mention-name").await;
    // The mentioned contact says who they are somewhere else entirely.
    feed(
        &chat_store,
        from(
            MENTIONED,
            MENTIONED,
            Some("Bia"),
            wa::Message::text("estou por aqui"),
            "MSG-BIA",
            1_700_000_000,
        ),
    )
    .await;
    let mention = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("oi @559900000002, vem".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.mentioned_jid = vec![MENTIONED.to_string()];
                constructed
            });
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        from(
            TEST_GROUP,
            TEST_PEER,
            Some("Ana"),
            mention,
            "MSG-MENTION",
            1_700_000_100,
        ),
    )
    .await;

    let page = WhatsAppClient::message_page(
        &chat_store,
        &client,
        &book_with(&chat_store),
        TEST_GROUP.to_string(),
        None,
        50,
    )
    .await
    .expect("page loads");
    assert_eq!(page.items[0].content, "oi @Bia, vem");
}

/// The digits of a LID are an internal address, not a name and not a number
/// anybody can dial. A mention of a stranger nobody has named must not print
/// them; it reads the way an unnamed bubble does.
#[tokio::test]
async fn a_mention_of_a_stranger_hides_the_internal_digits() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    const STRANGER: &str = "111222333444556@lid";
    let (chat_store, client) = test_session("mention-stranger").await;
    let mention = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("oi @111222333444556".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.mentioned_jid = vec![STRANGER.to_string()];
                constructed
            });
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        from(
            TEST_GROUP,
            TEST_PEER,
            Some("Ana"),
            mention,
            "MSG-MENTION",
            1_700_000_100,
        ),
    )
    .await;

    let page = WhatsAppClient::message_page(
        &chat_store,
        &client,
        &book_with(&chat_store),
        TEST_GROUP.to_string(),
        None,
        50,
    )
    .await
    .expect("page loads");
    assert_eq!(page.items[0].content, "oi @Unknown contact");
    assert!(
        !page.items[0].content.contains("111222333444556"),
        "no internal address reaches the bubble"
    );
}

/// A reply quoting a message that itself mentions someone: the quote bar
/// draws the nested original verbatim, so its own mention list gets the same
/// rewrite the body just got — on the hydrated page.
#[tokio::test]
async fn a_hydrated_quote_names_the_mentioned_contact() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    const MENTIONED: &str = "559900000002@s.whatsapp.net";
    let (chat_store, client) = test_session("mention-quote").await;
    // The mentioned contact says who they are somewhere else entirely.
    feed(
        &chat_store,
        from(
            MENTIONED,
            MENTIONED,
            Some("Bia"),
            wa::Message::text("estou por aqui"),
            "MSG-BIA",
            1_700_000_000,
        ),
    )
    .await;
    let reply = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("olha isso".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.stanza_id = Some("MSG-ORIG".to_string());
                constructed.participant = Some(MENTIONED.to_string());
                constructed.quoted_message = protobuf::MessageField::some({
                    let mut constructed: wa::Message = Default::default();
                    constructed.extended_text_message = protobuf::MessageField::some({
                        let mut constructed: message::ExtendedTextMessage = Default::default();
                        constructed.text = Some("oi @559900000002, vem".to_string());
                        constructed.context_info = protobuf::MessageField::some({
                            let mut constructed: wa::ContextInfo = Default::default();
                            constructed.mentioned_jid = vec![MENTIONED.to_string()];
                            constructed
                        });
                        constructed
                    });
                    constructed
                });
                constructed
            });
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        from(
            TEST_GROUP,
            TEST_PEER,
            Some("Ana"),
            reply,
            "MSG-REPLY",
            1_700_000_100,
        ),
    )
    .await;

    let page = WhatsAppClient::message_page(
        &chat_store,
        &client,
        &book_with(&chat_store),
        TEST_GROUP.to_string(),
        None,
        50,
    )
    .await
    .expect("page loads");
    assert_eq!(page.items[0].content, "olha isso");
    assert_eq!(
        page.items[0]
            .quoted
            .as_ref()
            .expect("a reply carries its quote")
            .preview,
        "oi @Bia, vem"
    );
}

/// The same quote on the live path: the inbound bubble's preview is rewritten
/// before publishing, not only when reloaded.
#[tokio::test]
async fn a_live_quote_names_the_mentioned_contact() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    const MENTIONED: &str = "559900000002@s.whatsapp.net";
    let (chat_store, client) = test_session("mention-quote-live").await;
    feed(
        &chat_store,
        from(
            MENTIONED,
            MENTIONED,
            Some("Bia"),
            wa::Message::text("estou por aqui"),
            "MSG-BIA",
            1_700_000_000,
        ),
    )
    .await;
    let reply = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("olha isso".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.stanza_id = Some("MSG-ORIG".to_string());
                constructed.participant = Some(MENTIONED.to_string());
                constructed.quoted_message = protobuf::MessageField::some({
                    let mut constructed: wa::Message = Default::default();
                    constructed.extended_text_message = protobuf::MessageField::some({
                        let mut constructed: message::ExtendedTextMessage = Default::default();
                        constructed.text = Some("oi @559900000002, vem".to_string());
                        constructed.context_info = protobuf::MessageField::some({
                            let mut constructed: wa::ContextInfo = Default::default();
                            constructed.mentioned_jid = vec![MENTIONED.to_string()];
                            constructed
                        });
                        constructed
                    });
                    constructed
                });
                constructed
            });
            constructed
        });
        constructed
    };
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let info = live_info(
        TEST_GROUP,
        TEST_PEER,
        Some("Ana"),
        "MSG-REPLY",
        1_700_000_100,
    );
    WhatsAppClient::handle_inbound_message(
        &reply,
        &info,
        &client,
        &ui_tx,
        &book_with(&chat_store),
        false,
    )
    .await;
    match ui_rx.try_recv() {
        Ok(oxidezap_core::UiEvent::MessageReceived { message, .. }) => {
            assert_eq!(message.content, "olha isso");
            assert_eq!(
                message
                    .quoted
                    .as_ref()
                    .expect("a reply carries its quote")
                    .preview,
                "oi @Bia, vem"
            );
        }
        other => panic!("the reply never reached the window: {other:?}"),
    }
}

/// An unknown group sender mentioning themselves: their push name is already
/// on the envelope and labels their bubble, so the `@` inside it reads the
/// same rather than falling back to digits the label just hid.
#[tokio::test]
async fn a_live_self_mention_uses_the_sender_push_name() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    const SELF: &str = "559900000003@s.whatsapp.net";
    let (chat_store, client) = test_session("mention-self").await;
    let mention_self = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("oi @559900000003, sou eu".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.mentioned_jid = vec![SELF.to_string()];
                constructed
            });
            constructed
        });
        constructed
    };
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let info = live_info(TEST_GROUP, SELF, Some("Cida"), "MSG-SELF", 1_700_000_100);
    WhatsAppClient::handle_inbound_message(
        &mention_self,
        &info,
        &client,
        &ui_tx,
        &book_with(&chat_store),
        false,
    )
    .await;
    match ui_rx.try_recv() {
        Ok(oxidezap_core::UiEvent::MessageReceived {
            message,
            sender_name,
            ..
        }) => {
            assert_eq!(
                sender_name.as_deref(),
                Some("Cida"),
                "the premise: the bubble is already named"
            );
            assert_eq!(message.content, "oi @Cida, sou eu");
        }
        other => panic!("the mention never reached the window: {other:?}"),
    }
}

/// The live wire event carries the durable alert decision, not the GUI's
/// possibly-unhydrated chat row. The first committed message is eligible.
#[tokio::test]
async fn status_envelopes_never_emit_live_conversation_bubbles() {
    let (store, client) = test_session("status-envelope-live").await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    for source in [TEST_GROUP, TEST_PEER] {
        let mut info = live_info(source, TEST_PEER, None, "same-id", 1_700_000_100);
        info.is_status_stanza = true;
        WhatsAppClient::handle_inbound_message(
            &wa::Message::text("status"),
            &info,
            &client,
            &ui_tx,
            &book_with(&store),
            true,
        )
        .await;
        assert!(ui_rx.try_recv().is_err());
        info.is_status_stanza = false;
        WhatsAppClient::handle_inbound_message(
            &wa::Message::text("chat"),
            &info,
            &client,
            &ui_tx,
            &book_with(&store),
            true,
        )
        .await;
        assert!(
            matches!(ui_rx.try_recv(), Ok(oxidezap_core::UiEvent::MessageReceived { chat_jid, .. }) if chat_jid == source)
        );
    }
}

#[tokio::test]
async fn view_once_phone_only_fanout_arrives_live() {
    use whatsapp_rust::wacore::types::events::{
        DecryptFailMode, EventKind, UnavailableType, UndecryptableMessage,
    };
    assert!(super::DATA_EVENT_KINDS.contains(&EventKind::UndecryptableMessage));
    let (store, client) = test_session("once-unavailable").await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let event = UndecryptableMessage::builder()
        .info(Arc::new(live_info(
            TEST_PEER,
            TEST_PEER,
            None,
            "ONCE",
            1_700_000_100,
        )))
        .is_unavailable(true)
        .unavailable_type(UnavailableType::ViewOnce)
        .decrypt_fail_mode(DecryptFailMode::Show)
        .build();
    WhatsAppClient::handle_event(
        Arc::new(Event::UndecryptableMessage(event)),
        client,
        ui_tx,
        CallRegistry::default(),
        Arc::new(book_with(&store)),
        None,
        None,
        None,
        0,
    )
    .await;
    let Ok(oxidezap_core::UiEvent::MessageReceived { message, .. }) = ui_rx.try_recv() else {
        panic!("missing view-once card");
    };
    assert_eq!(message.id, "ONCE");
    assert!(!message.view_once.unwrap().available);
    assert!(message.media.is_none());
}

#[tokio::test]
async fn live_message_carries_store_notification_decision() {
    let (chat_store, client) = test_session("notification-policy").await;
    let info = live_info(
        TEST_GROUP,
        TEST_PEER,
        Some("Example"),
        "MSG-N1",
        1_700_000_100,
    );
    feed(
        &chat_store,
        incoming_in(
            TEST_GROUP,
            wa::Message::text("first"),
            "MSG-N1",
            1_700_000_100,
        ),
    )
    .await;
    chat_store
        .set_chat_name(&TEST_GROUP.parse().expect("test JID"), "Example group")
        .unwrap();
    chat_store.flush().await.unwrap();
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    WhatsAppClient::handle_inbound_message(
        &wa::Message::text("first"),
        &info,
        &client,
        &ui_tx,
        &book_with(&chat_store),
        true,
    )
    .await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(oxidezap_core::UiEvent::MessageReceived {
            notification_allowed: true,
            notification_title: Some(title),
            ..
        }) if title == "Example group"
    ));

    feed(
        &chat_store,
        Event::MuteUpdate(
            whatsapp_rust::wacore::types::events::MuteUpdate::builder()
                .jid(TEST_GROUP.parse().expect("test JID"))
                .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_200).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                    constructed.muted = Some(true);
                    constructed.mute_end_timestamp = Some(-1);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    WhatsAppClient::handle_inbound_message(
        &wa::Message::text("second"),
        &live_info(
            TEST_GROUP,
            TEST_PEER,
            Some("Example"),
            "MSG-N2",
            1_700_000_201,
        ),
        &client,
        &ui_tx,
        &book_with(&chat_store),
        true,
    )
    .await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(oxidezap_core::UiEvent::MessageReceived {
            notification_allowed: false,
            ..
        })
    ));

    // A reconnect's offline drain updates the conversation but is not a
    // newly arrived alert, even after the phone unmutes the group.
    feed(
        &chat_store,
        Event::MuteUpdate(
            whatsapp_rust::wacore::types::events::MuteUpdate::builder()
                .jid(TEST_GROUP.parse().expect("test JID"))
                .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_300).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                    constructed.muted = Some(false);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    WhatsAppClient::handle_inbound_message(
        &wa::Message::text("older"),
        &live_info(
            TEST_GROUP,
            TEST_PEER,
            Some("Example"),
            "MSG-N3",
            1_700_000_050,
        ),
        &client,
        &ui_tx,
        &book_with(&chat_store),
        false,
    )
    .await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(oxidezap_core::UiEvent::MessageReceived {
            notification_allowed: false,
            ..
        })
    ));
}

/// A personal @mention respects mute/archive policy. Offline drains never
/// produce a new alert, including when they contain a mention.
#[tokio::test]
async fn direct_group_mention_respects_mute_and_archive() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    const OWN: &str = "559900000001@s.whatsapp.net";
    let (chat_store, client) = test_session("mention-notification-policy").await;
    client
        .persistence_manager()
        .modify_device(|device| device.pn = Some(OWN.parse().expect("test JID")))
        .await;
    feed(
        &chat_store,
        incoming_in(
            TEST_GROUP,
            wa::Message::text("first"),
            "MSG-M1",
            1_700_000_100,
        ),
    )
    .await;
    chat_store
        .set_chat_name(&TEST_GROUP.parse().expect("test JID"), "Example group")
        .unwrap();
    chat_store.flush().await.unwrap();
    feed(
        &chat_store,
        Event::MuteUpdate(
            whatsapp_rust::wacore::types::events::MuteUpdate::builder()
                .jid(TEST_GROUP.parse().expect("test JID"))
                .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_200).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MuteAction = Default::default();
                    constructed.muted = Some(true);
                    constructed.mute_end_timestamp = Some(-1);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    feed(
        &chat_store,
        Event::ArchiveUpdate(
            whatsapp_rust::wacore::types::events::ArchiveUpdate::builder()
                .jid(TEST_GROUP.parse().expect("test JID"))
                .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_200).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ArchiveChatAction =
                        Default::default();
                    constructed.archived = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;

    let mention = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("oi @559900000001".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.mentioned_jid = vec![OWN.to_string()];
                constructed
            });
            constructed
        });
        constructed
    };
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    WhatsAppClient::handle_inbound_message(
        &mention,
        &live_info(
            TEST_GROUP,
            TEST_PEER,
            Some("Example"),
            "MSG-M2",
            1_700_000_201,
        ),
        &client,
        &ui_tx,
        &book_with(&chat_store),
        true,
    )
    .await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(oxidezap_core::UiEvent::MessageReceived {
            notification_allowed: false,
            notification_title: None,
            notification_archived: Some(true),
            ..
        })
    ));

    for (message, eager) in [
        (wa::Message::text("oi @559900000001"), true),
        (mention.clone(), false),
    ] {
        WhatsAppClient::handle_inbound_message(
            &message,
            &live_info(
                TEST_GROUP,
                TEST_PEER,
                Some("Example"),
                "MSG-M3",
                1_700_000_202,
            ),
            &client,
            &ui_tx,
            &book_with(&chat_store),
            eager,
        )
        .await;
        assert!(matches!(
        ui_rx.try_recv(),
            Ok(oxidezap_core::UiEvent::MessageReceived {
                notification_allowed: false,
                chat_name: Some(name),
                notification_archived: Some(true),
                ..
            }) if name == "Example group"
        ));
    }
}

/// One inbound message's envelope, spelled out: the same fields [`from`]
/// builds, without the event around them, for driving the live path directly.
fn live_info(
    chat: &str,
    sender: &str,
    push_name: Option<&str>,
    id: &str,
    ts_secs: i64,
) -> whatsapp_rust::wacore::types::message::MessageInfo {
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    MessageInfo {
        source: MessageSource {
            chat: chat.parse().expect("test JID"),
            sender: sender.parse().expect("test JID"),
            ..Default::default()
        },
        id: id.to_string().into(),
        timestamp: whatsapp_rust::wacore::time::from_secs(ts_secs).expect("test timestamp"),
        push_name: push_name.unwrap_or_default().to_string().into(),
        ..Default::default()
    }
}

/// The stream reaches this side ordered and used to be handled on a task
/// per event, so a call's later stanza could run before the offer that
/// made it: the removal finds nothing, the offer's task files the call
/// after it, and a card rings on for a call that is over.
#[test]
fn a_calls_later_stanza_is_handled_behind_its_offer() {
    use whatsapp_rust::wacore::types::call::{CallAction, IncomingCall, MissedCall};
    use whatsapp_rust::wacore::types::events::Event;

    let call_id = "CALL-ORDER-1";
    let peer: Jid = TEST_PEER.parse().expect("test JID");
    let at = whatsapp_rust::wacore::time::from_secs(1_700_000_000).expect("test timestamp");
    let offer = Event::IncomingCall(Box::new(
        IncomingCall::builder()
            .from(peer.clone())
            .stanza_id("STANZA-1".to_string())
            .timestamp(at)
            .offline(false)
            .action(CallAction::Offer {
                call_id: call_id.to_string(),
                call_creator: peer.clone(),
                caller_pn: None,
                caller_country_code: None,
                device_class: None,
                joinable: true,
                is_video: false,
                audio: Vec::new(),
                group_jid: None,
            })
            .build(),
    ));
    let missed = Event::MissedCall(MissedCall::new(
        peer,
        call_id.to_string(),
        at,
        whatsapp_rust::wacore::types::call::MissedReason::Offline,
    ));

    assert_eq!(
        super::lanes::lane_of(
            super::lanes::event_subject(&offer)
                .map(|s| s.as_written())
                .as_deref()
        ),
        super::lanes::lane_of(
            super::lanes::event_subject(&missed)
                .map(|s| s.as_written())
                .as_deref()
        ),
    );
}

/// A batch can span chats — the store's own fixtures build one over a
/// hundred of them — and a lane keeps one chat's order. Sent whole on the
/// first message's lane, a receipt for a later chat in the batch runs on
/// that chat's own lane and can overtake the message it answers.
#[test]
fn a_batch_spanning_chats_reaches_every_lane_it_is_about() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let chats = [
        "2@s.whatsapp.net",
        "1@s.whatsapp.net",
        "2@s.whatsapp.net",
        "3@s.whatsapp.net",
        "1@s.whatsapp.net",
    ];
    let messages: Arc<[InboundMessage]> = chats
        .iter()
        .enumerate()
        .map(|(n, chat)| {
            let info = MessageInfo {
                source: MessageSource {
                    chat: chat.parse().expect("test JID"),
                    sender: chat.parse().expect("test JID"),
                    ..Default::default()
                },
                id: format!("MSG-BATCH-{n}").into(),
                timestamp: whatsapp_rust::wacore::time::from_secs(1_700_000_000)
                    .expect("test timestamp"),
                ..Default::default()
            };
            InboundMessage::builder()
                .message(Arc::new(wa::Message::text("oi")))
                .info(Arc::new(info))
                .build()
        })
        .collect();
    let batch = Arc::new(Event::Messages(
        MessageBatch::builder()
            .messages(messages)
            .origin(BatchOrigin::OfflineDrain)
            .hook_committed(true)
            .build(),
    ));

    let parts = super::lanes::split_by_subject(&batch);
    assert_eq!(parts.len(), 3, "one per chat it is about");
    let subjects: Vec<String> = parts
        .iter()
        .filter_map(|part| super::lanes::event_subject(part).map(|s| s.as_written()))
        .collect();
    assert_eq!(
        subjects,
        ["2@s.whatsapp.net", "1@s.whatsapp.net", "3@s.whatsapp.net"]
    );
    // How the batch was delivered is as true of one chat's share of it as
    // of the whole, and it is what decides whether media is fetched.
    for (part, indices) in parts.iter().zip([&[0, 2][..], &[1, 4], &[3]]) {
        let Event::Messages(batch) = &**part else {
            panic!("a batch splits into batches");
        };
        assert!(matches!(batch.origin, BatchOrigin::OfflineDrain));
        assert!(batch.hook_committed);
        assert_eq!(batch.len(), indices.len());
        for (message, index) in batch.iter().zip(indices) {
            assert_eq!(message.info.id.as_str(), format!("MSG-BATCH-{index}"));
        }
    }
}

#[test]
fn two_messages_for_one_rendered_chat_reuse_the_original_batch() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore_binary::Server;

    let normal = Jid::new("15550000000", Server::Pn);
    let bot_with_literal_dot = Jid::new("123.1", Server::Bot).with_device(2);
    let mut bot_with_agent = Jid::new("123", Server::Bot).with_device(2);
    bot_with_agent.agent = 1;
    assert_eq!(bot_with_literal_dot.to_string(), bot_with_agent.to_string());
    assert!(!bot_with_literal_dot.display_eq_jid(&bot_with_agent));

    for [first, second] in [
        [normal.clone(), normal],
        [bot_with_literal_dot, bot_with_agent],
    ] {
        let messages: Arc<[InboundMessage]> = [first, second]
            .into_iter()
            .enumerate()
            .map(|(index, chat)| {
                let mut info = live_info(
                    TEST_PEER,
                    TEST_PEER,
                    None,
                    &format!("MSG-{index}"),
                    1_700_000_000,
                );
                info.source.chat = chat;
                InboundMessage::builder()
                    .message(Arc::new(wa::Message::text("oi")))
                    .info(Arc::new(info))
                    .build()
            })
            .collect();
        let batch = Arc::new(Event::Messages(
            MessageBatch::builder()
                .messages(messages)
                .origin(BatchOrigin::OfflineDrain)
                .build(),
        ));
        let parts = super::lanes::split_by_subject(&batch);
        assert_eq!(parts.len(), 1);
        assert!(Arc::ptr_eq(&parts[0], &batch));
    }
}

/// Two chats are not each other's business, so they do not queue behind
/// one another; an event about the account is about neither.
#[test]
fn events_are_keyed_by_what_they_are_about() {
    assert_eq!(
        super::lanes::event_subject(&incoming(
            wa::Message::text("oi"),
            "MSG-LANE",
            1_700_000_000
        ))
        .map(|s| s.as_written())
        .as_deref(),
        Some(TEST_PEER)
    );
    assert_eq!(
        super::lanes::event_subject(&incoming_in(
            "120363000000000001@g.us",
            wa::Message::text("oi"),
            "MSG-LANE-2",
            1_700_000_000,
        ))
        .map(|s| s.as_written())
        .as_deref(),
        Some("120363000000000001@g.us")
    );

    // Presence is about a person and a group update about a group, and
    // both handlers go to the store. On the session-wide lane a burst of
    // either queued in front of `Connected`, `PairingQrCode` and
    // `LoggedOut` -- the events a window waits on to draw anything.
    let presence = whatsapp_rust::wacore::types::events::Event::Presence(
        whatsapp_rust::wacore::types::events::PresenceUpdate::builder()
            .from(TEST_PEER.parse().unwrap())
            .status(whatsapp_rust::wacore::types::presence::PresenceStatus::Available)
            .build(),
    );
    assert_eq!(
        super::lanes::event_subject(&presence)
            .map(|s| s.as_written())
            .as_deref(),
        Some(TEST_PEER)
    );
    assert_ne!(
        super::lanes::lane_of(
            super::lanes::event_subject(&presence)
                .map(|s| s.as_written())
                .as_deref()
        ),
        super::lanes::lane_of(None),
        "and so is not on the account's own lane"
    );
}

/// The quote bar above a reply named an unknown contact while the bubbles
/// from the same person, an inch above it, carried their name: the
/// participant went onto the row exactly as the envelope spelled it,
/// device suffix and all, and `Chat::quoted_author` looks a participant
/// up by exact string.
#[tokio::test]
async fn a_quoted_author_is_filed_where_their_bubbles_are() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    let (chat_store, client) = test_session("quoted-author").await;
    let reply = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("e o áudio?".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.stanza_id = Some("ORIGINAL".to_string());
                // As a sending device spells itself.
                constructed.participant = Some(TEST_PEER.replace('@', ":12@"));
                constructed.quoted_message = protobuf::MessageField::some({
                    let mut constructed: wa::Message = Default::default();
                    constructed.conversation = Some("ping".to_string());
                    constructed
                });
                constructed
            });
            constructed
        });
        constructed
    };
    feed(&chat_store, incoming(reply, "MSG-QUOTE", 1_700_000_000)).await;

    let page = WhatsAppClient::message_page(
        &chat_store,
        &client,
        &book(),
        TEST_PEER.to_string(),
        None,
        50,
    )
    .await
    .expect("page loads");
    let quoted = page.items[0].quoted.as_ref().expect("this is a reply");
    assert_eq!(quoted.sender, TEST_PEER);
}

/// Canonical is not enough on its own. The participant map only holds
/// whoever has a row on the loaded page, so a reply to a message that was
/// never loaded had nobody to be named by and the bar read "Unknown
/// contact" — over a group whose bubbles from that same person, named from
/// the address book, read fine.
#[tokio::test]
async fn a_quoted_author_is_named_from_the_book_their_bubbles_are() {
    use whatsapp_rust::waproto::protobuf;
    use whatsapp_rust::waproto::whatsapp::message;

    let (chat_store, client) = test_session("quoted-author-name").await;
    // The author says who they are somewhere else entirely — that is all it
    // takes for the address book to know them.
    feed(
        &chat_store,
        from(
            TEST_AUTHOR,
            TEST_AUTHOR,
            Some("Allyson"),
            {
                let mut constructed: wa::Message = Default::default();
                constructed.conversation = Some("ping".to_string());
                constructed
            },
            "MSG-ORIGINAL",
            1_700_000_000,
        ),
    )
    .await;
    // Somebody else answers them in a group, and the answer is the only row
    // that group has.
    let reply = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = protobuf::MessageField::some({
            let mut constructed: message::ExtendedTextMessage = Default::default();
            constructed.text = Some("e o áudio?".to_string());
            constructed.context_info = protobuf::MessageField::some({
                let mut constructed: wa::ContextInfo = Default::default();
                constructed.stanza_id = Some("MSG-ORIGINAL".to_string());
                // As a sending device spells itself.
                constructed.participant = Some(TEST_AUTHOR.replace('@', ":12@"));
                constructed.quoted_message = protobuf::MessageField::some({
                    let mut constructed: wa::Message = Default::default();
                    constructed.conversation = Some("ping".to_string());
                    constructed
                });
                constructed
            });
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        from(
            TEST_GROUP,
            TEST_PEER,
            None,
            reply,
            "MSG-REPLY",
            1_700_000_100,
        ),
    )
    .await;

    let page = WhatsAppClient::message_page(
        &chat_store,
        &client,
        &book_with(&chat_store),
        TEST_GROUP.to_string(),
        None,
        50,
    )
    .await
    .expect("page loads");
    let quoted = page.items[0].quoted.as_ref().expect("this is a reply");
    assert_eq!(quoted.sender, TEST_AUTHOR);
    assert_eq!(quoted.sender_name, "Allyson");
}

/// Your own message is quoted as "You", and a name off the book would
/// displace it — this account is in the address book like anybody else,
/// under whatever its owner saved their own number as. The hydration leaves
/// it unnamed on purpose and lets `Chat::quoted_author` answer.
#[tokio::test]
async fn a_quote_of_your_own_message_is_left_for_the_chat_to_name() {
    let (chat_store, client) = test_session("quoted-author-self").await;
    let own: Jid = TEST_PEER.parse().expect("test JID");
    client
        .persistence_manager()
        .modify_device(|device| device.pn = Some(own.clone()))
        .await;
    // The book would answer for this JID: it has a row, like any contact.
    feed(
        &chat_store,
        from(
            TEST_PEER,
            TEST_PEER,
            Some("Eu mesmo"),
            {
                let mut constructed: wa::Message = Default::default();
                constructed.conversation = Some("ping".to_string());
                constructed
            },
            "MSG-ORIGINAL",
            1_700_000_000,
        ),
    )
    .await;
    assert_eq!(
        book_with(&chat_store)
            .known(&client, &own, None)
            .await
            .as_deref(),
        Some("Eu mesmo"),
        "the premise: the book has a name for this account"
    );

    let mut message = ChatMessage::new_outgoing("MSG-REPLY".into(), "e o áudio?".into());
    message.quoted = Some(oxidezap_core::QuotedMessage {
        remote_jid: None,
        message_id: "MSG-ORIGINAL".to_string(),
        sender_name: String::new(),
        sender: TEST_PEER.to_string(),
        preview: "ping".to_string(),
        kind: None,
        thumbnail: None,
        duration_secs: None,
        is_animated: false,
    });
    WhatsAppClient::hydrate_quoted_authors(
        &client,
        &book_with(&chat_store),
        std::slice::from_mut(&mut message),
    )
    .await;
    assert_eq!(message.quoted.expect("a reply").sender_name, "");
}

const TEST_PEER: &str = "559900000001@s.whatsapp.net";
const TEST_AUTHOR: &str = "111222333444555@lid";
const TEST_GROUP: &str = "120363000000000001@g.us";

/// A chat store and a client over one in-memory database, with no network:
/// `Bot::build` only opens the store, and `load_history` needs the client
/// solely for the PN/LID mapping lookups that resolve chat identity.
/// A durable descriptor is what a restart draws from before the network is up.
/// Attaching it is a local read: no lookup happens here, which is the whole
/// point of keeping the two apart.
#[tokio::test]
async fn a_stored_avatar_descriptor_reaches_the_chat_without_a_lookup() {
    let (chat_store, client) = test_session("avatar-descriptor").await;
    let jid: Jid = "1@s.whatsapp.net".parse().unwrap();
    chat_store
        .record_avatar(&jid, "picture-9", "a-9", 1)
        .unwrap();
    chat_store.flush().await.unwrap();

    let mut chats = vec![Chat::from_store("1@s.whatsapp.net".into(), "Ana".into(), 0)];
    WhatsAppClient::attach_avatar_descriptors(&chat_store, &mut chats).await;

    // No network was touched; the client is here only because the hydrate
    // path that calls this takes one.
    let _ = &client;
    assert_eq!(chats[0].avatar_picture_id.as_deref(), Some("picture-9"));
    assert_eq!(chats[0].avatar_cache_key.as_deref(), Some("a-9"));
    assert!(
        chats[0].avatar_loaded,
        "a known picture is loaded; whether its bytes are still cached is a reader's question"
    );
}

#[tokio::test]
async fn a_lid_avatar_survives_optimistic_send_and_store_hydration() {
    let (chat_store, client) = test_session("avatar-alias-send").await;
    let pn = "559900000008@s.whatsapp.net";
    let lid = "111000011118888@lid";
    chat_store
        .record_avatar(
            &pn.parse().unwrap(),
            "picture-before-mapping",
            "a1-a-pn-cached-bytes",
            1,
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    client
        .add_lid_pn_mapping(
            "111000011118888",
            "559900000008",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .expect("synthetic local mapping");
    let mut hydrated = vec![Chat::from_store(lid.into(), "Synthetic contact".into(), 0)];
    WhatsAppClient::attach_avatar_descriptors(&chat_store, &mut hydrated).await;
    let mut live = hydrated.remove(0);
    assert_eq!(
        live.avatar_cache_key.as_deref(),
        Some("a1-a-pn-cached-bytes")
    );
    live.add_message(ChatMessage::new_outgoing(
        "synthetic-send".into(),
        "hello".into(),
    ));
    let mut delayed = vec![Chat::from_store(lid.into(), "Synthetic contact".into(), 0)];
    WhatsAppClient::attach_avatar_descriptors(&chat_store, &mut delayed).await;
    live.merge_history(delayed.remove(0));
    assert_eq!(
        live.avatar_cache_key.as_deref(),
        Some("a1-a-pn-cached-bytes")
    );
    assert!(
        live.messages
            .iter()
            .any(|message| message.id == "synthetic-send")
    );
}

#[derive(diesel::QueryableByName)]
struct StoredProtoRow {
    #[diesel(sql_type = diesel::sql_types::Nullable<diesel::sql_types::Binary>)]
    proto: Option<Vec<u8>>,
}

/// Read a message's durable protobuf without applying quote hydration.
async fn persisted_proto(store: &SqliteStore, id: &str) -> wa::Message {
    use diesel::RunQueryDsl as _;

    let device = store.device_id();
    let id = id.to_owned();
    let row: StoredProtoRow = store
        .shared()
        .run(move |conn| {
            diesel::sql_query("SELECT proto FROM messages WHERE device_id = ? AND msg_id = ?")
                .bind::<diesel::sql_types::Integer, _>(device)
                .bind::<diesel::sql_types::Text, _>(id)
                .get_result(conn)
                .map_err(oxidezap_chat_store::db_err)
        })
        .await
        .expect("read stored proto");
    whatsapp_rust::waproto::codec::message_decode(&row.proto.expect("stored payload"))
        .expect("decode proto")
}

/// Whether a stored reply still embeds its original quoted-message payload.
fn has_quoted_snapshot(message: &wa::Message) -> bool {
    let context = message
        .extended_text_message
        .as_option()
        .and_then(|body| body.context_info.as_option())
        .or_else(|| {
            message
                .image_message
                .as_option()
                .and_then(|body| body.context_info.as_option())
        });
    context.is_some_and(|context| context.quoted_message.as_option().is_some())
}

/// Starred and media-candidate reads retain quote content after reopening.
#[tokio::test]
async fn starred_and_pending_media_reads_project_rehydrated_quotes() {
    let store =
        SqliteStore::open("file:oxidezap-session-quote-secondary-reads?mode=memory&cache=shared")
            .await
            .expect("in-memory store");
    store
        .database()
        .provision_device(store.device_id())
        .await
        .expect("seed device parent");
    let chat_store = ChatStore::new(&store).await.expect("chat store");
    let parent = {
        let mut constructed: wa::Message = Default::default();
        constructed.image_message = MessageField::some({
            let mut constructed: wa::message::ImageMessage = Default::default();
            constructed.mimetype = Some("image/jpeg".into());
            constructed.caption = Some("original photo".into());
            constructed.jpeg_thumbnail = Some(vec![1, 2, 3]);
            constructed
        });
        constructed
    };
    chat_store
        .handler()
        .handle_event(Arc::new(incoming(parent.clone(), "P", 1_700_000_000)));
    chat_store.flush().await.expect("store parent");

    let quoted_photo = || {
        let mut constructed: wa::ContextInfo = Default::default();
        constructed.stanza_id = Some("P".into());
        constructed.participant = Some(TEST_PEER.into());
        constructed.quoted_message = MessageField::some(parent.clone());
        constructed
    };
    let text_reply = {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = MessageField::some({
            let mut constructed: wa::message::ExtendedTextMessage = Default::default();
            constructed.text = Some("reply".into());
            constructed.context_info = MessageField::some(quoted_photo());
            constructed
        });
        constructed
    };
    chat_store
        .handler()
        .handle_event(Arc::new(incoming(text_reply, "R", 1_700_000_060)));
    chat_store.flush().await.expect("store text reply");
    chat_store
        .handler()
        .handle_event(Arc::new(Event::StarUpdate(
            whatsapp_rust::wacore::types::events::StarUpdate::builder()
                .chat_jid(TEST_PEER.parse().expect("test JID"))
                .message_id("R".to_string())
                .from_me(false)
                .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_120).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::StarAction = Default::default();
                    constructed.starred = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        )));
    chat_store.flush().await.expect("star text reply");
    let media_reply = {
        let mut constructed: wa::Message = Default::default();
        constructed.image_message = MessageField::some({
            let mut constructed: wa::message::ImageMessage = Default::default();
            constructed.mimetype = Some("image/jpeg".into());
            constructed.context_info = MessageField::some(quoted_photo());
            constructed
        });
        constructed
    };
    chat_store
        .handler()
        .handle_event(Arc::new(incoming(media_reply, "M", 1_700_000_180)));
    chat_store.flush().await.expect("store media reply");
    assert!(
        !has_quoted_snapshot(&persisted_proto(&store, "R").await),
        "text reply must be compacted before reading"
    );
    assert!(
        !has_quoted_snapshot(&persisted_proto(&store, "M").await),
        "media reply must be compacted before reading"
    );

    // Reopen the chat-store handle over the same SQLite database before the
    // secondary reads, as the session does after a process restart.
    drop(chat_store);
    let chat_store = ChatStore::new(&store).await.expect("reopened chat store");
    let starred = chat_store
        .starred_messages(None, 10)
        .await
        .expect("starred read");
    let projected = super::convert::stored_to_chat_message(
        starred
            .into_iter()
            .find(|row| row.id == "R")
            .expect("reply"),
    );
    let quote = projected.quoted.expect("projected quote");
    assert_eq!(quote.preview, "original photo");
    assert_eq!(quote.kind, Some(oxidezap_core::QuotedKind::Image));

    let pending = chat_store
        .pending_media_messages(Some(&TEST_PEER.parse().expect("test JID")), 10)
        .await
        .expect("pending media read");
    let projected = super::convert::stored_to_chat_message(
        pending
            .into_iter()
            .find(|row| row.id == "M")
            .expect("media reply"),
    );
    let quote = projected.quoted.expect("projected media quote");
    assert_eq!(quote.preview, "original photo");
    assert_eq!(quote.kind, Some(oxidezap_core::QuotedKind::Image));
}

#[tokio::test]
async fn stale_phone_favorite_resolves_the_original_sticker_before_sending() {
    let (store, _client) = test_session("removed-favorite").await;
    let mut sticker = wa::message::StickerMessage::default();
    sticker.direct_path = Some("/media/original".into());
    let mut message = wa::Message::default();
    message.sticker_message = MessageField::some(sticker);
    feed(&store, incoming(message, "local-id", 1_700_000_000)).await;
    let mut newer = wa::Message::default();
    let mut sticker = wa::message::StickerMessage::default();
    sticker.direct_path = Some("/media/removed".into());
    newer.sticker_message = MessageField::some(sticker);
    let chat: Jid = TEST_PEER.parse().unwrap();
    store
        .record_outgoing(&chat, "shared-id", &newer, oxidezap_core::time::now_utc())
        .unwrap();
    feed(&store, incoming(newer.clone(), "shared-id", 1_700_000_001)).await;
    assert!(matches!(
        store.message(&chat, "shared-id").await,
        Err(oxidezap_chat_store::ChatStoreError::AmbiguousMessageId)
    ));
    feed(&store, incoming(newer, "revoked-id", 1_700_000_001)).await;
    let mut key = wa::MessageKey::default();
    key.id = Some("revoked-id".into());
    key.from_me = Some(true);
    let mut protocol = wa::message::ProtocolMessage::default();
    protocol.key = MessageField::some(key);
    protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
    let mut revoke = wa::Message::default();
    revoke.protocol_message = MessageField::some(protocol);
    feed(&store, incoming(revoke, "delete", 1_700_000_002)).await;
    assert!(
        store
            .message(&chat, "revoked-id")
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    let sync = super::sticker_sync::StickerSync::default();
    let mut request = oxidezap_core::ComposerMediaRequest {
        source: Some(TEST_PEER.into()),
        message_id: "missing-newer".into(),
        target: TEST_PEER.into(),
        favorite_id: Some("removed-phone-id".into()),
        fallbacks: ["shared-id", "revoked-id", "local-id"]
            .into_iter()
            .map(|id| oxidezap_core::StickerSource {
                chat_jid: TEST_PEER.into(),
                message_id: id.into(),
            })
            .collect(),
    };
    let (resolved, synced) = super::mutations::resolve_composer_media(&store, &sync, &request)
        .await
        .unwrap();
    assert_eq!(synced, None);
    assert_eq!(
        resolved.sticker_message.direct_path.as_deref(),
        Some("/media/original")
    );
    request.fallbacks.clear();
    assert!(
        super::mutations::resolve_composer_media(&store, &sync, &request)
            .await
            .is_err()
    );
    request.message_id = "local-id".into();
    assert!(
        super::mutations::resolve_composer_media(&store, &sync, &request)
            .await
            .is_ok()
    );
}

async fn test_session(name: &str) -> (Arc<ChatStore>, Arc<Client>) {
    let (chat_store, bot) = test_bot(name).await;
    (chat_store, bot.client())
}

/// Construct a bot and its synthetic store for reloader integration tests.
async fn test_bot(name: &str) -> (Arc<ChatStore>, whatsapp_rust::bot::Bot) {
    let store = SqliteStore::open(&format!(
        "file:oxidezap-session-{name}?mode=memory&cache=shared"
    ))
    .await
    .expect("in-memory store");
    let chat_store = ChatStore::new(&store).await.expect("chat store");
    let bot = super::persistent_companion(whatsapp_rust::bot::Bot::builder())
        .with_backend(store)
        .with_inbound_durability_hook(super::ChatStoreDurabilityHook::new(chat_store.clone()))
        .build()
        .await
        .expect("offline bot");
    (chat_store, bot)
}

fn incoming(
    message: wa::Message,
    id: &str,
    ts_secs: i64,
) -> whatsapp_rust::wacore::types::events::Event {
    incoming_in(TEST_PEER, message, id, ts_secs)
}

/// One inbound message, spelled out: who it is addressed to, who wrote it,
/// and what they call themselves — which is what puts them in the address
/// book.
fn from(
    chat: &str,
    sender: &str,
    push_name: Option<&str>,
    message: wa::Message,
    id: &str,
    ts_secs: i64,
) -> whatsapp_rust::wacore::types::events::Event {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let info = MessageInfo {
        source: MessageSource {
            chat: chat.parse().expect("test JID"),
            sender: sender.parse().expect("test JID"),
            ..Default::default()
        },
        id: id.to_string().into(),
        timestamp: whatsapp_rust::wacore::time::from_secs(ts_secs).expect("test timestamp"),
        push_name: push_name.unwrap_or_default().to_string().into(),
        ..Default::default()
    };
    Event::Messages(
        MessageBatch::builder()
            .messages(Arc::from([InboundMessage::builder()
                .message(Arc::new(message))
                .info(Arc::new(info))
                .build()]))
            .origin(BatchOrigin::Live)
            .build(),
    )
}

fn incoming_in(
    chat: &str,
    message: wa::Message,
    id: &str,
    ts_secs: i64,
) -> whatsapp_rust::wacore::types::events::Event {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let info = MessageInfo {
        source: MessageSource {
            chat: chat.parse().expect("test JID"),
            sender: chat.parse().expect("test JID"),
            ..Default::default()
        },
        id: id.to_string().into(),
        timestamp: whatsapp_rust::wacore::time::from_secs(ts_secs).expect("test timestamp"),
        ..Default::default()
    };
    Event::Messages(
        MessageBatch::builder()
            .messages(Arc::from([InboundMessage::builder()
                .message(Arc::new(message))
                .info(Arc::new(info))
                .build()]))
            .origin(BatchOrigin::Live)
            .build(),
    )
}

async fn feed(chat_store: &Arc<ChatStore>, event: whatsapp_rust::wacore::types::events::Event) {
    chat_store.handler().handle_event(Arc::new(event));
    chat_store.flush().await.expect("flush");
}

fn messages_change(chat: &str) -> StoreChange {
    StoreChange::Messages {
        chat: chat.parse().expect("test JID"),
    }
}

/// Acks and receipts are message-level, and a peer answers a single send
/// with several of them; rebuilding the whole chat list for each is the
/// work this narrowing exists to skip.
#[test]
fn message_only_invalidations_narrow_the_reload() {
    let mut scope = ReloadScope::empty();
    scope.widen(Some(&messages_change("12025550143@s.whatsapp.net")));
    // The same chat named twice in one window is one chat to rebuild.
    scope.widen(Some(&messages_change("12025550143:12@s.whatsapp.net")));
    scope.widen(Some(&messages_change("120363000000000001@g.us")));

    let chats = scope.chats().expect("narrowed reload");
    assert_eq!(chats.len(), 2);
    assert!(chats.contains("12025550143@s.whatsapp.net"));
    assert!(chats.contains("120363000000000001@g.us"));
}

/// Ordering, membership and naming are resolved across the whole list, and
/// only a whole-list load may prune it.
#[test]
fn list_level_invalidations_widen_the_reload() {
    for change in [StoreChange::Chats, StoreChange::Contacts] {
        let mut scope = ReloadScope::empty();
        scope.widen(Some(&messages_change("12025550143@s.whatsapp.net")));
        scope.widen(Some(&change));
        scope.widen(Some(&messages_change("120363000000000001@g.us")));
        assert_eq!(scope.chats(), None, "{change:?} must force a full reload");
    }
}

/// The dedup remembers what the daemon published, not what an attaching
/// front end holds: an explicit ask replays the catalog even unchanged or
/// empty, while a store-driven reload publishes only a change.
#[test]
fn an_attach_replays_the_catalog_a_store_reload_would_dedup() {
    let catalog = ["lbl-work"];
    assert!(should_publish_catalog(true, Some(&catalog), &catalog));
    assert!(should_publish_catalog::<&str>(true, Some(&[]), &[]));
    assert!(should_publish_catalog(true, None, &catalog));
    assert!(!should_publish_catalog(false, Some(&catalog), &catalog));
    assert!(!should_publish_catalog::<&str>(false, None, &[]));
    assert!(should_publish_catalog(false, None, &catalog));
    assert!(should_publish_catalog(false, Some(&catalog), &[]));
}

/// A lagged receiver dropped changes it cannot name, so the reload has to
/// assume the worst of them.
#[test]
fn a_gap_in_the_window_widens_the_reload() {
    let mut scope = ReloadScope::empty();
    scope.widen(Some(&messages_change("12025550143@s.whatsapp.net")));
    scope.widen(None);
    assert_eq!(scope.chats(), None);
}

/// A pin names its chat while a list-level change in the same window widens
/// the reload to the whole list, which reads only the first page. The named
/// chats stay alongside the flag, or a quiet chat that unpinning dropped
/// past that boundary is never hydrated and stays pinned everywhere.
#[test]
fn a_widened_window_keeps_the_chats_it_named() {
    let mut scope = ReloadScope::empty();
    scope.widen(Some(&messages_change("12025550143@s.whatsapp.net")));
    scope.widen(Some(&StoreChange::Chats));
    scope.widen(Some(&messages_change("120363000000000001@g.us")));
    scope.widen(None);
    assert!(
        scope.everything(),
        "a list-level change still widens the reload"
    );
    assert_eq!(scope.chats(), None);
    assert!(
        scope.named().contains("12025550143@s.whatsapp.net"),
        "named before the widening survives it"
    );
    assert!(
        scope.named().contains("120363000000000001@g.us"),
        "named after the widening survives it too"
    );
}

#[test]
fn history_fallbacks_do_not_expose_internal_lids() {
    let lid: Jid = "111222333444555@lid".parse().expect("test LID");
    let pn: Jid = "12025550143@s.whatsapp.net".parse().expect("test PN");
    let group: Jid = "120363000000000001@g.us".parse().expect("test group");

    assert_eq!(fallback_chat_name(&lid), "Unknown contact");
    assert_eq!(fallback_chat_name(&pn), "+12025550143");
    assert_eq!(fallback_chat_name(&group), "Group name unavailable");
}

#[test]
fn alias_history_unread_deduplicates_only_matching_messages() {
    let message = |id: &str| ChatMessage {
        view_once: None,
        id: id.to_string(),
        sender: "12025550143@s.whatsapp.net".to_string(),
        sender_name: None,
        content: id.to_string(),
        timestamp: oxidezap_core::time::now_utc(),
        is_from_me: false,
        is_read: false,
        media: None,
        reactions: HashMap::new(),
        reaction_stickers: Default::default(),
        status: MessageStatus::default(),
        quoted: None,
        revoked: false,
        edited: false,
        is_text: true,
        system: None,
        poll: None,
        business: None,
        channel_server_id: None,
        views_count: None,
        starred: false,
        pinned_until_ms: None,
        contacts: Vec::new(),
        event: None,
        scheduled: None,
        album: None,
        sticker_pack: None,
        link_preview: None,
        forwarded_channel: None,
        status_background_argb: None,
        status_font: None,
        is_forwarded: false,
    };
    let mut chat = Chat::new("111222333444555@lid".to_string());
    chat.messages = vec![message("MSG-A"), message("MSG-B")];
    chat.unread_count = 2;

    merge_alias_history_messages(
        &mut chat,
        vec![message("MSG-B"), message("MSG-C"), message("MSG-D")],
        3,
    );
    assert_eq!(chat.unread_count, 4);
    assert_eq!(chat.messages.len(), 4);

    merge_alias_history_messages(
        &mut chat,
        vec![message("MSG-B"), message("MSG-C"), message("MSG-D")],
        3,
    );
    assert_eq!(chat.unread_count, 4);
}

/// A status row hydrates read or unread from the broadcast's unread
/// cursor, which counts everybody's updates at once and cannot say which
/// of them was looked at. Without the views put back, every restart
/// offered watched updates as new.
#[test]
fn watched_updates_come_back_watched() {
    let update = |id: &str, from_me: bool| ChatMessage {
        view_once: None,
        id: id.to_string(),
        sender: "12025550143@s.whatsapp.net".to_string(),
        sender_name: None,
        content: id.to_string(),
        timestamp: oxidezap_core::time::now_utc(),
        is_from_me: from_me,
        is_read: false,
        media: None,
        reactions: HashMap::new(),
        reaction_stickers: Default::default(),
        status: MessageStatus::default(),
        quoted: None,
        revoked: false,
        edited: false,
        is_text: true,
        system: None,
        poll: None,
        business: None,
        channel_server_id: None,
        views_count: None,
        starred: false,
        pinned_until_ms: None,
        contacts: Vec::new(),
        event: None,
        scheduled: None,
        album: None,
        sticker_pack: None,
        link_preview: None,
        forwarded_channel: None,
        status_background_argb: None,
        status_font: None,
        is_forwarded: false,
    };
    let mut broadcast = Chat::new(oxidezap_core::STATUS_BROADCAST_JID.to_string());
    broadcast.messages = vec![
        update("SEEN", false),
        update("NEW", false),
        update("MINE", true),
    ];
    let mut conversation = Chat::new("12025550143@s.whatsapp.net".to_string());
    conversation.messages = vec![update("SEEN", false)];

    let watched = ["SEEN".to_string(), "MINE".to_string()]
        .into_iter()
        .collect();
    let mut chats = vec![broadcast, conversation];
    apply_status_views(&mut chats, &watched);

    assert!(
        chats[0].messages[0].is_read,
        "watched update comes back watched"
    );
    assert!(!chats[0].messages[1].is_read, "one nobody opened stays new");
    assert!(
        !chats[0].messages[2].is_read,
        "our own row carries the peer's read ticks; a local view must not set them"
    );
    assert!(
        !chats[1].messages[0].is_read,
        "a conversation is not the broadcast, whatever ids collide"
    );
}

#[test]
fn participant_keyed_read_ranges_include_incoming_participants() {
    let group: Jid = "120363000000000001@g.us".parse().expect("test group");
    let boundary: ReadBoundary = (
        1_700_000_000,
        vec![
            (
                "incoming".to_string(),
                false,
                Some("12025550143@s.whatsapp.net".to_string()),
            ),
            ("outgoing".to_string(), true, None),
        ],
    );

    let range = read_message_range(&group, boundary);
    let incoming = range.messages[0].key.as_option().expect("incoming key");
    let outgoing = range.messages[1].key.as_option().expect("outgoing key");

    assert_eq!(
        incoming.participant.as_deref(),
        Some("12025550143@s.whatsapp.net")
    );
    assert_eq!(outgoing.participant, None);

    let status: Jid = "status@broadcast".parse().expect("test status");
    let boundary = (
        1_700_000_000,
        vec![(
            "status".to_string(),
            false,
            Some("12025550144@s.whatsapp.net".to_string()),
        )],
    );
    let range = read_message_range(&status, boundary);
    assert_eq!(
        range.messages[0]
            .key
            .as_option()
            .expect("status key")
            .participant
            .as_deref(),
        Some("12025550144@s.whatsapp.net")
    );
}

/// A narrowed load is about the chats somebody named, and the page it
/// starts from is the hundred most recently active ones. A chat past that
/// window was filtered down to nothing — and a load with nothing in it
/// publishes nothing, so the invalidation that asked for it was spent in
/// silence and every front end stayed on rows that had changed.
#[tokio::test]
async fn a_scoped_load_finds_a_chat_the_page_left_out() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let (chat_store, client) = test_session("scoped-load-beyond-the-page").await;
    // The target is the oldest, so the hundred newer ones fill the page
    // ahead of it. One batch, because a hundred flushes is a hundred
    // transactions for a fact this test states once.
    let target = "559900000000@s.whatsapp.net";
    let mut batch = Vec::new();
    for (index, jid) in std::iter::once(target.to_string())
        .chain((1..=100).map(|n| format!("55990000{n:04}@s.whatsapp.net")))
        .enumerate()
    {
        let sender: Jid = jid.parse().expect("test JID");
        batch.push(
            InboundMessage::builder()
                .message(Arc::new(wa::Message::text("oi")))
                .info(Arc::new(MessageInfo {
                    source: MessageSource {
                        chat: sender.clone(),
                        sender,
                        ..Default::default()
                    },
                    id: format!("MSG-{index}").into(),
                    // Ascending, so the target's is the oldest.
                    timestamp: whatsapp_rust::wacore::time::from_secs(1_700_000_000 + index as i64)
                        .expect("test timestamp"),
                    ..Default::default()
                }))
                .build(),
        );
    }
    feed(
        &chat_store,
        Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from(batch))
                .origin(BatchOrigin::Live)
                .build(),
        ),
    )
    .await;

    let only = std::collections::HashSet::from([target.to_string()]);
    let LoadedHistory {
        chats,
        complete,
        next,
    } = WhatsAppClient::load_history_scoped(&chat_store, &client, Some(&only), &book())
        .await
        .expect("history loads");
    assert!(
        next.is_none(),
        "a narrowed load is not a position in the list"
    );

    assert!(!complete, "a narrowed load is never the whole list");
    assert_eq!(
        chats
            .iter()
            .map(|chat| chat.jid.as_str())
            .collect::<Vec<_>>(),
        vec![target],
        "the chat it was asked about, page or no page"
    );
    assert_eq!(chats[0].messages.len(), 1);
}

/// The window above, coalesced: the pin's named invalidation lands in the
/// same batch as a list-level change, so the reload widens to the whole
/// list — which reads only the first page. The named chat rides along
/// anyway, looked up by JID past the boundary.
#[tokio::test]
async fn a_coalesced_reload_still_hydrates_the_named_chat() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let (chat_store, client) = test_session("coalesced-load-keeps-named").await;
    let target = "559900000000@s.whatsapp.net";
    let mut batch = Vec::new();
    for (index, jid) in std::iter::once(target.to_string())
        .chain((1..=100).map(|n| format!("55990000{n:04}@s.whatsapp.net")))
        .enumerate()
    {
        let sender: Jid = jid.parse().expect("test JID");
        batch.push(
            InboundMessage::builder()
                .message(Arc::new(wa::Message::text("oi")))
                .info(Arc::new(MessageInfo {
                    source: MessageSource {
                        chat: sender.clone(),
                        sender,
                        ..Default::default()
                    },
                    id: format!("MSG-{index}").into(),
                    timestamp: whatsapp_rust::wacore::time::from_secs(1_700_000_000 + index as i64)
                        .expect("test timestamp"),
                    ..Default::default()
                }))
                .build(),
        );
    }
    feed(
        &chat_store,
        Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from(batch))
                .origin(BatchOrigin::Live)
                .build(),
        ),
    )
    .await;

    // The page alone never reaches the oldest chat: without the named
    // lookup this test has nothing to prove.
    let page = WhatsAppClient::load_history(&chat_store, &client, &book())
        .await
        .expect("history loads");
    assert!(
        page.chats.iter().all(|chat| chat.jid != target),
        "the first page leaves the quiet chat out"
    );

    let mut scope = ReloadScope::empty();
    scope.widen(Some(&messages_change(target)));
    scope.widen(Some(&StoreChange::Chats));
    assert!(scope.everything(), "the window widened");

    let loaded = WhatsAppClient::load_history_for_scope(
        &chat_store,
        &client,
        &scope,
        &book(),
        WhatsAppClient::HISTORY_CHAT_LIMIT as usize,
        50,
    )
    .await
    .expect("history loads");
    assert!(
        loaded.chats.iter().any(|chat| chat.jid == target),
        "the named chat rides along with the whole list"
    );
}

/// A pin on an archived chat must not resurrect it in the main list. The
/// scoped page excludes archived rows, but the point-lookup fallback fetched
/// them anyway — publishing a row `Chat` has no archived flag to reject, so
/// the daemon and the GUI upserted it beside the chats it belongs with.
#[tokio::test]
async fn a_scoped_load_skips_an_archived_chat() {
    use whatsapp_rust::wacore::types::events::Event;

    let (chat_store, client) = test_session("scoped-load-archived").await;
    let peer = "559900000007@s.whatsapp.net";
    feed(
        &chat_store,
        incoming_in(peer, wa::Message::text("oi"), "MSG-ARC", 1_700_000_000),
    )
    .await;
    feed(
        &chat_store,
        Event::ArchiveUpdate(
            whatsapp_rust::wacore::types::events::ArchiveUpdate::builder()
                .jid(peer.parse().expect("test JID"))
                .timestamp(
                    whatsapp_rust::wacore::time::from_secs(1_700_000_050).expect("test timestamp"),
                )
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ArchiveChatAction =
                        Default::default();
                    constructed.archived = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;

    let main = WhatsAppClient::load_history(&chat_store, &client, &book())
        .await
        .expect("history loads");
    assert!(
        main.chats.iter().all(|chat| chat.jid != peer),
        "archived rows are not in the main list"
    );

    let only = std::collections::HashSet::from([peer.to_string()]);
    let loaded = WhatsAppClient::load_history_scoped(&chat_store, &client, Some(&only), &book())
        .await
        .expect("history loads");
    assert!(
        loaded.chats.iter().all(|chat| chat.jid != peer),
        "a scoped pin answer leaves an archived chat out"
    );

    let archived_entries = chat_store
        .chats(true, 10)
        .await
        .expect("include-archived page loads");
    let archived =
        WhatsAppClient::hydrate_entries(&chat_store, &client, &book(), archived_entries, |_| 8)
            .await
            .expect("archived rows hydrate");
    let restored = archived
        .iter()
        .find(|chat| chat.jid == peer)
        .expect("archived chat is discoverable in its explicit list");
    assert!(restored.archived, "archive state survives hydration");
}

#[tokio::test]
async fn history_hydration_carries_persisted_group_hierarchy_to_core_chat() {
    let (chat_store, client) = test_session("group-hierarchy-hydration").await;
    let hierarchy = oxidezap_core::GroupHierarchy::Subgroup {
        parent_jid: "120363000000000009@g.us".into(),
        kind: oxidezap_core::SubgroupKind::General,
    };
    let entry = ChatEntry {
        jid: "120363000000000001@g.us".parse().expect("group JID"),
        name: Some("General".into()),
        last_message_at: None,
        last_message_preview: None,
        last_message_kind: None,
        unread_count: 0,
        pinned_at: None,
        muted_until: None,
        archived: false,
        ephemeral_expiration: None,
        group_hierarchy: Some(hierarchy.clone()),
        group_hierarchy_json: None,
        channel_info: None,
        is_saved_contact: false,
        is_favorite: false,
        label_ids: Vec::new(),
        pinned_messages: Vec::new(),
    };

    let chats = WhatsAppClient::hydrate_entries(&chat_store, &client, &book(), vec![entry], |_| 0)
        .await
        .expect("history hydrates");
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].group_hierarchy, Some(hierarchy));
}

#[tokio::test]
async fn alias_hydration_is_archived_only_when_both_rows_are_archived() {
    let (chat_store, client) = test_session("archive-aliases").await;
    let pn = "559900000008@s.whatsapp.net";
    let lid = "111000011118888@lid";
    client
        .add_lid_pn_mapping(
            "111000011118888",
            "559900000008",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .expect("synthetic alias mapping");

    let entry = |jid: &str, archived: bool| ChatEntry {
        jid: jid.parse().expect("test JID"),
        name: None,
        last_message_at: None,
        last_message_preview: None,
        last_message_kind: None,
        unread_count: 0,
        pinned_at: None,
        muted_until: None,
        archived,
        ephemeral_expiration: None,
        group_hierarchy: None,
        group_hierarchy_json: None,
        channel_info: None,
        is_saved_contact: false,
        is_favorite: false,
        label_ids: Vec::new(),
        pinned_messages: Vec::new(),
    };
    for (first, second, expected) in [
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let chats = WhatsAppClient::hydrate_entries(
            &chat_store,
            &client,
            &book(),
            vec![entry(pn, first), entry(lid, second)],
            |_| 0,
        )
        .await
        .expect("alias rows hydrate");
        assert_eq!(chats.len(), 1, "PN/LID must merge");
        assert_eq!(chats[0].jid, lid);
        assert_eq!(
            chats[0].archived, expected,
            "first={first}, second={second}"
        );
    }
}

/// App-state contact rows carry the missing bridge between a PN-keyed address
/// book entry and a LID-keyed conversation. The protocol library deliberately
/// leaves those pairs to the embedder; ignoring them makes a saved contact
/// remain "Unknown contact" even after the update has supplied both aliases.
#[tokio::test]
async fn a_contact_update_repairs_an_already_seen_lid_chat() {
    use whatsapp_rust::wacore::types::events::ContactUpdate;

    let (chat_store, client) = test_session("contact-update-lid-mapping").await;
    let lid = "111000011119999@lid";
    let pn = "559900000099@s.whatsapp.net";
    let group = "120363000000000099@g.us";
    feed(
        &chat_store,
        incoming_in(lid, wa::Message::text("oi"), "MSG-LID", 1_700_000_000),
    )
    .await;
    feed(
        &chat_store,
        from(
            group,
            pn,
            None,
            wa::Message::text("same group message"),
            "MSG-GROUP-ALIAS",
            1_700_000_010,
        ),
    )
    .await;
    feed(
        &chat_store,
        from(
            group,
            lid,
            None,
            wa::Message::text("same group message"),
            "MSG-GROUP-ALIAS",
            1_700_000_020,
        ),
    )
    .await;
    assert_eq!(
        chat_store
            .messages(&group.parse::<Jid>().unwrap(), None, 20)
            .await
            .unwrap()
            .iter()
            .filter(|message| message.id == "MSG-GROUP-ALIAS")
            .count(),
        2
    );

    let names = Arc::new(book_with(&chat_store));
    let before = WhatsAppClient::load_history(&chat_store, &client, &names)
        .await
        .expect("history loads before the contact pair");
    assert_eq!(
        before
            .chats
            .iter()
            .find(|chat| chat.jid == lid)
            .unwrap()
            .name,
        "Unknown contact"
    );

    let update = Event::ContactUpdate(
        ContactUpdate::builder()
            .jid(pn.parse().expect("test PN"))
            .timestamp(
                whatsapp_rust::wacore::time::from_secs(1_700_000_100).expect("test timestamp"),
            )
            .action(Box::new({
                let mut constructed: wa::sync_action_value::ContactAction = Default::default();
                constructed.full_name = Some("Bia".to_string());
                constructed.lid_jid = Some(lid.to_string());
                constructed
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build(),
    );
    feed(&chat_store, update.clone()).await;
    let (identity_events, identity_incoming, _identity_stats) =
        super::interested_unbounded_channel(super::IDENTITY_EVENT_KINDS);
    let (_session_over, stopping) = tokio::sync::watch::channel(());
    WhatsAppClient::spawn_contact_identity_learner(
        client.clone(),
        identity_incoming,
        chat_store.clone(),
        names.clone(),
        Arc::new(tokio::sync::Notify::new()),
        stopping,
    );
    use whatsapp_rust::wacore::types::events::EventHandler;
    identity_events.handle_event(Arc::new(update));
    let learned = crate::exec::with_timeout(
        async {
            loop {
                if client
                    .get_lid_pn_entry(&lid.parse().expect("test LID"))
                    .await
                    .expect("mapping lookup")
                    .is_some()
                {
                    break;
                }
                crate::exec::sleep(std::time::Duration::from_millis(1)).await;
            }
        },
        std::time::Duration::from_secs(2),
    )
    .await;
    assert!(learned.is_some(), "the identity worker drains the update");
    let (group_messages, group_chat) = crate::exec::with_timeout(
        async {
            loop {
                // The in-memory LID cache becomes visible before its mapping
                // transaction and queued reconciliation finish. Flush may win
                // that race, so wait for the durable unread repair as well.
                chat_store
                    .flush()
                    .await
                    .expect("identity reconciliation flushes");
                let group_messages = chat_store
                    .messages(&group.parse::<Jid>().unwrap(), None, 20)
                    .await
                    .unwrap();
                let group_chat = chat_store
                    .chat(&group.parse::<Jid>().unwrap())
                    .await
                    .unwrap()
                    .unwrap();
                if group_messages
                    .iter()
                    .filter(|message| message.id == "MSG-GROUP-ALIAS")
                    .count()
                    == 1
                    && group_chat.unread_count == 1
                {
                    break (group_messages, group_chat);
                }
                crate::exec::sleep(std::time::Duration::from_millis(1)).await;
            }
        },
        std::time::Duration::from_secs(2),
    )
    .await
    .expect("mapping reconciliation completes");
    assert_eq!(
        group_messages
            .iter()
            .filter(|message| message.id == "MSG-GROUP-ALIAS")
            .count(),
        1,
        "learning a contact alias repairs already stored group copies"
    );
    assert_eq!(group_chat.unread_count, 1);

    let after = WhatsAppClient::load_history(&chat_store, &client, &names)
        .await
        .expect("history loads after the contact pair");
    assert_eq!(after.chats.len(), 2);
    let lid_chat = after.chats.iter().find(|chat| chat.jid == lid).unwrap();
    assert_eq!(lid_chat.name, "Bia");
}

/// A cursor is this crate's to write and to read, and the only thing that
/// makes that safe is that the two agree.
#[test]
fn a_message_cursor_survives_the_round_trip() {
    let mut row = oxidezap_chat_store::StoredMessage {
        group_membership: None,
        chat_jid: "5599000000001@s.whatsapp.net".parse().unwrap(),
        id: "3EB0".to_string(),
        sender_jid: "5599000000001@s.whatsapp.net".parse().unwrap(),
        from_me: false,
        timestamp: oxidezap_core::time::from_sdk(
            wacore::Timestamp::from_millis(1_700_000_000_123).unwrap(),
        ),
        kind: oxidezap_chat_store::MessageKind::Text,
        text: Some("olá".to_string()),
        message: None,
        status: oxidezap_chat_store::MessageStatus::Delivered,
        revoked: false,
        local_revoke_placeholder: false,
        received_as_shared_history: false,
        unread_backfill: false,
        edited_at: None,
        starred: false,
        seq: 4242,
        channel_server_id: None,
        views_count: None,
        pinned_until_ms: None,
        scheduled_at_ms: None,
    };
    let token = message_cursor(&row);
    assert_eq!(token, "m1:1700000000123:4242");
    let cursor = parse_message_cursor(&token).expect("reads back");
    assert_eq!(cursor.timestamp_ms, 1_700_000_000_123);
    assert_eq!(cursor.seq, 4242);

    // A page boundary inside a same-second run is exactly what the seq is
    // for: two rows with one timestamp are two positions.
    row.seq = 4243;
    assert_ne!(message_cursor(&row), token);

    assert!(
        parse_message_cursor("c1:-:1:a@s.whatsapp.net").is_none(),
        "not this list's"
    );
    assert!(parse_message_cursor("m1:notanumber:1").is_none());
    assert!(parse_message_cursor("").is_none());
}

#[test]
fn stored_edit_state_reaches_own_and_peer_bubbles_in_direct_and_group_chats() {
    use super::convert::stored_to_chat_message;

    const PEER: &str = "559900000001@s.whatsapp.net";
    const GROUP: &str = "120363000000000001@g.us";
    let timestamp =
        oxidezap_core::time::from_sdk(wacore::Timestamp::from_millis(1_700_000_000_000).unwrap());
    for chat_jid in [PEER, GROUP] {
        for from_me in [false, true] {
            let stored = oxidezap_chat_store::StoredMessage {
                group_membership: None,
                chat_jid: chat_jid.parse().unwrap(),
                id: format!("EDITED-{from_me}"),
                sender_jid: PEER.parse().unwrap(),
                from_me,
                timestamp,
                kind: oxidezap_chat_store::MessageKind::Text,
                text: Some("corrected".into()),
                message: None,
                status: oxidezap_chat_store::MessageStatus::Delivered,
                starred: false,
                edited_at: Some(timestamp),
                revoked: false,
                local_revoke_placeholder: false,
                received_as_shared_history: false,
                unread_backfill: false,
                seq: 1,
                channel_server_id: None,
                views_count: None,
                pinned_until_ms: None,
                scheduled_at_ms: None,
            };
            let mut plain = stored.clone();
            plain.edited_at = None;
            let edited = stored_to_chat_message(stored);
            assert!(edited.edited, "{chat_jid} from_me={from_me}");
            assert_eq!(edited.is_from_me, from_me);
            assert!(!stored_to_chat_message(plain).edited);
        }
    }
}

/// The address goes last and is not split on: a device JID carries a
/// colon of its own, and a cursor that lost the tail of one would page
/// A load that stopped at its limit knows where it stopped, and saying so
/// is what stops a window's first "load more" from being the page it was
/// just handed: the attach load left no cursor, so the only way to obtain
/// one was to ask for those hundred rows all over again.
#[tokio::test]
async fn a_truncated_load_says_where_the_list_continues() {
    let (chat_store, client) = test_session("history-cursor").await;
    let rows = WhatsAppClient::HISTORY_CHAT_LIMIT + 5;
    for n in 0..rows {
        let chat = format!("5599{n:09}@s.whatsapp.net");
        chat_store.handler().handle_event(Arc::new(incoming_in(
            &chat,
            wa::Message::text("olá"),
            &format!("MSG-{n:04}"),
            1_700_000_000 + n,
        )));
    }
    chat_store.flush().await.expect("flush");

    let LoadedHistory {
        chats,
        complete,
        next,
    } = WhatsAppClient::load_history(&chat_store, &client, &book())
        .await
        .expect("history loads");
    assert!(!complete, "more chats than the load carries");
    let token = next.expect("a load that stopped at its limit stopped somewhere");

    // What continues from there is rows this load did not carry, which is
    // the whole point: the page after a load is not the load.
    let after = parse_chat_cursor(&token).expect("this crate reads its own token");
    let page = chat_store
        .chats_page(
            oxidezap_chat_store::ChatArchiveFilter::Unarchived,
            Some(after),
            5,
        )
        .await
        .expect("a page after the load");
    assert!(!page.is_empty(), "there is more behind a truncated load");
    let carried: std::collections::HashSet<String> =
        chats.iter().map(|chat| chat.jid.clone()).collect();
    for entry in &page {
        assert!(
            !carried.contains(&entry.jid.to_string()),
            "{} was in the load and in the page after it",
            entry.jid
        );
    }
}

/// from a chat that does not exist.
#[test]
fn a_chat_cursor_keeps_an_address_with_a_colon_in_it() {
    let entry = ChatEntry {
        jid: "5599000000001:57@s.whatsapp.net".parse().unwrap(),
        name: None,
        last_message_at: Some(oxidezap_core::time::from_sdk(
            wacore::Timestamp::from_millis(1_700_000_000_123).unwrap(),
        )),
        last_message_preview: None,
        last_message_kind: None,
        unread_count: 0,
        pinned_at: Some(oxidezap_core::time::from_sdk(
            wacore::Timestamp::from_millis(1_699_999_999_000).unwrap(),
        )),
        muted_until: None,
        archived: false,
        ephemeral_expiration: None,
        group_hierarchy: None,
        group_hierarchy_json: None,
        channel_info: None,
        is_saved_contact: false,
        is_favorite: false,
        label_ids: Vec::new(),
        pinned_messages: Vec::new(),
    };
    let token = chat_cursor(&entry);
    assert_eq!(
        token,
        "c1:1699999999000:1700000000123:5599000000001:57@s.whatsapp.net"
    );
    let cursor = parse_chat_cursor(&token).expect("reads back");
    assert_eq!(cursor.pinned_at_ms, Some(1_699_999_999_000));
    assert_eq!(cursor.last_message_ts, 1_700_000_000_123);
    assert_eq!(cursor.jid, "5599000000001:57@s.whatsapp.net");

    // The unpinned run, which is where most of the list lives.
    let plain =
        parse_chat_cursor("c1:-:1700000000123:5599000000001@s.whatsapp.net").expect("reads back");
    assert_eq!(plain.pinned_at_ms, None);
    assert_eq!(plain.jid, "5599000000001@s.whatsapp.net");
}

#[test]
fn an_unreadable_pin_does_not_read_back_as_unpinned() {
    assert!(parse_chat_cursor("c1:xx:1700000000123:5599000000001@s.whatsapp.net").is_none());
    assert!(parse_chat_cursor("c1::1700000000123:5599000000001@s.whatsapp.net").is_none());
}

// ---------------------------------------------------------------------------
// The session's own lifecycle: what a caller can observe while it comes up,
// and what is left of it once it has gone.
// ---------------------------------------------------------------------------

/// A send that arrives before the session is up still reaches the front end.
///
/// The optimistic bubble is already drawn and carries its local id; nothing
/// else will ever fail it, so a session that answers such a send with silence
/// leaves it pending for the life of the window. This is the whole reason the
/// event channel exists from construction rather than from `start`: the sender
/// it used to be filled into was `None` until the session task got there.
#[tokio::test]
async fn a_send_before_the_session_is_up_still_fails_its_bubble() {
    let mut client = WhatsAppClient::new().expect("an executor");
    let mut events = client.take_events().expect("the event stream");

    client
        .send_message(TEST_PEER, "oi", "local-1".to_string(), None)
        .await
        .expect("the send task runs");

    match events.try_recv() {
        Ok(oxidezap_core::UiEvent::SendFailed { message_id, .. }) => {
            assert_eq!(message_id, "local-1");
        }
        other => panic!("the bubble was left pending: {other:?}"),
    }
    // The executor owns a runtime, and tokio refuses to drop one from inside
    // an async context; letting go is the platform's answer to that.
    crate::exec::let_go(client).await;
}

/// The event stream is handed out once. It used to be a `bool` beside four
/// handles; now the receiver is the token, so "already started" cannot
/// disagree with whether anybody is listening.
#[tokio::test]
async fn the_event_stream_is_handed_out_once() {
    let mut client = WhatsAppClient::new().expect("an executor");
    assert!(client.take_events().is_some());
    assert!(client.take_events().is_none());
    crate::exec::let_go(client).await;
}

/// Nothing a caller can observe is ever half a session.
///
/// The four handles this replaced were published one at a time, so throughout
/// a cold start a caller could hold a chat store with no address book to name
/// people from, or — from the other end, at teardown — a live client with no
/// store recording what it sent.
///
/// Sampled at every await the opening does, rather than from a racing task: a
/// gap of one yield is exactly what a race misses half the time, and every
/// caller in this crate reaches the session across such a yield. So the
/// opening future is driven poll by poll and the slot read between polls —
/// which observes the whole of it, deterministically.
#[tokio::test]
async fn a_session_is_never_observed_half_open() {
    use std::future::Future;
    use std::task::Poll;

    let (ui_tx, _ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let session: super::SessionSlot = Arc::new(super::Mutex::new(None));

    let stores = StoreRegistry::new("file:oxidezap-session-half-open?mode=memory&cache=shared");
    let opening = WhatsAppClient::open_session(
        &stores,
        oxidezap_core::AccountId::LEGACY,
        &ui_tx,
        &session,
        super::chat_names::ChatNameResolveSignal::new(),
    );
    let mut opening = std::pin::pin!(opening);
    let mut polls = 0_u32;
    let observed = std::future::poll_fn(|cx| {
        let result = opening.as_mut().poll(cx);
        if result.is_pending() {
            let Poll::Ready(seen) = std::pin::pin!(super::parts_visible(&session)).poll(cx) else {
                panic!("opening yielded while holding the session lock");
            };
            assert!(
                seen == [true; 3] || seen == [false; 3],
                "half a session was visible after {polls} polls: {seen:?}"
            );
            polls += 1;
        }
        result
    });
    let opened = crate::exec::with_timeout(observed, std::time::Duration::from_secs(30))
        .await
        .expect("the session never finished opening");

    assert!(opened.is_some(), "the session opens offline");
    assert!(polls > 0, "the opening was observed while it ran");
    assert_eq!(super::parts_visible(&session).await, [true; 3]);
}

/// Letting go of the session takes the client with the store.
///
/// The teardown used to take only the chat store, leaving the client handle
/// live: a send racing it went out on a wire nothing was recording any more,
/// and the `Arc<Client>` — and the pool under it — outlived the wipe that
/// followed on the "clear data and pair again" path.
#[tokio::test]
async fn closing_takes_the_client_away_with_the_store() {
    let (ui_tx, _ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let session: super::SessionSlot = Arc::new(super::Mutex::new(None));
    let stores = StoreRegistry::new("file:oxidezap-session-close?mode=memory&cache=shared");
    WhatsAppClient::open_session(
        &stores,
        oxidezap_core::AccountId::LEGACY,
        &ui_tx,
        &session,
        super::chat_names::ChatNameResolveSignal::new(),
    )
    .await
    .expect("the session opens offline");
    assert_eq!(super::parts_visible(&session).await, [true; 3]);

    // What `drain_chat_store` does: the whole session, in one take.
    let taken = session.lock().await.take();
    assert!(taken.is_some(), "the session was published");
    assert_eq!(
        super::parts_visible(&session).await,
        [false; 3],
        "nothing is left for a racing send to use"
    );
}

/// A per-device `<reject>` must not end our side of the call: `busy` is in
/// another call and `enc` could not decrypt the offer, and neither speaks
/// for the callee. Only a decision — any other reason, or none — hangs up.
#[test]
fn only_a_decision_reject_ends_our_side_of_the_call() {
    assert!(!super::WhatsAppClient::reject_ends_call(Some("busy")));
    assert!(!super::WhatsAppClient::reject_ends_call(Some("enc")));
    assert!(super::WhatsAppClient::reject_ends_call(None));
    assert!(super::WhatsAppClient::reject_ends_call(Some("declined")));
}

/// A plain `request()` must carry the full-pass bit.
#[tokio::test]
async fn a_plain_request_carries_a_full_pass() {
    let signal = super::AvatarResolveSignal::new();
    signal.request();
    let taken = signal.next().await;
    assert!(taken.full, "a bare request is a full pass");
    assert!(!taken.reset, "nothing asked to forget");
    assert!(taken.demands.is_empty());
}

/// The asks coalesce: what is outstanding between two passes is one pass.
#[tokio::test]
async fn asks_coalesce_into_one_pass() {
    let signal = super::AvatarResolveSignal::new();
    signal.request();
    signal.request();
    signal.request_named(["a@s.whatsapp.net".to_string()]);
    signal.request_named(["b@s.whatsapp.net".to_string()]);
    signal.reset();

    let taken = signal.next().await;
    assert!(taken.full);
    assert!(taken.reset);
    let mut jids: Vec<String> = taken.demands.into_iter().map(|d| d.jid).collect();
    jids.sort();
    assert_eq!(jids, ["a@s.whatsapp.net", "b@s.whatsapp.net"]);

    // Nothing is left over: a second take would block, so take it out of band.
    let next = tokio::time::timeout(std::time::Duration::from_millis(50), signal.next()).await;
    assert!(next.is_err(), "a coalesced ask is taken once");
}

/// A new connection is a new generation, without an eager full pass over all chats.
#[tokio::test]
async fn a_new_connection_advances_the_generation_without_eager_full_pass() {
    let signal = super::AvatarResolveSignal::new();
    let before = signal.next_generation_for_test();
    signal.new_connection();
    assert_eq!(
        signal.next_generation_for_test(),
        before + 1,
        "generation is bumped on new connection"
    );

    // It does not eagerly queue a pass:
    let next = tokio::time::timeout(std::time::Duration::from_millis(50), signal.next()).await;
    assert!(
        next.is_err(),
        "new connection does not eagerly queue a pass"
    );

    // When demand arrives, it executes under the new generation:
    signal.ensure([oxidezap_core::AvatarDemand {
        jid: "a@s.whatsapp.net".to_string(),
        known_picture_id: None,
        cache_key: None,
        need_bytes: true,
        cache_miss: false,
    }]);
    let taken = signal.next().await;
    assert_eq!(taken.generation, before + 1);
    assert!(!taken.full);
    assert_eq!(taken.demands.len(), 1);
}

/// Ensure coalesces demands by JID and upgrades need_bytes from false to true.
#[tokio::test]
async fn ensure_coalesces_demands_and_upgrades_need_bytes() {
    let signal = super::AvatarResolveSignal::new();
    signal.ensure([
        oxidezap_core::AvatarDemand {
            jid: "a@s.whatsapp.net".to_string(),
            known_picture_id: Some("pic-1".to_string()),
            cache_key: Some("a-1".to_string()),
            need_bytes: false,
            cache_miss: false,
        },
        oxidezap_core::AvatarDemand {
            jid: "b@s.whatsapp.net".to_string(),
            known_picture_id: None,
            cache_key: None,
            need_bytes: false,
            cache_miss: false,
        },
    ]);

    // Second demand upgrades a@s.whatsapp.net to need_bytes = true
    signal.ensure([oxidezap_core::AvatarDemand {
        jid: "a@s.whatsapp.net".to_string(),
        known_picture_id: None,
        cache_key: None,
        need_bytes: true,
        cache_miss: true,
    }]);

    let taken = signal.next().await;
    assert_eq!(taken.demands.len(), 2);
    let mut demands = taken.demands;
    demands.sort_by(|x, y| x.jid.cmp(&y.jid));

    assert_eq!(demands[0].jid, "a@s.whatsapp.net");
    assert!(demands[0].need_bytes, "upgraded to need_bytes = true");
    assert!(demands[0].cache_miss, "preserved the explicit cache miss");
    assert_eq!(
        demands[0].known_picture_id, None,
        "cleared known_picture_id"
    );

    assert_eq!(demands[1].jid, "b@s.whatsapp.net");
    assert!(!demands[1].need_bytes);
}

#[tokio::test]
async fn phone_read_live_replay_does_not_notify_but_new_message_does() {
    let (chat_store, client) = test_session("read-replay-notification").await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    feed(
        &chat_store,
        incoming_in(
            TEST_GROUP,
            wa::Message::text("old"),
            "PHONE-READ",
            1_700_000_100,
        ),
    )
    .await;
    feed(
        &chat_store,
        Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(TEST_GROUP.parse().unwrap())
                .timestamp(wacore::time::from_secs(1_700_000_110).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    for (id, timestamp, expected_read) in [
        ("PHONE-READ", 1_700_000_100, true),
        ("NEW-UNREAD", 1_700_000_200, false),
    ] {
        let message = wa::Message::text("text");
        feed(
            &chat_store,
            incoming_in(TEST_GROUP, message.clone(), id, timestamp),
        )
        .await;
        WhatsAppClient::handle_inbound_message(
            &message,
            &live_info(TEST_GROUP, TEST_PEER, Some("Example"), id, timestamp),
            &client,
            &ui_tx,
            &book_with(&chat_store),
            true,
        )
        .await;
        let Ok(oxidezap_core::UiEvent::MessageReceived {
            message,
            notification_allowed,
            ..
        }) = ui_rx.try_recv()
        else {
            panic!("missing message event")
        };
        assert_eq!(message.is_read, expected_read);
        assert_eq!(notification_allowed, !expected_read);
    }
}

#[tokio::test]
async fn inline_scheduled_projection_is_pending_only_with_the_matching_key() {
    use wacore::scheduled::{ScheduledMessageMetadata, ScheduledRevealKey};
    use wacore::types::events::{BatchOrigin, InboundMessage, MessageBatch};
    // Same synthetic envelope as the store's scheduled delivery tests.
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

    let (store, client) = test_session("inline-scheduled").await;
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    for key in ["different", "vector-key"] {
        let mut info = live_info(TEST_PEER, TEST_PEER, None, key, 1_700_000_100);
        info.source.is_from_me = true;
        info.meta_info.get_or_insert_default().scheduled =
            Some(Box::new(ScheduledMessageMetadata::new(
                key,
                1_700_000_200,
                ScheduledRevealKey::from_bytes(std::array::from_fn(|i| i as u8)),
            )));
        let inbound = InboundMessage::builder()
            .info(Arc::new(info))
            .message(Arc::new(envelope()))
            .build();
        store
            .commit_inbound_batch(std::slice::from_ref(&inbound))
            .await
            .unwrap();
        let batch = MessageBatch::builder()
            .messages(Arc::from([inbound]))
            .origin(BatchOrigin::Live)
            .hook_committed(true)
            .build();
        WhatsAppClient::handle_event(
            Arc::new(Event::Messages(batch)),
            client.clone(),
            tx.clone(),
            CallRegistry::default(),
            Arc::new(book_with(&store)),
            None,
            None,
            None,
            0,
        )
        .await;
        if key == "different" {
            assert!(rx.try_recv().is_err());
        }
    }
    let Ok(oxidezap_core::UiEvent::MessageReceived {
        message,
        notification_allowed,
        ..
    }) = rx.try_recv()
    else {
        panic!("missing pending scheduled message");
    };
    assert_eq!(message.content, "hey");
    assert!(message.is_from_me);
    assert!(!message.is_text, "pending is not a posted text");
    let scheduled = message.scheduled.as_ref().expect("pending metadata");
    assert_eq!(scheduled.reveal_key_id.as_deref(), Some("vector-key"));
    assert_eq!(scheduled.scheduled_at_ms, Some(1_700_000_200_000));
    assert_eq!(message.preview_text(), "Scheduled message");
    assert!(!notification_allowed);
}

#[tokio::test]
async fn offline_replays_keep_phone_read_flags_without_alerting() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, InboundMessage, MessageBatch};
    let (chat_store, client) = test_session("offline-read-replay").await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    feed(
        &chat_store,
        incoming_in(
            TEST_GROUP,
            wa::Message::text("old"),
            "PHONE-READ",
            1_700_000_100,
        ),
    )
    .await;
    feed(
        &chat_store,
        Event::MarkChatAsReadUpdate(
            wacore::types::events::MarkChatAsReadUpdate::builder()
                .jid(TEST_GROUP.parse().unwrap())
                .timestamp(wacore::time::from_secs(1_700_000_110).unwrap())
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::MarkChatAsReadAction =
                        Default::default();
                    constructed.read = Some(true);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    let messages =
        [("PHONE-READ", 1_700_000_100), ("NEW-UNREAD", 1_700_000_200)].map(|(id, ts)| {
            InboundMessage::builder()
                .message(Arc::new(wa::Message::text("text")))
                .info(Arc::new(live_info(
                    TEST_GROUP,
                    TEST_PEER,
                    Some("Example"),
                    id,
                    ts,
                )))
                .build()
        });
    WhatsAppClient::handle_event(
        Arc::new(Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from(messages))
                .origin(BatchOrigin::OfflineDrain)
                .build(),
        )),
        client,
        ui_tx,
        CallRegistry::default(),
        Arc::new(book_with(&chat_store)),
        None,
        None,
        None,
        0,
    )
    .await;
    for expected_read in [true, false] {
        let Ok(oxidezap_core::UiEvent::MessageReceived {
            message,
            notification_allowed,
            ..
        }) = ui_rx.try_recv()
        else {
            panic!("missing offline message event");
        };
        assert_eq!(message.is_read, expected_read);
        assert!(!notification_allowed);
    }
}

#[tokio::test]
async fn live_and_reloaded_shared_contacts_show_the_same_details() {
    use whatsapp_rust::waproto::protobuf::MessageField;
    let (store, client) = test_session("shared-contact-details").await;
    let proto = {
        let mut constructed: wa::Message = Default::default();
        constructed.contact_message = MessageField::some({
            let mut constructed: wa::message::ContactMessage = Default::default();
            constructed.display_name = Some("Example Alpha".into());
            constructed.vcard = Some("FN:Example Alpha\nTEL:+55 99 0000-0001".into());
            constructed
        });
        constructed
    };
    feed(
        &store,
        from(
            TEST_GROUP,
            TEST_PEER,
            Some("Example"),
            proto.clone(),
            "SHARED-CARD",
            1_700_000_000,
        ),
    )
    .await;
    let (ui_tx, mut ui_rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let info = live_info(
        TEST_GROUP,
        TEST_PEER,
        Some("Example"),
        "SHARED-CARD",
        1_700_000_000,
    );
    WhatsAppClient::handle_inbound_message(
        &proto,
        &info,
        &client,
        &ui_tx,
        &book_with(&store),
        false,
    )
    .await;
    let oxidezap_core::UiEvent::MessageReceived { message, .. } = ui_rx.recv().await.unwrap()
    else {
        panic!("contact message event");
    };
    assert_eq!(message.content, "Example Alpha\n+55 99 0000-0001");
    let stored = store
        .message(&TEST_GROUP.parse().unwrap(), "SHARED-CARD")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        super::convert::stored_to_chat_message(stored).content,
        message.content
    );
}

#[test]
fn read_ranges_skip_invalid_references_and_preserve_boundary() {
    let group: Jid = "read-range@g.us".parse().unwrap();
    let sender = Some("reader@s.whatsapp.net".to_string());
    let range = read_message_range(
        &group,
        (
            123,
            vec![
                (String::new(), false, sender.clone()),
                ("missing-author".into(), false, None),
                ("incoming".into(), false, sender),
                ("outgoing".into(), true, None),
            ],
        ),
    );
    assert_eq!(range.last_message_timestamp, Some(123));
    assert_eq!(range.messages.len(), 2);
    let incoming = range.messages[0].key.as_option().unwrap();
    assert_eq!(incoming.id.as_deref(), Some("incoming"));
    assert_eq!(incoming.from_me, Some(false));
    assert_eq!(
        incoming.participant.as_deref(),
        Some("reader@s.whatsapp.net")
    );
    let outgoing = range.messages[1].key.as_option().unwrap();
    assert_eq!(outgoing.id.as_deref(), Some("outgoing"));
    assert_eq!(outgoing.from_me, Some(true));
    assert_eq!(outgoing.participant, None);
}

/// A keyed range spares same-second siblings it does not name — that is
/// what keeps a message arriving during a clear. The range a clear is
/// built from must therefore name *every* sibling already stored in the
/// boundary second, past one page of them, or the unnamed ones survive
/// the clear they were part of.
#[tokio::test]
async fn clearing_names_every_same_second_sibling() {
    use whatsapp_rust::wacore::types::events::{
        BatchOrigin, ClearChatUpdate, Event, InboundMessage, MessageBatch,
    };
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let (chat_store, _client) = test_session("clear-same-second-siblings").await;
    let chat: Jid = TEST_PEER.parse().expect("test JID");
    feed(
        &chat_store,
        incoming(wa::Message::text("older"), "MSG-OLD", 1_700_000_000),
    )
    .await;
    // More siblings in the boundary second than one enumeration page.
    let siblings: Vec<InboundMessage> = (0..300)
        .map(|n| {
            InboundMessage::builder()
                .message(Arc::new(wa::Message::text("sibling")))
                .info(Arc::new(MessageInfo {
                    source: MessageSource {
                        chat: chat.clone(),
                        sender: chat.clone(),
                        ..Default::default()
                    },
                    id: format!("SIB-{n:03}").into(),
                    timestamp: whatsapp_rust::wacore::time::from_secs(1_700_000_100)
                        .expect("test timestamp"),
                    ..Default::default()
                }))
                .build()
        })
        .collect();
    feed(
        &chat_store,
        Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from(siblings))
                .origin(BatchOrigin::Live)
                .build(),
        ),
    )
    .await;

    let range = super::ops::latest_message_range(&chat_store, &chat, &chat).await;
    assert_eq!(range.last_message_timestamp, Some(1_700_000_100));
    let named: std::collections::HashSet<&str> = range
        .messages
        .iter()
        .filter_map(|m| m.key.as_option().and_then(|k| k.id.as_deref()))
        .collect();
    assert_eq!(named.len(), 300, "every stored sibling is named");
    assert!(named.contains("SIB-000") && named.contains("SIB-299"));

    // Arrives after the range was built, inside the same second: the
    // clear never covered it, so it alone survives.
    feed(
        &chat_store,
        incoming(wa::Message::text("late"), "MSG-LATE", 1_700_000_100),
    )
    .await;
    feed(
        &chat_store,
        Event::ClearChatUpdate(
            ClearChatUpdate::builder()
                .jid(chat.clone())
                .delete_starred(true)
                .delete_media(false)
                .timestamp(
                    whatsapp_rust::wacore::time::from_secs(1_700_000_200).expect("test timestamp"),
                )
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::ClearChatAction =
                        Default::default();
                    constructed.message_range = MessageField::some(range);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    let remaining = chat_store.messages(&chat, None, 10).await.unwrap();
    assert_eq!(
        remaining.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["MSG-LATE"]
    );
}

/// The delete-chat twin, in a group: both same-second siblings are
/// named with their participants, so neither survives the delete.
#[tokio::test]
async fn deleting_names_every_same_second_sibling() {
    use whatsapp_rust::wacore::types::events::{DeleteChatUpdate, Event};

    let (chat_store, _client) = test_session("delete-same-second-siblings").await;
    let group: Jid = TEST_GROUP.parse().expect("test JID");
    for (sender, id) in [
        ("559900000002@s.whatsapp.net", "GRP-A"),
        ("559900000003@s.whatsapp.net", "GRP-B"),
    ] {
        feed(
            &chat_store,
            from(
                TEST_GROUP,
                sender,
                None,
                wa::Message::text("sibling"),
                id,
                1_700_000_100,
            ),
        )
        .await;
    }

    let range = super::ops::latest_message_range(&chat_store, &group, &group).await;
    let named: std::collections::HashSet<(&str, Option<&str>)> = range
        .messages
        .iter()
        .filter_map(|m| m.key.as_option())
        .filter_map(|k| Some((k.id.as_deref()?, k.participant.as_deref())))
        .collect();
    assert_eq!(
        named,
        [
            ("GRP-A", Some("559900000002@s.whatsapp.net")),
            ("GRP-B", Some("559900000003@s.whatsapp.net")),
        ]
        .into_iter()
        .collect::<std::collections::HashSet<_>>()
    );

    feed(
        &chat_store,
        Event::DeleteChatUpdate(
            DeleteChatUpdate::builder()
                .jid(group.clone())
                .delete_media(false)
                .timestamp(
                    whatsapp_rust::wacore::time::from_secs(1_700_000_200).expect("test timestamp"),
                )
                .action(Box::new({
                    let mut constructed: wa::sync_action_value::DeleteChatAction =
                        Default::default();
                    constructed.message_range = MessageField::some(range);
                    constructed
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    assert!(
        chat_store
            .messages(&group, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// More starred messages than a page holds are reachable by cursor,
/// not hidden behind the page size: the first page hands back where
/// it stopped, the page after it holds the rest and no cursor.
#[tokio::test]
async fn starred_pages_reach_past_the_first_page() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let (chat_store, client) = test_session("starred-paging").await;
    let chat: Jid = TEST_PEER.parse().expect("test JID");
    let messages: Vec<InboundMessage> = (0..205)
        .map(|n| {
            InboundMessage::builder()
                .message(Arc::new(wa::Message::text("starred")))
                .info(Arc::new(MessageInfo {
                    source: MessageSource {
                        chat: chat.clone(),
                        sender: chat.clone(),
                        ..Default::default()
                    },
                    id: format!("STAR-{n:03}").into(),
                    timestamp: whatsapp_rust::wacore::time::from_secs(1_700_000_000)
                        .expect("test timestamp"),
                    ..Default::default()
                }))
                .build()
        })
        .collect();
    feed(
        &chat_store,
        Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from(messages))
                .origin(BatchOrigin::Live)
                .build(),
        ),
    )
    .await;
    let now = oxidezap_core::time::now_utc();
    for n in 0..205 {
        chat_store
            .record_star_message(&chat, &format!("STAR-{n:03}"), false, None, true, now)
            .expect("star");
    }
    chat_store.flush().await.expect("flush stars");

    let names = Arc::new(book_with(&chat_store));
    let first = WhatsAppClient::starred_page(
        &chat_store,
        &client,
        &names,
        Some(TEST_PEER.into()),
        None,
        200,
    )
    .await
    .expect("first starred page");
    assert_eq!(first.items.len(), 200);
    assert_eq!(first.items[0].1.id, "STAR-204");
    let next = first.next.expect("a cursor past the first page");

    let rest = WhatsAppClient::starred_page(
        &chat_store,
        &client,
        &names,
        Some(TEST_PEER.into()),
        Some(next),
        200,
    )
    .await
    .expect("second starred page");
    assert_eq!(
        rest.items
            .iter()
            .map(|(_, m)| m.id.as_str())
            .collect::<Vec<_>>(),
        ["STAR-004", "STAR-003", "STAR-002", "STAR-001", "STAR-000"]
    );
    assert_eq!(rest.next, None, "the end of the list hands back no cursor");

    // A zero maximum is honoured on a nonempty account, globally and
    // per chat: the empty page, not one row and not a cursor.
    for chat_jid in [None, Some(TEST_PEER.into())] {
        let empty = WhatsAppClient::starred_page(&chat_store, &client, &names, chat_jid, None, 0)
            .await
            .expect("zero-limit starred page");
        assert!(empty.items.is_empty());
        assert_eq!(empty.next, None);
    }

    // A cursor this side did not write is refused, not read as the top.
    let refused = WhatsAppClient::starred_page(
        &chat_store,
        &client,
        &names,
        None,
        Some("not-a-cursor".into()),
        200,
    )
    .await;
    assert!(refused.is_err());

    // Validation precedes the zero-limit empty page: a malformed chat
    // or cursor is refused at limit 0 exactly as at any other limit,
    // instead of succeeding as an empty list.
    let refused = WhatsAppClient::starred_page(
        &chat_store,
        &client,
        &names,
        Some("not-a-chat".into()),
        None,
        0,
    )
    .await;
    assert_eq!(refused.err().as_deref(), Some("not a chat address"));
    let refused = WhatsAppClient::starred_page(
        &chat_store,
        &client,
        &names,
        None,
        Some("not-a-cursor".into()),
        0,
    )
    .await;
    assert_eq!(refused.err().as_deref(), Some("unreadable cursor"));
}

/// Business mention contexts may be on the template or its interactive body.
/// Both live projection and a durable reload must resolve the same visible text.
#[tokio::test]
async fn business_mentions_resolve_live_and_historical_cards() {
    const MENTIONED: &str = "559900000002@s.whatsapp.net";
    for interactive in [false, true] {
        let (chat_store, client) = test_session(if interactive {
            "business-mention-interactive"
        } else {
            "business-mention-hydrated"
        })
        .await;
        feed(
            &chat_store,
            from(
                MENTIONED,
                MENTIONED,
                Some("Bia"),
                wa::Message::text("hello"),
                "CONTACT",
                1_700_000_000,
            ),
        )
        .await;
        let mut context = wa::ContextInfo::default();
        context.mentioned_jid = vec![MENTIONED.into()];
        let mut template = wa::message::TemplateMessage::default();
        if interactive {
            let mut body = wa::message::interactive_message::Body::default();
            body.text = Some("Hi @559900000002".into());
            let mut header = wa::message::interactive_message::Header::default();
            header.title = Some("For @559900000002".into());
            let mut footer = wa::message::interactive_message::Footer::default();
            footer.text = Some("From @559900000002".into());
            let mut button =
                wa::message::interactive_message::native_flow_message::NativeFlowButton::default();
            button.name = Some("quick_reply".into());
            button.button_params_json = Some(r#"{"display_text":"Ask @559900000002"}"#.into());
            let mut flow = wa::message::interactive_message::NativeFlowMessage::default();
            flow.buttons.push(button);
            let mut body_message = wa::message::InteractiveMessage::default();
            body_message.body = MessageField::some(body);
            body_message.header = MessageField::some(header);
            body_message.footer = MessageField::some(footer);
            body_message.context_info = MessageField::some(context);
            body_message.interactive_message = Some(
                wa::message::interactive_message::InteractiveMessage::NativeFlowMessage(
                    flow.into(),
                ),
            );
            template.format = Some(
                wa::message::template_message::Format::InteractiveMessageTemplate(
                    body_message.into(),
                ),
            );
        } else {
            let mut hydrated = wa::message::template_message::HydratedFourRowTemplate::default();
            hydrated.hydrated_content_text = Some("Hi @559900000002".into());
            hydrated.hydrated_footer_text = Some("From @559900000002".into());
            hydrated.title = Some(
                wa::message::template_message::hydrated_four_row_template::Title::HydratedTitleText(
                    "For @559900000002".into(),
                ),
            );
            let mut reply = wa::hydrated_template_button::HydratedQuickReplyButton::default();
            reply.display_text = Some("Ask @559900000002".into());
            let mut button = wa::HydratedTemplateButton::default();
            button.hydrated_button =
                Some(wa::hydrated_template_button::HydratedButton::QuickReplyButton(reply.into()));
            hydrated.hydrated_buttons.push(button);
            template.hydrated_template = MessageField::some(hydrated);
            template.context_info = MessageField::some(context);
        }
        let mut proto = wa::Message::default();
        proto.template_message = MessageField::some(template);
        for _ in 0..2 {
            let mut wrapper = wa::message::FutureProofMessage::default();
            wrapper.message = MessageField::some(proto);
            proto = wa::Message::default();
            proto.ephemeral_message = MessageField::some(wrapper);
        }
        feed(
            &chat_store,
            from(
                TEST_GROUP,
                TEST_PEER,
                Some("Ana"),
                proto.clone(),
                "BUSINESS-MENTION",
                1_700_000_100,
            ),
        )
        .await;
        let names = book_with(&chat_store);
        let (ui_tx, mut ui_rx) = super::ui_queue::channel(
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(super::ui_queue::HistoryBudget::new()),
        );
        let info = live_info(
            TEST_GROUP,
            TEST_PEER,
            Some("Ana"),
            "BUSINESS-MENTION",
            1_700_000_100,
        );
        WhatsAppClient::handle_inbound_message(&proto, &info, &client, &ui_tx, &names, false).await;
        let oxidezap_core::UiEvent::MessageReceived { message: live, .. } =
            ui_rx.try_recv().unwrap()
        else {
            panic!("business message must be published")
        };
        let live_card = live.business.as_ref().unwrap();
        assert_eq!(live.content, "Hi @Bia");
        assert_eq!(live_card.header, "For @Bia");
        assert_eq!(live_card.footer, "From @Bia");
        assert_eq!(live_card.buttons[0].label, "Ask @Bia");
        let page =
            WhatsAppClient::message_page(&chat_store, &client, &names, TEST_GROUP.into(), None, 50)
                .await
                .unwrap();
        let historical = page
            .items
            .iter()
            .find(|message| message.id == "BUSINESS-MENTION")
            .unwrap();
        assert_eq!(historical.content, live.content);
        assert_eq!(historical.business, live.business);
    }
}

#[tokio::test]
async fn membership_labels_refresh_from_contacts_after_persistence_and_history_reload() {
    use oxidezap_core::SystemNotice;
    use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction, GroupParticipantInfo};
    use whatsapp_rust::wacore::types::events::{ContactUpdate, GroupUpdate};
    let (store, client) = test_session("membership-labels").await;
    let pn = "12025550123@s.whatsapp.net";
    let lid = "111000011112222@lid";
    let group = "120363000000000099@g.us";
    let update = GroupUpdate::builder()
        .group_jid(group.parse().unwrap())
        .notification_id("MEMBERSHIP".to_owned())
        .participant("559900000002@s.whatsapp.net".parse().unwrap())
        .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_000).unwrap())
        .addressing_mode(wacore::types::message::AddressingMode::Lid)
        .action(Box::new(
            GroupNotificationAction::add()
                .participants(vec![
                    GroupParticipantInfo::builder()
                        .jid(lid.parse().unwrap())
                        .maybe_phone_number(Some(pn.parse().unwrap()))
                        .maybe_display_name(Some("Event name".to_owned()))
                        .build(),
                ])
                .build(),
        ))
        .build();
    feed(&store, Event::GroupUpdate(update.clone())).await;
    let names = book(); // History receives its store explicitly, even without a live book.
    let before = WhatsAppClient::load_history(&store, &client, &names)
        .await
        .unwrap();
    let row = &before
        .chats
        .iter()
        .find(|c| c.jid == group)
        .unwrap()
        .messages[0];
    assert!(
        row.content.ends_with(" added Event name"),
        "{}",
        row.content
    );
    assert!(row.is_read);
    let Some(SystemNotice::GroupMembership(original)) = &row.system else {
        panic!("membership notice")
    };
    assert_eq!(original.participants[0].jid, lid);
    for name in ["Saved member", "Renamed member"] {
        feed(
            &store,
            Event::ContactUpdate(
                ContactUpdate::builder()
                    .jid(pn.parse().unwrap())
                    .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_100).unwrap())
                    .action(Box::new({
                        let mut action: wa::sync_action_value::ContactAction = Default::default();
                        action.full_name = Some(name.to_owned());
                        action
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        )
        .await;
        let loaded = WhatsAppClient::load_history(&store, &client, &names)
            .await
            .unwrap();
        let row = &loaded
            .chats
            .iter()
            .find(|c| c.jid == group)
            .unwrap()
            .messages[0];
        assert!(
            row.content.ends_with(&format!(" added {name}")),
            "{}",
            row.content
        );
        assert_eq!(row.sender, group);
        let Some(SystemNotice::GroupMembership(event)) = &row.system else {
            panic!("membership notice")
        };
        assert_eq!(event.participants[0].jid, lid);
        assert_eq!(event.participants[0].phone_jid.as_deref(), Some(pn));
        // Durable facts still contain the original hint, never a cached label.
        let raw = store
            .messages(&group.parse().unwrap(), None, 10)
            .await
            .unwrap();
        assert!(
            raw[0].group_membership.as_ref().unwrap().participants[0]
                .label
                .is_none()
        );
    }
    let (other_store, other_client) = test_session("membership-other-account").await;
    feed(&other_store, Event::GroupUpdate(update)).await;
    let other = WhatsAppClient::load_history(&other_store, &other_client, &book())
        .await
        .unwrap();
    assert!(
        other
            .chats
            .iter()
            .find(|c| c.jid == group)
            .unwrap()
            .messages[0]
            .content
            .ends_with(" added Event name")
    );
}

#[tokio::test]
async fn membership_uses_a_late_local_mapping_without_replacing_wire_identity() {
    use oxidezap_core::{GroupMembership, MembershipAction, NoticeParticipant};
    let (store, client) = test_session("membership-late-mapping").await;
    let names = book();
    let lid = "111000011112333@lid";
    let mut event = GroupMembership {
        action: MembershipAction::Add,
        actor: None,
        participants: vec![NoticeParticipant {
            jid: "111000011112333:7@lid".to_owned(),
            phone_jid: None,
            lid: None,
            offered_name: None,
            label: None,
            is_self: false,
            canonical_jid: None,
        }],
    };
    super::membership::resolve(&client, &names, &store, &mut event).await;
    assert_eq!(event.summary(), "Someone added Unknown contact");
    client
        .add_lid_pn_mapping(
            "111000011112333",
            "12025550123",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .unwrap();
    names.forget();
    super::membership::resolve(&client, &names, &store, &mut event).await;
    assert_eq!(event.summary(), "Someone added +1 202-555-0123");
    assert_eq!(event.participants[0].jid, "111000011112333:7@lid");
    assert!(
        event.participants[0].phone_jid.is_none(),
        "projection must not replace the wire aliases"
    );
    assert_eq!(event.participants[0].canonical_jid.as_deref(), Some(lid));
}

#[tokio::test]
async fn membership_wire_phone_outranks_a_masked_lid_contact_label() {
    use oxidezap_core::{GroupMembership, MembershipAction, NoticeParticipant};
    let (store, client) = test_session("membership-masked-lid-contact").await;
    let lid = "111000011112555@lid";
    feed(
        &store,
        from(
            "120363000000000099@g.us",
            lid,
            Some("+1 ·· ····"),
            wa::Message::text("synthetic"),
            "MASKED-CONTACT",
            1_700_000_000,
        ),
    )
    .await;
    let names = book();
    for (offered, expected) in [
        (None, "Someone added +1 202-555-0123"),
        (Some("Event name"), "Someone added Event name"),
    ] {
        let mut event = GroupMembership {
            action: MembershipAction::Add,
            actor: None,
            participants: vec![NoticeParticipant {
                jid: lid.to_owned(),
                phone_jid: Some("12025550123@s.whatsapp.net".to_owned()),
                lid: None,
                offered_name: offered.map(str::to_owned),
                label: None,
                is_self: false,
                canonical_jid: None,
            }],
        };
        super::membership::resolve(&client, &names, &store, &mut event).await;
        assert_eq!(event.summary(), expected);
    }
}

#[tokio::test]
async fn offline_phone_delivery_hydrates_two_ticks_in_a_scoped_reload() {
    use whatsapp_rust::wacore::types::events::{
        BatchOrigin, InboundMessage, MessageBatch, Receipt,
    };
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};
    use whatsapp_rust::wacore::types::presence::ReceiptType;

    let (store, client) = test_session("offline-phone-delivery-ticks").await;
    let chat: Jid = TEST_PEER.parse().unwrap();
    let timestamp = whatsapp_rust::wacore::time::from_secs(1_700_000_000).unwrap();
    let source = MessageSource {
        chat: chat.clone(),
        sender: chat.clone(),
        ..Default::default()
    };
    let handler = store.handler();
    handler.handle_event(Arc::new(Event::Receipt(
        Receipt::builder()
            .source(source.clone())
            .message_ids(vec!["PHONE-OFFLINE-TICKS".into()])
            .timestamp(timestamp)
            .r#type(ReceiptType::Delivered)
            .offline(true)
            .build(),
    )));
    store.flush().await.unwrap();
    handler.handle_event(Arc::new(Event::Messages(
        MessageBatch::builder()
            .messages(Arc::from([InboundMessage::builder()
                .message(Arc::new(wa::Message::text("synthetic phone send")))
                .info(Arc::new(MessageInfo {
                    source: MessageSource {
                        is_from_me: true,
                        ..source
                    },
                    id: "PHONE-OFFLINE-TICKS".into(),
                    timestamp,
                    is_offline: true,
                    ..Default::default()
                }))
                .build()]))
            .origin(BatchOrigin::Live)
            .build(),
    )));
    store.flush().await.unwrap();
    let mut scope = ReloadScope::empty();
    scope.widen(Some(&StoreChange::Messages { chat }));
    let loaded = WhatsAppClient::load_history_for_scope(
        &store,
        &client,
        &scope,
        &NameBook::new(Some(store.clone())),
        100,
        50,
    )
    .await
    .unwrap();
    assert!(!loaded.complete);
    assert_eq!(loaded.chats.len(), 1);
    let message = loaded.chats[0]
        .messages
        .iter()
        .find(|m| m.id == "PHONE-OFFLINE-TICKS")
        .unwrap();
    assert_eq!(message.status, MessageStatus::Delivered);
    assert!(!message.is_read, "delivery evidence must not invent a read");
}

#[tokio::test]
async fn a_named_row_rides_the_reload_even_outside_the_newest_page() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    let (store, client) = test_session("named-row-outside-page").await;
    let chat: Jid = TEST_PEER.parse().unwrap();
    let handler = store.handler();
    // An old row and a newer one; the reload page below holds only the
    // newest, as an attach page does when a scheduled outcome lands on
    // a row drawn long before the rest of the conversation.
    for (id, secs) in [("OLD-SCHEDULED", 1_700_000_000), ("NEWEST", 1_700_100_000)] {
        handler.handle_event(Arc::new(Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from([InboundMessage::builder()
                    .message(Arc::new(wa::Message::text("synthetic")))
                    .info(Arc::new(MessageInfo {
                        source: MessageSource {
                            chat: chat.clone(),
                            sender: chat.clone(),
                            is_from_me: true,
                            ..Default::default()
                        },
                        id: id.into(),
                        timestamp: whatsapp_rust::wacore::time::from_secs(secs).unwrap(),
                        ..Default::default()
                    }))
                    .build()]))
                .origin(BatchOrigin::Live)
                .build(),
        )));
    }
    store.flush().await.unwrap();
    let mut scope = ReloadScope::empty();
    scope.widen(Some(&StoreChange::Message {
        chat: chat.clone(),
        id: "OLD-SCHEDULED".into(),
    }));
    let loaded = WhatsAppClient::load_history_for_scope(
        &store,
        &client,
        &scope,
        &NameBook::new(Some(store.clone())),
        100,
        1,
    )
    .await
    .unwrap();
    assert_eq!(loaded.chats.len(), 1);
    let ids: Vec<&str> = loaded.chats[0]
        .messages
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert!(
        ids.contains(&"OLD-SCHEDULED"),
        "named row missing from reload: {ids:?}"
    );
    assert_eq!(
        ids.last(),
        Some(&"NEWEST"),
        "the named row must not displace the newest: {ids:?}"
    );
}

#[tokio::test]
/// A blocked handler cannot prevent control-lane overflow recovery.
async fn a_saturated_control_lane_triggers_recovery_without_waiting_for_its_handler() {
    let (store, client) = test_session("saturated-control-lane").await;
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let (_stop, stopping) = tokio::sync::watch::channel(());
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(tokio::sync::Notify::new());
    let mut lanes = super::lanes::EventLanes::new(
        {
            let gate = gate.clone();
            let entered = entered.clone();
            move |_, _| {
                let gate = gate.clone();
                let entered = entered.clone();
                async move {
                    entered.notify_one();
                    gate.notified().await;
                }
            }
        },
        stopping,
        CallRegistry::default(),
        tx,
    );
    let names = book_with(&store);
    let event = Arc::new(Event::Connected(
        whatsapp_rust::wacore::types::events::Connected::builder().build(),
    ));
    lanes.dispatch(&client, &names, event.clone()).await;
    entered.notified().await;
    for _ in 0..64 {
        lanes.dispatch(&client, &names, event.clone()).await;
    }
    assert!(
        crate::exec::with_timeout(
            lanes.dispatch(&client, &names, event),
            std::time::Duration::from_secs(1)
        )
        .await
        .is_some()
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(oxidezap_core::UiEvent::SessionResyncRequired(_))
    ));
}

// A reload queues history first, but the receiver drains control events first.
async fn receive_reloaded_chats(
    rx: &mut super::UiEventReceiver,
    timeout: std::time::Duration,
) -> Vec<Chat> {
    use oxidezap_core::UiEvent;

    crate::exec::with_timeout(
        async {
            loop {
                match rx.recv().await.expect("history queue closed") {
                    UiEvent::HistoryLoaded { chats, .. } => return chats,
                    UiEvent::FavoritesUpdated { jids } if jids.is_empty() => {}
                    UiEvent::LabelsUpdated { labels } if labels.is_empty() => {}
                    event => panic!("unexpected event during history reload: {event:?}"),
                }
            }
        },
        timeout,
    )
    .await
    .expect("timed out waiting for history")
}

#[tokio::test]
async fn history_reload_accepts_catalogs_that_overtake_the_snapshot() {
    use oxidezap_core::UiEvent;

    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    tx.send(UiEvent::HistoryLoaded {
        chats: vec![],
        complete: true,
        next: None,
    })
    .unwrap();
    tx.send(UiEvent::FavoritesUpdated { jids: vec![] }).unwrap();
    tx.send(UiEvent::LabelsUpdated { labels: vec![] }).unwrap();

    let chats = receive_reloaded_chats(&mut rx, std::time::Duration::from_secs(3)).await;
    assert!(chats.is_empty());
}

/// A full control queue must not make its recovery notification spin the
/// reloader, and freeing capacity must allow the pending reload to complete.
#[tokio::test]
async fn history_reloader_backs_off_when_control_queue_is_full() {
    let (store, bot) = test_bot("reloader-control-capacity").await;
    let reload = Arc::new(tokio::sync::Notify::new());
    let budget = Arc::new(super::ui_queue::HistoryBudget::new());
    let (tx, mut rx) = super::ui_queue::channel(reload.clone(), budget.clone());
    for _ in 0..256 {
        tx.send(oxidezap_core::UiEvent::Error("synthetic control".into()))
            .unwrap();
    }
    let (stop, stopping) = tokio::sync::watch::channel(());
    WhatsAppClient::spawn_history_reloader(
        store.subscribe(),
        store.clone(),
        &bot,
        &tx,
        reload.clone(),
        budget,
        Arc::new(book_with(&store)),
        stopping,
    );
    reload.notify_one();
    assert!(
        crate::exec::with_timeout(
            async {
                while tx.stats().dropped_recoverable == 0 {
                    crate::exec::breathe().await;
                }
            },
            std::time::Duration::from_secs(3)
        )
        .await
        .is_some()
    );
    crate::exec::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        tx.stats().dropped_recoverable,
        1,
        "rejection must wait before reloading again"
    );
    for _ in 0..256 {
        assert!(matches!(
            rx.try_recv(),
            Ok(oxidezap_core::UiEvent::Error(_))
        ));
    }
    let chats = receive_reloaded_chats(&mut rx, std::time::Duration::from_secs(3)).await;
    assert!(chats.is_empty());
    let _ = stop.send(());
}

#[tokio::test]
/// Rejected oversized snapshots retry smaller pages and later store changes.
async fn history_reloader_survives_oversized_pages_and_later_store_changes() {
    let (store, bot) = test_bot("reloader-admission-retry").await;
    let reload = Arc::new(tokio::sync::Notify::new());
    let budget = Arc::new(super::ui_queue::HistoryBudget::new());
    let (tx, mut rx) = super::ui_queue::channel(reload.clone(), budget.clone());
    let (_stop, stopping) = tokio::sync::watch::channel(());
    WhatsAppClient::spawn_history_reloader(
        store.subscribe(),
        store.clone(),
        &bot,
        &tx,
        reload.clone(),
        budget.clone(),
        Arc::new(book_with(&store)),
        stopping,
    );
    feed(
        &store,
        incoming(
            wa::Message::text("x".repeat(5 * 1024 * 1024)),
            "OVERSIZED",
            1_700_000_000,
        ),
    )
    .await;
    reload.notify_one();
    assert!(
        crate::exec::with_timeout(
            async {
                while !budget.exhausted() {
                    crate::exec::breathe().await;
                }
            },
            std::time::Duration::from_secs(5)
        )
        .await
        .is_some(),
        "reloader must retry every smaller budget instead of treating rejection as closure"
    );
    feed(
        &store,
        incoming(
            wa::Message::text("small latest message"),
            "FITS",
            1_700_000_001,
        ),
    )
    .await;
    reload.notify_one();
    let chats = receive_reloaded_chats(&mut rx, std::time::Duration::from_secs(5)).await;
    assert!(
        chats
            .iter()
            .flat_map(|chat| &chat.messages)
            .any(|message| message.id == "FITS")
    );
}

/// A second window attaching to a daemon that already published the label
/// catalog and the favorites holds neither: the explicit reload it asks for
/// replays both, unchanged, instead of the dedup answering for a front end
/// that was never told.
#[tokio::test]
async fn an_attach_reload_replays_the_label_catalog_and_favorites() {
    use whatsapp_rust::wacore::types::events::{FavoritesUpdate, LabelEditUpdate};

    let (store, bot) = test_bot("reloader-attach-catalog-replay").await;
    let ts = whatsapp_rust::wacore::Timestamp::from_millis(1_700_000_000_000).unwrap();
    feed(
        &store,
        Event::FavoritesUpdate(
            FavoritesUpdate::builder()
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::FavoritesAction::default();
                    a.favorites = vec![{
                        let mut f = wa::sync_action_value::favorites_action::Favorite::default();
                        f.id = Some(TEST_PEER.into());
                        f
                    }];
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    feed(
        &store,
        Event::LabelEditUpdate(
            LabelEditUpdate::builder()
                .label_id("lbl-work".into())
                .timestamp(ts)
                .action(Box::new({
                    let mut a = wa::sync_action_value::LabelEditAction::default();
                    a.name = Some("Work".into());
                    a.color = Some(3);
                    a.deleted = Some(false);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;

    let reload = Arc::new(tokio::sync::Notify::new());
    let budget = Arc::new(super::ui_queue::HistoryBudget::new());
    let (tx, mut rx) = super::ui_queue::channel(reload.clone(), budget.clone());
    let (stop, stopping) = tokio::sync::watch::channel(());
    WhatsAppClient::spawn_history_reloader(
        store.subscribe(),
        store.clone(),
        &bot,
        &tx,
        reload.clone(),
        budget,
        Arc::new(book_with(&store)),
        stopping,
    );

    // Each attach is owed both catalogs; the second is the regression, since
    // nothing changed between the two asks.
    for attach in 1..=2 {
        reload.notify_one();
        let (mut favorites, mut labels) = (None, None);
        while favorites.is_none() || labels.is_none() {
            let event = crate::exec::with_timeout(rx.recv(), std::time::Duration::from_secs(3))
                .await
                .flatten()
                .unwrap_or_else(|| panic!("attach {attach} was not replayed both catalogs"));
            match event {
                oxidezap_core::UiEvent::FavoritesUpdated { jids } => favorites = Some(jids),
                oxidezap_core::UiEvent::LabelsUpdated { labels: catalog } => labels = Some(catalog),
                _ => {}
            }
        }
        assert_eq!(favorites.unwrap(), [TEST_PEER], "attach {attach}");
        let labels = labels.unwrap();
        assert_eq!(labels.len(), 1, "attach {attach}");
        assert_eq!(labels[0].id, "lbl-work", "attach {attach}");
        assert_eq!(labels[0].name, "Work", "attach {attach}");
    }
    let _ = stop.send(());
}

#[tokio::test]
async fn history_backfill_wait_uses_coverage_even_when_notice_predates_anchor() {
    use super::ops::history_sync_progressed;
    use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction, GroupParticipantInfo};
    use whatsapp_rust::wacore::types::events::GroupUpdate;
    let (store, _client) = test_session("history-membership-baseline").await;
    let group: Jid = "120363000000000099@g.us".parse().unwrap();
    let update = GroupUpdate::builder()
        .group_jid(group.clone())
        .notification_id("BASELINE-NOTICE".to_owned())
        .participant(TEST_PEER.parse().unwrap())
        .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_000).unwrap())
        .addressing_mode(wacore::types::message::AddressingMode::Pn)
        .action(Box::new(
            GroupNotificationAction::add()
                .participants(vec![
                    GroupParticipantInfo::builder()
                        .jid(TEST_PEER.parse().unwrap())
                        .build(),
                ])
                .build(),
        ))
        .build();
    feed(&store, Event::GroupUpdate(update)).await;
    feed(
        &store,
        from(
            &group.to_string(),
            TEST_PEER,
            None,
            wa::Message::text("anchor"),
            "ANCHOR",
            1_700_000_010,
        ),
    )
    .await;
    let anchor = store.oldest_message(&group).await.unwrap().unwrap();
    let before = store.message_coverage(Some(&group)).await.unwrap();
    assert_eq!(anchor.id, "ANCHOR");
    assert!(before.oldest_ms.unwrap() < anchor.timestamp.timestamp_millis());
    let unchanged = store.message_coverage(Some(&group)).await.unwrap();
    assert!(
        !history_sync_progressed(before, unchanged),
        "the existing notice is not a phone reply"
    );
    // A reply may fill the gap after the notice without moving oldest_ms.
    feed(
        &store,
        from(
            &group.to_string(),
            TEST_PEER,
            None,
            wa::Message::text("backfilled"),
            "BACKFILLED",
            1_700_000_005,
        ),
    )
    .await;
    let after = store.message_coverage(Some(&group)).await.unwrap();
    assert_eq!(after.oldest_ms, before.oldest_ms);
    assert!(history_sync_progressed(before, after));
}

#[test]
fn history_backfill_wait_detects_older_rows_without_count_growth() {
    use super::ops::history_sync_progressed;
    use oxidezap_chat_store::MessageCoverage;
    let before = MessageCoverage {
        stored_count: 2,
        oldest_ms: Some(20),
        newest_ms: Some(30),
    };
    assert!(!history_sync_progressed(before, before));
    assert!(history_sync_progressed(
        before,
        MessageCoverage {
            oldest_ms: Some(10),
            ..before
        }
    ));
    assert!(!history_sync_progressed(
        before,
        MessageCoverage {
            stored_count: 1,
            oldest_ms: Some(30),
            ..before
        }
    ));
}

#[test]
fn stored_to_chat_message_preserves_starred_and_pinned_until_ms() {
    use super::convert::stored_to_chat_message;

    let timestamp =
        oxidezap_core::time::from_sdk(wacore::Timestamp::from_millis(1_700_000_000_000).unwrap());
    let stored = oxidezap_chat_store::StoredMessage {
        group_membership: None,
        chat_jid: "559900000001@s.whatsapp.net".parse().unwrap(),
        id: "MSG-STAR-PIN".to_string(),
        sender_jid: "559900000001@s.whatsapp.net".parse().unwrap(),
        from_me: false,
        timestamp,
        kind: oxidezap_chat_store::MessageKind::Text,
        text: Some("important".into()),
        message: None,
        status: oxidezap_chat_store::MessageStatus::Delivered,
        starred: true,
        edited_at: None,
        revoked: false,
        local_revoke_placeholder: false,
        received_as_shared_history: false,
        unread_backfill: false,
        seq: 1,
        channel_server_id: None,
        views_count: None,
        pinned_until_ms: Some(1_700_086_400_000),
        scheduled_at_ms: None,
    };
    let msg = stored_to_chat_message(stored);
    assert!(msg.starred);
    assert_eq!(msg.pinned_until_ms, Some(1_700_086_400_000));
}

#[test]
fn channel_view_into_chat_preserves_muted_and_metadata() {
    use super::ops::ChannelView;

    let view = ChannelView {
        jid: "120363000000000077@newsletter".into(),
        muted: Some(true),
        name: "News".into(),
        description: Some("Updates".into()),
        subscriber_count: 1234,
        picture_url: None,
        role: oxidezap_core::ChannelRole::Owner,
        verified: true,
        invite_code: Some("abc".into()),
        following: true,
        category: Some("Tech".into()),
        reaction_codes: None,
    };
    let chat = super::channel_view_to_chat(view);
    assert_eq!(chat.jid, "120363000000000077@newsletter");
    assert_eq!(chat.name, "News");
    assert_eq!(
        chat.muted_until.map(|t| t.timestamp_millis()),
        Some(wacore::Timestamp::MAX_MILLIS)
    );
    let info = chat.channel_info.expect("channel_info preserved");
    assert_eq!(info.role, oxidezap_core::ChannelRole::Owner);
    assert!(info.verified);
    assert_eq!(info.subscriber_count, 1234);
    assert!(info.following);
    assert_eq!(info.invite_code.as_deref(), Some("abc"));
}

#[tokio::test]
async fn history_hydration_carries_app_state_and_pins_across_aliases() {
    let (chat_store, client) = test_session("app-state-alias-hydration").await;
    let pn = "559900000018@s.whatsapp.net";
    let lid = "111000011119999@lid";
    client
        .add_lid_pn_mapping(
            "111000011119999",
            "559900000018",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .expect("synthetic alias mapping");

    let pin_older = oxidezap_core::PinnedMessage {
        chat_jid: pn.into(),
        message_id: "MSG-1".into(),
        sender_jid: pn.into(),
        sender_name: Some("Ana".into()),
        preview: "first".into(),
        pinned_at_ms: 1_700_000_010_000,
        expires_at_ms: Some(1_700_086_410_000),
    };
    let pin_newer = oxidezap_core::PinnedMessage {
        chat_jid: lid.into(),
        message_id: "MSG-1".into(),
        sender_jid: lid.into(),
        sender_name: Some("Ana".into()),
        preview: "first".into(),
        pinned_at_ms: 1_700_000_020_000,
        expires_at_ms: None,
    };
    let pin_second = oxidezap_core::PinnedMessage {
        chat_jid: pn.into(),
        message_id: "MSG-2".into(),
        sender_jid: pn.into(),
        sender_name: None,
        preview: "second".into(),
        pinned_at_ms: 1_700_000_015_000,
        expires_at_ms: None,
    };

    let lid_entry = ChatEntry {
        jid: lid.parse().unwrap(),
        name: Some("Ana".into()),
        last_message_at: None,
        last_message_preview: None,
        last_message_kind: None,
        unread_count: 0,
        pinned_at: None,
        muted_until: None,
        archived: false,
        ephemeral_expiration: Some(86_400),
        group_hierarchy: None,
        group_hierarchy_json: None,
        channel_info: None,
        is_saved_contact: false,
        is_favorite: true,
        label_ids: vec!["lbl-1".into()],
        pinned_messages: vec![pin_newer.clone()],
    };
    let pn_entry = ChatEntry {
        jid: pn.parse().unwrap(),
        name: None,
        last_message_at: None,
        last_message_preview: None,
        last_message_kind: None,
        unread_count: 0,
        pinned_at: None,
        muted_until: None,
        archived: false,
        ephemeral_expiration: None,
        group_hierarchy: None,
        group_hierarchy_json: None,
        channel_info: None,
        is_saved_contact: true,
        is_favorite: false,
        label_ids: vec!["lbl-1".into(), "lbl-2".into()],
        pinned_messages: vec![pin_older, pin_second],
    };

    let chats = WhatsAppClient::hydrate_entries(
        &chat_store,
        &client,
        &book(),
        vec![lid_entry, pn_entry],
        |_| 0,
    )
    .await
    .expect("alias rows hydrate");
    assert_eq!(chats.len(), 1);
    let chat = &chats[0];
    assert_eq!(chat.jid, lid);
    assert!(chat.is_saved_contact);
    assert!(chat.is_favorite);
    assert_eq!(
        chat.label_ids,
        vec!["lbl-1".to_string(), "lbl-2".to_string()]
    );
    assert_eq!(chat.ephemeral_expiration, Some(86_400));
    assert_eq!(chat.pinned_messages.len(), 2);
    assert_eq!(chat.pinned_messages[0].message_id, "MSG-1");
    assert_eq!(chat.pinned_messages[0].pinned_at_ms, 1_700_000_020_000);
    assert_eq!(chat.pinned_messages[0].chat_jid, lid);
    assert_eq!(chat.pinned_messages[1].message_id, "MSG-2");
    assert_eq!(chat.pinned_messages[1].chat_jid, lid);
}

#[tokio::test]
async fn optimistic_local_commits_reconcile_idempotently_with_syncd_echo() {
    use whatsapp_rust::wacore::types::events::{
        ArchiveUpdate, BatchOrigin, InboundMessage, MessageBatch, MuteUpdate, PinUpdate, StarUpdate,
    };
    use whatsapp_rust::waproto::whatsapp::sync_action_value::{
        ArchiveChatAction, MuteAction, PinAction, StarAction,
    };

    let base_secs = wacore::time::now_millis() / 1000 - 100;
    let op_ms = (base_secs + 50) * 1000;
    let mute_until_ms = op_ms + 86_400_000;

    let (store, client) = test_session("optimistic-syncd-reconcile").await;
    let peer: Jid = TEST_PEER.parse().unwrap();
    feed(
        &store,
        from(
            TEST_PEER,
            TEST_PEER,
            Some("Ana"),
            wa::Message::text("hi"),
            "M-OPT",
            base_secs,
        ),
    )
    .await;

    let now = oxidezap_core::time::from_sdk(wacore::Timestamp::from_millis(op_ms).unwrap());
    // 1. Optimistic local commits
    store.record_pin_chat(&peer, true, now).unwrap();
    store
        .record_mute_chat(&peer, Some(mute_until_ms), now)
        .unwrap();
    store.record_archive_chat(&peer, true, now).unwrap();
    store.record_mark_chat_read(&peer, false, now).unwrap();
    store
        .record_star_message(&peer, "M-OPT", false, None, true, now)
        .unwrap();
    store
        .record_pin_in_chat(oxidezap_chat_store::PinInChatWrite {
            chat: peer.clone(),
            target_msg_id: "M-OPT".into(),
            pin_msg_id: "PIN-OPT".into(),
            sender: "559900000099@s.whatsapp.net".into(),
            pinned: true,
            duration_secs: Some(604_800),
            timestamp: now,
        })
        .unwrap();
    store.flush().await.unwrap();

    let entry_before = store.chat(&peer).await.unwrap().unwrap();
    assert!(entry_before.pinned_at.is_some());
    assert_eq!(
        entry_before.muted_until.map(|t| t.timestamp_millis()),
        Some(mute_until_ms)
    );
    assert!(entry_before.archived);
    assert_eq!(entry_before.unread_count, -1);
    assert_eq!(entry_before.pinned_messages.len(), 1);
    assert_eq!(entry_before.pinned_messages[0].message_id, "M-OPT");
    let msg_before = store.message(&peer, "M-OPT").await.unwrap().unwrap();
    assert!(msg_before.starred);
    assert_eq!(msg_before.pinned_until_ms, Some(op_ms + 604_800_000));

    // 2. Replayed syncd echo with the same state/timestamp (and an older pin
    //    replay) must reconcile idempotently without duplicating or reverting.
    let sdk_ts = wacore::Timestamp::from_millis(op_ms).unwrap();
    feed(
        &store,
        Event::PinUpdate(
            PinUpdate::builder()
                .jid(peer.clone())
                .timestamp(sdk_ts)
                .action(Box::new({
                    let mut a = PinAction::default();
                    a.pinned = Some(true);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    feed(
        &store,
        Event::MuteUpdate(
            MuteUpdate::builder()
                .jid(peer.clone())
                .timestamp(sdk_ts)
                .action(Box::new({
                    let mut a = MuteAction::default();
                    a.muted = Some(true);
                    a.mute_end_timestamp = Some(mute_until_ms);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    feed(
        &store,
        Event::ArchiveUpdate(
            ArchiveUpdate::builder()
                .jid(peer.clone())
                .timestamp(sdk_ts)
                .action(Box::new({
                    let mut a = ArchiveChatAction::default();
                    a.archived = Some(true);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    feed(
        &store,
        Event::StarUpdate(
            StarUpdate::builder()
                .chat_jid(peer.clone())
                .message_id("M-OPT".into())
                .from_me(false)
                .timestamp(sdk_ts)
                .action(Box::new({
                    let mut a = StarAction::default();
                    a.starred = Some(true);
                    a
                }))
                .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                .build(),
        ),
    )
    .await;
    let mut pin_msg = wa::Message::default();
    pin_msg.pin_in_chat_message = MessageField::some({
        let mut p = wa::message::PinInChatMessage::default();
        p.r#type = Some(wa::message::pin_in_chat_message::Type::PIN_FOR_ALL);
        p.sender_timestamp_ms = Some(op_ms - 10_000); // older replay
        p.key = MessageField::some({
            let mut k = wa::MessageKey::default();
            k.id = Some("M-OPT".into());
            k
        });
        p
    });
    let info = whatsapp_rust::wacore::types::message::MessageInfo {
        id: "PIN-OLD".into(),
        source: whatsapp_rust::wacore::types::message::MessageSource {
            chat: peer.clone(),
            sender: peer.clone(),
            ..Default::default()
        },
        timestamp: wacore::Timestamp::from_secs(base_secs + 40).unwrap(),
        ..Default::default()
    };
    feed(
        &store,
        Event::Messages(
            MessageBatch::builder()
                .origin(BatchOrigin::Live)
                .messages(Arc::from(vec![
                    InboundMessage::builder()
                        .info(Arc::new(info))
                        .message(Arc::new(pin_msg))
                        .build(),
                ]))
                .build(),
        ),
    )
    .await;

    let chats = WhatsAppClient::hydrate_entries(
        &store,
        &client,
        &book(),
        vec![store.chat(&peer).await.unwrap().unwrap()],
        |_| 8,
    )
    .await
    .unwrap();
    assert_eq!(chats.len(), 1);
    let chat = &chats[0];
    assert!(chat.pinned_at.is_some());
    assert!(chat.archived);
    assert!(chat.manually_unread);
    assert_eq!(chat.pinned_messages.len(), 1);
    assert_eq!(chat.pinned_messages[0].pinned_at_ms, op_ms);
    assert_eq!(chat.messages.len(), 1);
    assert!(chat.messages[0].starred);
    assert_eq!(chat.messages[0].pinned_until_ms, Some(op_ms + 604_800_000));
}

#[tokio::test]
async fn channel_media_statuses_survive_both_list_filters_and_reshare_lookup() {
    let (store, _client) = test_session("channel-status-media").await;
    let channel: whatsapp_rust::wacore_binary::Jid = "100000000001@newsletter".parse().unwrap();
    for id in ["image", "video", "audio"] {
        let mut message = wa::Message::default();
        match id {
            "image" => message.image_message = MessageField::some(Default::default()),
            "audio" => message.audio_message = MessageField::some(Default::default()),
            _ => message.video_message = MessageField::some(Default::default()),
        }
        super::ops::attribute_channel_status(&mut message).unwrap();
        super::ops::cache_channel_status(
            &store,
            &channel,
            id,
            &message,
            whatsapp_rust::wacore::time::now_utc(),
        )
        .await
        .unwrap();
    }
    for filter in [None, Some(channel.to_string())] {
        let rows = store.active_statuses(0, filter).await.unwrap();
        assert_eq!(rows.len(), 3);
        for id in ["image", "video", "audio"] {
            let (origin, row) = rows.iter().find(|(_, row)| row.id == id).unwrap();
            assert_eq!(origin, &channel.to_string());
            assert!(row.message.is_some());
        }
    }
    assert!(store.messages(&channel, None, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn viewing_a_personal_status_commits_the_watch_before_returning() {
    let (store, _client) = test_session("view-status-committed").await;
    let chat = "status@broadcast";
    feed(
        &store,
        from(
            chat,
            TEST_PEER,
            None,
            wa::Message::text("status"),
            "VIEW",
            1_700_000_000,
        ),
    )
    .await;
    let (origin, row) = store
        .active_statuses(0, Some(TEST_PEER.into()))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_ne!(row.status, oxidezap_chat_store::MessageStatus::Read);
    super::ops::persist_status_view(&store, &origin, &row)
        .await
        .unwrap();
    let (_, row) = store.active_statuses(0, None).await.unwrap().pop().unwrap();
    assert_eq!(row.status, oxidezap_chat_store::MessageStatus::Read);
}

#[tokio::test]
async fn group_status_view_resolves_a_device_sender_without_a_phone_mapping() {
    use whatsapp_rust::wacore::types::events::{BatchOrigin, InboundMessage, MessageBatch};
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};
    let (store, _client) = test_session("group-status-device").await;
    let group = "120363000000000001@g.us";
    let info = MessageInfo {
        source: MessageSource {
            chat: group.parse().unwrap(),
            sender: "3456:17@lid".parse().unwrap(),
            ..Default::default()
        },
        id: "POST".to_owned().into(),
        timestamp: whatsapp_rust::wacore::time::from_secs(1_700_000_001).unwrap(),
        is_status_stanza: true,
        ..Default::default()
    };
    feed(
        &store,
        Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from([InboundMessage::builder()
                    .message(Arc::new(wa::Message::text("post")))
                    .info(Arc::new(info))
                    .build()]))
                .origin(BatchOrigin::Live)
                .build(),
        ),
    )
    .await;
    let (origin, mut row) = store
        .active_statuses(0, Some(group.into()))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(row.sender_jid.to_string(), "3456@lid");
    row.sender_jid = "3456:17@lid".parse().unwrap();
    assert_ne!(row.status, oxidezap_chat_store::MessageStatus::Read);
    super::ops::persist_status_view(&store, &origin, &row)
        .await
        .unwrap();
    let (_, viewed) = store
        .active_statuses(0, Some(group.into()))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(viewed.status, oxidezap_chat_store::MessageStatus::Read);
}

#[tokio::test]
async fn pin_and_unpin_commit_and_publish_the_same_list() {
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let session: super::SessionSlot = Arc::new(super::Mutex::new(None));
    let stores = StoreRegistry::new("file:oxidezap-pin-publication?mode=memory&cache=shared");
    let (_bot, live, _) = WhatsAppClient::open_session(
        &stores,
        oxidezap_core::AccountId::LEGACY,
        &tx,
        &session,
        super::chat_names::ChatNameResolveSignal::new(),
    )
    .await
    .unwrap();
    let chat: Jid = TEST_PEER.parse().unwrap();
    feed(
        &live.chat_store,
        incoming(wa::Message::text("target"), "target", 1_700_000_000),
    )
    .await;
    for (operation, duration) in [
        ("pin", Some(oxidezap_core::PinDuration::Always)),
        ("unpin", None),
    ] {
        super::mutations::commit_message_pin(
            &live,
            &tx,
            &chat,
            "target".into(),
            operation.into(),
            duration,
        )
        .await;
        let stored = live
            .chat_store
            .pinned_messages(TEST_PEER, whatsapp_rust::wacore::time::now_millis())
            .await
            .unwrap();
        assert_eq!(stored.len(), usize::from(duration.is_some()));
        let mut published = None;
        while let Ok(event) = rx.try_recv() {
            if let oxidezap_core::UiEvent::ChatPinnedMessages { chat_jid, pins } = event {
                assert_eq!(chat_jid, TEST_PEER);
                published = Some(pins);
            }
        }
        assert_eq!(published.unwrap().len(), stored.len());
    }
    live.chat_store.close().await.unwrap();
    super::mutations::commit_message_pin(
        &live,
        &tx,
        &chat,
        "target".into(),
        "accepted".into(),
        Some(oxidezap_core::PinDuration::Days7),
    )
    .await;
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn linked_device_sticker_enrichment_and_removal_share_the_self_key() {
    let (store, client) = test_session("own-sticker-upgrade").await;
    client
        .persistence_manager()
        .modify_device(|device| device.lid = Some("321:1@lid".parse().unwrap()))
        .await;
    let chat: Jid = TEST_PEER.parse().unwrap();
    feed(&store, incoming(wa::Message::text("target"), "target", 100)).await;
    let mut key = wa::MessageKey::default();
    key.id = Some("target".into());
    key.from_me = Some(false);
    key.remote_jid = Some(TEST_PEER.into());
    let now = oxidezap_core::time::now_utc();
    store
        .record_reaction(&chat, &key, "[sticker]", now)
        .unwrap();
    let source = whatsapp_rust::wacore::types::message::MessageSource {
        sender: "321:4@lid".parse().unwrap(),
        is_from_me: true,
        ..Default::default()
    };
    assert_eq!(
        super::history::reaction_sender(
            &client,
            &book_with(&store),
            &source.sender,
            source.is_from_me
        )
        .await,
        "321:1@lid"
    );
    super::record_sticker_upgrade(
        &store,
        &chat,
        &key,
        &source,
        "webp:UklGRg==",
        whatsapp_rust::wacore::Timestamp::from_millis(now.timestamp_millis()).unwrap(),
    )
    .unwrap();
    store.flush().await.unwrap();
    let rows = store.reactions(&chat, "target").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender_jid, Jid::default());
    assert_eq!(rows[0].emoji, "webp:UklGRg==");
    let mut page = [ChatMessage::new_incoming(
        "target".into(),
        TEST_PEER.into(),
        "target".into(),
    )];
    WhatsAppClient::hydrate_reactions(&store, &client, &book_with(&store), &chat, &mut page).await;
    assert_eq!(page[0].reactions["webp:UklGRg=="], ["321:1@lid"]);
    store.record_reaction(&chat, &key, "", now).unwrap();
    store.flush().await.unwrap();
    assert!(store.reactions(&chat, "target").await.unwrap().is_empty());
}

#[tokio::test]
async fn hydrated_reaction_uses_the_original_author_even_when_ids_collide() {
    let (store, client) = test_session("reaction-group-target").await;
    let chat: Jid = TEST_GROUP.parse().unwrap();
    feed(
        &store,
        from(
            TEST_GROUP,
            TEST_PEER,
            None,
            wa::Message::text("original"),
            "shared",
            100,
        ),
    )
    .await;
    let mut key = wa::MessageKey::default();
    key.id = Some("shared".into());
    key.participant = Some(TEST_PEER.to_owned());
    key.from_me = Some(false);
    store
        .record_reaction(&chat, &key, "👍", oxidezap_core::time::now_utc())
        .unwrap();
    store.flush().await.unwrap();
    let mut messages = [
        ChatMessage::new_incoming("shared".into(), "900@lid".into(), "sibling".into()),
        ChatMessage::new_incoming("shared".into(), TEST_PEER.into(), "original".into()),
    ];
    WhatsAppClient::hydrate_reactions(&store, &client, &book_with(&store), &chat, &mut messages)
        .await;
    assert!(messages[0].reactions.is_empty());
    assert!(messages[1].reactions.contains_key("👍"));
}

#[tokio::test]
async fn offline_sticker_reaction_reaches_an_older_loaded_bubble() {
    let (store, client) = test_session("offline-sticker-reaction").await;
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let mut msg = wa::Message::default();
    msg.sticker_message.get_or_insert_default().png_thumbnail = Some(vec![1, 2, 3]);
    let assoc = msg
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
    assoc.parent_message_key.get_or_insert_default().id = Some("older".into());
    let info = live_info(TEST_PEER, TEST_PEER, None, "sticker", 105);
    WhatsAppClient::handle_inbound_message(&msg, &info, &client, &tx, &book_with(&store), false)
        .await;
    assert!(
        matches!(rx.try_recv(),Ok(oxidezap_core::UiEvent::ReactionReceived{message_id,emoji,..}) if message_id=="older" && emoji=="webp:AQID")
    );
    let mut remove = wa::Message::default();
    let reaction = remove.reaction_message.get_or_insert_default();
    reaction.key.get_or_insert_default().id = Some("older".into());
    reaction.text = Some(String::new());
    feed(&store, incoming(remove, "removed", 110)).await;
    WhatsAppClient::handle_inbound_message(&msg, &info, &client, &tx, &book_with(&store), false)
        .await;
    assert!(
        matches!(rx.try_recv(),Ok(oxidezap_core::UiEvent::ReactionReceived{emoji,..}) if emoji.is_empty())
    );
}

#[tokio::test]
async fn live_reaction_alias_matches_the_loaded_group_sender() {
    let (store, client) = test_session("live-reaction-alias").await;
    client
        .add_lid_pn_mapping(
            "111000011112222",
            "559900000001",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .unwrap();
    let lid = "111000011112222@lid";
    feed(
        &store,
        from(
            TEST_GROUP,
            lid,
            None,
            wa::Message::text("target"),
            "older",
            100,
        ),
    )
    .await;
    let names = book_with(&store);
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    for text in ["x", ""] {
        let mut msg = wa::Message::default();
        let reaction = msg.reaction_message.get_or_insert_default();
        reaction.text = Some(text.to_string());
        let key = reaction.key.get_or_insert_default();
        key.id = Some("older".into());
        key.participant = Some(TEST_PEER.into());
        let mut info = live_info(TEST_GROUP, "30003@lid", None, "reaction", 105);
        info.source.is_group = true;
        WhatsAppClient::handle_inbound_message(&msg, &info, &client, &tx, &names, false).await;
        let Ok(oxidezap_core::UiEvent::ReactionReceived {
            target_author,
            emoji,
            ..
        }) = rx.try_recv()
        else {
            panic!("missing reaction");
        };
        assert_eq!(target_author.as_deref(), Some(lid));
        assert_eq!(emoji, text);
    }
}

#[tokio::test]
async fn ambiguous_group_sticker_never_guesses_a_bubble() {
    let (store, client) = test_session("ambiguous-sticker").await;
    for sender in [TEST_PEER, "30003@lid"] {
        feed(
            &store,
            from(
                TEST_GROUP,
                sender,
                None,
                wa::Message::text("target"),
                "same",
                100,
            ),
        )
        .await;
    }
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let mut msg = wa::Message::default();
    msg.sticker_message.get_or_insert_default().png_thumbnail = Some(vec![1, 2, 3]);
    let assoc = msg
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
    assoc.parent_message_key.get_or_insert_default().id = Some("same".into());
    let mut info = live_info(TEST_GROUP, "40004@lid", None, "sticker", 105);
    info.source.is_group = true;
    WhatsAppClient::handle_inbound_message(&msg, &info, &client, &tx, &book_with(&store), false)
        .await;
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn authorless_removal_follows_the_reactors_only_target() {
    let (store, client) = test_session("removal-target").await;
    for sender in [TEST_PEER, "30003@lid"] {
        feed(
            &store,
            from(
                TEST_GROUP,
                sender,
                None,
                wa::Message::text("target"),
                "same",
                100,
            ),
        )
        .await;
    }
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let mut msg = wa::Message::default();
    let reaction = msg.reaction_message.get_or_insert_default();
    reaction.text = Some("x".into());
    let key = reaction.key.get_or_insert_default();
    key.id = Some("same".into());
    key.participant = Some("30003@lid".into());
    feed(
        &store,
        from(TEST_GROUP, "40004@lid", None, msg.clone(), "added", 105),
    )
    .await;
    let reaction = msg.reaction_message.get_or_insert_default();
    reaction.text = Some(String::new());
    reaction.key.get_or_insert_default().participant = None;
    let mut info = live_info(TEST_GROUP, "40004@lid", None, "removed", 106);
    info.source.is_group = true;
    WhatsAppClient::handle_inbound_message(&msg, &info, &client, &tx, &book_with(&store), false)
        .await;
    assert!(
        matches!(rx.try_recv(),Ok(oxidezap_core::UiEvent::ReactionReceived{target_author,..}) if target_author.as_deref()==Some("30003@lid"))
    );
}

#[tokio::test]
async fn redelivered_group_message_and_reactions_use_the_presence_identity() {
    let (store, client) = test_session("live-message-alias").await;
    client
        .add_lid_pn_mapping(
            "111000011112222",
            "559900000001",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .unwrap();
    let lid = "111000011112222@lid";
    for sender in [TEST_PEER, lid] {
        feed(
            &store,
            from(
                TEST_GROUP,
                sender,
                None,
                wa::Message::text("target"),
                "same",
                100,
            ),
        )
        .await;
    }
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let mut info = live_info(TEST_GROUP, lid, None, "same", 100);
    info.source.is_group = true;
    WhatsAppClient::handle_inbound_message(
        &wa::Message::text("target"),
        &info,
        &client,
        &tx,
        &book_with(&store),
        false,
    )
    .await;
    let Ok(oxidezap_core::UiEvent::MessageReceived { message, .. }) = rx.try_recv() else {
        panic!("missing message")
    };
    assert_eq!(message.sender, lid);
    let names = book_with(&store);
    let mut target = wa::MessageKey::default();
    target.id = Some("same".into());
    target.participant = Some(TEST_PEER.into());
    let (author, alt) = super::reaction_target_author(
        &client,
        &names,
        &info.source.chat,
        &info.source,
        &target,
        false,
    )
    .await;
    assert_eq!(author.as_deref(), Some(lid));
    assert_eq!(alt.as_deref(), Some(TEST_PEER));
    assert!(message.accepts_reaction(author.as_deref()));
    let mut rows = [
        ChatMessage::new_incoming("album".into(), TEST_PEER.into(), "parent".into()),
        ChatMessage::new_incoming(
            "child".into(),
            "111000011112222:4@lid".into(),
            "child".into(),
        ),
    ];
    WhatsAppClient::hydrate_sender_names(&store, &client, &mut rows, &names, true).await;
    assert!(rows.iter().all(|row| row.sender == lid));
}

#[tokio::test]
async fn stale_group_withdrawal_publishes_the_committed_reaction() {
    let (store, client) = test_session("reaction-replay-order").await;
    feed(
        &store,
        from(
            TEST_GROUP,
            TEST_PEER,
            None,
            wa::Message::text("older"),
            "target",
            100,
        ),
    )
    .await;
    client
        .add_lid_pn_mapping(
            "111000011112222",
            "559900000001",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .unwrap();
    let msg = |text: &str| {
        let mut body = wa::Message::default();
        let reaction = body.reaction_message.get_or_insert_default();
        reaction.text = Some(text.into());
        let key = reaction.key.get_or_insert_default();
        key.id = Some("target".into());
        key.participant = Some(TEST_PEER.into());
        body
    };
    let reactor = "30003@lid";
    feed(
        &store,
        from(TEST_GROUP, reactor, None, msg("current"), "new", 105),
    )
    .await;
    feed(&store, from(TEST_GROUP, reactor, None, msg(""), "old", 104)).await;
    let (tx, mut rx) = super::ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(super::ui_queue::HistoryBudget::new()),
    );
    let mut info = live_info(TEST_GROUP, reactor, None, "old", 104);
    info.source.is_group = true;
    WhatsAppClient::handle_inbound_message(
        &msg(""),
        &info,
        &client,
        &tx,
        &book_with(&store),
        false,
    )
    .await;
    let Ok(oxidezap_core::UiEvent::ReactionReceived {
        emoji,
        target_author_alt,
        ..
    }) = rx.try_recv()
    else {
        panic!("missing reaction")
    };
    assert_eq!(target_author_alt.as_deref(), Some(TEST_PEER));
    assert_eq!(emoji, "current");
}

#[test]
fn rejected_references_and_transient_routes_are_distinct() {
    use whatsapp_rust::download::{ClientDownloadError, DownloadCause};
    let rejected = ClientDownloadError::ReferenceRejected(Box::new(DownloadCause::NoHosts).into());
    assert!(matches!(
        super::DownloadFailure::from(rejected),
        super::DownloadFailure::Permanent(_)
    ));
    assert!(matches!(
        super::DownloadFailure::from(ClientDownloadError::NoHosts),
        super::DownloadFailure::Transient(_)
    ));
}

mod rich_hooks;

#[tokio::test]
async fn hydration_recovers_a_sticker_annotation_without_a_thumbnail() {
    let (store, client) = test_session("hydrated-sticker").await;
    let chat: Jid = TEST_PEER.parse().unwrap();
    let mut msg = wa::Message::default();
    let sticker = msg.sticker_message.get_or_insert_default();
    sticker.direct_path = Some("/sticker".into());
    sticker.media_key = Some(vec![3; 32]);
    sticker.file_enc_sha256 = Some(vec![7; 32]);
    let assoc = msg
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
    assoc.parent_message_key.get_or_insert_default().id = Some("older".into());
    feed(&store, incoming(wa::Message::text("target"), "older", 100)).await;
    feed(&store, incoming(msg, "annotation", 101)).await;
    let mut page = [ChatMessage::new_incoming(
        "older".into(),
        TEST_PEER.into(),
        "target".into(),
    )];
    WhatsAppClient::hydrate_reactions(&store, &client, &book_with(&store), &chat, &mut page).await;
    let row = &mut page[0];
    let key = row.reactions.keys().next().unwrap();
    assert_ne!(key, "[sticker]");
    let reference = &row.reaction_stickers[key];
    assert_eq!(reference.download.direct_path, "/sticker");
    assert_eq!(reference.download.content_hash(), [7; 32]);
    assert_eq!(row.reactions[key], [TEST_PEER]);
    row.add_reaction(String::new(), TEST_PEER.into());
    assert!(row.reaction_stickers.is_empty());
}
