//! Edits, revokes and the tombstones they leave.
//!
//! A revoked message is a fact rather than a sentence, so most of these ask
//! what happens when the amendment and its target arrive in the wrong order:
//! a revoke before the content it takes back, an edit after it.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;

#[tokio::test]
async fn edit_updates_and_revoke_tombstones() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("typo"),
            incoming_info(PEER, PEER, "MSG-E", 1_700_000_000),
        )],
    )
    .await;

    // Edit arrives as protocolMessage MESSAGE_EDIT targeting the original id.
    let edit = {
        let mut constructed: wa::Message = Default::default();
        constructed.protocol_message = MessageField::some({
            let mut constructed: wa::message::ProtocolMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-E".into());
                constructed
            });
            constructed.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
            constructed.edited_message =
                MessageField::from_box(Box::new(wa::Message::text("fixed")));
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        [message_event(
            edit,
            incoming_info(PEER, PEER, "MSG-E2", 1_700_000_050),
        )],
    )
    .await;
    let msg = chat_store.message(&chat, "MSG-E").await.unwrap().unwrap();
    assert_eq!(msg.text.as_deref(), Some("fixed"));
    assert!(msg.edited_at.is_some());
    assert!(!msg.revoked);
    // The edit protocol message itself must not create a bubble row.
    assert!(chat_store.message(&chat, "MSG-E2").await.unwrap().is_none());

    let revoke = revoke("MSG-E");
    feed(
        &chat_store,
        [message_event(
            revoke,
            incoming_info(PEER, PEER, "MSG-E3", 1_700_000_060),
        )],
    )
    .await;
    let msg = chat_store.message(&chat, "MSG-E").await.unwrap().unwrap();
    assert!(msg.revoked);
    assert!(msg.text.is_none());
    assert!(msg.message.is_none());
}

#[tokio::test]
async fn local_edit_updates_own_message_and_preview() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    chat_store
        .record_outgoing(
            &chat,
            "OUT-EDIT",
            &wa::Message::text("typo"),
            ts(1_700_000_000),
        )
        .unwrap();
    chat_store
        .record_edit(
            &chat,
            "OUT-EDIT",
            &wa::Message::text("fixed"),
            ts(1_700_000_050),
        )
        .unwrap();
    chat_store.flush().await.unwrap();

    let msg = chat_store
        .message(&chat, "OUT-EDIT")
        .await
        .unwrap()
        .unwrap();
    assert!(msg.from_me);
    assert_eq!(msg.text.as_deref(), Some("fixed"));
    assert_eq!(
        msg.message
            .as_deref()
            .and_then(|message| message.conversation.as_deref()),
        Some("fixed")
    );
    assert_eq!(
        msg.edited_at.map(|timestamp| timestamp.timestamp()),
        Some(1_700_000_050)
    );
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("fixed"));

    // The local API keeps the event path's monotonic edit semantics.
    chat_store
        .record_edit(
            &chat,
            "OUT-EDIT",
            &wa::Message::text("stale"),
            ts(1_700_000_025),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let msg = chat_store
        .message(&chat, "OUT-EDIT")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.text.as_deref(), Some("fixed"));
}

#[tokio::test]
async fn local_delete_for_me_removes_own_copy_without_a_tombstone() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);
    chat_store
        .record_outgoing(
            &chat,
            "OUT-LOCAL-DELETE",
            &wa::Message::text("private"),
            ts(1_700_000_000),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    chat_store
        .record_delete_for_me(
            &chat,
            "OUT-LOCAL-DELETE",
            true,
            None,
            1_700_000_000_000,
            ts(1_700_000_000),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    assert!(
        chat_store
            .message(&chat, "OUT-LOCAL-DELETE")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn local_revoke_tombstones_own_message_and_absorbs_edits() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    chat_store
        .record_outgoing(
            &chat,
            "OUT-REVOKE",
            &wa::Message::text("delete me"),
            ts(1_700_000_000),
        )
        .unwrap();
    chat_store
        .record_revoke(&chat, "OUT-REVOKE", ts(1_700_000_050))
        .unwrap();
    chat_store.flush().await.unwrap();

    let msg = chat_store
        .message(&chat, "OUT-REVOKE")
        .await
        .unwrap()
        .unwrap();
    assert!(msg.revoked);
    assert!(msg.text.is_none());
    assert!(msg.message.is_none());
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert!(chats[0].last_message_preview.is_none());

    chat_store
        .record_edit(
            &chat,
            "OUT-REVOKE",
            &wa::Message::text("resurrected"),
            ts(1_700_000_100),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let msg = chat_store
        .message(&chat, "OUT-REVOKE")
        .await
        .unwrap()
        .unwrap();
    assert!(msg.revoked);
    assert!(msg.text.is_none());
}

#[tokio::test]
async fn local_amendments_do_not_mutate_a_colliding_peer_message() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("peer content"),
            incoming_info(GROUP, PEER, "COLLIDING-ID", 1_700_000_000),
        )],
    )
    .await;
    chat_store
        .record_outgoing(
            &chat,
            "COLLIDING-ID",
            &wa::Message::text("own colliding content"),
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store
        .record_edit(
            &chat,
            "COLLIDING-ID",
            &wa::Message::text("own edit"),
            ts(1_700_000_020),
        )
        .unwrap();
    chat_store
        .record_revoke(&chat, "COLLIDING-ID", ts(1_700_000_030))
        .unwrap();
    chat_store.flush().await.unwrap();

    assert!(matches!(
        chat_store.message(&chat, "COLLIDING-ID").await,
        Err(oxidezap_chat_store::ChatStoreError::AmbiguousMessageId)
    ));
    let rows = chat_store.messages(&chat, None, 100).await.unwrap();
    let copies: Vec<_> = rows.iter().filter(|row| row.id == "COLLIDING-ID").collect();
    assert_eq!(copies.len(), 2);
    let peer = copies.iter().find(|row| !row.from_me).unwrap();
    assert_eq!(peer.sender_jid, jid(PEER));
    assert_eq!(peer.text.as_deref(), Some("peer content"));
    assert!(!peer.revoked);
    let own = copies.iter().find(|row| row.from_me).unwrap();
    assert!(own.revoked);
    assert!(own.text.is_none());
}

#[tokio::test]
async fn revoke_before_content_is_not_resurrected() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    // Offline drain can deliver the revoke before the content it targets.
    let revoke = revoke("MSG-RB");
    feed(
        &chat_store,
        [message_event(
            revoke,
            incoming_info(PEER, PEER, "MSG-RB2", 1_700_000_010),
        )],
    )
    .await;
    let tombstone = chat_store.message(&chat, "MSG-RB").await.unwrap().unwrap();
    assert!(tombstone.revoked);

    // The content arriving later (redelivery path, overwrite=true) must not
    // un-revoke the tombstone.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("too late"),
            incoming_info(PEER, PEER, "MSG-RB", 1_700_000_000),
        )],
    )
    .await;
    let still_revoked = chat_store.message(&chat, "MSG-RB").await.unwrap().unwrap();
    assert!(still_revoked.revoked);
    assert!(still_revoked.text.is_none());
    // ...and the skipped redelivery must not surface its content in the
    // chat-list preview either.
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert!(
        chats
            .iter()
            .all(|c| c.last_message_preview.as_deref() != Some("too late"))
    );
}

#[tokio::test]
async fn edit_of_revoked_message_is_a_no_op() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("original"),
            incoming_info(PEER, PEER, "MSG-ER", 1_700_000_000),
        )],
    )
    .await;
    let revoke = revoke("MSG-ER");
    feed(
        &chat_store,
        [message_event(
            revoke,
            incoming_info(PEER, PEER, "MSG-ER2", 1_700_000_010),
        )],
    )
    .await;

    // An edit targeting the tombstone must not resurrect content.
    let edit = {
        let mut constructed: wa::Message = Default::default();
        constructed.protocol_message = MessageField::some({
            let mut constructed: wa::message::ProtocolMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-ER".into());
                constructed
            });
            constructed.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
            constructed.edited_message =
                MessageField::from_box(Box::new(wa::Message::text("resurrected")));
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        [message_event(
            edit,
            incoming_info(PEER, PEER, "MSG-ER3", 1_700_000_020),
        )],
    )
    .await;
    let msg = chat_store.message(&chat, "MSG-ER").await.unwrap().unwrap();
    assert!(msg.revoked);
    assert!(msg.text.is_none());
    assert!(msg.message.is_none());
}

#[tokio::test]
async fn edit_of_latest_message_refreshes_preview_and_stale_edit_is_ignored() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("original"),
            incoming_info(PEER, PEER, "MSG-EP", 1_700_000_000),
        )],
    )
    .await;

    let edit_with = |text: &str, id: &str, ts: i64| {
        message_event(
            {
                let mut constructed: wa::Message = Default::default();
                constructed.protocol_message = MessageField::some({
                    let mut constructed: wa::message::ProtocolMessage = Default::default();
                    constructed.key = MessageField::some({
                        let mut constructed: wa::MessageKey = Default::default();
                        constructed.id = Some("MSG-EP".into());
                        constructed
                    });
                    constructed.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
                    constructed.edited_message =
                        MessageField::from_box(Box::new(wa::Message::text(text)));
                    constructed
                });
                constructed
            },
            incoming_info(PEER, PEER, id, ts),
        )
    };

    feed(&chat_store, [edit_with("edited", "E1", 1_700_000_100)]).await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("edited"));

    // A stale edit (older than the applied one) must not roll content back.
    feed(&chat_store, [edit_with("stale", "E2", 1_700_000_050)]).await;
    let msg = chat_store.message(&chat, "MSG-EP").await.unwrap().unwrap();
    assert_eq!(msg.text.as_deref(), Some("edited"));
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("edited"));
}

