//! The poll-secret fallback: rows compacted before votes existed carry no
//! secret in their proto, so the vote reads the library's own secret index.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;
use wacore::store::traits::{MsgSecretEntry, MsgSecretStore};

/// Unsupported V5 rows are still classified as polls; a keyset page lets the
/// session skip them without letting them occupy the requested supported-poll
/// result count.
#[tokio::test]
async fn poll_pages_continue_past_unsupported_variants() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);
    let supported = {
        let mut constructed: wa::Message = Default::default();
        constructed.poll_creation_message_v3 =
            waproto::protobuf::MessageField::some(Default::default());
        constructed
    };
    let unsupported = {
        let mut constructed: wa::Message = Default::default();
        constructed.poll_creation_message_v5 =
            waproto::protobuf::MessageField::some(Default::default());
        constructed
    };
    chat_store
        .record_outgoing(&chat, "POLL-LEGACY", &supported, ts(1_700_000_100))
        .unwrap();
    chat_store
        .record_outgoing(&chat, "POLL-V5", &unsupported, ts(1_700_000_200))
        .unwrap();
    chat_store.flush().await.unwrap();

    let first = chat_store
        .poll_messages_page(Some(&chat), None, 1)
        .await
        .unwrap();
    assert_eq!(first[0].id, "POLL-V5");
    assert_eq!(first[0].kind, MessageKind::Poll);
    assert!(first[0].message.as_deref().is_none_or(|message| {
        oxidezap_chat_store::supported_poll_creation_message(message).is_none()
    }));
    let cursor = MessageCursor::from(&first[0]);
    let next = chat_store
        .poll_messages_page(Some(&chat), Some(cursor), 1)
        .await
        .unwrap();
    assert_eq!(next[0].id, "POLL-LEGACY");
    assert_eq!(next[0].kind, MessageKind::Poll);
    assert!(next[0].message.as_deref().is_some_and(|message| {
        oxidezap_chat_store::supported_poll_creation_message(message).is_some()
    }));
}

