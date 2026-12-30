use std::sync::Arc;

use oxidezap_core::{AccountId, EventRsvpEntry, EventRsvpStatus, UiEvent};
use wa::message::event_response_message::EventResponseType;
use wacore::poll::{compute_option_hash, encrypt_poll_vote_with_secret};
use wacore::types::message_secret::MessageSecret;

use super::super::{Session, UiEventReceiver, UiEventSender, chat_names, ui_queue};
use super::{
    CallRegistry, Event, Jid, MessageBuilderExt, StoreRegistry, TEST_GROUP, TEST_PEER,
    WhatsAppClient, feed, incoming, live_info, wa,
};

const PEER_LID: &str = "111000011112222@lid";
const OWN_PN: &str = "559900000099@s.whatsapp.net";
const OWN_LID: &str = "111000011119999@lid";
const TS: i64 = 1_700_000_000;

async fn open(stores: &StoreRegistry, tx: &UiEventSender) -> Arc<Session> {
    let slot = Arc::new(tokio::sync::Mutex::new(None));
    let (_bot, live, _) = WhatsAppClient::open_session(
        stores,
        AccountId::LEGACY,
        tx,
        &slot,
        chat_names::ChatNameResolveSignal::new(),
    )
    .await
    .expect("offline session");
    live
}

async fn inbound(name: &str) -> (StoreRegistry, Arc<Session>, UiEventReceiver) {
    let stores = StoreRegistry::new(format!("file:hooks-{name}?mode=memory&cache=shared"));
    let (tx, rx) = ui_queue::channel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(ui_queue::HistoryBudget::new()),
    );
    let live = open(&stores, &tx).await;
    live.client
        .persistence_manager()
        .modify_device(|device| {
            device.pn = Some(OWN_PN.parse::<Jid>().unwrap().with_device(1));
            device.lid = Some(OWN_LID.parse::<Jid>().unwrap().with_device(1));
        })
        .await;
    live.client
        .add_lid_pn_mapping(
            "111000011112222",
            "559900000001",
            whatsapp_rust::lid_pn_cache::LearningSource::Usync,
        )
        .await
        .unwrap();
    (stores, live, rx)
}

async fn deliver(live: &Session, chat: &str, sender: &str, msg: wa::Message, id: &str, ts: i64) {
    use wacore::types::events::{BatchOrigin, InboundMessage, MessageBatch};

    let mut info = live_info(chat, sender, None, id, ts);
    info.source.is_group = chat == TEST_GROUP;
    let inbound = InboundMessage::builder()
        .message(Arc::new(msg))
        .info(Arc::new(info))
        .build();
    live.chat_store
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
        live.client.clone(),
        live.ui.clone(),
        CallRegistry::default(),
        live.names.clone(),
        None,
        None,
        None,
        0,
    )
    .await;
}

fn poll() -> wa::Message {
    let mut msg = wa::Message::default();
    msg.message_context_info
        .get_or_insert_default()
        .message_secret = Some(vec![1; 32]);
    let creation = msg.poll_creation_message_v3.get_or_insert_default();
    creation.name = Some("Where?".into());
    creation.selectable_options_count = Some(1);
    for name in ["Park", "Cafe"] {
        let mut option = wa::message::poll_creation_message::Option::default();
        option.option_name = Some(name.into());
        creation.options.push(option);
    }
    msg
}

fn vote(chat: &str, creator: &str, voter: &str) -> wa::Message {
    let (payload, iv) = encrypt_poll_vote_with_secret(
        &[compute_option_hash("Cafe").as_bytes().to_vec()],
        &MessageSecret::from_bytes([1; 32]),
        "poll",
        creator,
        voter,
    )
    .unwrap();
    let mut msg = wa::Message::default();
    let update = msg.poll_update_message.get_or_insert_default();
    let key = update.poll_creation_message_key.get_or_insert_default();
    key.id = Some("poll".into());
    key.remote_jid = Some(chat.into());
    let ballot = update.vote.get_or_insert_default();
    ballot.enc_payload = Some(payload);
    ballot.enc_iv = Some(iv.to_vec());
    msg
}

