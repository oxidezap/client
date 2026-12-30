//! Reactions: adding, replacing and withdrawing one, from the peer and from
//! this client, and which of two racing writes about the same emoji wins.

// Tests exercise the raw protobuf API.
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;

#[tokio::test]
async fn reactions_add_replace_and_remove() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let alice = "559900000002@s.whatsapp.net";

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("target"),
            incoming_info(GROUP, PEER, "MSG-R", 1_700_000_000),
        )],
    )
    .await;

    let react = |emoji: &str, id: &str, ts: i64| {
        message_event(
            {
                let mut constructed: wa::Message = Default::default();
                constructed.reaction_message = MessageField::some({
                    let mut constructed: wa::message::ReactionMessage = Default::default();
                    constructed.key = MessageField::some({
                        let mut constructed: wa::MessageKey = Default::default();
                        constructed.id = Some("MSG-R".into());
                        constructed
                    });
                    constructed.text = Some(emoji.into());
                    constructed
                });
                constructed
            },
            incoming_info(GROUP, alice, id, ts),
        )
    };

    feed(&chat_store, [react("👍", "R1", 1_700_000_010)]).await;
    let reactions = chat_store.reactions(&chat, "MSG-R").await.unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "👍");
    assert_eq!(reactions[0].sender_jid, jid(alice));

    // Same sender replaces their reaction (PK upsert), doesn't add a second.
    feed(&chat_store, [react("❤️", "R2", 1_700_000_020)]).await;
    let reactions = chat_store.reactions(&chat, "MSG-R").await.unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "❤️");

    // Empty text removes it.
    feed(&chat_store, [react("", "R3", 1_700_000_030)]).await;
    assert!(
        chat_store
            .reactions(&chat, "MSG-R")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn local_reaction_adds_replaces_and_removes_own_reaction() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let target = {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(GROUP.into());
        constructed.from_me = Some(false);
        constructed.id = Some("MSG-LOCAL-REACTION".into());
        constructed.participant = Some(PEER.into());
        constructed
    };

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("target"),
            incoming_info(GROUP, PEER, "MSG-LOCAL-REACTION", 1_700_000_000),
        )],
    )
    .await;

    chat_store
        .record_reaction(&chat, &target, "👍", ts(1_700_000_020))
        .unwrap();
    chat_store.flush().await.unwrap();
    let reactions = chat_store
        .reactions(&chat, "MSG-LOCAL-REACTION")
        .await
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "👍");
    assert_eq!(reactions[0].sender_jid, Jid::default());

    // A stale local mirror cannot replace the latest reaction.
    chat_store
        .record_reaction(&chat, &target, "❤️", ts(1_700_000_010))
        .unwrap();
    chat_store.flush().await.unwrap();
    let reactions = chat_store
        .reactions(&chat, "MSG-LOCAL-REACTION")
        .await
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "👍");

    chat_store
        .record_reaction(&chat, &target, "❤️", ts(1_700_000_030))
        .unwrap();
    chat_store
        .record_reaction(&chat, &target, "", ts(1_700_000_040))
        .unwrap();
    chat_store.flush().await.unwrap();
    assert!(
        chat_store
            .reactions(&chat, "MSG-LOCAL-REACTION")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn local_reaction_matches_own_group_target_without_participant() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let id = "MSG-OWN-GROUP-REACTION";
    chat_store
        .record_outgoing(
            &chat,
            id,
            &wa::Message::text("our message"),
            ts(1_700_000_000),
        )
        .unwrap();
    let target = {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(GROUP.into());
        constructed.from_me = Some(true);
        constructed.id = Some(id.into());
        constructed
    };

    chat_store
        .record_reaction(&chat, &target, "👍", ts(1_700_000_020))
        .unwrap();
    chat_store.flush().await.unwrap();
    let reactions = chat_store.reactions(&chat, id).await.unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "👍");
    assert_eq!(reactions[0].sender_jid, Jid::default());
}

#[tokio::test]
async fn local_reaction_requires_a_target_id() {
    let (_store, chat_store) = test_store().await;
    let err = chat_store
        .record_reaction(
            &jid(PEER),
            &wa::MessageKey::default(),
            "👍",
            ts(1_700_000_000),
        )
        .expect_err("missing target id must fail");
    assert!(err.to_string().contains("storage error"));
}

#[tokio::test]
async fn local_reaction_checks_the_target_author_on_id_collision() {
    let (store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let mallory = "559900000066@s.whatsapp.net";

    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("surviving target"),
                incoming_info(GROUP, PEER, "REACTION-COLLISION", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("colliding target"),
                incoming_info(GROUP, mallory, "REACTION-COLLISION", 1_700_000_010),
            ),
        ],
    )
    .await;

    let target_for = |participant: &str| {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(GROUP.into());
        constructed.from_me = Some(false);
        constructed.id = Some("REACTION-COLLISION".into());
        constructed.participant = Some(participant.into());
        constructed
    };
    chat_store
        .record_reaction(&chat, &target_for(mallory), "👎", ts(1_700_000_020))
        .unwrap();
    chat_store.flush().await.unwrap();
    assert!(
        chat_store
            .reactions(&chat, "REACTION-COLLISION")
            .await
            .unwrap()
            .is_empty(),
        "a key for the colliding author must not attach to the surviving target"
    );

    // Device suffixes and the peer's mapped PN/LID alias do not change the
    // participant's author identity.
    add_lid_mapping(&store).await;
    chat_store
        .record_reaction(
            &chat,
            &target_for("111000011112222:48@lid"),
            "👍",
            ts(1_700_000_030),
        )
        .unwrap();
    chat_store.flush().await.unwrap();
    let reactions = chat_store
        .reactions(&chat, "REACTION-COLLISION")
        .await
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "👍");
}

