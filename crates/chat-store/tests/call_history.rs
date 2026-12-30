mod common;
use common::*;

const OWN: &str = "559900000099@s.whatsapp.net";
const OWN_LID: &str = "111000099990000@lid";

fn call(
    id: &str,
    creator: Option<&str>,
    direction: Option<bool>,
    group: Option<&str>,
    participants: &[&str],
) -> Event {
    let mut record = wa::CallLogRecord::default();
    record.call_id = Some(id.into());
    record.start_time = Some(90);
    record.call_creator_jid = creator.map(str::to_owned);
    record.group_jid = group.map(str::to_owned);
    for peer in participants {
        let mut participant = wa::call_log_record::ParticipantInfo::default();
        participant.user_jid = Some((*peer).into());
        record.participants.push(participant);
    }
    Event::CallLogHistory(
        wacore::types::events::CallLogHistory::builder()
            .record(Box::new(record))
            .maybe_from_me(direction)
            .build(),
    )
}

#[tokio::test]
async fn a_synced_call_is_visible_but_cannot_anchor_phone_history() {
    let (_, store) = test_store().await;
    feed(&store, [call("a", Some(PEER), Some(false), None, &[])]).await;
    assert!(store.message(&jid(PEER), "call:a").await.unwrap().is_some());
    assert!(store.oldest_message(&jid(PEER)).await.unwrap().is_none());
    let mut wire = wa::Message::default();
    wire.call_log_messsage = MessageField::some(Default::default());
    feed(
        &store,
        [message_event(wire, incoming_info(PEER, PEER, "wire", 100))],
    )
    .await;
    let anchor = store.oldest_message(&jid(PEER)).await.unwrap().unwrap();
    assert_eq!(anchor.id, "wire");
    assert_eq!(anchor.kind, MessageKind::CallLog);
}

#[tokio::test]
async fn unknown_calls_and_outgoing_calls_without_peers_do_not_create_chats() {
    let (_, store) = test_store().await;
    feed(
        &store,
        [
            call("missing", Some(OWN), Some(true), None, &[]),
            call(
                "self",
                Some(OWN),
                Some(true),
                None,
                &["559900000099:2@s.whatsapp.net", GROUP],
            ),
            call("unknown", Some(OWN), None, None, &[PEER]),
            call("group", None, None, Some(GROUP), &[]),
        ],
    )
    .await;
    for chat in [OWN, PEER, GROUP] {
        assert!(
            store
                .messages(&jid(chat), None, 10)
                .await
                .unwrap()
                .is_empty(),
            "{chat}"
        );
    }
}

#[tokio::test]
async fn history_uses_device_identities_for_direction_and_skips_both_self_addresses() {
    let (db, store) = test_store().await;
    let device = db.device_id();
    db.shared()
        .run(move |conn| {
            diesel::sql_query("UPDATE device SET pn = ?, lid = ? WHERE id = ?")
                .bind::<diesel::sql_types::Text, _>("559900000099:5@s.whatsapp.net")
                .bind::<diesel::sql_types::Text, _>(OWN_LID)
                .bind::<diesel::sql_types::Integer, _>(device)
                .execute(conn)
                .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();
    feed(
        &store,
        [
            call("out", Some(OWN_LID), None, None, &[OWN, OWN_LID, PEER]),
            call("in", Some(PEER), None, None, &[]),
            call("group", Some(OWN), None, Some(GROUP), &[]),
        ],
    )
    .await;
    assert!(
        store
            .message(&jid(PEER), "call:out")
            .await
            .unwrap()
            .unwrap()
            .from_me
    );
    assert!(
        !store
            .message(&jid(PEER), "call:in")
            .await
            .unwrap()
            .unwrap()
            .from_me
    );
    assert!(
        store
            .message(&jid(GROUP), "call:group")
            .await
            .unwrap()
            .unwrap()
            .from_me
    );
}

#[tokio::test]
async fn a_stored_creator_alias_overrides_an_incomplete_history_snapshot() {
    let (db, store) = test_store().await;
    add_lid_mapping(&db).await;
    let device = db.device_id();
    db.shared()
        .run(move |conn| {
            diesel::sql_query("UPDATE device SET pn = ?, lid = '' WHERE id = ?")
                .bind::<diesel::sql_types::Text, _>(PEER)
                .bind::<diesel::sql_types::Integer, _>(device)
                .execute(conn)
                .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();
    feed(
        &store,
        [
            call("alias", Some(PEER_LID), Some(false), None, &[PEER, OWN]),
            call("alias-group", Some(PEER_LID), Some(false), Some(GROUP), &[]),
        ],
    )
    .await;
    assert!(
        store
            .messages(&jid(PEER), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    for (chat, id) in [(OWN, "call:alias"), (GROUP, "call:alias-group")] {
        assert!(
            store
                .message(&jid(chat), id)
                .await
                .unwrap()
                .unwrap()
                .from_me
        );
    }
}

#[tokio::test]
async fn reclassifying_a_call_retires_the_original_direction_in_groups_and_direct_chats() {
    let (db, store) = test_store().await;
    let device = db.device_id();
    db.shared()
        .run(move |conn| {
            diesel::sql_query("UPDATE device SET pn = ?, lid = '' WHERE id = ?")
                .bind::<diesel::sql_types::Text, _>(PEER)
                .bind::<diesel::sql_types::Integer, _>(device)
                .execute(conn)
                .map_err(db_err)?;
            Ok(())
        })
        .await
        .unwrap();
    let events = |result| {
        let mut batch = [
            call("dm", Some(PEER_LID), Some(false), None, &[OWN]),
            call("room", Some(PEER_LID), Some(false), Some(GROUP), &[]),
        ];
        for event in &mut batch {
            let Event::CallLogHistory(history) = event else {
                unreachable!()
            };
            history.record.call_result = Some(result);
            history.record.duration = Some(30);
        }
        batch
    };
    use wa::call_log_record::CallResult;
    feed(&store, events(CallResult::ONGOING)).await;
    assert!(
        !store
            .message(&jid(PEER_LID), "call:dm")
            .await
            .unwrap()
            .unwrap()
            .from_me
    );
    add_lid_mapping(&db).await;
    feed(&store, events(CallResult::CONNECTED)).await;
    for (chat, label) in [(GROUP, "Group call (30s)"), (OWN, "Voice call (30s)")] {
        let rows = store.messages(&jid(chat), None, 10).await.unwrap();
        assert_eq!(rows[0].text.as_deref(), Some(label));
        assert_eq!(
            store
                .chat(&jid(chat))
                .await
                .unwrap()
                .unwrap()
                .last_message_preview
                .as_deref(),
            Some(label)
        );
    }
    feed(&store, events(CallResult::CONNECTED)).await;
    for chat in [GROUP, OWN] {
        let rows = store.messages(&jid(chat), None, 10).await.unwrap();
        assert_eq!(rows.len(), 1, "{chat}");
        assert!(rows[0].from_me);
    }
    assert!(
        store
            .messages(&jid(PEER), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
