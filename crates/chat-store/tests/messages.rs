//! What an arriving message leaves behind: the chat row, the message row,
//! the contact the push name lands on — and the rows that stand in for a
//! message nothing could decrypt.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;

#[tokio::test]
async fn channel_sticker_pack_keeps_metadata_and_proto_after_storage() {
    let (_store, chat_store) = test_store().await;
    let channel = "120363000000000001@newsletter";
    let mut pack = wa::message::StickerPackMessage::default();
    pack.name = Some("Example animals".into());
    pack.caption = Some("Example caption".into());
    let mut proto = wa::Message::default();
    proto.sticker_pack_message = MessageField::some(pack);
    let expected = oxidezap_chat_store::sticker_pack_text(&proto).unwrap();
    feed(
        &chat_store,
        [message_event(
            proto.clone(),
            incoming_info(channel, channel, "PACK", 1_700_000_000),
        )],
    )
    .await;
    let rows = chat_store.messages(&jid(channel), None, 10).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text.as_deref(), Some(expected.as_str()));
    assert_eq!(rows[0].message.as_deref(), Some(&proto));
}

#[tokio::test]
async fn live_text_message_materializes_chat_and_message() {
    let (_store, chat_store) = test_store().await;

    let mut info = incoming_info(PEER, PEER, "MSG-1", 1_700_000_000);
    info.push_name = "Alice Example".into();
    feed(&chat_store, [message_event(wa::Message::text("olá"), info)]).await;

    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].jid, jid(PEER));
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("olá"));
    assert_eq!(chats[0].unread_count, 1);

    let messages = chat_store.messages(&jid(PEER), None, 10).await.unwrap();
    assert_eq!(messages.len(), 1);
    let msg = &messages[0];
    assert_eq!(msg.id, "MSG-1");
    assert_eq!(msg.kind, MessageKind::Text);
    assert_eq!(msg.text.as_deref(), Some("olá"));
    assert!(!msg.from_me);
    // The stored proto round-trips.
    let proto = msg.message.as_ref().expect("decoded proto");
    assert_eq!(proto.conversation.as_deref(), Some("olá"));

    // Live push name landed in contacts.
    let contact = chat_store.contact(&jid(PEER)).await.unwrap().unwrap();
    assert_eq!(contact.push_name.as_deref(), Some("Alice Example"));
    assert_eq!(contact.display_name(), Some("Alice Example"));
}

#[tokio::test]
async fn same_id_from_two_group_senders_keeps_both_rows() {
    let (_store, chat_store) = test_store().await;
    let second_sender = "559900000002@s.whatsapp.net";

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("from first"),
                incoming_info(GROUP, PEER, "REUSED-ID", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("from second"),
                incoming_info(GROUP, second_sender, "REUSED-ID", 1_700_000_001),
            ),
        ],
    )
    .await;

    let messages = chat_store.messages(&jid(GROUP), None, 10).await.unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().any(|message| {
        message.sender_jid == jid(PEER) && message.text.as_deref() == Some("from first")
    }));
    assert!(messages.iter().any(|message| {
        message.sender_jid == jid(second_sender) && message.text.as_deref() == Some("from second")
    }));
}

#[tokio::test]
async fn delete_for_me_targets_only_the_named_group_sender() {
    let (_store, chat_store) = test_store().await;
    let second_sender = "559900000002@s.whatsapp.net";
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("from first"),
                incoming_info(GROUP, PEER, "DELETE-REUSED", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("from second"),
                incoming_info(GROUP, second_sender, "DELETE-REUSED", 1_700_000_001),
            ),
            Event::DeleteMessageForMeUpdate(
                wacore::types::events::DeleteMessageForMeUpdate::builder()
                    .chat_jid(jid(GROUP))
                    .maybe_participant_jid(Some(jid(PEER)))
                    .message_id("DELETE-REUSED".into())
                    .from_me(false)
                    .timestamp(sdk_timestamp(ts(1_700_000_002)))
                    .action(Box::new(
                        wa::sync_action_value::DeleteMessageForMeAction::default(),
                    ))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;

    let messages = chat_store.messages(&jid(GROUP), None, 10).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].sender_jid, jid(second_sender));
}