#[tokio::test]
async fn local_reaction_removal_blocks_stale_history_reaction() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let target = {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(GROUP.into());
        constructed.from_me = Some(false);
        constructed.id = Some("MSG-REACTION-TOMBSTONE".into());
        constructed.participant = Some(PEER.into());
        constructed
    };

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("target"),
            incoming_info(GROUP, PEER, "MSG-REACTION-TOMBSTONE", 1_700_000_000),
        )],
    )
    .await;
    chat_store
        .record_reaction(&chat, &target, "👍", ts(1_700_000_010))
        .unwrap();
    chat_store
        .record_reaction(&chat, &target, "", ts(1_700_000_020))
        .unwrap();
    chat_store.flush().await.unwrap();

    let history = {
        let mut constructed: wa::HistorySync = Default::default();
        constructed.sync_type = wa::history_sync::HistorySyncType::RECENT;
        constructed.conversations = vec![{
            let mut constructed: wa::Conversation = Default::default();
            constructed.id = GROUP.to_string();
            constructed.messages = vec![{
                let mut constructed: wa::HistorySyncMsg = Default::default();
                constructed.message = MessageField::some({
                    let mut constructed: wa::WebMessageInfo = Default::default();
                    constructed.key = MessageField::some(target.clone());
                    constructed.reactions = vec![{
                        let mut constructed: wa::Reaction = Default::default();
                        constructed.key = MessageField::some({
                            let mut constructed: wa::MessageKey = target.clone();
                            constructed.from_me = Some(true);
                            constructed
                        });
                        constructed.text = Some("👍".into());
                        constructed.sender_timestamp_ms = Some(1_700_000_010_000);
                        constructed
                    }];
                    constructed
                });
                constructed
            }];
            constructed
        }];
        constructed
    };
    feed(&chat_store, [history_sync_event(history)]).await;
    assert!(
        chat_store
            .reactions(&chat, "MSG-REACTION-TOMBSTONE")
            .await
            .unwrap()
            .is_empty(),
        "stale history must not resurrect a removed reaction"
    );

    // A genuinely newer reaction still replaces the hidden tombstone.
    chat_store
        .record_reaction(&chat, &target, "❤️", ts(1_700_000_030))
        .unwrap();
    chat_store.flush().await.unwrap();
    let reactions = chat_store
        .reactions(&chat, "MSG-REACTION-TOMBSTONE")
        .await
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "❤️");
}

#[tokio::test]
async fn stale_reaction_timestamp_does_not_replace_newer() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(PEER);

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("target"),
            incoming_info(PEER, PEER, "MSG-RT", 1_700_000_000),
        )],
    )
    .await;
    let react = |emoji: &str, id: &str, ts: i64| {
        message_event(
            {
                let mut constructed: wa::Message = Default::default();
                constructed.reaction_message = MessageField::some({
                    let mut constructed: wa::message::ReactionMessage = Default::default();
                    constructed.key = MessageField::some({
                        let mut constructed: wa::MessageKey = Default::default();
                        constructed.id = Some("MSG-RT".into());
                        constructed
                    });
                    constructed.text = Some(emoji.into());
                    constructed
                });
                constructed
            },
            incoming_info(PEER, PEER, id, ts),
        )
    };
    feed(&chat_store, [react("👍", "R1", 1_700_000_200)]).await;
    // An older copy (e.g. replayed from a history chunk) must not win.
    feed(&chat_store, [react("❤️", "R2", 1_700_000_100)]).await;
    let reactions = chat_store.reactions(&chat, "MSG-RT").await.unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "👍");

    // Neither must a stale REMOVE delete it...
    feed(&chat_store, [react("", "R3", 1_700_000_150)]).await;
    let reactions = chat_store.reactions(&chat, "MSG-RT").await.unwrap();
    assert_eq!(reactions.len(), 1);

    // ...while a newer remove still works.
    feed(&chat_store, [react("", "R4", 1_700_000_300)]).await;
    assert!(
        chat_store
            .reactions(&chat, "MSG-RT")
            .await
            .unwrap()
            .is_empty()
    );
}

/// Removing an older reaction must not replace a newer reaction's chat-list
/// preview with the plain message preview.
#[tokio::test]
async fn removing_older_reaction_keeps_newer_reaction_preview() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let alice = "559900000002@s.whatsapp.net";
    let bob = "559900000003@s.whatsapp.net";

    let react = |sender: &str, target: &str, emoji: &str, id: &str, ts: i64| {
        message_event(
            {
                let mut constructed: wa::Message = Default::default();
                constructed.reaction_message = MessageField::some({
                    let mut constructed: wa::message::ReactionMessage = Default::default();
                    constructed.key = MessageField::some({
                        let mut constructed: wa::MessageKey = Default::default();
                        constructed.id = Some(target.into());
                        constructed
                    });
                    constructed.text = Some(emoji.into());
                    constructed
                });
                constructed
            },
            incoming_info(GROUP, sender, id, ts),
        )
    };

    feed(
        &chat_store,
        [react(bob, "MSG-B", "🔥", "RB1", 1_700_000_020)],
    )
    .await;
    feed(
        &chat_store,
        [
            message_event(
                wa::Message::text("first"),
                incoming_info(GROUP, PEER, "MSG-A", 1_700_000_000),
            ),
            message_event(
                wa::Message::text("second"),
                incoming_info(GROUP, PEER, "MSG-B", 1_700_000_001),
            ),
        ],
    )
    .await;

    let preview = chat_store
        .chat(&chat)
        .await
        .unwrap()
        .unwrap()
        .last_message_preview;
    assert_eq!(
        preview.as_deref(),
        Some("Someone reacted 🔥 to: \"second\"")
    );
    feed(
        &chat_store,
        [react(alice, "MSG-A", "👍", "RA1", 1_700_000_010)],
    )
    .await;
    let entry = chat_store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(
        entry.last_message_preview.as_deref(),
        Some("Someone reacted 🔥 to: \"second\"")
    );

    // Alice withdraws her older reaction: Bob's preview survives.
    feed(
        &chat_store,
        [react(alice, "MSG-A", "", "RA2", 1_700_000_030)],
    )
    .await;
    let entry = chat_store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(
        entry.last_message_preview.as_deref(),
        Some("Someone reacted 🔥 to: \"second\""),
        "removing the older reaction erased the newer preview"
    );
    assert_eq!(
        entry.last_message_kind.as_ref().map(|k| k.as_str()),
        Some("reaction")
    );

    // Bob withdraws too: the preview falls back to the newest message.
    feed(&chat_store, [react(bob, "MSG-B", "", "RB2", 1_700_000_040)]).await;
    let entry = chat_store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(entry.last_message_preview.as_deref(), Some("second"));
}