#[tokio::test]
async fn own_phone_revoke_tombstone_keeps_target_from_me() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    // Our linked phone supplies both an own envelope and key.fromMe = true.
    // The same key bit in a peer envelope would name the peer's message.
    let revoke = revoke_key({
        let mut constructed: wa::MessageKey = Default::default();
        constructed.id = Some("MSG-FM".into());
        constructed.from_me = Some(true);
        constructed
    });
    let mut info = incoming_info(
        PEER,
        "559900000099@s.whatsapp.net",
        "MSG-FM2",
        1_700_000_000,
    );
    info.source.is_from_me = true;
    feed(&chat_store, [message_event(revoke, info)]).await;
    let tombstone = chat_store.message(&chat, "MSG-FM").await.unwrap().unwrap();
    assert!(tombstone.revoked);
    assert!(tombstone.from_me);
}

#[tokio::test]
async fn recompute_does_not_resurrect_tombstone_kind() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("older"),
                incoming_info(PEER, PEER, "MSG-T1", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("newest, will be revoked"),
                incoming_info(PEER, PEER, "MSG-T2", 1_700_000_100),
            ),
        ],
    )
    .await;
    let revoke = revoke("MSG-T2");
    feed(
        &chat_store,
        [message_event(
            revoke,
            incoming_info(PEER, PEER, "MSG-T3", 1_700_000_200),
        )],
    )
    .await;

    // Deleting the OLDER row forces a recompute whose newest row is the
    // tombstone: neither its text (None already) nor its pre-revoke kind may
    // come back.
    feed(
        &chat_store,
        [delete_for_me(
            chat.clone(),
            "MSG-T1",
            false,
            ts(1_700_000_300),
        )],
    )
    .await;
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert!(chats[0].last_message_preview.is_none());
    assert!(chats[0].last_message_kind.is_none());
}

#[tokio::test]
async fn cross_sender_id_reuse_cannot_rewrite_a_message() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let mallory = "559900000066@s.whatsapp.net";

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("victim's original words"),
            incoming_info(GROUP, PEER, "MSG-VIC", 1_700_000_000),
        )],
    )
    .await;

    // Message ids are sender-chosen: a different participant reusing the id
    // gets its own row and never rewrites the victim's row.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("attacker rewrite"),
            incoming_info(GROUP, mallory, "MSG-VIC", 1_700_000_100),
        )],
    )
    .await;

    assert!(matches!(
        chat_store.message(&chat, "MSG-VIC").await,
        Err(oxidezap_chat_store::ChatStoreError::AmbiguousMessageId)
    ));
    let msg = chat_store
        .messages(&chat, None, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|message| message.sender_jid == jid(PEER))
        .expect("victim row");
    assert_eq!(msg.text.as_deref(), Some("victim's original words"));
    assert_eq!(msg.sender_jid, jid(PEER));
}

#[tokio::test]
async fn admin_revoke_tombstone_keeps_target_author() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let admin = "559900000077@s.whatsapp.net";
    let author = "559900000088@s.whatsapp.net";

    // Admin revoke arriving BEFORE the original: the tombstone must attribute
    // the message to its author (revoke key participant), not to the admin.
    let revoke = revoke_key({
        let mut constructed: wa::MessageKey = Default::default();
        constructed.id = Some("MSG-ADM".into());
        constructed.from_me = Some(false);
        constructed.participant = Some(author.into());
        constructed
    });
    feed(
        &chat_store,
        [message_event(
            revoke,
            incoming_info(GROUP, admin, "MSG-ADM2", 1_700_000_000),
        )],
    )
    .await;
    let tombstone = chat_store.message(&chat, "MSG-ADM").await.unwrap().unwrap();
    assert!(tombstone.revoked);
    assert_eq!(tombstone.sender_jid, jid(author));
}

#[tokio::test]
async fn redelivery_after_edit_keeps_edited_content() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    let original = || {
        message_event(
            wa::Message::text("original"),
            incoming_info(PEER, PEER, "MSG-RED", 1_700_000_000),
        )
    };
    feed(&chat_store, [original()]).await;
    let edit = {
        let mut constructed: wa::Message = Default::default();
        constructed.protocol_message = MessageField::some({
            let mut constructed: wa::message::ProtocolMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-RED".into());
                constructed
            });
            constructed.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
            constructed.edited_message =
                MessageField::from_box(Box::new(wa::Message::text("edited")));
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        [message_event(
            edit,
            incoming_info(PEER, PEER, "MSG-RED2", 1_700_000_100),
        )],
    )
    .await;

    // A duplicate delivery of the PRE-edit original must not roll content back.
    feed(&chat_store, [original()]).await;
    let msg = chat_store.message(&chat, "MSG-RED").await.unwrap().unwrap();
    assert_eq!(msg.text.as_deref(), Some("edited"));
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("edited"));
}

#[tokio::test]
async fn early_tombstone_materializes_without_badging_the_chat() {
    let (_store, chat_store) = test_store().await;

    // A revoke for a message we never saw, in a chat we never saw: the chat
    // must still appear without claiming an unread message.
    let revoke = revoke("MSG-GHOST");
    feed(
        &chat_store,
        [message_event(
            revoke,
            incoming_info(PEER, PEER, "MSG-GHOST2", 1_700_000_000),
        )],
    )
    .await;

    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].jid, jid(PEER));
    assert!(chats[0].last_message_at.is_some());
    assert!(chats[0].last_message_preview.is_none());
    assert_eq!(chats[0].unread_count, 0);
}

#[tokio::test]
async fn edit_before_target_materializes_edited_content() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    // Offline drain reordering: the edit is applied before the original.
    let edit = {
        let mut constructed: wa::Message = Default::default();
        constructed.protocol_message = MessageField::some({
            let mut constructed: wa::message::ProtocolMessage = Default::default();
            constructed.key = MessageField::some({
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MSG-EB".into());
                constructed
            });
            constructed.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
            constructed.edited_message =
                MessageField::from_box(Box::new(wa::Message::text("fixed")));
            constructed
        });
        constructed
    };
    feed(
        &chat_store,
        [message_event(
            edit,
            incoming_info(PEER, PEER, "MSG-EB2", 1_700_000_050),
        )],
    )
    .await;

    // The edited content materializes up front and badges like the original.
    let msg = chat_store.message(&chat, "MSG-EB").await.unwrap().unwrap();
    assert_eq!(msg.text.as_deref(), Some("fixed"));
    assert!(msg.edited_at.is_some());
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("fixed"));
    assert_eq!(chats[0].unread_count, 1);

    // The original's late arrival must neither restore pre-edit text nor
    // count the same message twice.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("typo"),
            incoming_info(PEER, PEER, "MSG-EB", 1_700_000_000),
        )],
    )
    .await;
    let msg = chat_store.message(&chat, "MSG-EB").await.unwrap().unwrap();
    assert_eq!(msg.text.as_deref(), Some("fixed"));
    assert!(msg.edited_at.is_some());
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(chats[0].last_message_preview.as_deref(), Some("fixed"));
    assert_eq!(chats[0].unread_count, 1);
}

#[tokio::test]
async fn local_admin_revoke_targets_the_member_and_survives_redelivery() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    for content_first in [true, false] {
        let id = if content_first {
            "ADMIN-AFTER"
        } else {
            "ADMIN-BEFORE"
        };
        let content = || {
            message_event(
                wa::Message::text("member content"),
                incoming_info(GROUP, PEER, id, 1_700_000_000),
            )
        };
        if content_first {
            feed(&chat_store, [content()]).await;
        }
        chat_store
            .record_revoke_target(
                &chat,
                &{
                    let mut constructed: wa::MessageKey = Default::default();
                    constructed.id = Some(id.into());
                    constructed.from_me = Some(false);
                    // Device-qualified keys must resolve the same author as delivery.
                    constructed.participant = Some("559900000001:7@s.whatsapp.net".into());
                    constructed
                },
                ts(1_700_000_010),
            )
            .unwrap();
        chat_store.flush().await.unwrap();
        feed(&chat_store, [content()]).await;
        let row = chat_store.message(&chat, id).await.unwrap().unwrap();
        assert!(!row.from_me);
        assert_eq!(row.sender_jid, jid(PEER));
        assert!(row.revoked);
        assert!(row.text.is_none());
        assert!(row.message.is_none());
        let rows = chat_store.messages(&chat, None, 100).await.unwrap();
        assert_eq!(rows.iter().filter(|m| m.id == id).count(), 1);
    }
    #[cfg(feature = "search")]
    assert!(
        chat_store
            .search_messages("member", 10)
            .await
            .unwrap()
            .is_empty()
    );
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert!(chats[0].last_message_preview.is_none());
}

