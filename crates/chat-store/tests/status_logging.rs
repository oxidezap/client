mod common;
use common::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Probe;
static LEAK: AtomicBool = AtomicBool::new(false);

impl log::Log for Probe {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        let line = record.args().to_string();
        if line.contains("test-status-id") || line.contains(PEER) {
            LEAK.store(true, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
}

#[tokio::test]
async fn live_status_does_not_log_sender_or_stanza() {
    log::set_logger(&Probe).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    let (_, store) = test_store().await;
    let mut info = incoming_info("status@broadcast", PEER, "test-status-id", 100);
    info.is_status_stanza = true;
    feed(&store, [message_event(wa::Message::text("status"), info)]).await;
    assert!(!LEAK.load(Ordering::Relaxed));
}