#[tokio::test]
async fn record_reaction_from_upgrades_only_that_senders_row() {
    let (_store, chat_store) = test_store().await;
    let chat = jid(GROUP);
    let alice = "559900000002@s.whatsapp.net";

    feed(
        &chat_store,
        [message_event(
            wa::Message::text("target"),
            incoming_info(GROUP, PEER, "MSG-STICKER", 1_700_000_000),
        )],
    )
    .await;

    // Alice's sticker placeholder and this account's own reaction.
    let target = {
        let mut constructed: wa::MessageKey = Default::default();
        constructed.remote_jid = Some(GROUP.into());
        constructed.from_me = Some(false);
        constructed.id = Some("MSG-STICKER".into());
        constructed.participant = Some(PEER.into());
        constructed
    };
    chat_store
        .record_reaction_from(&chat, &target, &jid(alice), "[sticker]", ts(1_700_000_010))
        .unwrap();
    chat_store
        .record_reaction(&chat, &target, "👍", ts(1_700_000_011))
        .unwrap();
    chat_store.flush().await.unwrap();

    // The downloaded sticker upgrades Alice's row under her key; the
    // account's own reaction is untouched.
    chat_store
        .record_reaction_from(
            &chat,
            &target,
            &jid(alice),
            "webp:UklGRg==",
            ts(1_700_000_010),
        )
        .unwrap();
    chat_store.flush().await.unwrap();

    let reactions = chat_store.reactions(&chat, "MSG-STICKER").await.unwrap();
    assert_eq!(reactions.len(), 2, "reactions: {reactions:?}");
    let alice_row = reactions
        .iter()
        .find(|r| r.sender_jid == jid(alice))
        .expect("alice row");
    assert_eq!(alice_row.emoji, "webp:UklGRg==");
    assert!(
        reactions.iter().any(|r| r.emoji == "👍"),
        "own reaction overwritten: {reactions:?}"
    );
}

fn react_to(sender: &str, target: &str, emoji: &str, time: i64, mine: bool) -> Event {
    react_to_author(sender, target, None, emoji, time, mine)
}

fn react_to_author(
    sender: &str,
    target: &str,
    author: Option<&str>,
    emoji: &str,
    time: i64,
    mine: bool,
) -> Event {
    let mut msg = wa::Message::default();
    let mut reaction = wa::message::ReactionMessage::default();
    let mut key = wa::MessageKey::default();
    key.id = Some(target.into());
    key.participant = author.map(str::to_owned);
    reaction.key = MessageField::some(key);
    reaction.text = Some(emoji.into());
    msg.reaction_message = MessageField::some(reaction);
    let mut info = incoming_info(GROUP, sender, &format!("RX-{time}"), time);
    info.source.is_from_me = mine;
    message_event(msg, info)
}

#[tokio::test]
async fn revoked_photo_cannot_supply_a_reaction_preview() {
    let (_, store) = test_store().await;
    let chat = jid(GROUP);
    let mut photo = wa::Message::default();
    photo.image_message = MessageField::some(Default::default());
    store
        .record_outgoing(&chat, "PHOTO", &photo, ts(100))
        .unwrap();
    feed(&store, [react_to(PEER, "PHOTO", "👍", 101, false)]).await;
    assert!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .unwrap()
            .contains("Photo")
    );
    store.record_revoke(&chat, "PHOTO", ts(102)).unwrap();
    store.flush().await.unwrap();
    assert!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .is_none()
    );
    feed(&store, [react_to(PEER, "PHOTO", "🔥", 103, false)]).await;
    assert!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .is_none()
    );
}

#[tokio::test]
async fn reaction_removal_keeps_the_other_preview_before_history_arrives() {
    let (_, store) = test_store().await;
    let chat = jid(GROUP);
    store.record_pin_chat(&chat, true, ts(100)).unwrap();
    feed(
        &store,
        [
            react_to(PEER, "a", "👍", 101, false),
            react_to(PEER, "b", "🔥", 102, false),
            react_to(PEER, "a", "", 103, false),
        ],
    )
    .await;
    let row = store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(
        row.last_message_preview.as_deref(),
        Some("Someone reacted 🔥")
    );
    assert!(store.messages(&chat, None, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn own_device_reaction_stays_ours_after_preview_rebuild() {
    let (_, store) = test_store().await;
    let chat = jid(GROUP);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("message"),
                incoming_info(GROUP, PEER, "M", 100),
            ),
            react_to("3@s.whatsapp.net", "M", "🔥", 102, true),
            message_event(
                wa::Message::text("later"),
                incoming_info(GROUP, PEER, "N", 101),
            ),
        ],
    )
    .await;
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("You reacted 🔥 to: \"message\"")
    );
    assert_eq!(
        store.reactions(&chat, "M").await.unwrap()[0].sender_jid,
        Jid::default()
    );
}