#[tokio::test]
async fn replay_of_same_id_sender_pair_does_not_reinvalidate() {
    let (_store, chat_store) = test_store().await;
    let second_sender = "559900000002@s.whatsapp.net";
    let events = [
        message_event(
            wa::Message::text("from first"),
            incoming_info(GROUP, PEER, "REPLAY-ID", 1_700_000_000),
        ),
        message_event(
            wa::Message::text("from second"),
            incoming_info(GROUP, second_sender, "REPLAY-ID", 1_700_000_001),
        ),
    ];
    feed(&chat_store, events.clone()).await;
    let mut changes = chat_store.subscribe();
    feed(&chat_store, events).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), changes.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn business_verified_name_is_learned_from_live_messages() {
    let (_store, chat_store) = test_store().await;

    let mut info = incoming_info(PEER, PEER, "MSG-BIZ-1", 1_700_000_000);
    info.verified_name = Some(Box::new(wacore::stanza::business::VerifiedName {
        name: Some("Fictitious Biz Ltd".into()),
        serial: Some("12345".into()),
        issuer: Some("smb:wa".into()),
        verified_level: None,
        certificate: None,
    }));
    feed(
        &chat_store,
        [message_event(wa::Message::text("promo"), info)],
    )
    .await;

    let contact = chat_store.contact(&jid(PEER)).await.unwrap().unwrap();
    assert_eq!(contact.business_name.as_deref(), Some("Fictitious Biz Ltd"));
    // No address-book or push name: the verified name is the display name.
    assert_eq!(contact.display_name(), Some("Fictitious Biz Ltd"));
}

#[tokio::test]
async fn later_message_without_verified_name_keeps_business_name() {
    let (_store, chat_store) = test_store().await;

    let mut info = incoming_info(PEER, PEER, "MSG-BIZ-2", 1_700_000_000);
    info.verified_name = Some(Box::new(wacore::stanza::business::VerifiedName {
        name: Some("Fictitious Biz Ltd".into()),
        serial: None,
        issuer: None,
        verified_level: None,
        certificate: None,
    }));
    let plain = incoming_info(PEER, PEER, "MSG-BIZ-3", 1_700_000_100);
    feed(
        &chat_store,
        [
            message_event(wa::Message::text("promo"), info),
            message_event(wa::Message::text("follow-up"), plain),
        ],
    )
    .await;

    let contact = chat_store.contact(&jid(PEER)).await.unwrap().unwrap();
    assert_eq!(contact.business_name.as_deref(), Some("Fictitious Biz Ltd"));
}

#[tokio::test]
async fn nameless_verified_cert_creates_no_contact_row() {
    let (_store, chat_store) = test_store().await;

    let mut info = incoming_info(PEER, PEER, "MSG-BIZ-4", 1_700_000_000);
    info.verified_name = Some(Box::new(wacore::stanza::business::VerifiedName {
        name: None,
        serial: None,
        issuer: None,
        verified_level: None,
        certificate: Some(vec![0xff, 0x13]),
    }));
    feed(&chat_store, [message_event(wa::Message::text("hi"), info)]).await;

    assert!(chat_store.contact(&jid(PEER)).await.unwrap().is_none());
}

/// A vote in a poll used to raise the conversation to the top of the list
/// with a blank preview and add one to a badge nobody could clear: the row
/// went in as "unknown" and no bubble corresponds to it, so opening the chat
/// reads nothing.
#[tokio::test]
async fn a_vote_does_not_raise_an_unclearable_badge() {
    let (_store, chat_store) = test_store().await;

    let vote = {
        let mut constructed: wa::Message = Default::default();
        constructed.poll_update_message =
            MessageField::some(wa::message::PollUpdateMessage::default());
        constructed
    };
    feed(
        &chat_store,
        [message_event(
            vote,
            incoming_info(PEER, PEER, "MSG-VOTE", 1_700_000_000),
        )],
    )
    .await;

    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
    assert!(
        chat_store.chats(false, 10).await.unwrap().is_empty(),
        "a vote amends a poll; it is not a conversation"
    );
}