fn event() -> wa::Message {
    let mut msg = wa::Message::default();
    msg.message_context_info
        .get_or_insert_default()
        .message_secret = Some(vec![2; 32]);
    let creation = msg.event_message.get_or_insert_default();
    creation.name = Some("Lunch".into());
    creation.extra_guests_allowed = Some(true);
    creation.location.get_or_insert_default().name = Some("Cafe".into());
    msg
}

fn rsvp(creator: &str, responder: &str) -> wa::Message {
    let mut answer = wa::message::EventResponseMessage::default();
    answer.response = Some(EventResponseType::Going);
    answer.extra_guest_count = Some(2);
    answer.timestamp_ms = Some(TS * 1000 + 123);
    let (payload, iv) = wacore::event::encrypt_event_response_with_secret(
        &answer,
        &MessageSecret::from_bytes([2; 32]),
        "event",
        creator,
        responder,
    )
    .unwrap();
    let mut msg = wa::Message::default();
    let response = msg.enc_event_response_message.get_or_insert_default();
    response
        .event_creation_message_key
        .get_or_insert_default()
        .id = Some("event".into());
    response.enc_payload = Some(payload);
    response.enc_iv = Some(iv.to_vec());
    msg
}

async fn check_updates(name: &str, chat: &str, canonical: &str, creator: &str, peer: &str) {
    let (stores, live, mut rx) = inbound(name).await;
    let jid: Jid = chat.parse().unwrap();
    let sent = oxidezap_core::time::from_sdk(wacore::time::from_secs(TS).unwrap());
    for (id, creation) in [("poll", poll()), ("event", event())] {
        live.chat_store
            .record_outgoing(&jid, id, &creation, sent)
            .unwrap();
    }
    live.chat_store.flush().await.unwrap();
    let row = live
        .chat_store
        .own_message(&jid, "poll")
        .await
        .unwrap()
        .unwrap();
    assert!(row.sender_jid.user.is_empty());

    deliver(&live, chat, peer, vote(chat, creator, peer), "vote", TS + 1).await;
    let UiEvent::PollVotesUpdated {
        chat_jid,
        poll_id,
        option_votes,
        my_votes,
        my_voted,
    } = rx.try_recv().expect("live poll")
    else {
        panic!("expected poll update")
    };
    assert_eq!(chat_jid, canonical);
    assert_eq!(poll_id, "poll");
    assert_eq!(option_votes.len(), 2);
    assert_eq!(option_votes[0].count, 0);
    assert!(!my_voted && my_votes.is_empty());

    deliver(&live, chat, peer, rsvp(creator, peer), "answer", TS + 2).await;
    let UiEvent::EventResponsesUpdated {
        chat_jid,
        event_id,
        rsvps,
        my_rsvp,
    } = rx.try_recv().expect("live RSVP")
    else {
        panic!("expected RSVP update")
    };
    assert_eq!(chat_jid, canonical);
    assert_eq!(event_id, "event");
    assert_eq!(
        (option_votes[1].count, rsvps.len()),
        (1, 1),
        "expected one vote and one RSVP"
    );
    assert_eq!(option_votes[1].voters, [peer]);
    assert_eq!(
        rsvps,
        [EventRsvpEntry {
            responder_jid: peer.into(),
            status: EventRsvpStatus::Going,
            extra_guests: 2,
            timestamp_ms: TS * 1000 + 123,
        }]
    );
    assert_eq!(my_rsvp, None);
    assert_eq!(rx.try_recv(), Err(ui_queue::TryRecvError::Empty));

    live.client.persistence_manager().flush().await.unwrap();
    live.chat_store.close().await.unwrap();
    let tx = live.ui.clone();
    drop(live);
    let reopened = open(&stores, &tx).await;
    let loaded =
        WhatsAppClient::load_history(&reopened.chat_store, &reopened.client, &reopened.names)
            .await
            .unwrap();
    let chat = loaded
        .chats
        .iter()
        .find(|c| c.jid == canonical)
        .expect("canonical history");
    assert_eq!(chat.messages.len(), 2);
    let poll = chat.messages.iter().find_map(|m| m.poll.as_ref()).unwrap();
    assert_eq!(poll.option_votes, option_votes);
    assert_eq!(poll.my_votes, my_votes);
    assert_eq!(poll.my_voted, my_voted);
    let event = chat.messages.iter().find_map(|m| m.event.as_ref()).unwrap();
    assert_eq!(event.location_name.as_deref(), Some("Cafe"));
    assert_eq!(event.rsvps, rsvps);
    assert_eq!(event.my_rsvp, my_rsvp);
}