#[tokio::test]
async fn local_revoke_key_requires_multi_author_authorship_and_defaults_direct_peer() {
    let (_store, chat_store) = test_store().await;
    let target = {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.id = Some("PEER-REVOKE".into());
        constructed
    };
    for multi_author_chat in [GROUP, "status@broadcast", "1700000000@broadcast"] {
        assert!(
            chat_store
                .record_revoke_target(&jid(multi_author_chat), &target, ts(1_700_000_010))
                .is_err()
        );
    }
    assert!(
        chat_store
            .record_revoke_target(&jid(PEER), &wa::MessageKey::default(), ts(1_700_000_010))
            .is_err()
    );
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("peer content"),
            incoming_info(PEER, PEER, "PEER-REVOKE", 1_700_000_000),
        )],
    )
    .await;
    chat_store
        .record_revoke_target(&jid(PEER), &target, ts(1_700_000_010))
        .unwrap();
    chat_store.flush().await.unwrap();
    let row = chat_store
        .message(&jid(PEER), "PEER-REVOKE")
        .await
        .unwrap()
        .unwrap();
    assert!(row.revoked);
    assert!(!row.from_me);
}

#[tokio::test]
async fn local_admin_revoke_leaves_a_colliding_member_message_intact() {
    let (_store, chat_store) = test_store().await;
    const OTHER: &str = "559900000002@s.whatsapp.net";
    let chat = jid(GROUP);
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("target content"),
                incoming_info(GROUP, PEER, "MEMBER-COLLISION", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("other member"),
                incoming_info(GROUP, OTHER, "MEMBER-COLLISION", 1_700_000_001),
            ),
        ],
    )
    .await;
    chat_store
        .record_revoke_target(
            &chat,
            &{
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MEMBER-COLLISION".into());
                constructed.from_me = Some(false);
                constructed.participant = Some(PEER.into());
                constructed
            },
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let rows = chat_store.messages(&chat, None, 100).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| !row.from_me));
    let target = rows.iter().find(|row| row.sender_jid == jid(PEER)).unwrap();
    assert!(target.revoked);
    assert!(target.text.is_none());
    let other = rows
        .iter()
        .find(|row| row.sender_jid == jid(OTHER))
        .unwrap();
    assert!(!other.revoked);
    assert_eq!(other.text.as_deref(), Some("other member"));
    let chats = chat_store.chats(false, 10).await.unwrap();
    assert_eq!(
        chats[0].last_message_preview.as_deref(),
        Some("other member")
    );
    assert_eq!(
        chats[0].last_message_kind,
        Some(oxidezap_chat_store::MessageKind::Text)
    );
    assert!(matches!(
        chat_store.message(&chat, "MEMBER-COLLISION").await,
        Err(oxidezap_chat_store::ChatStoreError::AmbiguousMessageId)
    ));
}

#[tokio::test]
async fn local_admin_placeholder_never_adds_unread_attention_on_recount() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    chat_store
        .record_revoke_target(
            &chat,
            &{
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("LOCAL-PLACEHOLDER".into());
                constructed.from_me = Some(false);
                constructed.participant = Some(PEER.into());
                constructed
            },
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    assert_eq!(chat_store.unread_total().await.unwrap(), 0);
    // A different author's colliding ID must still be unread. Marking the
    // target ID read globally would incorrectly cover this member as well.
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("unrelated unread"),
            incoming_info(
                GROUP,
                "559900000002@s.whatsapp.net",
                "LOCAL-PLACEHOLDER",
                1_700_000_011,
            ),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
    let mut read = mark_read_event(GROUP, true, 1_700_000_009);
    if let Event::MarkChatAsReadUpdate(update) = &mut read {
        update.action.message_range = MessageField::some({
            let mut constructed: wa::sync_action_value::SyncActionMessageRange = Default::default();
            constructed.last_message_timestamp = Some(1_700_000_009);
            constructed
        });
    }
    feed(&chat_store, [read]).await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("late original"),
            incoming_info(GROUP, PEER, "LOCAL-PLACEHOLDER", 1_700_000_000),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
    assert_eq!(chat_store.messages(&chat, None, 10).await.unwrap().len(), 2);
}

#[tokio::test]
async fn inserting_a_local_revoke_preserves_a_newer_colliding_members_preview() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("newer member"),
            incoming_info(
                GROUP,
                "559900000002@s.whatsapp.net",
                "MISSING-COLLISION",
                1_700_000_020,
            ),
        )],
    )
    .await;
    chat_store
        .record_revoke_target(
            &chat,
            &{
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("MISSING-COLLISION".into());
                constructed.from_me = Some(false);
                constructed.participant = Some(PEER.into());
                constructed
            },
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let head = chat_store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(head.last_message_preview.as_deref(), Some("newer member"));
    assert_eq!(head.last_message_kind, Some(MessageKind::Text));
    assert_eq!(head.unread_count, 1);
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("late original"),
            incoming_info(GROUP, PEER, "MISSING-COLLISION", 1_700_000_000),
        )],
    )
    .await;
    let rows = chat_store.messages(&chat, None, 10).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .find(|row| row.sender_jid == jid(PEER))
            .unwrap()
            .revoked
    );
    assert_eq!(
        chat_store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("newer member")
    );
}

#[tokio::test]
async fn deleting_a_local_placeholder_keeps_another_members_unread_badge() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    chat_store
        .record_revoke_target(
            &chat,
            &{
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("LOCAL-DELETE-COLLISION".into());
                constructed.from_me = Some(false);
                constructed.participant = Some(PEER.into());
                constructed
            },
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("unread member"),
            incoming_info(
                GROUP,
                "559900000002@s.whatsapp.net",
                "LOCAL-DELETE-COLLISION",
                1_700_000_011,
            ),
        )],
    )
    .await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
    let mut delete = delete_for_me(
        chat.clone(),
        "LOCAL-DELETE-COLLISION",
        false,
        ts(1_700_000_020),
    );
    if let Event::DeleteMessageForMeUpdate(update) = &mut delete {
        update.participant_jid = Some(jid(PEER));
    }
    feed(&chat_store, [delete]).await;
    assert_eq!(chat_store.unread_total().await.unwrap(), 1);
    let rows = chat_store.messages(&chat, None, 10).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender_jid, jid("559900000002@s.whatsapp.net"));
    assert_eq!(rows[0].text.as_deref(), Some("unread member"));
}

#[tokio::test]
async fn local_placeholder_does_not_spend_the_previous_pages_unread_budget() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("unread"),
            incoming_info(GROUP, PEER, "REAL-UNREAD", 1_700_000_000),
        )],
    )
    .await;
    chat_store
        .record_revoke_target(
            &chat,
            &{
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some("LOCAL-NEWER".into());
                constructed.from_me = Some(false);
                constructed.participant = Some(PEER.into());
                constructed
            },
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let (first, unread) = chat_store.page_with_unread(&chat, None, 1).await.unwrap();
    assert_eq!(unread, 1);
    assert!(first[0].local_revoke_placeholder);
    let (previous, unread) = chat_store
        .page_with_unread(&chat, Some((&first[0]).into()), 1)
        .await
        .unwrap();
    assert_eq!(previous[0].id, "REAL-UNREAD");
    assert!(!previous[0].local_revoke_placeholder);
    assert_eq!(unread, 1);
}

#[tokio::test]
async fn owned_edit_lookup_disambiguates_a_group_collision_and_keeps_reply_context() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let context = {
        let mut constructed: wa::ContextInfo = Default::default();
        constructed.stanza_id = Some("QUOTED".into());
        constructed.participant = Some(PEER.into());
        constructed.quoted_message = MessageField::some(wa::Message::text("quoted"));
        constructed
    };
    let text = |content: &str| {
        let mut constructed: wa::Message = Default::default();
        constructed.extended_text_message = MessageField::some({
            let mut constructed: wa::message::ExtendedTextMessage = Default::default();
            constructed.text = Some(content.into());
            constructed.context_info = MessageField::some(context.clone());
            constructed
        });
        constructed
    };
    chat_store
        .record_outgoing(&chat, "COLLISION", &text("original"), ts(1_700_000_000))
        .unwrap();
    feed(
        &chat_store,
        [message_event(
            wa::Message::text("different author"),
            incoming_info(GROUP, PEER, "COLLISION", 1_700_000_010),
        )],
    )
    .await;
    assert!(chat_store.message(&chat, "COLLISION").await.is_err());
    assert!(
        chat_store
            .own_message(&chat, "COLLISION")
            .await
            .unwrap()
            .unwrap()
            .from_me
    );
    chat_store
        .record_edit(&chat, "COLLISION", &text("replacement"), ts(1_700_000_020))
        .unwrap();
    chat_store.flush().await.unwrap();
    let own = chat_store
        .own_message(&chat, "COLLISION")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(own.text.as_deref(), Some("replacement"));
    assert_eq!(
        own.message
            .as_deref()
            .unwrap()
            .extended_text_message
            .as_option()
            .unwrap()
            .context_info
            .as_option()
            .unwrap(),
        &context
    );
    let rows = chat_store.messages(&chat, None, 10).await.unwrap();
    assert_eq!(
        rows.iter()
            .find(|row| !row.from_me)
            .unwrap()
            .text
            .as_deref(),
        Some("different author")
    );
}