/// A message inside a wrapper `get_base_message` does not peel classified as
/// "unknown", so it landed as a blank bubble carrying an unread badge instead
/// of as the text it is.
#[tokio::test]
async fn a_wrapped_message_is_still_the_message_inside_it() {
    let (_store, chat_store) = test_store().await;

    let wrapped = {
        let mut constructed: wa::Message = Default::default();
        constructed.group_mentioned_message = MessageField::some({
            let mut constructed: wa::message::FutureProofMessage = Default::default();
            constructed.message = MessageField::some(wa::Message::text("bom dia"));
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        [message_event(
            wrapped,
            incoming_info(GROUP, PEER, "MSG-WRAP", 1_700_000_000),
        )],
    )
    .await;

    let msg = chat_store
        .message(&jid(GROUP), "MSG-WRAP")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.kind, MessageKind::Text);
    assert_eq!(msg.text.as_deref(), Some("bom dia"));
}

#[tokio::test]
async fn undecryptable_placeholder_is_replaced_by_recovery() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    let info = incoming_info(PEER, PEER, "MSG-U", 1_700_000_000);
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
    let placeholder = chat_store.message(&chat, "MSG-U").await.unwrap().unwrap();
    assert_eq!(placeholder.kind, MessageKind::Undecryptable);
    assert!(placeholder.message.is_none());

    // PDO/retry later recovers the real content under the same id.
    feed(
        &chat_store,
        [message_event(wa::Message::text("recovered"), info)],
    )
    .await;
    let recovered = chat_store.message(&chat, "MSG-U").await.unwrap().unwrap();
    assert_eq!(recovered.kind, MessageKind::Text);
    assert_eq!(recovered.text.as_deref(), Some("recovered"));
}

fn unavailable_event(
    id: &str,
    ts_secs: i64,
    unavailable_type: wacore::types::events::UnavailableType,
) -> Event {
    Event::UndecryptableMessage(
        wacore::types::events::UndecryptableMessage::builder()
            .info(Arc::new(incoming_info(PEER, PEER, id, ts_secs)))
            .is_unavailable(true)
            .unavailable_type(unavailable_type)
            .decrypt_fail_mode(wacore::types::events::DecryptFailMode::Show)
            .build(),
    )
}

/// The three unrecoverable fanouts are content the phone never shares with a
/// companion, so their rows are permanent by design. Flattening them into the
/// generic placeholder left a frontend rendering "waiting for this message"
/// for something that will never arrive.
#[tokio::test]
async fn unrecoverable_fanouts_keep_their_type() {
    use wacore::types::events::UnavailableType;

    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);
    let cases = [
        (UnavailableType::ViewOnce, MessageKind::ViewOnce, "MSG-VO"),
        (UnavailableType::Hosted, MessageKind::Hosted, "MSG-HO"),
        (UnavailableType::Bot, MessageKind::Bot, "MSG-BO"),
    ];

    for (at, (unavailable_type, _, id)) in cases.iter().enumerate() {
        feed(
            &chat_store,
            [unavailable_event(
                id,
                1_700_000_000 + at as i64,
                *unavailable_type,
            )],
        )
        .await;
    }

    for (unavailable_type, expected, id) in cases {
        let row = chat_store
            .message(&chat, id)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{unavailable_type:?} should materialize"));
        assert_eq!(row.kind, expected, "{unavailable_type:?}");
        assert!(row.message.is_none(), "{unavailable_type:?}: no content");
    }

    // The chat preview carries it too, so a chat list can render the chip
    // without opening the thread.
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_kind, Some(MessageKind::Bot));
}

/// A plain fanout is still recoverable — PDO may fill it in — so it must keep
/// the placeholder kind and the "yet" it implies.
#[tokio::test]
async fn a_recoverable_fanout_stays_undecryptable() {
    use wacore::types::events::UnavailableType;

    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);
    feed(
        &chat_store,
        [unavailable_event(
            "MSG-PLAIN",
            1_700_000_000,
            UnavailableType::Unknown,
        )],
    )
    .await;

    assert_eq!(
        chat_store
            .message(&chat, "MSG-PLAIN")
            .await
            .unwrap()
            .unwrap()
            .kind,
        MessageKind::Undecryptable
    );
}

/// The labels are on-disk values, so a reader on an older build still round
/// trips them rather than losing the row.
#[test]
fn unavailable_kind_labels_are_stable() {
    for (kind, label) in [
        (MessageKind::ViewOnce, "view_once"),
        (MessageKind::Hosted, "hosted"),
        (MessageKind::Bot, "bot"),
        (MessageKind::Undecryptable, "undecryptable"),
    ] {
        assert_eq!(kind.as_str(), label);
    }
}