#[tokio::test]
async fn pn_updates_reach_the_lid_chat_live_and_in_history() {
    check_updates("pn", TEST_PEER, PEER_LID, OWN_PN, TEST_PEER).await;
}

#[tokio::test]
async fn lid_updates_keep_the_lid_chat_live_and_in_history() {
    check_updates("lid", PEER_LID, PEER_LID, OWN_LID, PEER_LID).await;
}

#[tokio::test]
async fn own_group_creations_accept_pn_updates_live_and_in_history() {
    check_updates("group-pn", TEST_GROUP, TEST_GROUP, OWN_PN, TEST_PEER).await;
}

#[tokio::test]
async fn own_group_creations_accept_lid_updates_without_cached_routing() {
    check_updates("group-lid", TEST_GROUP, TEST_GROUP, OWN_LID, PEER_LID).await;
}

#[tokio::test]
async fn live_revoke_names_the_original_message_in_the_canonical_chat() {
    let (_stores, live, mut rx) = inbound("revoke").await;
    feed(
        &live.chat_store,
        incoming(wa::Message::text("old"), "original", TS),
    )
    .await;
    let mut msg = wa::Message::default();
    let protocol = msg.protocol_message.get_or_insert_default();
    protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
    let key = protocol.key.get_or_insert_default();
    key.id = Some("original".into());
    key.from_me = Some(true);
    deliver(&live, TEST_PEER, TEST_PEER, msg, "revoke", TS + 1).await;
    assert_eq!(
        rx.try_recv(),
        Ok(UiEvent::MessageRevoked {
            author: oxidezap_core::RevokeAuthor::DirectPeer,
            chat_jid: PEER_LID.into(),
            message_id: "original".into(),
        })
    );
    assert_eq!(rx.try_recv(), Err(ui_queue::TryRecvError::Empty));
    assert!(
        live.chat_store
            .message(&TEST_PEER.parse().unwrap(), "original")
            .await
            .unwrap()
            .unwrap()
            .revoked
    );
}

#[tokio::test]
async fn group_revoke_resolves_relay_direction_and_known_aliases() {
    use oxidezap_core::RevokeAuthor;
    let (_stores, live, mut rx) = inbound("group-revoke").await;
    let peer = RevokeAuthor::Participant {
        jid: PEER_LID.into(),
        alternate: Some(TEST_PEER.into()),
    };
    for (index, (from_me, participant, expected)) in [
        (true, Some(OWN_LID), peer.clone()),
        (false, Some("559900000001:2@s.whatsapp.net"), peer),
        (false, Some(OWN_LID), RevokeAuthor::Own),
        (false, Some(OWN_PN), RevokeAuthor::Own),
    ]
    .into_iter()
    .enumerate()
    {
        let mut msg = wa::Message::default();
        let protocol = msg.protocol_message.get_or_insert_default();
        protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let key = protocol.key.get_or_insert_default();
        key.id = Some("same".into());
        key.from_me = Some(from_me);
        key.participant = participant.map(str::to_owned);
        deliver(
            &live,
            TEST_GROUP,
            TEST_PEER,
            msg,
            &format!("revoke-{index}"),
            TS + 1,
        )
        .await;
        assert_eq!(
            rx.try_recv(),
            Ok(UiEvent::MessageRevoked {
                chat_jid: TEST_GROUP.into(),
                message_id: "same".into(),
                author: expected,
            })
        );
    }
}

#[cfg(feature = "test-support")]
mod wire {
    use super::*;
    use oxidezap_core::ChatMessage;
    use whatsapp_rust::test_support::CallFixture;