#[tokio::test]
async fn revoking_a_colliding_author_preserves_the_live_reaction_target() {
    let (_db, store) = test_store().await;
    let chat = jid(GROUP);
    store
        .record_outgoing(&chat, "SHARED", &wa::Message::text("retired"), ts(100))
        .unwrap();
    feed(
        &store,
        [
            message_event(
                wa::Message::text("survivor"),
                incoming_info(GROUP, PEER, "SHARED", 101),
            ),
            react_to_author(PEER, "SHARED", Some(PEER), "🔥", 102, false),
        ],
    )
    .await;
    store.record_revoke(&chat, "SHARED", ts(103)).unwrap();
    store.flush().await.unwrap();
    let row = store.chat(&chat).await.unwrap().unwrap();
    assert_eq!(
        row.last_message_preview.as_deref(),
        Some("Someone reacted 🔥 to: \"survivor\"")
    );
    let mut target = wa::MessageKey::default();
    target.id = Some("SHARED".into());
    target.participant = Some(PEER.into());
    target.from_me = Some(false);
    store
        .record_reaction(&chat, &target, "👍", ts(104))
        .unwrap();
    store.flush().await.unwrap();
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("You reacted 👍 to: \"survivor\"")
    );
    store.record_revoke_target(&chat, &target, ts(105)).unwrap();
    store.flush().await.unwrap();
    assert!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .is_none()
    );
}

#[tokio::test]
async fn revocation_never_retargets_a_reaction_to_a_different_author() {
    let (_db, store) = test_store().await;
    let chat = jid(GROUP);
    let other = "20002@lid";
    let mut key = wa::MessageKey::default();
    key.id = Some("collision".into());
    key.participant = Some(PEER.into());
    key.from_me = Some(false);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("retired"),
                incoming_info(GROUP, PEER, "collision", 100),
            ),
            message_event(
                wa::Message::text("survivor"),
                incoming_info(GROUP, other, "collision", 101),
            ),
        ],
    )
    .await;
    store.record_reaction(&chat, &key, "🔥", ts(102)).unwrap();
    store.flush().await.unwrap();
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("You reacted 🔥 to: \"retired\"")
    );
    store.record_revoke_target(&chat, &key, ts(103)).unwrap();
    store.flush().await.unwrap();
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("survivor")
    );
    let history = store.reactions(&chat, "collision").await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].target_author.as_deref(), Some(PEER));
}

#[tokio::test]
async fn replayed_sticker_fallbacks_never_downgrade_full_bytes_or_undo_removal() {
    let (_db, store) = test_store().await;
    let chat = jid(PEER);
    feed(
        &store,
        [message_event(
            wa::Message::text("target"),
            incoming_info(PEER, PEER, "target", 100),
        )],
    )
    .await;
    let mut key = wa::MessageKey::default();
    key.id = Some("target".into());
    key.from_me = Some(false);
    let replay = |thumb: Option<Vec<u8>>, at: i64| {
        let mut msg = wa::Message::default();
        msg.sticker_message.get_or_insert_default().png_thumbnail = thumb;
        let assoc = msg
            .message_context_info
            .get_or_insert_default()
            .message_association
            .get_or_insert_default();
        assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
        assoc.parent_message_key = MessageField::some(key.clone());
        let mut info = incoming_info(PEER, "10001:4@lid", "sticker", at);
        info.source.is_from_me = true;
        info.is_offline = true;
        message_event(msg, info)
    };
    feed(&store, [replay(Some(vec![1]), 101)]).await;
    store
        .record_reaction(&chat, &key, "webp:UklGRg==", ts(101))
        .unwrap();
    feed(&store, [replay(None, 101), replay(Some(vec![1]), 101)]).await;
    assert_eq!(
        store.reactions(&chat, "target").await.unwrap()[0].emoji,
        "webp:UklGRg=="
    );
    store.record_reaction(&chat, &key, "", ts(102)).unwrap();
    feed(&store, [replay(None, 102)]).await;
    assert!(store.reactions(&chat, "target").await.unwrap().is_empty());
    feed(&store, [replay(None, 103)]).await;
    assert_eq!(
        store.reactions(&chat, "target").await.unwrap()[0].emoji,
        "[sticker]"
    );
}

#[tokio::test]
async fn one_reactor_can_address_two_group_authors_with_the_same_id() {
    let (db, store) = test_store().await;
    let chat = jid(GROUP);
    let second = "20002@lid";
    let reactor = "30003@lid";
    feed(
        &store,
        [
            message_event(
                wa::Message::text("first"),
                incoming_info(GROUP, PEER, "DUP", 100),
            ),
            message_event(
                wa::Message::text("second"),
                incoming_info(GROUP, second, "DUP", 101),
            ),
            react_to_author(reactor, "DUP", Some(PEER), "👍", 102, false),
            react_to_author(reactor, "DUP", Some(second), "🔥", 103, false),
        ],
    )
    .await;
    store.close().await.unwrap();
    let store = ChatStore::new(&db).await.unwrap();
    let rows = store.reactions(&chat, "DUP").await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].target_author.as_deref(), Some(PEER));
    assert_eq!(rows[1].target_author.as_deref(), Some(second));
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("Someone reacted 🔥 to: \"second\"")
    );
    feed(
        &store,
        [react_to_author(
            reactor,
            "DUP",
            Some(second),
            "",
            104,
            false,
        )],
    )
    .await;
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("Someone reacted 👍 to: \"first\"")
    );
}