/// Attachment paging must not skip same-timestamp items when the boundary
/// message is deleted for you between pages, on any tab.
#[tokio::test]
async fn shared_media_pages_survive_deleted_boundary() {
    use oxidezap_chat_store::SharedMediaFilter;
    let (_store, chat_store) = test_store().await;
    let at = 1_700_000_000;

    let image = || {
        let mut msg: wa::Message = Default::default();
        msg.image_message = MessageField::some(wa::message::ImageMessage::default());
        msg
    };
    let document = || {
        let mut msg: wa::Message = Default::default();
        msg.document_message = MessageField::some(wa::message::DocumentMessage::default());
        msg
    };
    feed(
        &chat_store,
        [
            message_event(image(), incoming_info(PEER, PEER, "IMG-1", at)),
            message_event(image(), incoming_info(PEER, PEER, "IMG-2", at)),
            message_event(image(), incoming_info(PEER, PEER, "IMG-3", at)),
            message_event(document(), incoming_info(PEER, PEER, "DOC-1", at)),
            message_event(document(), incoming_info(PEER, PEER, "DOC-2", at)),
            message_event(
                wa::Message::text("see https://example.com/a"),
                incoming_info(PEER, PEER, "LINK-1", at),
            ),
            message_event(
                wa::Message::text("see https://example.com/b"),
                incoming_info(PEER, PEER, "LINK-2", at),
            ),
        ],
    )
    .await;

    // First page of each tab (limit 1), then delete those boundaries.
    let mut boundaries = Vec::new();
    for tab in [
        SharedMediaFilter::Media,
        SharedMediaFilter::Docs,
        SharedMediaFilter::Links,
    ] {
        let page = chat_store
            .shared_media_before(PEER, tab, None, 1)
            .await
            .unwrap();
        assert_eq!(page.len(), 1);
        boundaries.push((tab, page.into_iter().next().unwrap()));
    }
    for (_, boundary) in &boundaries {
        feed(
            &chat_store,
            [Event::DeleteMessageForMeUpdate(
                wacore::types::events::DeleteMessageForMeUpdate::builder()
                    .chat_jid(jid(PEER))
                    .maybe_participant_jid(Some(jid(PEER)))
                    .message_id(boundary.id.clone())
                    .from_me(false)
                    .timestamp(sdk_timestamp(ts(at + 10)))
                    .action(Box::new(
                        wa::sync_action_value::DeleteMessageForMeAction::default(),
                    ))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            )],
        )
        .await;
    }

    let expected: [(SharedMediaFilter, &[&str]); 3] = [
        (SharedMediaFilter::Media, &["IMG-2", "IMG-1"]),
        (SharedMediaFilter::Docs, &["DOC-1"]),
        (SharedMediaFilter::Links, &["LINK-1"]),
    ];
    for ((tab, boundary), (_, want)) in boundaries.iter().zip(expected.iter()) {
        // Exact cursor form: precisely the unseen remainder.
        let page = chat_store
            .shared_media_before(PEER, *tab, Some(MessageCursor::from(boundary)), 10)
            .await
            .unwrap();
        assert_eq!(
            page.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            *want,
            "{tab:?} cursor page"
        );
        // Legacy (before_ms, before_id) form: no skip either.
        let legacy = chat_store
            .shared_media(
                PEER,
                *tab,
                Some(boundary.timestamp.timestamp_millis()),
                Some(&boundary.id),
                10,
            )
            .await
            .unwrap();
        for id in *want {
            assert!(
                legacy.iter().any(|m| m.id == *id),
                "{tab:?} legacy page skipped {id}: {legacy:?}"
            );
        }
    }
}