    fn run(
        name: &str,
        check: impl AsyncFnOnce(&WhatsAppClient, &Session, &mut UiEventReceiver, &Jid),
    ) {
        let stores = Arc::new(StoreRegistry::new(format!(
            "file:hooks-wire-{name}?mode=memory&cache=shared"
        )));
        let mut api =
            WhatsAppClient::new_for_account_with_registry(AccountId::LEGACY, stores).unwrap();
        let mut rx = api.take_events().unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = CallFixture::new().await.unwrap();
                let mut live = open(&api.stores, &api.ui_sender).await;
                // Keep the session's SQLite writer and UI queue. Only the SDK client uses the in-process server.
                Arc::get_mut(&mut live).unwrap().client = fixture.client().clone();
                *api.session.lock().await = Some(live.clone());
                check(&api, &live, &mut rx, fixture.peer()).await;
                assert_eq!(rx.try_recv(), Err(ui_queue::TryRecvError::Empty));
                fixture.shutdown().await.unwrap();
                live.chat_store.close().await.unwrap();
            });
    }

    async fn published(
        live: &Session,
        rx: &mut UiEventReceiver,
        chat: &Jid,
        id: &str,
    ) -> ChatMessage {
        let UiEvent::MessageReceived {
            chat_jid,
            message,
            notification_allowed,
            ..
        } = rx.try_recv().expect("live send")
        else {
            panic!("expected a message");
        };
        assert_eq!(chat_jid, chat.to_string());
        assert_eq!(message.id, id);
        assert!(message.is_from_me);
        assert!(!notification_allowed);
        assert!(
            live.chat_store
                .own_message(chat, id)
                .await
                .unwrap()
                .is_some()
        );
        *message
    }

    #[test]
    fn contact_lookup_keeps_the_phone_and_reports_its_chat_identity() {
        run("contact-alias", async |api, live, _, _| {
            live.client
                .add_lid_pn_mapping(
                    "111000011112222",
                    "559900000001",
                    whatsapp_rust::lid_pn_cache::LearningSource::Usync,
                )
                .await
                .unwrap();
            feed(
                &live.chat_store,
                super::super::from(
                    TEST_PEER,
                    TEST_PEER,
                    Some("Orion"),
                    wa::Message::text("hello"),
                    "named",
                    TS,
                ),
            )
            .await;
            let contacts = api
                .list_contact_views(Some("orion".into()), 200)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(contacts.len(), 1);
            assert_eq!(contacts[0].jid, TEST_PEER);
            assert_eq!(contacts[0].canonical_jid.as_deref(), Some(PEER_LID));
        });
    }

    #[test]
    fn wire_text_and_reaction_publish_on_success() {
        run("text", async |api, live, rx, peer| {
            let (tx, announced) = tokio::sync::oneshot::channel();
            let (id, _) = api
                .send_text_wire(
                    peer.to_string(),
                    "Hello".into(),
                    None,
                    vec![],
                    false,
                    Some(tx),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(announced.await.unwrap(), id);
            let msg = published(live, rx, peer, &id).await;
            assert_eq!(msg.content, "Hello");
            for emoji in ["👍", ""] {
                api.send_reaction(peer.to_string(), id.clone(), emoji.into())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    rx.try_recv(),
                    Ok(UiEvent::ReactionReceived {
                        chat_jid: peer.to_string(),
                        message_id: id.clone(),
                        sender: live.client.lid().unwrap().to_non_ad_string(),
                        emoji: emoji.into(),
                        target_author: None,
                        target_author_alt: None,
                    })
                );
                let reactions = live.chat_store.reactions(peer, &id).await.unwrap();
                assert_eq!(reactions.len(), usize::from(!emoji.is_empty()));
            }
        });
    }

    #[test]
    fn wire_question_and_answer_reach_the_open_chat_with_readable_bodies() {
        use oxidezap_core::{BusinessKind, BusinessReply};
        run("question", async |api, live, rx, peer| {
            let (id, _) = api
                .send_question(peer.to_string(), "When?".into())
                .await
                .unwrap()
                .unwrap();
            let question = published(live, rx, peer, &id).await.business.unwrap();
            assert_eq!(question.kind, BusinessKind::Question);
            assert_eq!(question.question_prompt.as_deref(), Some("When?"));
            let (answer_id, _) = api
                .send_business_reply(
                    peer.to_string(),
                    id,
                    BusinessReply::Question {
                        text: "Tomorrow".into(),
                    },
                )
                .await
                .unwrap()
                .unwrap();
            let answer = published(live, rx, peer, &answer_id)
                .await
                .business
                .unwrap();
            assert_eq!(answer.kind, BusinessKind::Response);
            assert!(answer.summary().contains("Tomorrow"));
        });
    }

    #[test]
    fn wire_private_text_never_enters_the_chat_preview() {
        run("private", async |api, live, rx, peer| {
            let (id, _) = api
                .send_text_wire(peer.to_string(), "Private".into(), None, vec![], true, None)
                .await
                .unwrap()
                .unwrap();
            let message = published(live, rx, peer, &id).await;
            assert_eq!(message.content, "Private");
            assert_eq!(message.preview_text(), "① Text");
            assert!(message.view_once.unwrap().available);
        });
    }

    #[test]
    fn wire_newsletter_poll_is_saved_and_published() {
        run("newsletter", async |api, live, rx, _| {
            let channel: Jid = "123456789@newsletter".parse().unwrap();
            let (id, _) = api
                .create_poll(
                    channel.to_string(),
                    "Where?".into(),
                    vec!["Park".into(), "Cafe".into()],
                    1,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            let poll = published(live, rx, &channel, &id).await.poll.unwrap();
            assert_eq!(poll.question, "Where?");
            assert_eq!(poll.options, ["Park", "Cafe"]);
        });
    }

    #[test]
    fn wire_votes_and_rsvps_update_the_account_and_survive_reload() {
        run("answers", async |api, live, rx, peer| {
            let (poll_id, _) = api
                .create_poll(
                    peer.to_string(),
                    "Where?".into(),
                    vec!["Park".into(), "Cafe".into()],
                    1,
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            assert!(published(live, rx, peer, &poll_id).await.poll.is_some());
            api.vote_poll(peer.to_string(), poll_id.clone(), vec![1])
                .await
                .unwrap()
                .unwrap();
            let UiEvent::PollVotesUpdated {
                chat_jid,
                poll_id: updated,
                my_votes,
                my_voted,
                option_votes,
            } = rx.try_recv().unwrap()
            else {
                panic!("expected local vote")
            };
            assert_eq!(chat_jid, peer.to_string());
            assert_eq!(updated, poll_id);
            assert!(my_voted);
            assert_eq!(my_votes, [1]);
            assert_eq!(option_votes[1].count, 1);

            let (event_id, _) = api
                .send_event(
                    peer.to_string(),
                    "Lunch".into(),
                    None,
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap()
                .unwrap();
            assert!(published(live, rx, peer, &event_id).await.event.is_some());
            api.respond_event(peer.to_string(), event_id.clone(), "maybe".into(), None)
                .await
                .unwrap()
                .unwrap();
            let UiEvent::EventResponsesUpdated {
                chat_jid,
                event_id: updated,
                rsvps,
                my_rsvp,
            } = rx.try_recv().unwrap()
            else {
                panic!("expected local RSVP")
            };
            assert_eq!(chat_jid, peer.to_string());
            assert_eq!(updated, event_id);
            assert_eq!(my_rsvp, Some(EventRsvpStatus::Maybe));
            assert_eq!(rsvps.len(), 1);
            assert_eq!(
                rsvps[0].responder_jid,
                live.client.lid().unwrap().to_non_ad_string()
            );
            assert_eq!(rsvps[0].status, EventRsvpStatus::Maybe);

            let history = WhatsAppClient::load_history(&live.chat_store, &live.client, &live.names)
                .await
                .unwrap();
            let messages = &history.chats[0].messages;
            assert_eq!(messages.len(), 2);
            let poll = messages.iter().find_map(|m| m.poll.as_ref()).unwrap();
            assert!(poll.my_voted);
            assert_eq!(poll.my_votes, my_votes);
            assert_eq!(poll.option_votes, option_votes);
            let event = messages.iter().find_map(|m| m.event.as_ref()).unwrap();
            assert_eq!(event.my_rsvp, my_rsvp);
            assert_eq!(event.rsvps, rsvps);
        });
    }
}