#[tokio::test]
async fn early_group_reaction_tracks_the_stored_author_alias() {
    for late_mapping in [false, true] {
        let (db, store) = test_store().await;
        if !late_mapping {
            add_lid_mapping(&db).await;
        }
        let group = jid(GROUP);
        feed(
            &store,
            [
                react_to_author("30003@lid", "early", Some(PEER), "x", 105, false),
                message_event(
                    wa::Message::text("original"),
                    incoming_info(GROUP, PEER_LID, "early", 100),
                ),
            ],
        )
        .await;
        if late_mapping {
            add_lid_mapping(&db).await;
            store.reconcile_chat(&group).unwrap();
            store.flush().await.unwrap();
        }
        let rows = store.reactions(&group, "early").await.unwrap();
        assert_eq!(rows[0].target_author.as_deref(), Some(PEER_LID));
        assert!(
            store
                .chat(&group)
                .await
                .unwrap()
                .unwrap()
                .last_message_preview
                .unwrap()
                .contains("original")
        );
        feed(
            &store,
            [react_to_author(
                "30003@lid",
                "early",
                Some(PEER_LID),
                "",
                106,
                false,
            )],
        )
        .await;
        assert!(store.reactions(&group, "early").await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn early_removal_with_missing_author_does_not_resurrect_on_replay() {
    let (_db, store) = test_store().await;
    let add = || react_to_author("30003@lid", "early", Some(PEER), "x", 105, false);
    feed(
        &store,
        [
            add(),
            react_to("30003@lid", "early", "", 106, false),
            add(),
            message_event(
                wa::Message::text("original"),
                incoming_info(GROUP, PEER, "early", 100),
            ),
        ],
    )
    .await;
    assert!(
        store
            .reactions(&jid(GROUP), "early")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn partial_clear_removes_only_the_deleted_authors_reaction() {
    let (_db, store) = test_store().await;
    let other = "20002@lid";
    let mut action = wa::sync_action_value::ClearChatAction::default();
    action.message_range = range_up_to(100);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("gone"),
                incoming_info(GROUP, PEER, "dup", 100),
            ),
            message_event(
                wa::Message::text("keep"),
                incoming_info(GROUP, other, "dup", 101),
            ),
            react_to("40004@lid", "dup", "unverified", 104, false),
            react_to_author("30003@lid", "dup", Some(other), "x", 105, false),
            react_to_author("30003@lid", "dup", Some(PEER), "y", 106, false),
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(jid(GROUP))
                    .delete_starred(true)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(107)))
                    .action(Box::new(action))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
        ],
    )
    .await;
    let rows = store.reactions(&jid(GROUP), "dup").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].target_author.as_deref(), Some(other));
    assert!(
        store
            .chat(&jid(GROUP))
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .unwrap()
            .contains("keep")
    );
}

#[tokio::test]
async fn delayed_target_fills_the_snippet_behind_a_newer_message() {
    for author in [None, Some(PEER)] {
        let (_, store) = test_store().await;
        feed(
            &store,
            [
                message_event(
                    wa::Message::text("latest"),
                    incoming_info(GROUP, PEER, "new", 102),
                ),
                react_to_author("30003@lid", "old", author, "x", 105, false),
                message_event(
                    wa::Message::text("original"),
                    incoming_info(GROUP, PEER, "old", 100),
                ),
            ],
        )
        .await;
        assert!(
            store
                .chat(&jid(GROUP))
                .await
                .unwrap()
                .unwrap()
                .last_message_preview
                .unwrap()
                .contains("original")
        );
    }
}

#[tokio::test]
async fn authorless_replay_cannot_duplicate_or_restore_a_bound_reaction() {
    for removed in [false, true] {
        let (_, store) = test_store().await;
        let add = || react_to("30003@lid", "same", "x", 105, false);
        feed(&store, [add()]).await;
        if removed {
            feed(&store, [react_to("30003@lid", "same", "", 106, false)]).await;
        }
        feed(
            &store,
            [
                message_event(
                    wa::Message::text("first"),
                    incoming_info(GROUP, PEER, "same", 100),
                ),
                message_event(
                    wa::Message::text("second"),
                    incoming_info(GROUP, "20002@lid", "same", 101),
                ),
                add(),
            ],
        )
        .await;
        let rows = store.reactions(&jid(GROUP), "same").await.unwrap();
        assert_eq!(rows.len(), usize::from(!removed));
    }
}

#[tokio::test]
async fn authorless_removal_matches_reactor_aliases_before_target_arrives() {
    for sender in [PEER_LID, "559900000001:5@s.whatsapp.net"] {
        let (db, store) = test_store().await;
        add_lid_mapping(&db).await;
        let add = || react_to_author(PEER, "same", Some("30003@lid"), "x", 105, false);
        feed(
            &store,
            [
                add(),
                react_to(sender, "same", "", 106, false),
                message_event(
                    wa::Message::text("original"),
                    incoming_info(GROUP, "30003@lid", "same", 100),
                ),
                add(),
            ],
        )
        .await;
        assert!(
            store
                .reactions(&jid(GROUP), "same")
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn learning_the_reactor_alias_after_removal_does_not_restore_the_emoji() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            react_to_author(PEER, "same", Some("30003@lid"), "x", 105, false),
            react_to(PEER_LID, "same", "", 106, false),
            message_event(
                wa::Message::text("original"),
                incoming_info(GROUP, "30003@lid", "same", 100),
            ),
        ],
    )
    .await;
    add_lid_mapping(&db).await;
    store.reconcile_chat(&jid(GROUP)).unwrap();
    store.flush().await.unwrap();
    assert!(
        store
            .reactions(&jid(GROUP), "same")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn legacy_device_reaction_withdrawal_updates_the_direct_chat() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [message_event(
            wa::Message::text("original"),
            incoming_info(PEER, PEER, "M", 100),
        )],
    )
    .await;
    db.shared().run(|conn|{
        diesel::sql_query("INSERT INTO reactions(device_id,chat_jid,msg_id,sender_jid,emoji,ts_ms)
            SELECT device_id,chat_jid,msg_id,'559900000001:5@s.whatsapp.net','x',101000 FROM messages WHERE msg_id='M'").execute(conn).map_err(db_err)?;
        Ok(())
    }).await.unwrap();
    let mut msg = wa::Message::default();
    let reaction = msg.reaction_message.get_or_insert_default();
    reaction.key.get_or_insert_default().id = Some("M".into());
    reaction.text = Some(String::new());
    feed(
        &store,
        [message_event(msg, incoming_info(PEER, PEER, "R", 102))],
    )
    .await;
    assert!(store.reactions(&jid(PEER), "M").await.unwrap().is_empty());
    db.shared().run(|conn| {
        diesel::sql_query("INSERT INTO reactions(device_id,chat_jid,msg_id,sender_jid,emoji,ts_ms)
            SELECT device_id,chat_jid,msg_id,sender_jid,'old',101000 FROM messages WHERE msg_id='M'").execute(conn).map_err(db_err)?;
        Ok(())
    }).await.unwrap();
    let mut remove = wa::Message::default();
    let rx = remove.reaction_message.get_or_insert_default();
    rx.key.get_or_insert_default().id = Some("M".into());
    rx.text = Some(String::new());
    feed(
        &store,
        [message_event(remove, incoming_info(PEER, PEER, "R2", 103))],
    )
    .await;
    assert!(store.reactions(&jid(PEER), "M").await.unwrap().is_empty());
    assert_eq!(
        store
            .chat(&jid(PEER))
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("original")
    );
}

#[tokio::test]
async fn pending_reaction_waits_for_the_target_alias_merge() {
    let (db, store) = test_store().await;
    let chat = jid(GROUP);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("original"),
                incoming_info(GROUP, PEER, "M", 100),
            ),
            message_event(
                wa::Message::text("original"),
                incoming_info(GROUP, PEER_LID, "M", 100),
            ),
            react_to("30003@lid", "M", "x", 103, false),
        ],
    )
    .await;
    assert!(store.reactions(&chat, "M").await.unwrap().is_empty());
    assert_eq!(
        store
            .chat(&chat)
            .await
            .unwrap()
            .unwrap()
            .last_message_preview
            .as_deref(),
        Some("original")
    );
    add_lid_mapping(&db).await;
    store.reconcile_chat(&chat).unwrap();
    store.flush().await.unwrap();
    let rows = store.reactions(&chat, "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].target_author.as_deref(), Some(PEER));
}