/// A secret the library captured at receive time is readable back for the
/// vote, even though the stored proto carries no envelope at all.
#[tokio::test]
async fn poll_secret_falls_back_to_the_library_secret_index() {
    let (store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let sender = jid(PEER);
    store
        .put_msg_secrets(vec![MsgSecretEntry::new(
            &chat,
            &sender,
            "POLL-1",
            [9u8; 32].into(),
            0,
            1_700_000_000,
        )])
        .await
        .expect("seed secret");
    let secret = chat_store
        .poll_secret(&chat, &sender, "POLL-1")
        .await
        .expect("query");
    assert_eq!(secret.as_deref(), Some([9u8; 32].as_slice()));
}

/// Outgoing direct history rows can have an empty sender, while the
/// library indexed the secret under our own JID rather than the peer.
#[tokio::test]
async fn outgoing_direct_poll_with_empty_sender_recovers_secret() {
    let (store, chat_store) = test_store().await;
    let peer = jid(PEER);
    let mine = jid("559900000099@s.whatsapp.net");
    store
        .put_msg_secrets(vec![MsgSecretEntry::new(
            &peer,
            &mine,
            "MY-POLL",
            [5u8; 32].into(),
            0,
            1_700_000_000,
        )])
        .await
        .expect("seed secret");
    assert_eq!(
        chat_store
            .poll_secret(&peer, &jid("559900000077@s.whatsapp.net"), "MY-POLL")
            .await
            .expect("query"),
        Some(vec![5u8; 32])
    );
}

/// An index row captured under PN is still found when the conversation
/// was later canonicalized to LID by the mapping table.
#[tokio::test]
async fn poll_secret_resolves_the_other_chat_alias() {
    let (store, chat_store) = test_store().await;
    let peer = jid(PEER);
    store
        .put_msg_secrets(vec![MsgSecretEntry::new(
            &peer,
            &peer,
            "POLL-ALIAS",
            [4u8; 32].into(),
            0,
            1_700_000_000,
        )])
        .await
        .expect("seed secret");
    add_lid_mapping(&store).await;
    assert_eq!(
        chat_store
            .poll_secret(&jid(PEER_LID), &jid(PEER_LID), "POLL-ALIAS")
            .await
            .expect("query"),
        Some(vec![4u8; 32])
    );
}

/// No row, no secret: the vote is refused rather than guessed.
#[tokio::test]
async fn poll_secret_is_none_without_an_index_row() {
    let (_store, chat_store) = test_store().await;
    let secret = chat_store
        .poll_secret(&jid(GROUP), &jid(PEER), "MISSING")
        .await
        .expect("query");
    assert!(secret.is_none());
}

/// A direct message is filed under the chat itself, mirroring the sender
/// rule the library writes the index with.
#[tokio::test]
async fn poll_secret_in_a_direct_chat_files_under_the_chat() {
    let (store, chat_store) = test_store().await;
    let peer = jid(PEER);
    store
        .put_msg_secrets(vec![MsgSecretEntry::new(
            &peer,
            &peer,
            "POLL-DM",
            [7u8; 32].into(),
            0,
            1_700_000_000,
        )])
        .await
        .expect("seed secret");
    let secret = chat_store
        .poll_secret(&peer, &peer, "POLL-DM")
        .await
        .expect("query");
    assert_eq!(secret.as_deref(), Some([7u8; 32].as_slice()));
}

/// An own direct-chat vote filed with an empty voter (history sync carries
/// no participant for it) reads back under the account identity, in the
/// chat's addressing mode, so the SDK can decrypt and count it.
#[tokio::test]
async fn own_vote_with_empty_voter_reads_back_as_account_identity() {
    let (db, chat_store) = test_store().await;
    let device = db.device_id();
    db.shared()
        .run(move |conn| {
            diesel::sql_query("UPDATE device SET pn = ?, lid = ? WHERE id = ?")
                .bind::<diesel::sql_types::Text, _>("559900000099@s.whatsapp.net")
                .bind::<diesel::sql_types::Text, _>("111000011119999@lid")
                .bind::<diesel::sql_types::Integer, _>(device)
                .execute(conn)
                .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();

    // Simulate the pre-fix stored row: empty voter sentinel.
    let device = db.device_id();
    db.shared()
        .run(move |conn| {
            diesel::sql_query(
                "INSERT INTO poll_votes \
                 (device_id, chat_jid, poll_msg_id, voter_jid, enc_payload, enc_iv, sender_ts_ms) \
                 VALUES (?, ?, 'POLL-OWN', '', X'01', X'02', 1700000010000), \
                        (?, ?, 'POLL-OWN', '', X'03', X'04', 1700000020000)",
            )
            .bind::<diesel::sql_types::Integer, _>(device)
            .bind::<diesel::sql_types::Text, _>(PEER)
            .bind::<diesel::sql_types::Integer, _>(device)
            .bind::<diesel::sql_types::Text, _>(PEER_LID)
            .execute(conn)
            .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();
    add_lid_mapping(&db).await;

    let votes = chat_store.poll_votes(&jid(PEER), "POLL-OWN").await.unwrap();
    assert_eq!(votes.len(), 1, "both spellings are the same voter");
    assert_eq!(votes[0].voter_jid, jid("559900000099@s.whatsapp.net"));
    assert_eq!(votes[0].enc_payload, vec![3], "newest vote wins");

    let grouped = chat_store
        .poll_votes_for_messages(&jid(PEER_LID), &["POLL-OWN".to_string()])
        .await
        .unwrap();
    let lid_votes = &grouped["POLL-OWN"];
    assert_eq!(lid_votes.len(), 1);
    assert_eq!(lid_votes[0].voter_jid, jid("111000011119999@lid"));
}

#[tokio::test]
async fn event_responses_do_not_create_bubbles_or_overwrite_newer_answers() {
    use waproto::protobuf::MessageField;
    let (_db, store) = test_store().await;
    let mut msg = wa::Message::default();
    let mut reply = wa::message::EncEventResponseMessage::default();
    let mut key = wa::MessageKey::default();
    key.id = Some("event".into());
    reply.event_creation_message_key = MessageField::some(key);
    reply.enc_payload = Some(vec![7; 32]);
    reply.enc_iv = Some(vec![2; 12]);
    msg.enc_event_response_message = MessageField::some(reply);
    feed(
        &store,
        [message_event(
            msg,
            incoming_info(PEER, PEER, "answer", 1_700_000_100),
        )],
    )
    .await;
    assert!(store.message(&jid(PEER), "answer").await.unwrap().is_none());
    store
        .record_event_response(
            jid(PEER),
            "event".into(),
            jid(PEER),
            vec![1; 32],
            vec![3; 12],
            1_700_000_000_000,
        )
        .unwrap();
    store.flush().await.unwrap();
    let answers = store.event_responses(&jid(PEER), "event").await.unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].enc_payload, vec![7; 32]);
    assert!(
        store
            .poll_votes(&jid(PEER), "event")
            .await
            .unwrap()
            .is_empty()
    );
}