#[tokio::test]
async fn shared_media_all_before_excludes_status_channels_and_broadcasts() {
    use oxidezap_chat_store::SharedMediaFilter;
    let (_store, chat_store) = test_store().await;
    let at = 1_700_000_000;

    let image = || {
        let mut msg: wa::Message = Default::default();
        msg.image_message = MessageField::some(wa::message::ImageMessage::default());
        msg
    };
    let document = || {
        let mut msg: wa::Message = Default::default();
        msg.document_message = MessageField::some(wa::message::DocumentMessage::default());
        msg
    };

    const LID_PEER: &str = "1234567890@lid";
    const GROUP: &str = "120363000000000001@g.us";
    const STATUS: &str = "status@broadcast";
    const CHANNEL: &str = "120363000000000002@newsletter";
    const BROADCAST: &str = "1700000000@broadcast";

    feed(
        &chat_store,
        [
            message_event(image(), incoming_info(PEER, PEER, "IMG-DM", at + 1)),
            message_event(
                image(),
                incoming_info(LID_PEER, LID_PEER, "IMG-LID", at + 2),
            ),
            message_event(image(), incoming_info(GROUP, PEER, "IMG-GRP", at + 3)),
            message_event(image(), incoming_info(STATUS, PEER, "IMG-STATUS", at + 4)),
            message_event(image(), incoming_info(CHANNEL, CHANNEL, "IMG-CH", at + 5)),
            message_event(image(), incoming_info(BROADCAST, PEER, "IMG-BC", at + 6)),
            message_event(document(), incoming_info(PEER, PEER, "DOC-DM", at + 1)),
            message_event(document(), incoming_info(GROUP, PEER, "DOC-GRP", at + 2)),
            message_event(
                document(),
                incoming_info(CHANNEL, CHANNEL, "DOC-CH", at + 3),
            ),
            message_event(
                wa::Message::text("see https://example.com/dm"),
                incoming_info(PEER, PEER, "LINK-DM", at + 1),
            ),
            message_event(
                wa::Message::text("see https://example.com/grp"),
                incoming_info(GROUP, PEER, "LINK-GRP", at + 2),
            ),
            message_event(
                wa::Message::text("see https://example.com/ch"),
                incoming_info(CHANNEL, CHANNEL, "LINK-CH", at + 3),
            ),
            message_event(
                wa::Message::text("see https://example.com/status"),
                incoming_info(STATUS, PEER, "LINK-STATUS", at + 4),
            ),
        ],
    )
    .await;

    let first_page = chat_store
        .shared_media_all_before(SharedMediaFilter::Media, None, 2)
        .await
        .unwrap();
    assert_eq!(
        first_page.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["IMG-GRP", "IMG-LID"]
    );
    let second_page = chat_store
        .shared_media_all_before(
            SharedMediaFilter::Media,
            Some(MessageCursor::from(first_page.last().unwrap())),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        second_page
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["IMG-DM"]
    );

    let docs = chat_store
        .shared_media_all_before(SharedMediaFilter::Docs, None, 10)
        .await
        .unwrap();
    assert_eq!(
        docs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["DOC-GRP", "DOC-DM"]
    );

    let links = chat_store
        .shared_media_all_before(SharedMediaFilter::Links, None, 10)
        .await
        .unwrap();
    assert_eq!(
        links.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["LINK-GRP", "LINK-DM"]
    );
}

#[tokio::test]
async fn view_once_is_hidden_from_shared_media_and_backfill_even_on_upgrade() {
    use oxidezap_chat_store::SharedMediaFilter;

    let (db, store) = test_store().await;
    let mut image = wa::message::ImageMessage::default();
    image.caption = Some("https://example.invalid/private".into());
    image.view_once = Some(true);
    let mut proto = wa::Message::default();
    proto.image_message = MessageField::some(image);
    feed(
        &store,
        [message_event(
            proto.clone(),
            incoming_info(PEER, PEER, "PRIVATE", 1_700_000_000),
        )],
    )
    .await;
    store
        .record_outgoing(&jid(PEER), "OWN", &proto, ts(1_700_000_001))
        .unwrap();
    store.flush().await.unwrap();
    for upgraded in [false, true] {
        if upgraded {
            db.shared().run(|conn| {
                diesel::sql_query("UPDATE messages SET kind = 'image', text_content = 'https://example.invalid/private'").execute(conn).map_err(db_err)?;
                diesel::sql_query("UPDATE chat_store_meta SET value = '2026-12-09-v3' WHERE key = 'message_kind_classifier'").execute(conn).map_err(db_err)?;
                Ok(())
            }).await.unwrap();
            ChatStore::prepare(&db).await.unwrap();
        }
        for id in ["PRIVATE", "OWN"] {
            let row = store.message(&jid(PEER), id).await.unwrap().unwrap();
            assert_eq!(row.kind, MessageKind::ViewOnce);
            assert_eq!(row.text.as_deref(), Some("① Photo"));
            assert!(row.message.is_some());
        }
        assert!(
            store
                .pending_media_messages(None, 10)
                .await
                .unwrap()
                .is_empty()
        );
        for tab in [SharedMediaFilter::Media, SharedMediaFilter::Links] {
            assert!(
                store
                    .shared_media_before(PEER, tab, None, 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(
                store
                    .shared_media_all_before(tab, None, 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        #[cfg(feature = "search")]
        assert!(
            store
                .search_messages("private", 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