#[tokio::test]
async fn reaction_readd_uses_sender_milliseconds_within_a_stanza_second() {
    let (_, store) = test_store().await;
    let rx = |ms, emoji: &str| {
        let mut msg = wa::Message::default();
        let reaction = msg.reaction_message.get_or_insert_default();
        reaction.sender_timestamp_ms = Some(ms);
        reaction.key.get_or_insert_default().id = Some("M".into());
        reaction.text = Some(emoji.into());
        message_event(
            msg,
            incoming_info(GROUP, "30003@lid", &format!("rx-{ms}"), 101),
        )
    };
    feed(
        &store,
        [
            message_event(
                wa::Message::text("original"),
                incoming_info(GROUP, PEER, "M", 100),
            ),
            rx(101001, "x"),
            rx(101002, ""),
            rx(101003, "y"),
            rx(101002, ""),
        ],
    )
    .await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "y");
}

#[tokio::test]
async fn pending_group_sticker_can_be_enriched_before_its_target() {
    let (_, store) = test_store().await;
    let mut msg = wa::Message::default();
    msg.sticker_message.get_or_insert_default().png_thumbnail = Some(vec![1]);
    let assoc = msg
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
    let key = assoc.parent_message_key.get_or_insert_default();
    key.id = Some("M".into());
    let key = key.clone();
    feed(
        &store,
        [message_event(
            msg,
            incoming_info(GROUP, "30003@lid", "s", 101),
        )],
    )
    .await;
    store
        .record_reaction_from(
            &jid(GROUP),
            &key,
            &jid("30003@lid"),
            "webp:UklGRg==",
            ts(101),
        )
        .unwrap();
    feed(
        &store,
        [message_event(
            wa::Message::text("original"),
            incoming_info(GROUP, PEER, "M", 100),
        )],
    )
    .await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows[0].emoji, "webp:UklGRg==");
    assert_eq!(rows[0].target_author.as_deref(), Some(PEER));
}

#[tokio::test]
async fn withdrawal_without_milliseconds_blocks_replay_but_allows_a_later_readd() {
    let (_, store) = test_store().await;
    let add = |at, emoji: &str| {
        let mut msg = wa::Message::default();
        let rx = msg.reaction_message.get_or_insert_default();
        rx.key.get_or_insert_default().id = Some("M".into());
        rx.sender_timestamp_ms = Some(at);
        rx.text = Some(emoji.into());
        message_event(
            msg,
            incoming_info(GROUP, "30003@lid", &format!("add-{at}"), 101),
        )
    };
    feed(
        &store,
        [
            message_event(
                wa::Message::text("target"),
                incoming_info(GROUP, PEER, "M", 100),
            ),
            add(101100, "x"),
            react_to("30003@lid", "M", "", 101, false),
            add(101100, "x"),
        ],
    )
    .await;
    assert!(store.reactions(&jid(GROUP), "M").await.unwrap().is_empty());
    feed(&store, [add(101200, "readded"), add(101100, "x")]).await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "readded");
    feed(&store, [react_to("30003@lid", "M", "", 101, false)]).await;
    let replayed = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].emoji, "readded");
    feed(&store, [react_to("30003@lid", "M", "new", 102, false)]).await;
    assert_eq!(
        store.reactions(&jid(GROUP), "M").await.unwrap()[0].emoji,
        "new"
    );
}

#[tokio::test]
async fn inbound_sticker_enrichment_uses_the_reactors_perspective() {
    let (_, store) = test_store().await;
    let reactor = "30003@lid";
    let mut key = wa::MessageKey::default();
    key.id = Some("M".into());
    key.from_me = Some(true);
    let mut msg = wa::Message::default();
    msg.sticker_message.get_or_insert_default().png_thumbnail = Some(vec![1]);
    let assoc = msg
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
    assoc.parent_message_key = MessageField::some(key.clone());
    feed(
        &store,
        [
            react_to_author(reactor, "M", Some(""), "[sticker]", 101, false),
            message_event(msg, incoming_info(GROUP, reactor, "S", 101)),
        ],
    )
    .await;
    store
        .record_reaction_from(&jid(GROUP), &key, &jid(reactor), "webp:full", ts(101))
        .unwrap();
    store.flush().await.unwrap();
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|r| r.target_author.as_deref() == Some(reactor) && r.emoji == "webp:full")
    );
    assert!(
        rows.iter()
            .any(|r| r.target_author.as_deref() == Some("") && r.emoji == "[sticker]")
    );
}

