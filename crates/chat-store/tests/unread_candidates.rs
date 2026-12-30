mod common;
use common::*;

#[tokio::test]
async fn stored_eligibility_matches_the_page_cursor_count() {
    let (db, store) = test_store().await;
    let chat = jid(PEER);
    feed(
        &store,
        [message_event(
            wa::Message::text("one"),
            incoming_info(PEER, PEER, "candidate", 100),
        )],
    )
    .await;
    let kinds = [
        "text",
        "image",
        "video",
        "ptv",
        "audio",
        "ptt",
        "sticker",
        "sticker_pack",
        "document",
        "contact",
        "location",
        "poll",
        "album",
        "product",
        "event",
        "group_invite",
        "template",
        "template_reply",
        "buttons",
        "buttons_response",
        "list",
        "list_response",
        "interactive",
        "interactive_response",
        "undecryptable",
        "view_once",
        "hosted",
        "bot",
        "scheduled_message",
        "history_notice",
        "group_membership",
        "system",
        "call",
        "missed_call",
        "unknown",
        "future",
    ];
    let flags = [
        "revoked",
        "local_revoke_placeholder",
        "from_me",
        "received_as_shared_history",
        "unread_backfill",
    ];
    let cases = kinds
        .into_iter()
        .map(|kind| (kind, None))
        .chain(flags.into_iter().map(|flag| ("text", Some(flag))));
    for (kind, flag) in cases {
        db.shared()
            .run(move |conn| {
                use diesel::sql_types::{Bool, Text};
                diesel::sql_query(
                    "UPDATE messages SET kind=?, revoked=?, local_revoke_placeholder=?, \
                 from_me=?, received_as_shared_history=?, unread_backfill=?",
                )
                .bind::<Text, _>(kind)
                .bind::<Bool, _>(flag == Some("revoked"))
                .bind::<Bool, _>(flag == Some("local_revoke_placeholder"))
                .bind::<Bool, _>(flag == Some("from_me"))
                .bind::<Bool, _>(flag == Some("received_as_shared_history"))
                .bind::<Bool, _>(flag == Some("unread_backfill"))
                .execute(conn)
                .map_err(db_err)?;
                Ok(())
            })
            .await
            .unwrap();
        let (rows, count) = store.page_with_unread(&chat, None, 1).await.unwrap();
        assert_eq!(count, 1);
        let row = &rows[0];
        let (_, behind) = store
            .page_with_unread(&chat, Some(row.into()), 1)
            .await
            .unwrap();
        assert_eq!(row.is_unread_candidate(), behind == 0, "{kind} {flag:?}");
        if flag.is_none() && matches!(kind, "text" | "missed_call") {
            assert!(row.is_unread_candidate());
        }
    }
}