#[tokio::test]
async fn delayed_local_and_incoming_edits_use_sender_ordering_not_arrival_time() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    chat_store
        .record_outgoing(
            &chat,
            "EDIT-ORDER",
            &wa::Message::text("original"),
            ts(1_700_000_000),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    for (id, content, sender_time, server_time) in [
        (
            "NEWER-EDIT",
            "newer linked edit",
            1_700_000_050_123,
            1_700_000_100,
        ),
        (
            "DELAYED-EDIT",
            "delayed older edit",
            1_700_000_025_123,
            1_700_000_300,
        ),
    ] {
        let mut info = incoming_info(GROUP, "559900000000@s.whatsapp.net", id, server_time);
        info.source.is_from_me = true;
        feed(
            &chat_store,
            [message_event(
                {
                    let mut constructed: wa::Message = Default::default();
                    constructed.protocol_message = MessageField::some({
                        let mut constructed: wa::message::ProtocolMessage = Default::default();
                        constructed.key = MessageField::some({
                            let mut constructed: wa::MessageKey = Default::default();
                            constructed.id = Some("EDIT-ORDER".into());
                            constructed.from_me = Some(true);
                            constructed
                        });
                        constructed.r#type =
                            Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
                        constructed.timestamp_ms = Some(sender_time);
                        constructed.edited_message = MessageField::some(wa::Message::text(content));
                        constructed
                    });
                    constructed
                },
                info,
            )],
        )
        .await;
    }
    chat_store
        .record_edit(
            &chat,
            "EDIT-ORDER",
            &wa::Message::text("older local reply"),
            Utc.timestamp_millis_opt(1_700_000_030_123).unwrap(),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let own = chat_store
        .own_message(&chat, "EDIT-ORDER")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(own.text.as_deref(), Some("newer linked edit"));
    assert_eq!(own.edited_at.unwrap().timestamp_millis(), 1_700_000_050_123);
}

#[tokio::test]
async fn tombstone_does_not_spend_an_unread_slot_or_steal_one_twice() {
    let (db, store) = test_store().await;
    let chat = jid(PEER);
    let incoming =
        |id, t| message_event(wa::Message::text("body"), incoming_info(PEER, PEER, id, t));
    let remove = || message_event(revoke("B"), incoming_info(PEER, PEER, "REVOKE", 103));
    feed(
        &store,
        [
            incoming("A", 100),
            incoming("B", 101),
            incoming("C", 102),
            remove(),
            remove(),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 2);
    let (page, _) = store.page_with_unread(&chat, None, 2).await.unwrap();
    assert!(page[1].revoked);
    let (_, unread) = store
        .page_with_unread(&chat, Some((&page[1]).into()), 1)
        .await
        .unwrap();
    assert_eq!(unread, 1);
    store.reconcile_chat(&chat).unwrap();
    store.flush().await.unwrap();
    assert_eq!(store.unread_total().await.unwrap(), 2);
    feed(&store, [delete_for_me(chat.clone(), "B", false, ts(104))]).await;
    drop(store);
    let reopened = ChatStore::new(&db).await.unwrap();
    assert_eq!(reopened.unread_total().await.unwrap(), 2);
}

#[tokio::test]
async fn revoking_a_read_message_preserves_newer_unread_and_manual_badge() {
    let (_db, store) = test_store().await;
    let incoming =
        |id, t| message_event(wa::Message::text("body"), incoming_info(PEER, PEER, id, t));
    let remove = |id| message_event(revoke(id), incoming_info(PEER, PEER, "REVOKE", 105));
    feed(
        &store,
        [
            incoming("A", 100),
            mark_read_event(PEER, true, 101),
            incoming("B", 102),
            remove("A"),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    feed(&store, [mark_read_event(PEER, false, 104), remove("B")]).await;
    assert_eq!(
        store.chat(&jid(PEER)).await.unwrap().unwrap().unread_count,
        -1
    );
}

fn snapshot(count: Option<u32>, at: u64, rows: Vec<(&str, u64, wa::Message)>) -> Event {
    let mut conversation = wa::Conversation::default();
    conversation.id = PEER.into();
    conversation.unread_count = count;
    conversation.conversation_timestamp = Some(at);
    for (id, timestamp, content) in rows {
        let mut key = wa::MessageKey::default();
        key.id = Some(id.into());
        key.from_me = Some(false);
        let mut row = wa::WebMessageInfo::default();
        row.key = MessageField::some(key);
        row.message_timestamp = Some(timestamp);
        row.message = MessageField::some(content);
        let mut message = wa::HistorySyncMsg::default();
        message.message = MessageField::some(row);
        conversation.messages.push(message);
    }
    let mut sync = wa::HistorySync::default();
    sync.sync_type = wa::history_sync::HistorySyncType::RECENT;
    sync.conversations.push(conversation);
    history_sync_event(sync)
}

#[tokio::test]
async fn an_older_history_row_cannot_spend_the_phones_unread_tail() {
    for older_zero in [false, true] {
        let (_db, store) = test_store().await;
        feed(
            &store,
            [snapshot(
                Some(1),
                101,
                vec![
                    ("OLD", 100, wa::Message::text("older")),
                    ("NEW", 101, wa::Message::text("newer")),
                ],
            )],
        )
        .await;
        if older_zero {
            feed(&store, [snapshot(Some(0), 90, vec![])]).await;
        }
        let remove = |id| message_event(revoke(id), incoming_info(PEER, PEER, "R", 103));
        feed(&store, [remove("OLD")]).await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
        feed(&store, [remove("NEW")]).await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn snapshot_revoke_is_already_reflected_in_the_phone_count() {
    let (_db, store) = test_store().await;
    let mut key = wa::MessageKey::default();
    key.id = Some("A".into());
    key.from_me = Some(false);
    feed(
        &store,
        [snapshot(
            Some(1),
            102,
            vec![
                ("B", 100, wa::Message::text("unread")),
                ("A", 101, wa::Message::text("deleted")),
                ("R", 102, revoke_key(key)),
            ],
        )],
    )
    .await;
    assert!(
        store
            .message(&jid(PEER), "A")
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    assert_eq!(store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn delayed_live_unread_is_not_displaced_by_newer_backfill() {
    for remove in [
        message_event(revoke("LIVE"), incoming_info(PEER, PEER, "R", 103)),
        delete_for_me(jid(PEER), "LIVE", false, ts(103)),
    ] {
        let (_db, store) = test_store().await;
        feed(
            &store,
            [
                snapshot(
                    None,
                    101,
                    vec![("HISTORY", 101, wa::Message::text("history"))],
                ),
                message_event(
                    wa::Message::text("late"),
                    incoming_info(PEER, PEER, "LIVE", 100),
                ),
            ],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
        feed(&store, [remove]).await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn upgrade_does_not_shift_a_tombstone_badge_to_older_history() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(
                None,
                100,
                vec![("HISTORY", 100, wa::Message::text("history"))],
            ),
            message_event(revoke("GONE"), incoming_info(PEER, PEER, "R", 101)),
        ],
    )
    .await;
    drop(store);
    db.shared()
        .run(|conn| {
            diesel::sql_query("UPDATE messages SET unread_backfill = 0")
                .execute(conn)
                .map_err(db_err)?;
            diesel::sql_query("UPDATE chats SET unread_count = 1")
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
    assert_eq!(reopened.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn removing_uncounted_history_never_spends_a_delayed_live_badge() {
    let (_db, store) = test_store().await;
    let (old, new) = ("OLDER", "NEWER");
    feed(
        &store,
        [
            snapshot(
                None,
                101,
                vec![
                    (old, 99, wa::Message::text("older")),
                    (new, 101, wa::Message::text("newer")),
                ],
            ),
            message_event(
                wa::Message::text("late"),
                incoming_info(PEER, PEER, "LIVE", 100),
            ),
        ],
    )
    .await;
    let (head, _) = store.page_with_unread(&jid(PEER), None, 1).await.unwrap();
    let (older, owed) = store
        .page_with_unread(&jid(PEER), Some((&head[0]).into()), 1)
        .await
        .unwrap();
    assert_eq!(older[0].id, "LIVE");
    assert_eq!(owed, 1);
    for id in [old, new] {
        feed(&store, [delete_for_me(jid(PEER), id, false, ts(103))]).await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
    }
}

#[tokio::test]
async fn a_later_phone_count_can_claim_previously_uncounted_history() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [snapshot(
            None,
            101,
            vec![
                ("A", 100, wa::Message::text("older")),
                ("B", 101, wa::Message::text("newer")),
            ],
        )],
    )
    .await;
    let chat = jid(PEER);
    assert!(
        store
            .message(&chat, "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
    drop(store);
    let reopened = ChatStore::new(&db).await.unwrap();
    feed(&reopened, [snapshot(Some(1), 101, vec![])]).await;
    assert_eq!(reopened.unread_total().await.unwrap(), 1);
    assert!(
        !reopened
            .message(&chat, "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
    feed(
        &reopened,
        [message_event(
            revoke("A"),
            incoming_info(PEER, PEER, "R", 102),
        )],
    )
    .await;
    assert_eq!(reopened.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn ownership_delayed_live_below_a_phone_seed_survives_reopen() {
    for remove in [
        message_event(revoke("LIVE"), incoming_info(PEER, PEER, "R", 103)),
        delete_for_me(jid(PEER), "LIVE", false, ts(103)),
    ] {
        let (db, store) = test_store().await;
        feed(
            &store,
            [
                snapshot(
                    Some(1),
                    101,
                    vec![
                        ("OLD", 100, wa::Message::text("read")),
                        ("NEW", 101, wa::Message::text("unread")),
                    ],
                ),
                message_event(
                    wa::Message::text("late"),
                    incoming_info(PEER, PEER, "LIVE", 99),
                ),
            ],
        )
        .await;
        drop(store);
        let store = ChatStore::new(&db).await.unwrap();
        assert_eq!(store.unread_total().await.unwrap(), 2);
        let (newer, _) = store.page_with_unread(&jid(PEER), None, 2).await.unwrap();
        assert_eq!(newer[0].id, "NEW");
        assert!(!newer[0].unread_backfill);
        assert!(newer[1].unread_backfill);
        let (oldest, owed) = store
            .page_with_unread(&jid(PEER), Some((&newer[1]).into()), 1)
            .await
            .unwrap();
        assert_eq!(oldest[0].id, "LIVE");
        assert_eq!(owed, 1);
        feed(&store, [remove]).await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
    }
}

#[tokio::test]
async fn ownership_seed_covers_revokes_in_later_chunks() {
    let (_db, store) = test_store().await;
    let mut key = wa::MessageKey::default();
    key.id = Some("A".into());
    key.from_me = Some(false);
    feed(
        &store,
        [
            snapshot(Some(1), 102, vec![]),
            snapshot(
                None,
                102,
                vec![
                    ("B", 100, wa::Message::text("unread")),
                    ("A", 101, wa::Message::text("deleted")),
                ],
            ),
            snapshot(None, 102, vec![("R", 102, revoke_key(key))]),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        store
            .message(&jid(PEER), "A")
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    assert!(
        !store
            .message(&jid(PEER), "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
    feed(
        &store,
        [message_event(
            revoke("B"),
            incoming_info(PEER, PEER, "R2", 104),
        )],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn ownership_keyed_read_cannot_protect_a_revoked_same_second_peer() {
    let (_db, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(
                Some(2),
                100,
                vec![
                    ("A", 100, wa::Message::text("one")),
                    ("B", 100, wa::Message::text("two")),
                ],
            ),
            offline_receipt(jid(PEER), jid(PEER), &["B"], ReceiptType::ReadSelf, ts(102)),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    feed(
        &store,
        [message_event(
            revoke("A"),
            incoming_info(PEER, PEER, "R", 103),
        )],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn ownership_ignored_phone_count_cannot_claim_live_attention() {
    for count in [0, 1] {
        let (_db, store) = test_store().await;
        feed(
            &store,
            [
                message_event(
                    wa::Message::text("live"),
                    incoming_info(PEER, PEER, "LIVE", 101),
                ),
                snapshot(
                    Some(count),
                    100,
                    vec![("OLD", 100, wa::Message::text("backfill"))],
                ),
                message_event(revoke("OLD"), incoming_info(PEER, PEER, "R", 102)),
            ],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
    }
}

#[tokio::test]
async fn ownership_legacy_history_cannot_steal_a_live_badge() {
    for revoked in [false, true] {
        let (db, store) = test_store().await;
        let history_ts = if revoked { 101 } else { 99 };
        feed(
            &store,
            [snapshot(
                None,
                history_ts,
                vec![("OLD", history_ts, wa::Message::text("history"))],
            )],
        )
        .await;
        if revoked {
            feed(
                &store,
                [message_event(
                    revoke("OLD"),
                    incoming_info(PEER, PEER, "R", 102),
                )],
            )
            .await;
        }
        feed(
            &store,
            [message_event(
                wa::Message::text("live"),
                incoming_info(PEER, PEER, "LIVE", 100),
            )],
        )
        .await;
        drop(store);
        db.shared()
            .run(|conn| {
                diesel::sql_query("UPDATE messages SET unread_backfill=0, unread_live=0")
                    .execute(conn)
                    .map_err(db_err)?;
                diesel::sql_query("DELETE FROM chat_store_meta WHERE key='unread_non_messages'")
                    .execute(conn)
                    .map_err(db_err)?;
                Ok(())
            })
            .await
            .unwrap();
        let store = ChatStore::new(&db).await.unwrap();
        if !revoked {
            feed(&store, [delete_for_me(jid(PEER), "OLD", false, ts(104))]).await;
        }
        assert_eq!(store.unread_total().await.unwrap(), 1, "revoked={revoked}");
    }
}

fn history_edit_message(id: &str, at: i64) -> wa::Message {
    let mut msg = wa::Message::default();
    let protocol = msg.protocol_message.get_or_insert_default();
    protocol.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
    protocol.key.get_or_insert_default().id = Some(id.into());
    protocol.edited_message = MessageField::from_box(Box::new(wa::Message::text("edited")));
    protocol.timestamp_ms = Some(at);
    msg
}

fn history_deletion(id: &str) -> wa::Message {
    let mut key = wa::MessageKey::default();
    key.id = Some(id.into());
    key.from_me = Some(false);
    revoke_key(key)
}

#[tokio::test]
async fn snapshot_edit_can_be_claimed_by_the_same_or_later_count() {
    for first in [None, Some(1)] {
        let (_db, store) = test_store().await;
        feed(
            &store,
            [snapshot(
                first,
                101,
                vec![("EDIT", 101, history_edit_message("A", 101123))],
            )],
        )
        .await;
        if first.is_none() {
            feed(&store, [snapshot(Some(1), 101, vec![])]).await;
        }
        assert_eq!(store.unread_total().await.unwrap(), 1);
        assert!(
            !store
                .message(&jid(PEER), "A")
                .await
                .unwrap()
                .unwrap()
                .unread_backfill
        );
        feed(&store, [delete_for_me(jid(PEER), "A", false, ts(102))]).await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn snapshot_later_revokes_spend_only_the_original_unread_slot() {
    for (original, deletion, together) in [(100, 103, true), (101, 101, false), (100, 103, false)] {
        let (_db, store) = test_store().await;
        let mut rows = vec![
            ("OLD", 99, wa::Message::text("old")),
            ("A", original, wa::Message::text("new")),
        ];
        let first = if together {
            vec![]
        } else {
            std::mem::take(&mut rows)
        };
        feed(&store, [snapshot(Some(1), 101, first)]).await;
        rows.push(("R", deletion, history_deletion("A")));
        feed(&store, [snapshot(None, deletion, rows)]).await;
        assert_eq!(
            store.unread_total().await.unwrap(),
            0,
            "{original} {deletion}"
        );
    }
}

#[tokio::test]
async fn snapshot_completed_call_cannot_own_a_message_badge() {
    let (_db, store) = test_store().await;
    let mut call = wa::CallLogRecord::default();
    call.call_id = Some("past".into());
    call.call_creator_jid = Some(PEER.to_string());
    call.start_time = Some(90);
    call.call_result = Some(wa::call_log_record::CallResult::CONNECTED);
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("real"))]),
            Event::CallLogHistory(
                wacore::types::events::CallLogHistory::builder()
                    .from_me(false)
                    .record(Box::new(call))
                    .build(),
            ),
            snapshot(None, 99, vec![("B", 99, wa::Message::text("older"))]),
        ],
    )
    .await;
    assert!(
        store
            .message(&jid(PEER), "call:past")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !store
            .message(&jid(PEER), "A")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
    feed(&store, [delete_for_me(jid(PEER), "A", false, ts(102))]).await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn snapshot_zero_covers_future_rows_from_uncounted_chunks() {
    let (_db, store) = test_store().await;
    let future = wacore::time::now_millis() as u64 / 1000 + 3600;
    feed(
        &store,
        [
            snapshot(
                None,
                future,
                vec![("F", future, wa::Message::text("future"))],
            ),
            snapshot(Some(0), future, vec![]),
        ],
    )
    .await;
    assert!(
        store
            .message_is_read(&jid(PEER), "F", ts(future as i64))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn snapshot_duplicate_authors_release_a_slot_when_aliases_merge() {
    let (db, store) = test_store().await;
    let mut conv = wa::Conversation::default();
    conv.id = GROUP.into();
    conv.unread_count = Some(2);
    for (id, sender, at) in [("B", PEER, 100), ("A", PEER, 101), ("A", PEER_LID, 101)] {
        let mut hist = wa::HistorySyncMsg::default();
        let row = hist.message.get_or_insert_default();
        let key = row.key.get_or_insert_default();
        key.id = Some(id.into());
        key.participant = Some(sender.into());
        key.from_me = Some(false);
        row.message_timestamp = Some(at);
        row.message = MessageField::some(wa::Message::text(id));
        conv.messages.push(hist);
    }
    let mut sync = wa::HistorySync::default();
    sync.sync_type = wa::history_sync::HistorySyncType::RECENT;
    sync.conversations.push(conv);
    feed(&store, [history_sync_event(sync)]).await;
    add_lid_mapping(&db).await;
    store.reconcile_chat(&jid(GROUP)).unwrap();
    store.flush().await.unwrap();
    assert_eq!(
        store.messages(&jid(GROUP), None, 10).await.unwrap().len(),
        2
    );
    assert_eq!(store.unread_total().await.unwrap(), 2);
    assert!(
        !store
            .message(&jid(GROUP), "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn snapshot_legacy_delivered_revoke_does_not_badge_pending_history() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(None, 99, vec![("OLD", 99, wa::Message::text("older"))]),
            message_event(
                wa::Message::text("removed"),
                incoming_info(PEER, PEER, "A", 100),
            ),
            message_event(revoke("A"), incoming_info(PEER, PEER, "R", 101)),
        ],
    )
    .await;
    drop(store);
    db.shared()
        .run(|conn| {
            for sql in [
                "UPDATE messages SET unread_backfill=0,unread_live=0",
                "UPDATE chats SET unread_count=1",
                "DELETE FROM chat_store_meta WHERE key='unread_non_messages'",
            ] {
                diesel::sql_query(sql).execute(conn).map_err(db_err)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let reopened = ChatStore::new(&db).await.unwrap();
    assert_eq!(reopened.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn snapshot_migrated_outgoing_activity_does_not_cover_a_revoke() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [message_event(
            wa::Message::text("removed"),
            incoming_info(PEER, PEER, "A", 100),
        )],
    )
    .await;
    store
        .record_outgoing(&jid(PEER), "OWN", &wa::Message::text("outgoing"), ts(105))
        .unwrap();
    store.flush().await.unwrap();
    drop(store);
    db.shared().run(|conn| {
        for sql in [
            "UPDATE messages SET unread_live=0",
            "UPDATE chats SET unread_seed_ms=last_message_ts",
            "INSERT OR REPLACE INTO chat_store_meta(key,value) VALUES('before_unread_seed','1')",
            "DELETE FROM chat_store_meta WHERE key='unread_non_messages'",
        ] {
            diesel::sql_query(sql).execute(conn).map_err(db_err)?;
        }
        Ok(())
    }).await.unwrap();
    let reopened = ChatStore::new(&db).await.unwrap();
    feed(
        &reopened,
        [snapshot(None, 104, vec![("R", 104, history_deletion("A"))])],
    )
    .await;
    assert_eq!(reopened.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn parity_revoke_before_snapshot_spends_only_its_own_slot() {
    for other_at in [99, 101] {
        let (_, store) = test_store().await;
        let history = || {
            snapshot(
                Some(1),
                101,
                vec![
                    ("A", 100, wa::Message::text("removed")),
                    ("B", other_at, wa::Message::text("other")),
                ],
            )
        };
        feed(
            &store,
            [
                message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
                history(),
                history(),
            ],
        )
        .await;
        assert_eq!(
            store.unread_total().await.unwrap(),
            i64::from(other_at > 100)
        );
    }
}

#[tokio::test]
async fn parity_reconcile_snapshot_revokes_before_later_deletions() {
    for (at, b_removed) in [(102, false), (101, true)] {
        for reverse in [false, true] {
            let (_, store) = test_store().await;
            let mut rows = vec![
                ("B", 100, wa::Message::text("older")),
                ("A", at, wa::Message::text("gone")),
                ("RA", 102, history_deletion("A")),
            ];
            if b_removed {
                rows.push(("RB", 103, history_deletion("B")));
            }
            if reverse {
                rows.reverse();
            }
            feed(
                &store,
                [snapshot(Some(1), 102, vec![]), snapshot(None, 103, rows)],
            )
            .await;
            assert_eq!(
                store.unread_total().await.unwrap(),
                i64::from(!b_removed),
                "{at} reverse={reverse}"
            );
        }
    }
}

#[tokio::test]
async fn parity_live_alias_merge_does_not_promote_older_history() {
    let (db, store) = test_store().await;
    let mut conv = wa::Conversation::default();
    conv.id = GROUP.into();
    conv.unread_count = Some(1);
    for (id, at) in [("C", 99), ("B", 100)] {
        let mut hist = wa::HistorySyncMsg::default();
        let row = hist.message.get_or_insert_default();
        let key = row.key.get_or_insert_default();
        key.id = Some(id.into());
        key.participant = Some(PEER.into());
        key.from_me = Some(false);
        row.message_timestamp = Some(at);
        row.message = MessageField::some(wa::Message::text(id));
        conv.messages.push(hist);
    }
    let mut sync = wa::HistorySync::default();
    sync.sync_type = wa::history_sync::HistorySyncType::RECENT;
    sync.conversations.push(conv);
    feed(
        &store,
        [
            history_sync_event(sync),
            message_event(
                wa::Message::text("new"),
                incoming_info(GROUP, PEER, "A", 101),
            ),
            message_event(
                wa::Message::text("new"),
                incoming_info(GROUP, PEER_LID, "A", 101),
            ),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 3);
    add_lid_mapping(&db).await;
    store.reconcile_chat(&jid(GROUP)).unwrap();
    store.flush().await.unwrap();
    assert_eq!(store.unread_total().await.unwrap(), 2);
    assert!(
        store
            .message(&jid(GROUP), "C")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn parity_only_missed_incoming_calls_own_an_unread_slot() {
    use wa::message::call_log_message::CallOutcome;
    for outcome in [
        Some(CallOutcome::MISSED),
        Some(CallOutcome::CONNECTED),
        None,
    ] {
        let (_, store) = test_store().await;
        let mut msg = wa::Message::default();
        if let Some(outcome) = outcome {
            msg.call_log_messsage.get_or_insert_default().call_outcome = Some(outcome);
        } else {
            msg.scheduled_call_creation_message
                .get_or_insert_default()
                .title = Some("Meeting".into());
        }
        feed(
            &store,
            [message_event(msg, incoming_info(PEER, PEER, "C", 100))],
        )
        .await;
        assert_eq!(
            store.unread_total().await.unwrap(),
            i64::from(outcome == Some(CallOutcome::MISSED))
        );
        feed(&store, [delete_for_me(jid(PEER), "C", false, ts(101))]).await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn parity_upgrade_distinguishes_missed_stubs_from_read_call_records() {
    for missed in [false, true] {
        let (db, store) = test_store().await;
        feed(
            &store,
            [snapshot(
                Some(2),
                101,
                vec![("B", 100, wa::Message::text("text"))],
            )],
        )
        .await;
        drop(store);
        db.shared().run(move |conn| {
            for sql in [
                "INSERT OR REPLACE INTO chat_store_meta(key,value) VALUES('before_unread_seed','1')",
                "DELETE FROM chat_store_meta WHERE key='unread_non_messages'",
                if missed {
                    "INSERT INTO messages(device_id,chat_jid,msg_id,sender_jid,timestamp_ms,kind,text_content,status)
                     SELECT device_id,chat_jid,'M',sender_jid,101000,'call','Missed voice call',2 FROM messages WHERE msg_id='B'"
                } else {
                    "INSERT INTO messages(device_id,chat_jid,msg_id,sender_jid,timestamp_ms,kind,text_content,status)
                     SELECT device_id,chat_jid,'call:C',sender_jid,101000,'call','Voice call',4 FROM messages WHERE msg_id='B'"
                }
            ] {
                diesel::sql_query(sql).execute(conn).map_err(db_err)?;
            }
            Ok(())
        }).await.unwrap();
        let store = ChatStore::new(&db).await.unwrap();
        assert_eq!(store.unread_total().await.unwrap(), 2, "missed={missed}");
        if missed {
            assert_eq!(
                store
                    .message(&jid(PEER), "M")
                    .await
                    .unwrap()
                    .unwrap()
                    .kind
                    .as_str(),
                "missed_call"
            );
            feed(&store, [delete_for_me(jid(PEER), "M", false, ts(102))]).await;
            assert_eq!(store.unread_total().await.unwrap(), 1);
        }
    }
}

#[tokio::test]
async fn split_history_reassigns_a_provisional_revoke_only_to_newer_unread_content() {
    for other_at in [99, 101] {
        let (db, store) = test_store().await;
        feed(
            &store,
            [
                message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
                snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
            ],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
        drop(store);
        let store = ChatStore::new(&db).await.unwrap();
        for _ in 0..2 {
            feed(
                &store,
                [snapshot(
                    None,
                    101,
                    vec![("B", other_at, wa::Message::text("survivor"))],
                )],
            )
            .await;
            assert_eq!(
                store.unread_total().await.unwrap(),
                i64::from(other_at > 100)
            );
            assert_eq!(
                store
                    .message(&jid(PEER), "B")
                    .await
                    .unwrap()
                    .unwrap()
                    .unread_backfill,
                other_at < 100
            );
        }
    }
}

#[tokio::test]
async fn split_history_boundary_revoke_yields_to_a_surviving_message() {
    for reverse in [false, true] {
        let (db, store) = test_store().await;
        let mut rows = vec![
            ("A", 102, wa::Message::text("deleted")),
            ("R", 102, history_deletion("A")),
        ];
        if reverse {
            rows.reverse();
        }
        feed(
            &store,
            [snapshot(Some(1), 102, vec![]), snapshot(None, 102, rows)],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 0, "reverse={reverse}");
        drop(store);
        let store = ChatStore::new(&db).await.unwrap();
        feed(
            &store,
            [snapshot(
                None,
                102,
                vec![("B", 101, wa::Message::text("survivor"))],
            )],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
        feed(
            &store,
            [snapshot(
                None,
                103,
                vec![("RB", 103, history_deletion("B"))],
            )],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn split_history_read_and_live_arrivals_do_not_restore_deleted_slots() {
    for read in [false, true] {
        let (_db, store) = test_store().await;
        feed(
            &store,
            [
                message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
                snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
            ],
        )
        .await;
        if read {
            feed(&store, [snapshot(Some(0), 104, vec![])]).await;
        }
        feed(
            &store,
            [
                message_event(
                    wa::Message::text("live"),
                    incoming_info(PEER, PEER, "LIVE", 105),
                ),
                snapshot(None, 101, vec![("B", 101, wa::Message::text("survivor"))]),
            ],
        )
        .await;
        assert_eq!(
            store.unread_total().await.unwrap(),
            if read { 1 } else { 2 }
        );
    }
}

#[tokio::test]
async fn split_history_does_not_depend_on_when_the_live_revoke_arrives() {
    let (_db, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
            message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
    feed(
        &store,
        [snapshot(
            None,
            101,
            vec![("B", 101, wa::Message::text("survivor"))],
        )],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn split_history_keyed_read_does_not_reclaim_a_siblings_slot() {
    let (_db, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(
                Some(2),
                100,
                vec![
                    ("A", 100, wa::Message::text("unread")),
                    ("B", 100, wa::Message::text("read")),
                ],
            ),
            offline_receipt(jid(PEER), jid(PEER), &["B"], ReceiptType::ReadSelf, ts(101)),
            snapshot(None, 99, vec![("C", 99, wa::Message::text("history"))]),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        store
            .message(&jid(PEER), "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
    assert!(
        !store
            .message(&jid(PEER), "A")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn lifecycle_revoke_first_preserves_original_order_and_edit_evidence() {
    for edit in [false, true] {
        let (_, store) = test_store().await;
        let body = if edit {
            history_edit_message("A", 100000)
        } else {
            wa::Message::text("deleted")
        };
        feed(
            &store,
            [
                snapshot(Some(1), 101, vec![]),
                snapshot(
                    None,
                    103,
                    vec![
                        ("R", 103, history_deletion("A")),
                        ("B", if edit { 99 } else { 100 }, wa::Message::text("read")),
                        (if edit { "E" } else { "A" }, 100, body),
                    ],
                ),
            ],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 0, "edit={edit}");
        let row = store.message(&jid(PEER), "A").await.unwrap().unwrap();
        assert!(row.revoked && row.message.is_none());
    }
}

#[tokio::test]
async fn lifecycle_edit_after_early_revoke_never_restores_content() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![]),
            snapshot(None, 103, vec![("R", 103, history_deletion("A"))]),
            snapshot(
                None,
                100,
                vec![
                    ("B", 99, wa::Message::text("read")),
                    ("E", 100, history_edit_message("A", 100000)),
                ],
            ),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
    let row = store.message(&jid(PEER), "A").await.unwrap().unwrap();
    assert!(row.revoked && row.message.is_none());
}

fn group_snapshot(count: Option<u32>, at: u64, rows: Vec<(&str, &str, u64, wa::Message)>) -> Event {
    let mut conv = wa::Conversation::default();
    conv.id = GROUP.into();
    conv.conversation_timestamp = Some(at);
    conv.unread_count = count;
    for (author, id, at, msg) in rows {
        let mut hist = wa::HistorySyncMsg::default();
        let row = hist.message.get_or_insert_default();
        let key = row.key.get_or_insert_default();
        key.id = Some(id.into());
        key.participant = Some(author.into());
        key.from_me = Some(false);
        row.message_timestamp = Some(at);
        row.message = MessageField::some(msg);
        conv.messages.push(hist);
    }
    let mut sync = wa::HistorySync::default();
    sync.sync_type = wa::history_sync::HistorySyncType::RECENT;
    sync.conversations.push(conv);
    history_sync_event(sync)
}

async fn map_and_merge(db: &SqliteStore, store: &ChatStore) {
    add_lid_mapping(db).await;
    store.reconcile_chat(&jid(GROUP)).unwrap();
    store.flush().await.unwrap();
}

#[tokio::test]
async fn lifecycle_placeholder_merge_preserves_the_original_message_time() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            group_snapshot(
                Some(2),
                101,
                vec![
                    (PEER, "B", 98, wa::Message::text("read")),
                    (PEER, "C", 99, wa::Message::text("unread")),
                    (PEER, "A", 100, wa::Message::text("deleted")),
                ],
            ),
            message_event(revoke("A"), incoming_info(GROUP, PEER, "r1", 103)),
            message_event(revoke("A"), incoming_info(GROUP, PEER_LID, "r2", 104)),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    map_and_merge(&db, &store).await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        store
            .message(&jid(GROUP), "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn lifecycle_pre_snapshot_alias_revoke_cannot_invent_an_unread_slot() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [group_snapshot(
            Some(1),
            101,
            vec![
                (PEER, "C", 97, wa::Message::text("older")),
                (PEER, "B", 98, wa::Message::text("unread")),
                (PEER_LID, "A", 99, wa::Message::text("deleted")),
                (PEER_LID, "R", 100, history_deletion("A")),
                (PEER, "A", 99, wa::Message::text("duplicate")),
            ],
        )],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    map_and_merge(&db, &store).await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        store
            .message(&jid(GROUP), "C")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn lifecycle_retired_live_alias_does_not_block_a_later_slot() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            group_snapshot(
                Some(1),
                101,
                vec![(PEER, "A", 100, wa::Message::text("deleted"))],
            ),
            message_event(revoke("A"), incoming_info(GROUP, PEER, "R", 103)),
            message_event(
                wa::Message::text("duplicate"),
                incoming_info(GROUP, PEER_LID, "A", 100),
            ),
        ],
    )
    .await;
    map_and_merge(&db, &store).await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
    feed(
        &store,
        [group_snapshot(
            None,
            101,
            vec![(PEER, "B", 101, wa::Message::text("unread"))],
        )],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn lifecycle_clear_retires_the_snapshot_even_when_a_star_survives() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
            Event::StarUpdate(
                wacore::types::events::StarUpdate::builder()
                    .chat_jid(jid(PEER))
                    .message_id("A".into())
                    .from_me(false)
                    .timestamp(sdk_timestamp(ts(102)))
                    .action(Box::new({
                        let mut action = wa::sync_action_value::StarAction::default();
                        action.starred = Some(true);
                        action
                    }))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(jid(PEER))
                    .delete_starred(false)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(104)))
                    .action(Box::default())
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            snapshot(None, 101, vec![("B", 101, wa::Message::text("cleared"))]),
        ],
    )
    .await;
    assert!(
        store
            .message(&jid(PEER), "A")
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
    assert_eq!(store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn lifecycle_delete_for_me_preserves_the_rank_of_a_provisional_revoke() {
    for before in [true, false] {
        for at in [99, 101] {
            let (db, store) = test_store().await;
            let b = || snapshot(None, 101, vec![("B", at, wa::Message::text("other"))]);
            feed(
                &store,
                [
                    snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
                    message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
                ],
            )
            .await;
            if before {
                feed(&store, [b()]).await;
            }
            feed(&store, [delete_for_me(jid(PEER), "A", false, ts(104))]).await;
            drop(store);
            let store = ChatStore::new(&db).await.unwrap();
            assert!(store.message(&jid(PEER), "A").await.unwrap().is_none());
            feed(&store, [b(), b()]).await;
            assert_eq!(
                store.unread_total().await.unwrap(),
                i64::from(at == 101),
                "before={before},at={at}"
            );
        }
    }
}

#[tokio::test]
async fn lifecycle_ranged_clear_retires_covered_deleted_positions_but_keeps_newer_messages() {
    for cutoff in [98, 102] {
        let (_, store) = test_store().await;
        let mut clear = wa::sync_action_value::ClearChatAction::default();
        clear.message_range = range_up_to(cutoff);
        feed(
            &store,
            [
                snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
                message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
                delete_for_me(jid(PEER), "A", false, ts(104)),
                message_event(
                    wa::Message::text("newer"),
                    incoming_info(PEER, PEER, "LIVE", 105),
                ),
                Event::ClearChatUpdate(
                    wacore::types::events::ClearChatUpdate::builder()
                        .jid(jid(PEER))
                        .delete_starred(false)
                        .delete_media(false)
                        .timestamp(sdk_timestamp(ts(106)))
                        .action(Box::new(clear))
                        .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                        .build(),
                ),
                snapshot(None, 101, vec![("B", 101, wa::Message::text("delayed"))]),
            ],
        )
        .await;
        assert_eq!(
            store.unread_total().await.unwrap(),
            if cutoff == 98 { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn replay_edit_repairs_activity_and_original_can_refine_the_position() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![]),
            snapshot(None, 104, vec![("R", 104, history_deletion("A"))]),
            snapshot(
                None,
                103,
                vec![("E", 103, history_edit_message("A", 103000))],
            ),
        ],
    )
    .await;
    assert_eq!(
        store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .last_message_at,
        Some(ts(103))
    );
    feed(
        &store,
        [snapshot(
            None,
            100,
            vec![("A", 100, wa::Message::text("removed"))],
        )],
    )
    .await;
    let row = store.message(&jid(PEER), "A").await.unwrap().unwrap();
    assert_eq!(row.timestamp, ts(100));
    assert!(row.revoked && row.message.is_none());
    assert_eq!(store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn replay_original_after_revoked_edit_restores_only_its_time() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![]),
            snapshot(None, 104, vec![("R", 104, history_deletion("A"))]),
            snapshot(
                None,
                103,
                vec![("E", 103, history_edit_message("A", 103000))],
            ),
            snapshot(None, 100, vec![("A", 100, wa::Message::text("removed"))]),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
    assert_eq!(
        store
            .message(&jid(PEER), "A")
            .await
            .unwrap()
            .unwrap()
            .timestamp,
        ts(100)
    );
}

#[tokio::test]
async fn replay_revoke_does_not_reorder_sender_names() {
    let (_, store) = test_store().await;
    let mut conv = wa::Conversation::default();
    conv.id = GROUP.into();
    for (id, at, name, msg) in [
        ("R", 102, "Old", history_deletion("A")),
        ("B", 103, "New", wa::Message::text("later")),
    ] {
        let mut hist = wa::HistorySyncMsg::default();
        let row = hist.message.get_or_insert_default();
        row.push_name = Some(name.into());
        let key = row.key.get_or_insert_default();
        key.id = Some(id.into());
        key.participant = Some(PEER.into());
        key.from_me = Some(false);
        row.message_timestamp = Some(at);
        row.message = MessageField::some(msg);
        conv.messages.push(hist);
    }
    let mut sync = wa::HistorySync::default();
    sync.sync_type = wa::history_sync::HistorySyncType::RECENT;
    sync.conversations.push(conv);
    feed(&store, [history_sync_event(sync)]).await;
    assert_eq!(
        store
            .contact(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .push_name
            .as_deref(),
        Some("New")
    );
}

#[tokio::test]
async fn replay_deleted_original_cannot_take_its_own_slot() {
    let (db, store) = test_store().await;
    let original = || snapshot(None, 100, vec![("A", 100, wa::Message::text("deleted"))]);
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![]),
            original(),
            message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
            delete_for_me(jid(PEER), "A", false, ts(104)),
        ],
    )
    .await;
    drop(store);
    let store = ChatStore::new(&db).await.unwrap();
    feed(&store, [original(), original()]).await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
    assert!(store.message(&jid(PEER), "A").await.unwrap().is_none());
    feed(
        &store,
        [snapshot(
            None,
            101,
            vec![("B", 101, wa::Message::text("unread"))],
        )],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn replay_live_alias_with_revoke_cannot_spend_a_history_slot() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            group_snapshot(
                Some(1),
                101,
                vec![(PEER, "B", 99, wa::Message::text("unread"))],
            ),
            message_event(
                wa::Message::text("delayed"),
                incoming_info(GROUP, PEER, "A", 100),
            ),
            message_event(revoke("A"), incoming_info(GROUP, PEER_LID, "R", 103)),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 2);
    map_and_merge(&db, &store).await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        !store
            .message(&jid(GROUP), "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn replay_hidden_alias_retires_its_live_placeholder() {
    let (db, store) = test_store().await;
    let placeholder = wacore::types::events::UndecryptableMessage::builder()
        .info(Arc::new(incoming_info(GROUP, PEER, "HD", 102)))
        .is_unavailable(false)
        .unavailable_type(wacore::types::events::UnavailableType::Unknown)
        .decrypt_fail_mode(wacore::types::events::DecryptFailMode::Show)
        .build();
    let mut hd = wa::Message::default();
    let assoc = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    assoc.parent_message_key.get_or_insert_default().id = Some("B".into());
    hd.associated_child_message
        .get_or_insert_default()
        .message
        .get_or_insert_default()
        .image_message
        .get_or_insert_default()
        .caption = Some("hidden".into());
    feed(
        &store,
        [
            group_snapshot(
                Some(1),
                101,
                vec![(PEER, "B", 100, wa::Message::text("unread"))],
            ),
            Event::UndecryptableMessage(placeholder),
            message_event(hd, incoming_info(GROUP, PEER_LID, "HD", 102)),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 2);
    map_and_merge(&db, &store).await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
}

#[tokio::test]
async fn replay_clear_blocks_same_second_backfill_below_a_newer_seed() {
    let (_, store) = test_store().await;
    let mut clear = wa::sync_action_value::ClearChatAction::default();
    clear.message_range = range_up_to(100);
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![("A", 100, wa::Message::text("deleted"))]),
            message_event(revoke("A"), incoming_info(PEER, PEER, "R", 103)),
            delete_for_me(jid(PEER), "A", false, ts(104)),
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(jid(PEER))
                    .delete_starred(false)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(106)))
                    .action(Box::new(clear))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            snapshot(None, 101, vec![("B", 100, wa::Message::text("cleared"))]),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
}

#[tokio::test]
async fn replay_edit_before_the_original_keeps_its_content_and_the_original_position() {
    for deleted in [false, true] {
        let (_, store) = test_store().await;
        let mut rows = vec![
            ("E", 103, history_edit_message("A", 103000)),
            ("A", 100, wa::Message::text("original")),
        ];
        if deleted {
            rows.push(("R", 104, history_deletion("A")));
        }
        feed(
            &store,
            [snapshot(Some(1), 101, vec![]), snapshot(None, 104, rows)],
        )
        .await;
        let row = store.message(&jid(PEER), "A").await.unwrap().unwrap();
        assert_eq!(row.timestamp, ts(100));
        assert_eq!(row.text.as_deref(), (!deleted).then_some("edited"));
        assert_eq!(store.unread_total().await.unwrap(), i64::from(!deleted));
    }
}

#[tokio::test]
async fn correction_live_edit_moved_below_read_boundary_retires_its_badge() {
    for history in [false, true] {
        let (_, store) = test_store().await;
        feed(
            &store,
            [
                mark_read_event(PEER, true, 105),
                message_event(
                    history_edit_message("A", 110000),
                    incoming_info(PEER, PEER, "E", 110),
                ),
            ],
        )
        .await;
        assert_eq!(store.unread_total().await.unwrap(), 1);
        let body = wa::Message::text("original");
        let original = if history {
            snapshot(None, 100, vec![("A", 100, body)])
        } else {
            message_event(body, incoming_info(PEER, PEER, "A", 100))
        };
        feed(&store, [original]).await;
        assert_eq!(store.unread_total().await.unwrap(), 0);
        assert_eq!(
            store
                .message(&jid(PEER), "A")
                .await
                .unwrap()
                .unwrap()
                .text
                .as_deref(),
            Some("edited")
        );
    }
}

#[tokio::test]
async fn correction_deleted_edit_below_cursor_releases_the_phone_slot() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            snapshot(Some(1), 101, vec![]),
            snapshot(Some(0), 99, vec![]),
            snapshot(
                None,
                103,
                vec![
                    ("R", 103, history_deletion("A")),
                    ("E", 100, history_edit_message("A", 100000)),
                ],
            ),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 0);
    feed(
        &store,
        [
            snapshot(None, 98, vec![("A", 98, wa::Message::text("deleted"))]),
            snapshot(None, 101, vec![("B", 101, wa::Message::text("survivor"))]),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        !store
            .message(&jid(PEER), "B")
            .await
            .unwrap()
            .unwrap()
            .unread_backfill
    );
}

#[tokio::test]
async fn correction_keyed_clear_never_marks_a_newer_collision_read() {
    let (_, store) = test_store().await;
    let mut clear = wa::sync_action_value::ClearChatAction::default();
    clear.message_range = range_up_to(100);
    let mut row = wa::sync_action_value::SyncActionMessage::default();
    let key = row.key.get_or_insert_default();
    key.id = Some("X".into());
    key.participant = Some(PEER.into());
    clear
        .message_range
        .get_or_insert_default()
        .messages
        .push(row);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("older"),
                incoming_info(GROUP, PEER, "X", 100),
            ),
            message_event(
                wa::Message::text("survivor"),
                incoming_info(GROUP, "20002@lid", "X", 101),
            ),
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(jid(GROUP))
                    .delete_starred(true)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(102)))
                    .action(Box::new(clear))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;
    assert_eq!(store.unread_total().await.unwrap(), 1);
    assert!(
        !store
            .message_is_read(&jid(GROUP), "X", ts(101))
            .await
            .unwrap()
    );
}
