mod common;

use common::*;
use std::sync::Arc;
use wacore::types::events::ContactUpdate;

const CONTACTS: usize = 3_600;

fn contact_update(index: usize) -> Event {
    Event::ContactUpdate(
        ContactUpdate::builder()
            .jid(jid(&format!("5599{index:08}@s.whatsapp.net")))
            .timestamp(sdk_timestamp(ts(1_700_000_100)))
            .action(Box::new({
                let mut action = wa::sync_action_value::ContactAction::default();
                action.full_name = Some(format!("Contact {index}"));
                action
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::FullSync)
            .build(),
    )
}

#[tokio::test]
async fn full_sync_persists_contacts_past_the_write_queue_capacity() {
    let (_device, store) = test_store().await;
    let handler = store.handler();
    for index in 0..CONTACTS {
        handler.handle_event(Arc::new(contact_update(index)));
    }
    let flushed = store.flush().await;
    let stored = store.contacts(None, (CONTACTS + 1) as i64).await.unwrap();
    assert_eq!(stored.len(), CONTACTS, "flush = {flushed:?}");
    flushed.unwrap();
}