#[tokio::test]
async fn partial_deletion_keeps_an_unscoped_withdrawal_over_a_stale_replay() {
    for clear in [false, true] {
        let (_, store) = test_store().await;
        let mut action = wa::sync_action_value::ClearChatAction::default();
        action.message_range = range_up_to(100);
        let remove = if clear {
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(jid(GROUP))
                    .delete_starred(true)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(107)))
                    .action(Box::new(action))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            )
        } else {
            Event::DeleteMessageForMeUpdate(
                wacore::types::events::DeleteMessageForMeUpdate::builder()
                    .chat_jid(jid(GROUP))
                    .maybe_participant_jid(Some(jid(PEER)))
                    .message_id("dup".into())
                    .from_me(false)
                    .timestamp(sdk_timestamp(ts(107)))
                    .action(Box::default())
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            )
        };
        feed(
            &store,
            [
                message_event(
                    wa::Message::text("gone"),
                    incoming_info(GROUP, PEER, "dup", 100),
                ),
                message_event(
                    wa::Message::text("survivor"),
                    incoming_info(GROUP, "20002@lid", "dup", 101),
                ),
                react_to("30003@lid", "dup", "", 105, false),
                remove,
                react_to("30003@lid", "dup", "old", 104, false),
            ],
        )
        .await;
        assert!(
            store
                .reactions(&jid(GROUP), "dup")
                .await
                .unwrap()
                .is_empty(),
            "clear={clear}"
        );
        assert_eq!(
            store
                .chat(&jid(GROUP))
                .await
                .unwrap()
                .unwrap()
                .last_message_preview
                .as_deref(),
            Some("survivor")
        );
        let source = incoming_info(GROUP, "30003@lid", "old", 104).source;
        assert!(
            store
                .reaction_target_author(&jid(GROUP), "dup", None, &source, false)
                .await
                .unwrap()
                .is_none()
        );
        store.reconcile_chat(&jid(GROUP)).unwrap();
        store.flush().await.unwrap();
        feed(
            &store,
            [react_to_author(
                "30003@lid",
                "dup",
                Some("20002@lid"),
                "verified",
                104,
                false,
            )],
        )
        .await;
        let rows = store.reactions(&jid(GROUP), "dup").await.unwrap();
        assert_eq!(rows.len(), 1, "clear={clear}");
        assert_eq!(rows[0].target_author.as_deref(), Some("20002@lid"));
        assert_eq!(rows[0].emoji, "verified");
        feed(&store, [react_to("30003@lid", "dup", "new", 108, false)]).await;
        assert_eq!(
            store
                .reaction_target_author(&jid(GROUP), "dup", None, &source, false)
                .await
                .unwrap()
                .as_deref(),
            Some("20002@lid")
        );
    }
}

#[tokio::test]
async fn withdrawal_before_the_add_blocks_same_second_replay_after_reopen() {
    let (db, store) = test_store().await;
    feed(
        &store,
        [
            message_event(
                wa::Message::text("target"),
                incoming_info(GROUP, PEER, "M", 100),
            ),
            react_to("30003@lid", "M", "", 101, false),
        ],
    )
    .await;
    drop(store);
    let store = ChatStore::new(&db).await.unwrap();
    let mut msg = wa::Message::default();
    let rx = msg.reaction_message.get_or_insert_default();
    rx.key.get_or_insert_default().id = Some("M".into());
    rx.sender_timestamp_ms = Some(101100);
    rx.text = Some("x".into());
    feed(
        &store,
        [message_event(
            msg,
            incoming_info(GROUP, "30003@lid", "old", 101),
        )],
    )
    .await;
    assert!(store.reactions(&jid(GROUP), "M").await.unwrap().is_empty());
}

fn clock_event(id: &str, author: Option<&str>, emoji: &str, second: i64, ms: Option<i64>) -> Event {
    let mut msg = wa::Message::default();
    let rx = msg.reaction_message.get_or_insert_default();
    let key = rx.key.get_or_insert_default();
    key.id = Some("M".into());
    key.participant = author.map(str::to_owned);
    rx.text = Some(emoji.into());
    rx.sender_timestamp_ms = ms;
    message_event(msg, incoming_info(GROUP, "30003@lid", id, second))
}

#[tokio::test]
async fn clock_all_withdrawals_in_one_second_remain_idempotent() {
    let (db, store) = test_store().await;
    let remove = |id| clock_event(id, Some(PEER), "", 101, None);
    feed(
        &store,
        [
            clock_event("a", Some(PEER), "a", 101, Some(101100)),
            remove("W1"),
            clock_event("b", Some(PEER), "b", 101, Some(101200)),
            remove("W2"),
            clock_event("c", Some(PEER), "c", 101, Some(101300)),
        ],
    )
    .await;
    drop(store);
    let store = ChatStore::new(&db).await.unwrap();
    feed(&store, [remove("W1"), remove("W2")]).await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "c");
}

#[tokio::test]
async fn clock_an_earlier_second_is_not_an_anchor_for_a_coarse_withdrawal() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            clock_event("old", Some(PEER), "x", 100, Some(100500)),
            clock_event("W", Some(PEER), "", 101, None),
            clock_event("late", Some(PEER), "late", 101, Some(101100)),
        ],
    )
    .await;
    assert!(store.reactions(&jid(GROUP), "M").await.unwrap().is_empty());
}

#[tokio::test]
async fn clock_withdrawal_survives_rebinding_to_a_newer_scoped_value() {
    let (db, store) = test_store().await;
    let withdraw = || clock_event("W", Some(PEER), "", 101, None);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("target"),
                incoming_info(GROUP, PEER_LID, "M", 99),
            ),
            clock_event("a", Some(PEER), "x", 101, Some(101100)),
            withdraw(),
            clock_event("b", Some(PEER_LID), "new", 101, Some(101200)),
        ],
    )
    .await;
    add_lid_mapping(&db).await;
    store.reconcile_chat(&jid(GROUP)).unwrap();
    store.flush().await.unwrap();
    feed(&store, [withdraw()]).await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "new");
}

#[tokio::test]
async fn clock_unscoped_retry_after_deletion_cannot_borrow_a_scoped_adds_time() {
    let (_, store) = test_store().await;
    let withdraw = || clock_event("W", None, "", 105, None);
    let mut action = wa::sync_action_value::ClearChatAction::default();
    action.message_range = range_up_to(100);
    feed(
        &store,
        [
            message_event(
                wa::Message::text("gone"),
                incoming_info(GROUP, PEER, "M", 100),
            ),
            message_event(
                wa::Message::text("keep"),
                incoming_info(GROUP, "20002@lid", "M", 101),
            ),
            clock_event("a", None, "x", 105, Some(105100)),
            withdraw(),
            Event::ClearChatUpdate(
                wacore::types::events::ClearChatUpdate::builder()
                    .jid(jid(GROUP))
                    .delete_starred(true)
                    .delete_media(false)
                    .timestamp(sdk_timestamp(ts(106)))
                    .action(Box::new(action))
                    .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
                    .build(),
            ),
            clock_event("b", Some("20002@lid"), "new", 105, Some(105200)),
            withdraw(),
        ],
    )
    .await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "new");
}

#[tokio::test]
async fn clock_noop_withdrawal_cannot_erase_a_later_readd() {
    let (_, store) = test_store().await;
    let withdraw = || clock_event("W", Some(PEER), "", 105, None);
    feed(
        &store,
        [
            clock_event("exact", Some(PEER), "", 105, Some(105100)),
            withdraw(),
            clock_event("new", Some(PEER), "new", 105, Some(105200)),
            withdraw(),
        ],
    )
    .await;
    let rows = store.reactions(&jid(GROUP), "M").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "new");
}

#[tokio::test]
async fn clock_chat_merge_keeps_events_from_the_replaced_destination_row() {
    let (db, store) = test_store().await;
    let rx = |chat: &str, id: &str, emoji: &str, at: Option<i64>| {
        let mut msg = wa::Message::default();
        let r = msg.reaction_message.get_or_insert_default();
        r.key.get_or_insert_default().id = Some("same".into());
        r.sender_timestamp_ms = at;
        r.text = Some(emoji.into());
        message_event(msg, incoming_info(chat, "30003@lid", id, 101))
    };
    feed(
        &store,
        [
            message_event(
                wa::Message::text("M"),
                incoming_info(PEER, PEER, "same", 99),
            ),
            message_event(
                wa::Message::text("M"),
                incoming_info(PEER_LID, PEER_LID, "same", 100),
            ),
            rx(PEER_LID, "old", "old", Some(101100)),
            rx(PEER_LID, "W", "", None),
            rx(PEER, "new", "new", Some(101200)),
        ],
    )
    .await;
    add_lid_mapping(&db).await;
    store.reconcile_chat(&jid(PEER)).unwrap();
    store.flush().await.unwrap();
    feed(&store, [rx(PEER_LID, "W", "", None)]).await;
    let rows = store.reactions(&jid(PEER), "same").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].emoji, "new");
}

#[tokio::test]
async fn history_sticker_keeps_a_download_reference_until_replaced() {
    let (db, store) = test_store().await;
    let chat = jid(PEER);
    let mut history = wa::HistorySync::default();
    history.sync_type = wa::history_sync::HistorySyncType::RECENT;
    let mut conversation = wa::Conversation::default();
    conversation.id = PEER.to_string();
    let mut sticker = wa::Message::default();
    let media = sticker.sticker_message.get_or_insert_default();
    media.direct_path = Some("/sticker".into());
    media.media_key = Some(vec![3; 32]);
    media.file_enc_sha256 = Some(vec![7; 32]);
    let assoc = sticker
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
    assoc.parent_message_key.get_or_insert_default().id = Some("target".into());
    for (id, message, seconds) in [
        ("target", wa::Message::text("hello"), 100),
        ("annotation", sticker, 101),
    ] {
        let mut row = wa::HistorySyncMsg::default();
        let info = row.message.get_or_insert_default();
        let key = info.key.get_or_insert_default();
        key.from_me = Some(id == "annotation");
        key.id = Some(id.into());
        key.remote_jid = Some(PEER.into());
        info.message_timestamp = Some(seconds);
        info.message = MessageField::some(message);
        conversation.messages.push(row);
    }
    history.conversations.push(conversation);
    let mut legacy = history.clone();
    legacy.conversations[0].messages[1]
        .message
        .get_or_insert_default()
        .message
        .get_or_insert_default()
        .sticker_message
        .get_or_insert_default()
        .media_key = None;
    feed(&store, [history_sync_event(legacy)]).await;
    let placeholder = store.reactions(&chat, "target").await.unwrap();
    assert_eq!(placeholder[0].emoji, "[sticker]");
    assert!(placeholder[0].sticker_proto.is_none());
    feed(&store, [history_sync_event(history.clone())]).await;
    store.close().await.unwrap();
    let store = ChatStore::new_prepared(&db).await.unwrap();
    let entries = store.reactions(&chat, "target").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].emoji, "[sticker]");
    assert!(entries[0].sticker_proto.is_some());
    let mut key = wa::MessageKey::default();
    key.id = Some("target".into());
    key.from_me = Some(false);
    store.record_reaction(&chat, &key, "👍", ts(102)).unwrap();
    store.flush().await.unwrap();
    feed(&store, [history_sync_event(history)]).await;
    let entries = store.reactions(&chat, "target").await.unwrap();
    assert_eq!(entries[0].emoji, "👍");
    assert!(entries[0].sticker_proto.is_none());
}
