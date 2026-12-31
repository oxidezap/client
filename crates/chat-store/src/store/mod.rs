//! The store itself: a write-behind materializer over the client's event
//! stream plus the public write API. All writes funnel through one writer task
//! (one transaction per drained batch), so event order is preserved and fan-in
//! bursts don't pay per-event commit costs.
//!
//! This module is the front door — the handle, its handler, and the queue every
//! public write goes into. The submodules are the writer task and the work it
//! does per event, split by the kind of event each one materializes.

mod ack;
mod audio_played;
mod avatar;
pub(crate) mod channels;
mod chat_names;
mod chat_rows;
mod contacts;
mod edit;
mod event;
mod group_hierarchy;
mod group_membership;
mod history_sync;
mod inbound;
pub(crate) mod message_identity;
mod message_rows;
mod offline_receipts;
mod pins;
pub(crate) mod reaction;
pub(crate) mod read_state;
mod receipt;
mod recovery;
mod renditions;
pub(crate) mod retirement;
mod revoke;
mod saved_packs;
mod scheduled;
pub use scheduled::{ScheduledProjection, scheduled_projection_inbound};
pub(crate) mod shared_history;
pub(crate) mod status_posts;
mod writer;

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use diesel::prelude::*;
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use tokio::sync::{broadcast, mpsc, oneshot};
use wacore::store::error::StoreError;
use wacore::types::events::{
    BatchOrigin, Event, EventHandler, EventInterest, EventKind, InboundMessage, MessageBatch,
};
use wacore_binary::{Jid, JidExt as _};
use waproto::whatsapp as wa;
use whatsapp_rust_sqlite_storage::{SharedSqlite, SqliteStore};

// `db_err` has one caller here and it is behind `search`, so an unfeatured
// build would warn on the import. Every CI job runs `--all-features`, which is
// why nothing caught it.
#[cfg(feature = "search")]
use crate::error::db_err;
use crate::error::{ChatStoreError, Result};
use crate::materialize::storage_projection;
use crate::types::{ChatNameWrite, GroupHierarchyWrite, StoreChange};

// Reachable at the paths they had while this was one file, so the rest of the
// crate names them the same way.
pub(crate) use chat_rows::merge_chat_metadata;
pub(crate) use message_rows::message_row;
pub(crate) use writer::ChangeSet;
use writer::writer_loop;

const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

/// Capacity of the invalidation broadcast. Lagging receivers see
/// `RecvError::Lagged` and should re-query everything they display.
const CHANGE_CHANNEL_CAPACITY: usize = 256;

/// Local writes waiting in the channel, executing, and retained after
/// rollback. SDK events do not draw on this: see [`WriterSender::send_event`].
const WRITE_QUEUE_CAPACITY: usize = 1024;

struct QueuedWrite {
    message: WriterMsg,
    write_loss: bool,
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

/// Writer state admission needs to see: retained poison writes hold every
/// permit while the writer is suspended, and a caller waiting for one must
/// reach the writer's suspended error instead of waiting for a flush that
/// may never come.
#[derive(Default)]
pub(crate) struct WriterHealth {
    pub(crate) suspended: std::sync::atomic::AtomicBool,
    pub(crate) stopped: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
struct WriterSender {
    tx: mpsc::UnboundedSender<QueuedWrite>,
    capacity: Arc<tokio::sync::Semaphore>,
    barriers: Arc<tokio::sync::Semaphore>,
    rejected: Arc<Mutex<bool>>,
    health: Arc<WriterHealth>,
}

impl WriterSender {
    fn send_event(&self, event: Arc<Event>) -> std::result::Result<(), &'static str> {
        // Every subscribed SDK event is already acknowledged or
        // cursor-advanced by the time it is dispatched, and the handler has
        // no return value to refuse it with: dropping one here loses it
        // permanently, with no redelivery to reconcile from. An offline
        // drain therefore spills into the writer's FIFO past the local-write
        // permits instead of shedding receipts, read-self evidence, acks and
        // history chunks once 1024 writes are in flight. The spill is the
        // same custody app-state pages already had; local writes keep the
        // bounded, visibly-refused admission below.
        self.tx
            .send(QueuedWrite {
                message: WriterMsg::Event(event),
                write_loss: false,
                _permit: None,
            })
            .map_err(|_| "writer stopped")
    }

    fn send(&self, message: WriterMsg) -> std::result::Result<(), &'static str> {
        let permit = match Arc::clone(&self.capacity).try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(_) => {
                *self.rejected.lock().unwrap_or_else(|e| e.into_inner()) = true;
                return Err("writer queue full; write was not accepted");
            }
        };
        self.tx
            .send(QueuedWrite {
                message,
                write_loss: false,
                _permit: permit,
            })
            .map_err(|_| "writer stopped")
    }

    /// Admission for a caller that can wait: backpressure instead of
    /// refusal, unless the writer is suspended — retained writes then hold
    /// every permit, so the caller bypasses admission and receives the
    /// writer's suspended error rather than waiting indefinitely.
    async fn send_waiting(&self, message: WriterMsg) -> std::result::Result<(), &'static str> {
        use std::sync::atomic::Ordering;
        // One pending acquire keeps this caller in the semaphore's fair
        // queue: polling `try_acquire_owned` instead would let local
        // producers take every released permit first and starve the
        // inbound durability hook under sustained local saturation. The
        // health tick only races the acquire, it never recreates it, so
        // queue position survives each poll.
        let mut acquire = Box::pin(Arc::clone(&self.capacity).acquire_owned());
        let permit = loop {
            if self.health.stopped.load(Ordering::Relaxed) {
                return Err("writer stopped");
            }
            if self.health.suspended.load(Ordering::Relaxed) {
                break None;
            }
            tokio::select! {
                biased;
                acquired = &mut acquire => match acquired {
                    Ok(permit) => break Some(permit),
                    Err(_) => return Err("writer stopped"),
                },
                _ = oxidezap_platform::sleep(std::time::Duration::from_millis(10)) => {}
            }
        };
        self.tx
            .send(QueuedWrite {
                message,
                write_loss: false,
                _permit: permit,
            })
            .map_err(|_| "writer stopped")
    }

    async fn barrier(&self, message: WriterMsg) -> std::result::Result<(), &'static str> {
        // One separate control slot keeps recovery reachable at full data
        // capacity, without an unbounded queue of cancelled flush requests.
        let permit = Arc::clone(&self.barriers)
            .acquire_owned()
            .await
            .map_err(|_| "writer stopped")?;
        // Snapshot rejection and enqueue under one lock. A rejection after
        // this barrier belongs to the next barrier, not this one's outcome.
        let mut rejected = self.rejected.lock().unwrap_or_else(|e| e.into_inner());
        let write_loss = std::mem::take(&mut *rejected);
        let result = self.tx.send(QueuedWrite {
            message,
            write_loss,
            _permit: Some(permit),
        });
        if result.is_err() {
            *rejected |= write_loss;
        }
        result.map_err(|_| "writer stopped")
    }
}

pub(crate) enum WriterMsg {
    SaveStickerPack {
        pack: oxidezap_core::sticker_pack::SavedStickerPack,
        archive: Vec<u8>,
        done: oneshot::Sender<Result<()>>,
    },
    Event(Arc<Event>),
    Operation {
        chat: Jid,
        operation_id: String,
    },
    InboundDurability {
        event: Arc<Event>,
        done: oneshot::Sender<std::result::Result<(), String>>,
    },
    Outgoing {
        chat: Jid,
        msg_id: String,
        proto: Vec<u8>,
        kind: &'static str,
        text: Option<String>,
        timestamp_ms: i64,
        scheduled_at_ms: Option<i64>,
    },
    Edit {
        chat: Jid,
        target_id: String,
        proto: Vec<u8>,
        kind: &'static str,
        text: Option<String>,
        timestamp_ms: i64,
    },
    Revoke {
        chat: Jid,
        target_id: String,
        target_from_me: bool,
        target_participant: String,
        timestamp_ms: i64,
    },
    Reaction {
        chat: Jid,
        target_id: String,
        target_from_me: bool,
        target_participant: Option<String>,
        /// Reactor key: empty for this account, else the sender JID
        /// exactly as the inbound writer stores it.
        sender: String,
        emoji: String,
        timestamp_ms: i64,
    },
    Unschedule {
        chat: Jid,
        target_id: String,
        timestamp_ms: i64,
    },
    SharedHistoryAttempt(crate::PendingHistoryBundle),
    SharedHistory {
        bundle: crate::PendingHistoryBundle,
        history: Option<wa::GroupHistory>,
    },
    Reconcile(Jid),
    ReconcileAll,
    ReconcileMappings(Vec<(String, String)>),
    /// Display names resolved from server metadata (group subjects,
    /// channel names) for chats whose rows hold NULL. Written only when a
    /// name is news — like the group-subject arm — so a pass that learned
    /// nothing broadcasts nothing and the debounced reload stays quiet.
    ChatNames(Vec<ChatNameWrite>),
    ChannelMutes {
        writes: Vec<(String, bool)>,
        expected: Option<crate::types::ChannelMuteSnapshot>,
    },
    ChannelMetadata {
        channels: Vec<(String, String, Option<bool>, oxidezap_core::ChannelInfo)>,
        expected: Option<crate::types::ChannelFollowSnapshot>,
    },
    ChannelFollowing {
        jid: String,
        following: bool,
    },
    ReconcileSubscribedChannels {
        subscribed_jids: Vec<String>,
        expected: Option<crate::types::ChannelFollowSnapshot>,
    },
    ChannelMessages {
        chat_jid: String,
        posts: Vec<crate::types::StoredChannelPost>,
    },
    PinInChat {
        chat: Jid,
        target_msg_id: String,
        pin_msg_id: String,
        sender: String,
        pinned: bool,
        duration_secs: Option<u32>,
        timestamp_ms: i64,
    },
    PollVote {
        chat: Jid,
        poll_msg_id: String,
        voter: Jid,
        enc_payload: Vec<u8>,
        enc_iv: Vec<u8>,
        sender_ts_ms: i64,
    },
    EventResponse {
        chat: Jid,
        event_id: String,
        responder: Jid,
        enc_payload: Vec<u8>,
        enc_iv: Vec<u8>,
        sender_ts_ms: i64,
    },
    /// Authoritative, typed community relationships read from group overviews.
    GroupHierarchies(Vec<GroupHierarchyWrite>),
    SendFailed {
        chat: Jid,
        msg_id: String,
    },
    AudioPlayed {
        chat: String,
        message_id: String,
        sender: String,
        receipt_sent: bool,
    },
    StatusWatched {
        chat: Jid,
        msg_ids: Vec<String>,
    },
    /// Record which picture a chat is showing, and where its bytes are cached.
    ///
    /// Written only after the bytes have landed: pointing a durable row at a
    /// cache key that holds nothing is exactly the restart failure this table
    /// exists to prevent.
    ///
    /// `seq` is the resolution's order, and it is what keeps two rapid
    /// pictures from being stored backwards: their commits come from separate
    /// tasks and can reach here in either order, so the row keeps the newer
    /// resolution rather than the later write.
    Avatar {
        jid: Jid,
        picture_id: String,
        cache_key: String,
        seq: u64,
    },
    /// Drop a chat's descriptor, because WhatsApp says it has no picture.
    ///
    /// Carries a `seq` like a record does: a removal whose commit lands after
    /// a newer picture's must not delete it.
    AvatarCleared {
        jid: Jid,
        seq: u64,
    },
    Flush(oneshot::Sender<BarrierOutcome>),
    /// A flush that the writer does not come back from.
    ///
    /// Answered after the loop has broken and the database handle is dropped,
    /// so a caller awaiting it knows the writer is gone rather than merely
    /// caught up — which a flush cannot say, since the writer answers one and
    /// goes straight back to waiting with the handle still open.
    Stop(oneshot::Sender<BarrierOutcome>),
}

/// A barrier keeps custody of a temporal error until the public future returns
/// it. Sending through oneshot alone does not acknowledge receipt: the receiver
/// may remain unpolled and then be dropped.
pub(crate) struct BarrierOutcome {
    error: Option<Arc<BarrierError>>,
    unreceived: Arc<Mutex<Option<Arc<BarrierError>>>>,
}

struct BarrierError {
    first: Arc<str>,
    write_loss: bool,
    ack_loss: bool,
}

impl BarrierOutcome {
    fn publish(
        error: Option<String>,
        write_loss: bool,
        ack_loss: bool,
        unreceived: &Arc<Mutex<Option<Arc<BarrierError>>>>,
    ) -> Self {
        let mut current = unreceived.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = error {
            // Keep the first unseen error and both kinds of permanent loss.
            // This bounded summary survives later transient failures. A fresh
            // generation prevents an older response from clearing newer loss.
            *current = Some(Arc::new(BarrierError {
                first: current
                    .as_ref()
                    .map_or_else(|| Arc::from(error), |old| Arc::clone(&old.first)),
                write_loss: write_loss || current.as_ref().is_some_and(|old| old.write_loss),
                ack_loss: ack_loss || current.as_ref().is_some_and(|old| old.ack_loss),
            }));
        }
        Self {
            error: current.clone(),
            unreceived: Arc::clone(unreceived),
        }
    }

    fn into_result(self) -> std::result::Result<(), String> {
        let Some(error) = self.error else {
            return Ok(());
        };
        let mut current = self.unreceived.lock().unwrap_or_else(|e| e.into_inner());
        // An older response must not acknowledge a newer failure, even when
        // both failures happen to have the same text.
        if current
            .as_ref()
            .is_some_and(|value| Arc::ptr_eq(value, &error))
        {
            *current = None;
        }
        let mut message = error.first.to_string();
        if error.write_loss && !message.contains("writer admission overflow") {
            message.push_str("; writer admission overflow: one or more writes were not accepted");
        }
        if error.ack_loss && !message.contains("unmatched ACK capacity exceeded") {
            message.push_str("; unmatched ACK capacity exceeded: one or more incoming acknowledgements could not be retained");
        }
        Err(message)
    }
}

/// SQLite-backed chat/message/contact history, materialized from the client's
/// event stream into the same database file as the device store.
///
/// Wire-up:
/// ```ignore
/// let chat_store = ChatStore::new(&sqlite_store).await?;
/// let _chat_subscription = client.subscribe_handler(chat_store.handler());
/// let mut changes = chat_store.subscribe();
/// ```
pub struct ChatStore {
    db: SharedSqlite,
    device_id: i32,
    tx: WriterSender,
    changes: broadcast::Sender<StoreChange>,
    skip_hook_committed: Arc<std::sync::atomic::AtomicBool>,
    // One active writer per account. Restarted daemon tokens must outrank
    // selections and removals committed by the previous runtime.
    avatar_seq_base: u64,
}

struct ChatStoreHandler {
    tx: WriterSender,
    skip_hook_committed: Arc<std::sync::atomic::AtomicBool>,
}

impl EventHandler for ChatStoreHandler {
    fn handle_event(&self, event: Arc<Event>) {
        // `hook_committed` says a durability hook committed the batch — NOT
        // that it committed it *here*. A hook that persists somewhere else
        // entirely is just as common, and for that host this store is the only
        // materializer; skipping would silently lose acknowledged messages.
        // Only the host knows which it runs, so the skip is opt-in and this
        // load is the answer it gave (see `skip_hook_committed_batches`).
        if self
            .skip_hook_committed
            .load(std::sync::atomic::Ordering::Relaxed)
            && event
                .as_messages()
                .is_some_and(|batch| batch.hook_committed)
        {
            return;
        }
        let admitted = self.tx.send_event(event);
        if let Err(error) = admitted {
            log::error!("chat-store: event not accepted: {error}");
        }
    }

    fn interest(&self) -> EventInterest {
        EventInterest::of(&[
            EventKind::OfflineSyncCompleted,
            EventKind::Messages,
            EventKind::Receipt,
            EventKind::ServerAck,
            EventKind::UndecryptableMessage,
            EventKind::HistorySync,
            EventKind::ContactUpdate,
            EventKind::ContactRemoved,
            EventKind::PinUpdate,
            EventKind::MuteUpdate,
            EventKind::ArchiveUpdate,
            EventKind::StarUpdate,
            EventKind::MarkChatAsReadUpdate,
            EventKind::FavoritesUpdate,
            EventKind::LabelEditUpdate,
            EventKind::LabelAssociationUpdate,
            EventKind::DeleteChatUpdate,
            EventKind::ClearChatUpdate,
            EventKind::DeleteMessageForMeUpdate,
            EventKind::GroupUpdate,
            EventKind::ScheduledMessageRevealed,
            EventKind::ScheduledMessagePosted,
            EventKind::CallLogSync,
            EventKind::CallLogHistory,
        ])
    }
}

/// Adopt a database whose chat-store migrations were recorded under the
/// versions they had before they were renumbered.
///
/// `chat-store` and `whatsapp-rust-sqlite-storage` migrate the *same file*, and
/// diesel keeps one ledger (`__diesel_schema_migrations`) for both. A
/// migration's version is its directory's leading segment with the dashes
/// removed, so `2026-09-16-000000_...` is `20260916000000` no matter which
/// crate wrote it. Upstream added its own migrations under that same version,
/// which means this crate's were recorded as applied without ever having run:
/// `messages.id` was never created and every open failed with
/// `no such column: T.id`. They were renumbered to `2026-09-16-100000/100001`
/// to make the collision impossible.
///
/// The renumbering is what this repairs. A database written before it has the
/// old versions in the ledger and the schema those migrations produce, so this
/// records the new versions for it without re-running the migrations. Only
/// runs when the new version is absent *and* the old one present, so a fresh
/// database (neither) and an already-repaired one (new present) both fall
/// through to the normal path.
///
/// Detection is by schema, not by trusting the ledger alone: the old
/// `message_stable_id` version is also upstream's `drop_msg_secrets_created_at`
/// version, so a database that has that row may never have run our migration at
/// all. `messages.id` is the mark that says it did.
fn adopt_renumbered(conn: &mut SqliteConnection) -> diesel::QueryResult<()> {
    // (old version, new version, a schema fact only our migration produces).
    const RENUMBERED: &[(&str, &str, &str)] = &[
        (
            "20260916000000",
            "20260916100000",
            "SELECT count(*) AS count FROM pragma_table_info('messages') WHERE name = 'id'",
        ),
        (
            "20260916000001",
            "20260916100001",
            "SELECT count(*) AS count FROM sqlite_master \
             WHERE type = 'table' AND name = 'avatar_descriptors'",
        ),
        (
            "20260916000001",
            "20260916100002",
            "SELECT count(*) AS count FROM sqlite_master \
             WHERE type = 'table' AND name = 'contact_labels'",
        ),
    ];
    for (old, new, produced) in RENUMBERED {
        let mut recorded = |version: &str| -> diesel::QueryResult<i64> {
            diesel::sql_query(
                "SELECT count(*) AS count FROM __diesel_schema_migrations WHERE version = ?",
            )
            .bind::<diesel::sql_types::Text, _>(version)
            .get_result::<MigrationCount>(conn)
            .map(|row| row.count)
        };
        if recorded(new)? > 0 {
            continue;
        }
        if recorded(old)? == 0 {
            continue;
        }
        let applied = diesel::sql_query(*produced).get_result::<MigrationCount>(conn)?;
        if applied.count == 0 {
            // The old version's row is upstream's, and our migration never ran.
            // Leave it alone: the normal path will run ours under its new
            // version, which is exactly what should happen.
            continue;
        }
        diesel::sql_query("INSERT OR IGNORE INTO __diesel_schema_migrations (version) VALUES (?)")
            .bind::<diesel::sql_types::Text, _>(new)
            .execute(conn)?;
    }
    Ok(())
}

#[derive(diesel::QueryableByName)]
struct MigrationCount {
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    count: i64,
}

#[derive(diesel::QueryableByName)]
struct ProjectionRow {
    #[diesel(sql_type = diesel::sql_types::Text)]
    kind: String,
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    id: i64,
    #[diesel(sql_type = diesel::sql_types::Integer)]
    device_id: i32,
    #[diesel(sql_type = diesel::sql_types::Text)]
    chat_jid: String,
    #[diesel(sql_type = diesel::sql_types::Binary)]
    proto: Vec<u8>,
    #[diesel(sql_type = diesel::sql_types::Integer)]
    proto_codec: i32,
}

#[derive(diesel::QueryableByName)]
struct MetadataValue {
    #[diesel(sql_type = diesel::sql_types::Text)]
    value: String,
}

/// One-time, classifier-versioned repair. Candidate rows are loaded in bounded
/// id pages, and the marker is committed with the updates so an interrupted
/// pass rolls back rather than leaving a half-repaired database.
fn repair_message_projections(conn: &mut diesel::SqliteConnection) -> QueryResult<()> {
    use diesel::sql_types::{BigInt, Nullable, Text};
    const KEY: &str = "message_kind_classifier";
    const VERSION: &str = "2026-12-30-v4";
    conn.transaction(|conn| {
        let version = diesel::sql_query("SELECT value FROM chat_store_meta WHERE key = ?")
            .bind::<Text, _>(KEY)
            .get_result::<MetadataValue>(conn)
            .optional()?;
        if version.is_some_and(|v| v.value == VERSION) {
            return Ok(());
        }

        let mut after_id = 0_i64;
        loop {
            let rows = diesel::sql_query(
                "SELECT id, device_id, chat_jid, kind, proto, proto_codec FROM messages \
                 WHERE id > ? AND revoked = 0 AND proto IS NOT NULL \
                 AND kind IN ('unknown', 'text', 'image', 'video', 'audio', 'ptt', 'document') \
                 ORDER BY id LIMIT 128",
            )
            .bind::<BigInt, _>(after_id)
            .load::<ProjectionRow>(conn)?;
            if rows.is_empty() {
                break;
            }
            let mut affected_chats = std::collections::HashSet::new();
            for row in rows {
                after_id = row.id;
                let Ok(message) =
                    crate::storage_proto::decode_storage_proto(&row.proto, row.proto_codec)
                else {
                    continue;
                };
                if row.kind != "unknown" && crate::view_once_kind(&message).is_none() {
                    continue;
                }
                if shared_history::repair_legacy(
                    conn,
                    row.device_id,
                    row.id,
                    &row.chat_jid,
                    &message,
                )? {
                    affected_chats.insert((row.device_id, row.chat_jid));
                    continue;
                }
                let (kind, text) = storage_projection(&message);
                if kind == "unknown" {
                    continue;
                }
                if kind == crate::materialize::KIND_SCHEDULED_MESSAGE {
                    read_state::remove_row_badge(conn, row.device_id, &row.chat_jid, row.id)?;
                }
                diesel::sql_query(
                    "UPDATE messages SET kind = ?, text_content = ? \
                     WHERE id = ? AND revoked = 0",
                )
                .bind::<Text, _>(kind)
                .bind::<Nullable<Text>, _>(text)
                .bind::<BigInt, _>(row.id)
                .execute(conn)?;
                affected_chats.insert((row.device_id, row.chat_jid));
            }
            for (device_id, chat) in affected_chats {
                chat_rows::recompute_chat_preview(conn, device_id, &chat)?;
            }
        }
        diesel::sql_query(
            "INSERT INTO chat_store_meta (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind::<Text, _>(KEY)
        .bind::<Text, _>(VERSION)
        .execute(conn)?;
        Ok(())
    })
}

impl ChatStore {
    /// Prepare the shared chat schema once before account runtimes start.
    ///
    /// This has no account-local side effects: migrations and the FTS schema
    /// belong to the physical database, while rows remain scoped by the
    /// `device_id` carried by each store. Callers starting several runtimes
    /// should await this once, then use [`Self::new_prepared`] for each device:
    /// [`Self::new`] calls this again, so using it per device would re-enter
    /// the migration runner once per account.
    pub async fn prepare(store: &SqliteStore) -> Result<()> {
        let db = store.shared();
        db.run(|conn| {
            adopt_renumbered(conn).map_err(crate::error::db_err)?;
            conn.run_pending_migrations(MIGRATIONS)
                .map_err(StoreError::Migration)?;
            repair_message_projections(conn).map_err(crate::error::db_err)?;
            renditions::backfill(conn).map_err(crate::error::db_err)?;
            read_state::repair_non_message_badges(conn).map_err(crate::error::db_err)?;
            #[cfg(feature = "search")]
            crate::fts::ensure_fts(conn).map_err(db_err)?;
            Ok(())
        })
        .await?;
        Ok(())
    }

    /// Open the already-prepared database on the same file as `store`, bound to
    /// its device id, repair proven legacy message duplicates when the mapping
    /// ledger has advanced, and start the writer task.
    ///
    /// The per-device mapping-revision marker avoids repeating the device-wide pass;
    /// newly learned aliases use a scoped writer request. Repairs are
    /// transactional; a tombstone wins, and previews/unread are re-derived.
    /// This is the entry point for a runtime after the registry has called
    /// [`Self::prepare`]. It does not launch another migration runner.
    pub async fn new_prepared(store: &SqliteStore) -> Result<Arc<Self>> {
        let db = store.shared();
        let device_id = store.device_id();
        let avatar_seq_base = db
            .run(move |conn| {
                conn.transaction::<_, diesel::result::Error, _>(|conn| {
                    let mut changes = ChangeSet::default();
                    crate::store::message_identity::reconcile_startup(
                        conn,
                        device_id,
                        &mut changes,
                    )?;
                    avatar::recover(conn, device_id)?;
                    use crate::schema::avatar_descriptors::dsl;
                    let highest: Option<i64> = dsl::avatar_descriptors
                        .filter(dsl::device_id.eq(device_id))
                        .select(diesel::dsl::max(dsl::seq))
                        .first(conn)?;
                    Ok(highest.unwrap_or(0).max(0) as u64)
                })
                .map_err(crate::error::db_err)
            })
            .await?;

        let (queue_tx, rx) = mpsc::unbounded_channel();
        let rejected = Arc::new(Mutex::new(false));
        let health = Arc::new(WriterHealth::default());
        let tx = WriterSender {
            tx: queue_tx,
            capacity: Arc::new(tokio::sync::Semaphore::new(WRITE_QUEUE_CAPACITY)),
            barriers: Arc::new(tokio::sync::Semaphore::new(1)),
            rejected: Arc::clone(&rejected),
            health: Arc::clone(&health),
        };
        let (changes, _) = broadcast::channel(CHANGE_CHANNEL_CAPACITY);

        let this = Arc::new(Self {
            db: db.clone(),
            device_id,
            tx,
            changes: changes.clone(),
            skip_hook_committed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            avatar_seq_base,
        });
        crate::spawn::spawn(writer_loop(db, device_id, rx, changes, health));
        Ok(this)
    }

    /// Open a store and prepare its shared schema when needed.
    pub async fn new(store: &SqliteStore) -> Result<Arc<Self>> {
        Self::prepare(store).await?;
        Self::new_prepared(store).await
    }

    /// Declare that this client's inbound durability hook already materializes
    /// into THIS store, so batches it committed can be skipped here.
    ///
    /// Off by default, and deliberately not inferred: a batch's
    /// `hook_committed` marker says a hook committed it, not that the hook
    /// wrote it *here*. A host whose hook persists elsewhere — its own
    /// database, a queue, an audit log — still needs this store to materialize
    /// every batch, and skipping on the marker alone would silently drop
    /// acknowledged messages out of its history, previews and subscriptions.
    /// Only the host knows which arrangement it runs.
    ///
    /// Turn it on when the hook feeds this store and you would otherwise pay
    /// for every message twice: the inbound path overwrites, so the second
    /// pass is a full UPDATE of the proto blob plus an FTS delete+insert plus
    /// another chat bump, and it doubles the `StoreChange` fan-out, so every
    /// subscriber re-queries every surface twice per message.
    ///
    /// Takes effect on the next event; handlers already handed out observe it.
    pub fn skip_hook_committed_batches(&self, skip: bool) {
        self.skip_hook_committed
            .store(skip, std::sync::atomic::Ordering::Relaxed);
    }

    /// Event handler to register on the client. The store keeps working if the
    /// handler outlives it (events are then dropped), and vice versa.
    pub fn handler(&self) -> Arc<dyn EventHandler> {
        Arc::new(ChatStoreHandler {
            tx: self.tx.clone(),
            skip_hook_committed: Arc::clone(&self.skip_hook_committed),
        })
    }

    /// Materialize one inbound durability-hook batch and wait for its SQLite
    /// transaction and backend commit barrier to finish.
    pub async fn commit_inbound_batch(&self, batch: &[InboundMessage]) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let event = Arc::new(Event::Messages(
            MessageBatch::builder()
                .messages(Arc::from(batch.to_vec()))
                .origin(BatchOrigin::Live)
                .build(),
        ));
        let (done, result) = oneshot::channel();
        // The hook caller can wait, so a full local-write queue backpressures
        // it rather than refusing a batch the SDK is about to acknowledge.
        self.tx
            .send_waiting(WriterMsg::InboundDurability { event, done })
            .await
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))?;
        result
            .await
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))?
            .map_err(ChatStoreError::WriteBatchFailed)
    }

    /// Subscribe to invalidation signals. Emitted once per committed write
    /// batch, deduplicated. On `Lagged`, re-query all visible state.
    pub fn subscribe(&self) -> broadcast::Receiver<StoreChange> {
        self.changes.subscribe()
    }

    /// Record an outgoing message before sending with the same pre-generated id.
    /// Do not send if admission fails; call `mark_send_failed` if the send fails.
    /// Recording after the network send is supported only within the bounded
    /// early-ACK window (4096 unknown ACKs, 10 minutes). At capacity, admitted
    /// waiters remain and excess ACKs are rejected; flush/close reports the loss.
    /// Goes through the writer queue so
    /// it cannot race the server ack / receipts that follow it in event order.
    /// Status starts at [`MessageStatus::Pending`](crate::types::MessageStatus::Pending)
    /// and is lifted by acks/receipts. `timestamp` is the optimistic display
    /// time; a positive message ack replaces it with the server's `t` when
    /// available and refreshes the conversation order.
    ///
    /// `chat` may be either of a 1:1 peer's identities (phone number or LID):
    /// the row is stored on the peer's one thread regardless — an existing
    /// thread keeps its key, a brand-new chat with a known LID mapping is
    /// keyed by the LID (WA Web behavior) — and every query resolves the
    /// alias, so reads by either identity keep working.
    pub fn record_outgoing(
        &self,
        chat: &Jid,
        msg_id: impl Into<String>,
        message: &wa::Message,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        let (kind, text) = storage_projection(message);
        self.tx
            .send(WriterMsg::Outgoing {
                chat: chat.clone(),
                msg_id: msg_id.into(),
                proto: waproto::codec::message_to_vec(message),
                kind,
                text,
                timestamp_ms: timestamp.timestamp_millis(),
                scheduled_at_ms: None,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record an own scheduled envelope before publishing it, with the
    /// inner text and reveal time as its display projection. The row is
    /// pending (`scheduled_message`) until the reveal rewrites it as the
    /// posted message or a cancellation retires it; the projection is what
    /// lets the sender see and cancel the queue, and previews/search
    /// exclude the pending kind so it never reads as posted content.
    /// Same durability contract as [`record_outgoing`](Self::record_outgoing):
    /// [`flush`](Self::flush) before publishing.
    pub fn record_scheduled_outgoing(
        &self,
        chat: &Jid,
        msg_id: impl Into<String>,
        envelope: &wa::Message,
        text: &str,
        scheduled_at_ms: i64,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        self.tx
            .send(WriterMsg::Outgoing {
                chat: chat.clone(),
                msg_id: msg_id.into(),
                proto: waproto::codec::message_to_vec(envelope),
                kind: crate::materialize::KIND_SCHEDULED_MESSAGE,
                text: Some(text.to_owned()),
                timestamp_ms: timestamp.timestamp_millis(),
                scheduled_at_ms: Some(scheduled_at_ms),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Register the stanza id returned by a successful amendment send.
    /// The id belongs to the operation, not the message it changes. No message
    /// row is created. Call this before the target recorder, using the fresh
    /// `SendResult.message_id`, never the target id. Existing recorders remain
    /// available for callers without an operation id.
    ///
    /// Correlation is bounded to 256 operations for 60 seconds in this writer;
    /// reconnect preserves it, closing or restarting the store does not.
    /// Queue admission is not a commit acknowledgement or server acceptance.
    /// Unknown acks still share the 4096-entry early-message queue until their
    /// operation is recorded. Chatless acks cannot be safely correlated and
    /// keep the ordinary early-row deferral. Evicting an operation at capacity
    /// warns; its late acks become unknown again. More than 4096 unknown acks
    /// exceed the admission bound: existing waiters stay, excess ACKs are lost,
    /// and flush/close reports the loss. Reusing operation
    /// ids across chats or for message rows is unsupported: known collisions
    /// are refused, and future rows cannot retroactively disambiguate an ack.
    pub fn record_operation(&self, chat: &Jid, operation_id: &str) -> Result<()> {
        self.tx
            .send(WriterMsg::Operation {
                chat: chat.clone(),
                operation_id: operation_id.to_owned(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record an edit this client just sent for one of its own messages.
    ///
    /// This is the local counterpart of an inbound `MESSAGE_EDIT`: it updates
    /// the existing row in place (or creates the same out-of-order placeholder
    /// as the event path), preserving the edit's timestamp ordering and
    /// tombstone rules. Goes through the writer queue; use
    /// [`flush`](Self::flush) to await completion.
    pub fn record_edit(
        &self,
        chat: &Jid,
        target_id: &str,
        new_content: &wa::Message,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        let (kind, text) = storage_projection(new_content);
        self.tx
            .send(WriterMsg::Edit {
                chat: chat.clone(),
                target_id: target_id.to_owned(),
                proto: waproto::codec::message_to_vec(new_content),
                kind,
                text,
                timestamp_ms: timestamp.timestamp_millis(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Mark a send this client gave up on (no server answer will come to do
    /// it). Goes through the writer queue so it cannot outrun the
    /// [`record_outgoing`](Self::record_outgoing) row it targets. Same rule
    /// as a server nack: only a still-[`Pending`](crate::types::MessageStatus::Pending)
    /// row fails — a positive ack that won the race must not be regressed.
    pub fn mark_send_failed(&self, chat: &Jid, msg_id: impl Into<String>) -> Result<()> {
        self.tx
            .send(WriterMsg::SendFailed {
                chat: chat.clone(),
                msg_id: msg_id.into(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record local playback separately from receipt transport submission.
    /// Use `flush` before treating either write as durable.
    pub fn record_audio_played(
        &self,
        message: &crate::StoredMessage,
        receipt_sent: bool,
    ) -> Result<()> {
        self.tx
            .send(WriterMsg::AudioPlayed {
                chat: message.chat_jid.to_non_ad_string(),
                message_id: message.id.clone(),
                sender: message.sender_jid.to_non_ad_string(),
                receipt_sent,
            })
            .map_err(|e| ChatStoreError::Store(StoreError::Validation(e.to_string())))
    }

    /// Record that these status updates have been watched on this device.
    ///
    /// The same place WhatsApp Web keeps it — the message's own ack moved to
    /// [`Read`](crate::types::MessageStatus::Read) — rather than a table
    /// beside it. The column is otherwise inert on an incoming row: it is
    /// written once at insert as `Delivered`, peer receipts only ever advance
    /// our own messages, and a redelivery refreshes content without touching
    /// it. So `Read` on an incoming row has one meaning, and this is it.
    ///
    /// Through the writer queue like every other write that targets a row, so
    /// it cannot outrun the insert that created its target; use
    /// [`flush`](Self::flush) to await completion. Never regresses, and a
    /// batch that moved nothing broadcasts nothing.
    pub fn mark_status_watched(&self, chat: &Jid, msg_ids: Vec<String>) -> Result<()> {
        if msg_ids.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::StatusWatched {
                chat: chat.clone(),
                msg_ids,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record which picture a chat is showing, and where its bytes are cached.
    ///
    /// The two halves land in one row on purpose, and this is called only
    /// after the bytes are on disk: a descriptor pointing at a cache key that
    /// holds nothing is exactly the restart failure the table exists to
    /// prevent. Never stores the signed source URL, which expires and is a
    /// credential besides; the bytes stay in the media cache.
    ///
    /// `seq` orders the resolution. Two pictures can be resolved moments
    /// apart and their commits can arrive out of order, so the row keeps the
    /// higher `seq` rather than the later write; see `store::avatar::upsert`.
    ///
    /// Through the writer queue like every other write; use
    /// [`flush`](Self::flush) to await completion.
    pub fn record_avatar(
        &self,
        jid: &Jid,
        picture_id: impl Into<String>,
        cache_key: impl Into<String>,
        seq: u64,
    ) -> Result<()> {
        let seq = self.avatar_sequence(seq)?;
        self.tx
            .send(WriterMsg::Avatar {
                jid: jid.clone(),
                picture_id: picture_id.into(),
                cache_key: cache_key.into(),
                seq,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Drop a chat's descriptor, because WhatsApp says it has no picture.
    ///
    /// `seq` orders this against records: a removal from an older resolution
    /// must not delete a newer picture.
    pub fn clear_avatar(&self, jid: &Jid, seq: u64) -> Result<()> {
        let seq = self.avatar_sequence(seq)?;
        self.tx
            .send(WriterMsg::AvatarCleared {
                jid: jid.clone(),
                seq,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    fn avatar_sequence(&self, seq: u64) -> Result<u64> {
        self.avatar_seq_base
            .checked_add(seq)
            .filter(|seq| *seq <= i64::MAX as u64)
            .ok_or_else(|| {
                ChatStoreError::Store(StoreError::Validation("avatar sequence exhausted".into()))
            })
    }

    /// Record a sender revoke this client just sent for one of its own
    /// messages.
    ///
    /// The target becomes a tombstone and cannot be resurrected by a delayed
    /// content delivery or edit. Goes through the writer queue; use
    /// [`flush`](Self::flush) to await completion.
    pub fn record_revoke(
        &self,
        chat: &Jid,
        target_id: &str,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        self.record_revoke_target(
            chat,
            &{
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some(target_id.to_owned());
                constructed.from_me = Some(true);
                constructed
            },
            timestamp,
        )
    }

    /// Record a revoke this client sent, including an administrator deleting
    /// another group member's message. `target` names the original message's
    /// author, not the administrator who sent the revoke.
    ///
    /// A target id is required. Received group and broadcast messages require
    /// their participant; a received direct message defaults to the chat's peer.
    /// Goes through the writer queue; use [`flush`](Self::flush) to await
    /// completion. Delayed content cannot resurrect the tombstone.
    pub fn record_revoke_target(
        &self,
        chat: &Jid,
        target: &wa::MessageKey,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        let target_id = target
            .id
            .as_ref()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                ChatStoreError::Store(StoreError::Validation(
                    "revoke target key missing id".into(),
                ))
            })?;
        let target_from_me = target.from_me.unwrap_or(false);
        let target_participant = if target_from_me {
            String::new()
        } else if let Some(participant) = target.participant.as_ref().filter(|p| !p.is_empty()) {
            participant.clone()
        } else if chat.is_group() || chat.is_status_broadcast() || chat.is_broadcast_list() {
            return Err(ChatStoreError::Store(StoreError::Validation(
                "received multi-author revoke target key missing participant".into(),
            )));
        } else {
            chat.to_string()
        };
        self.tx
            .send(WriterMsg::Revoke {
                chat: chat.clone(),
                target_id: target_id.clone(),
                target_from_me,
                target_participant,
                timestamp_ms: timestamp.timestamp_millis(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a locally requested delete-for-me through the same materializer
    /// as the app-state event that will later arrive from linked devices.
    pub fn record_delete_for_me(
        &self,
        chat: &Jid,
        target_id: &str,
        from_me: bool,
        participant: Option<Jid>,
        message_timestamp_ms: i64,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        use wacore::types::events::DeleteMessageForMeUpdate;

        let update = DeleteMessageForMeUpdate::builder()
            .chat_jid(chat.clone())
            .maybe_participant_jid(participant)
            .message_id(target_id.to_owned())
            .from_me(from_me)
            .timestamp(
                wacore::Timestamp::from_millis(timestamp.timestamp_millis()).ok_or_else(|| {
                    StoreError::Validation("delete timestamp is outside the SDK range".into())
                })?,
            )
            .action(Box::new({
                let mut constructed: wa::sync_action_value::DeleteMessageForMeAction =
                    Default::default();
                constructed.delete_media = Some(false);
                constructed.message_timestamp = Some(message_timestamp_ms);
                constructed
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build();
        self.tx
            .send(WriterMsg::Event(Arc::new(Event::DeleteMessageForMeUpdate(
                update,
            ))))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record a reaction this client just sent. An empty `emoji` removes this
    /// client's existing reaction, matching the inbound event semantics.
    ///
    /// `target` is the same message key passed to `Client::send_reaction` and
    /// must contain an id. If no stored message matches its authorship, the
    /// queued reaction is a no-op. Goes through the writer queue; use
    /// [`flush`](Self::flush) to await completion.
    pub fn record_reaction(
        &self,
        chat: &Jid,
        target: &wa::MessageKey,
        emoji: &str,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        self.record_reaction_keyed(chat, target, String::new(), emoji, timestamp)
    }

    /// Record a reaction under its sender's key, upgrading what the
    /// inbound writer stored for that sender (a sticker placeholder or
    /// thumbnail) without touching this account's own reaction. `sender`
    /// is the reactor exactly as the inbound event named them; an empty
    /// `emoji` removes that sender's reaction.
    pub fn record_reaction_from(
        &self,
        chat: &Jid,
        target: &wa::MessageKey,
        sender: &Jid,
        emoji: &str,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        self.record_reaction_keyed(chat, target, sender.to_string(), emoji, timestamp)
    }

    fn record_reaction_keyed(
        &self,
        chat: &Jid,
        target: &wa::MessageKey,
        sender: String,
        emoji: &str,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        let target_id = target.id.clone().ok_or_else(|| {
            ChatStoreError::Store(StoreError::Validation(
                "reaction target key missing id".into(),
            ))
        })?;
        // An inbound parent key is relative to the reacting device.
        let from_reactor = target.from_me == Some(true) && !sender.is_empty() && chat.is_group();
        self.tx
            .send(WriterMsg::Reaction {
                chat: chat.clone(),
                target_id,
                target_from_me: target.from_me.unwrap_or(false) && !from_reactor,
                target_participant: if from_reactor {
                    Some(sender.clone())
                } else {
                    target.participant.clone()
                },
                sender,
                emoji: emoji.to_owned(),
                timestamp_ms: timestamp.timestamp_millis(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record a scheduled-message cancel this client just sent for one of
    /// its own envelopes: the pending row retires in place (or a tombstone
    /// lands when it was never stored), so neither a redelivered envelope
    /// nor its reveal can resurrect a cancelled schedule. A row already
    /// revealed is a posted message and is left alone. Goes through the
    /// writer queue; use [`flush`](Self::flush) to await completion.
    pub fn record_unschedule(
        &self,
        chat: &Jid,
        target_id: &str,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        if target_id.is_empty() {
            return Err(ChatStoreError::Store(StoreError::Validation(
                "unschedule target id missing".into(),
            )));
        }
        self.tx
            .send(WriterMsg::Unschedule {
                chat: chat.clone(),
                target_id: target_id.to_owned(),
                timestamp_ms: timestamp.timestamp_millis(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Reconcile proven duplicate authors in a chat and, for a 1:1 peer,
    /// merge every PN- and LID-keyed thread in the known alias component.
    ///
    /// Receipts dropped under the wrong identity left some stores with a
    /// split pair: a populated chat under the phone-number key plus a stray
    /// `@lid` twin. Live traffic heals known pairs on its own; this makes the
    /// repair on-demand for embedders that want it eagerly. Idempotent —
    /// unknown aliases and distinct authors are never guessed together. Goes
    /// through the writer queue; use [`flush`](Self::flush) to await completion.
    pub fn reconcile_chat(&self, chat: &Jid) -> Result<()> {
        self.tx
            .send(WriterMsg::Reconcile(chat.clone()))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Reconcile legacy message identities after the account learns new PN/LID
    /// mappings. Use [`flush`](Self::flush) to await the transaction.
    pub fn reconcile_message_mappings(&self, mappings: &[(String, String)]) -> Result<()> {
        if mappings.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ReconcileMappings(mappings.to_vec()))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Reconcile all stored message identities explicitly. Use [`flush`](Self::flush)
    /// to await the transaction; startup and learned mappings use scoped repairs.
    pub fn reconcile_all_messages(&self) -> Result<()> {
        self.tx
            .send(WriterMsg::ReconcileAll)
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Persist display names resolved from server metadata (group subjects,
    /// channel names) for chats whose rows hold NULL.
    ///
    /// The resolver on the session side decides *which* chats to ask about
    /// and *what* their names are; this is only the durable half: one queued
    /// write per pass, committed in order with every other write.
    ///
    /// The write is compare-and-swap against `expected` — the name the row
    /// held when the lookup STARTED — so a live rename that lands while the
    /// metadata request is in flight is never clobbered by the older answer
    /// finishing later. A mismatch discards the answer silently. The write
    /// also never creates rows: a chat deleted mid-lookup stays deleted.
    /// A name equal to the stored one (or blank) is not news and broadcasts
    /// nothing; a real change emits [`StoreChange::Chats`] so the list
    /// re-renders. History still wins where it speaks — a nameless chunk
    /// never clobbers a name written here, and a named one still updates
    /// over it — so the two paths compose rather than race.
    ///
    /// Goes through the writer queue; use [`flush`](Self::flush) to await
    /// completion.
    pub fn set_chat_name(&self, chat: &Jid, name: impl Into<String>) -> Result<()> {
        // The direct-write counterpart of the group-subject arm: the caller
        // holds no earlier observation, so `expected` is read live inside
        // the writer transaction — same ordering, same CAS, no extra hop.
        // `None` would only match a NULL row and refuse a rename; reading
        // live keeps "set to X" meaning what it says.
        self.tx
            .send(WriterMsg::ChatNames(vec![ChatNameWrite::set(
                chat.clone(),
                name.into(),
            )]))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// [`set_chat_name`](Self::set_chat_name) for a whole resolution pass:
    /// one queued write rather than one per chat.
    ///
    /// Each entry carries the `expected` value its lookup started from;
    /// see [`set_chat_name`](Self::set_chat_name) for the CAS contract.
    pub fn apply_chat_names(&self, names: Vec<ChatNameWrite>) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ChatNames(names))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Channel update mute settings from authoritative viewer metadata.
    /// Unknown settings are omitted, never interpreted as an unmute.
    pub fn apply_channel_mutes(&self, writes: Vec<(String, bool)>) -> Result<()> {
        if writes.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ChannelMutes {
                writes,
                expected: None,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a metadata response only where the pre-request mute still matches.
    pub fn apply_channel_mute_metadata(
        &self,
        writes: Vec<(String, bool)>,
        expected: crate::types::ChannelMuteSnapshot,
    ) -> Result<()> {
        if writes.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ChannelMutes {
                writes,
                expected: Some(expected),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Upsert rich metadata for followed/owned channels and ensure each has a
    /// `chats` row so the chat list includes them immediately.
    ///
    /// Unconditional: for writes that are themselves the follow decision
    /// (join/create). A metadata *response* must go through
    /// [`apply_channel_metadata`](Self::apply_channel_metadata) with a
    /// snapshot taken before the request, or it can undo a follow/unfollow
    /// made while the request was in flight.
    pub fn upsert_channel_metadata(
        &self,
        channels: Vec<(String, String, Option<bool>, oxidezap_core::ChannelInfo)>,
    ) -> Result<()> {
        if channels.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ChannelMetadata {
                channels,
                expected: None,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a metadata response only where the pre-request follow state
    /// still matches `expected` (see
    /// [`channel_follow_snapshot`](Self::channel_follow_snapshot)).
    /// Descriptive metadata refreshes either way; a newer follow decision
    /// is preserved.
    pub fn apply_channel_metadata(
        &self,
        channels: Vec<(String, String, Option<bool>, oxidezap_core::ChannelInfo)>,
        expected: crate::types::ChannelFollowSnapshot,
    ) -> Result<()> {
        if channels.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ChannelMetadata {
                channels,
                expected: Some(expected),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Update whether the user follows a stored channel.
    pub fn set_channel_following(&self, jid: String, following: bool) -> Result<()> {
        self.tx
            .send(WriterMsg::ChannelFollowing { jid, following })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Reconcile local channel follow state against a complete authoritative
    /// `list_subscribed()` snapshot: any stored `@newsletter` currently marked
    /// `following = 1` that is absent from `subscribed_jids` is marked `following = 0`.
    ///
    /// Unconditional: a response that was in flight while the user followed
    /// a channel must use
    /// [`apply_subscribed_channels`](Self::apply_subscribed_channels) with
    /// a pre-request snapshot instead, or the new follow is undone.
    pub fn reconcile_subscribed_channels(&self, subscribed_jids: Vec<String>) -> Result<()> {
        self.tx
            .send(WriterMsg::ReconcileSubscribedChannels {
                subscribed_jids,
                expected: None,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// [`reconcile_subscribed_channels`](Self::reconcile_subscribed_channels)
    /// against a pre-request follow snapshot: channels whose follow
    /// decision is newer than the snapshot keep it.
    pub fn apply_subscribed_channels(
        &self,
        subscribed_jids: Vec<String>,
        expected: crate::types::ChannelFollowSnapshot,
    ) -> Result<()> {
        self.tx
            .send(WriterMsg::ReconcileSubscribedChannels {
                subscribed_jids,
                expected: Some(expected),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Persist backfilled channel posts and their `(server_id, views_count)` metadata.
    pub fn store_channel_messages(
        &self,
        chat_jid: String,
        posts: Vec<crate::types::StoredChannelPost>,
    ) -> Result<()> {
        if posts.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::ChannelMessages { chat_jid, posts })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record a local in-chat message pin or unpin so the store updates immediately
    /// without waiting for a sync echo.
    pub fn record_pin_in_chat(&self, write: crate::types::PinInChatWrite) -> Result<()> {
        self.tx
            .send(WriterMsg::PinInChat {
                chat: write.chat,
                target_msg_id: write.target_msg_id,
                pin_msg_id: write.pin_msg_id,
                sender: write.sender,
                pinned: write.pinned,
                duration_secs: write.duration_secs,
                timestamp_ms: write.timestamp.timestamp_millis(),
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Persist an encrypted poll vote envelope locally (e.g. right after voting)
    /// so `poll_votes` reflects it immediately without waiting for a sync echo.
    pub fn record_poll_vote(
        &self,
        chat: Jid,
        poll_msg_id: String,
        voter: Jid,
        enc_payload: Vec<u8>,
        enc_iv: Vec<u8>,
        sender_ts_ms: i64,
    ) -> Result<()> {
        self.tx
            .send(WriterMsg::PollVote {
                chat,
                poll_msg_id,
                voter,
                enc_payload,
                enc_iv,
                sender_ts_ms,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    pub fn record_event_response(
        &self,
        chat: Jid,
        event_id: String,
        responder: Jid,
        enc_payload: Vec<u8>,
        enc_iv: Vec<u8>,
        sender_ts_ms: i64,
    ) -> Result<()> {
        self.tx
            .send(WriterMsg::EventResponse {
                chat,
                event_id,
                responder,
                enc_payload,
                enc_iv,
                sender_ts_ms,
            })
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a locally requested message star/unstar through the same materializer
    /// as the app-state event that will later arrive from linked devices.
    pub fn record_star_message(
        &self,
        chat: &Jid,
        target_id: &str,
        from_me: bool,
        participant: Option<Jid>,
        starred: bool,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        use wacore::types::events::StarUpdate;

        let update = StarUpdate::builder()
            .chat_jid(chat.clone())
            .maybe_participant_jid(participant)
            .message_id(target_id.to_owned())
            .from_me(from_me)
            .timestamp(
                wacore::Timestamp::from_millis(timestamp.timestamp_millis()).ok_or_else(|| {
                    StoreError::Validation("star timestamp is outside the SDK range".into())
                })?,
            )
            .action(Box::new({
                let mut action: wa::sync_action_value::StarAction = Default::default();
                action.starred = Some(starred);
                action
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build();
        self.tx
            .send(WriterMsg::Event(Arc::new(Event::StarUpdate(update))))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a locally requested chat pin/unpin through the same materializer as App State.
    pub fn record_pin_chat(
        &self,
        chat: &Jid,
        pinned: bool,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        use wacore::types::events::PinUpdate;

        let update = PinUpdate::builder()
            .jid(chat.clone())
            .timestamp(
                wacore::Timestamp::from_millis(timestamp.timestamp_millis()).ok_or_else(|| {
                    StoreError::Validation("pin timestamp is outside the SDK range".into())
                })?,
            )
            .action(Box::new({
                let mut action: wa::sync_action_value::PinAction = Default::default();
                action.pinned = Some(pinned);
                action
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build();
        self.tx
            .send(WriterMsg::Event(Arc::new(Event::PinUpdate(update))))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a locally requested chat mute/unmute through the same materializer as App State.
    /// `mute_end_ms`: `None` = unmute, `Some(i64::MAX)` = indefinite, `Some(ms)` = deadline.
    pub fn record_mute_chat(
        &self,
        chat: &Jid,
        mute_end_ms: Option<i64>,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        use wacore::types::events::MuteUpdate;

        let muted = mute_end_ms.is_some();
        let mute_end_timestamp = Some(match mute_end_ms {
            None => 0,
            Some(i64::MAX) => -1,
            Some(ms) => ms,
        });
        let update = MuteUpdate::builder()
            .jid(chat.clone())
            .timestamp(
                wacore::Timestamp::from_millis(timestamp.timestamp_millis()).ok_or_else(|| {
                    StoreError::Validation("mute timestamp is outside the SDK range".into())
                })?,
            )
            .action(Box::new({
                let mut action: wa::sync_action_value::MuteAction = Default::default();
                action.muted = Some(muted);
                action.mute_end_timestamp = mute_end_timestamp;
                action
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build();
        self.tx
            .send(WriterMsg::Event(Arc::new(Event::MuteUpdate(update))))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a locally requested chat archive/unarchive through the same materializer as App State.
    pub fn record_archive_chat(
        &self,
        chat: &Jid,
        archived: bool,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        use wacore::types::events::ArchiveUpdate;

        let update = ArchiveUpdate::builder()
            .jid(chat.clone())
            .timestamp(
                wacore::Timestamp::from_millis(timestamp.timestamp_millis()).ok_or_else(|| {
                    StoreError::Validation("archive timestamp is outside the SDK range".into())
                })?,
            )
            .action(Box::new({
                let mut action: wa::sync_action_value::ArchiveChatAction = Default::default();
                action.archived = Some(archived);
                action
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build();
        self.tx
            .send(WriterMsg::Event(Arc::new(Event::ArchiveUpdate(update))))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Record exactly the displayed incoming messages, leaving hidden siblings unread.
    pub async fn mark_visible_read(
        &self,
        chat: &Jid,
        messages: Vec<oxidezap_core::VisibleMessage>,
    ) -> Result<crate::ViewportRead> {
        use diesel::prelude::*;
        if chat.is_status_broadcast() || messages.len() > oxidezap_core::MAX_VISIBLE_READ {
            return Ok(crate::ViewportRead::default());
        }
        self.flush().await?;
        let device = self.device_id();
        let syncable = !chat.is_newsletter();
        let chat = chat.to_non_ad_string();
        let (result, changed) = self
            .db()
            .run(move |conn| {
                conn.transaction(|conn| {
                    read_state::mark_visible_read(conn, device, &chat, &messages, syncable)
                })
                .map_err(crate::error::db_err)
            })
            .await?;
        for key in changed {
            if let Ok(chat) = key.parse() {
                let _ = self.changes.send(StoreChange::Messages { chat });
            }
        }
        Ok(result)
    }

    /// Apply a locally requested mark-chat-unread/read through the same materializer as App State.
    pub fn record_mark_chat_read(
        &self,
        chat: &Jid,
        read: bool,
        timestamp: DateTime<Utc>,
    ) -> Result<()> {
        use wacore::types::events::MarkChatAsReadUpdate;

        let update = MarkChatAsReadUpdate::builder()
            .jid(chat.clone())
            .timestamp(
                wacore::Timestamp::from_millis(timestamp.timestamp_millis()).ok_or_else(|| {
                    StoreError::Validation("read timestamp is outside the SDK range".into())
                })?,
            )
            .action(Box::new({
                let mut action: wa::sync_action_value::MarkChatAsReadAction = Default::default();
                action.read = Some(read);
                action
            }))
            .sync_origin(wacore::types::events::AppStateSyncOrigin::Incremental)
            .build();
        self.tx
            .send(WriterMsg::Event(Arc::new(Event::MarkChatAsReadUpdate(
                update,
            ))))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Apply a batch of authoritative group hierarchy results.
    ///
    /// Each write compares against the hierarchy observed before its lookup.
    /// A changed hierarchy is persisted atomically and invalidates the chat
    /// list; unknown or stale results never clear an existing relationship.
    pub fn apply_group_hierarchies(&self, writes: Vec<GroupHierarchyWrite>) -> Result<()> {
        if writes.is_empty() {
            return Ok(());
        }
        self.tx
            .send(WriterMsg::GroupHierarchies(writes))
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))
    }

    /// Drain accepted writes, stop the writer, and release its database handle.
    /// A final failed attempt returns `WriteBatchFailed`; remaining in-memory
    /// writes are then discarded. Call `flush` first if recovery is required.
    /// No writes are accepted after the writer stops.
    pub async fn close(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .barrier(WriterMsg::Stop(tx))
            .await
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))?;
        rx.await
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))?
            .into_result()
            .map_err(ChatStoreError::WriteBatchFailed)
    }

    /// Commit accepted writes preceding this barrier, retrying retained writes
    /// in their original order. Rollback retains the failed batch and everything
    /// behind it. A later flush can recover after the underlying fault is fixed.
    /// Reports write/unknown-ACK admission failures and post-commit durability failures too.
    /// The error is temporal across callers, not an individual write receipt.
    /// Cancellation retains it until a public flush/close future returns it.
    /// Handling or discarding the returned result belongs to the caller.
    /// Enqueue success alone is not crash durability: retained writes are in RAM.
    pub async fn flush(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .barrier(WriterMsg::Flush(tx))
            .await
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))?;
        rx.await
            .map_err(|error| ChatStoreError::Store(StoreError::Validation(error.to_string())))?
            .into_result()
            .map_err(ChatStoreError::WriteBatchFailed)
    }

    pub fn device_id(&self) -> i32 {
        self.device_id
    }

    pub(crate) fn db(&self) -> &SharedSqlite {
        &self.db
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    use diesel_migrations::MigrationHarness;

    /// A database written before the renumbering keeps working.
    ///
    /// The old ledger carried `20260916000000` for this crate's
    /// `message_stable_id`, which is also upstream's version. Adoption records
    /// the new version so the migration is not run a second time over a schema
    /// that already has its effect.
    #[tokio::test]
    async fn a_database_from_before_the_renumbering_is_adopted() {
        let store = SqliteStore::open(&format!(
            "file:memdb_chat_store_adopt_{}?mode=memory&cache=shared",
            std::process::id()
        ))
        .await
        .expect("create store");
        ChatStore::new(&store).await.expect("run migrations");
        // The schema the migration produces, which is how adoption tells a
        // real pre-renumbering database from an upstream-only one.
        assert!(has_column(&store, "messages", "id").await);

        // Put the ledger back the way the old naming left it.
        store
            .shared()
            .run(|conn| {
                diesel::sql_query(
                    "DELETE FROM __diesel_schema_migrations \
                     WHERE version IN ('20260916100000', '20260916100001');
                     INSERT OR IGNORE INTO __diesel_schema_migrations (version)
                     VALUES ('20260916000000'), ('20260916000001')",
                )
                .execute(conn)
                .map(|_| ())
                .map_err(crate::error::db_err)
            })
            .await
            .expect("rewrite the ledger to the old naming");

        // Reopening adopts rather than re-running, which would fail on the
        // already-rewritten `messages` table.
        ChatStore::new(&store)
            .await
            .expect("a pre-renumbering database must still open");
        assert!(has_column(&store, "messages", "id").await);
    }

    /// The backend and chat store share a ledger. A newer backend migration
    /// must neither prevent a chat-store downgrade nor be reverted by it.
    fn revert_last_chat_migration(
        conn: &mut diesel::SqliteConnection,
    ) -> std::result::Result<(), StoreError> {
        use diesel::migration::{Migration, MigrationSource};
        use diesel::sqlite::Sqlite;

        let migrations: Vec<Box<dyn Migration<Sqlite>>> =
            MIGRATIONS.migrations().map_err(StoreError::Migration)?;
        let applied = conn.applied_migrations().map_err(StoreError::Migration)?;
        let backend_versions = |versions: &[diesel::migration::MigrationVersion<'_>]| {
            versions
                .iter()
                .filter(|version| !migrations.iter().any(|m| m.name().version() == **version))
                .map(|version| version.as_owned())
                .collect::<Vec<_>>()
        };
        let backend_before = backend_versions(&applied);
        let migration = migrations
            .iter()
            .filter(|migration| applied.contains(&migration.name().version()))
            .max_by(|a, b| a.name().version().cmp(&b.name().version()))
            .expect("an applied chat-store migration remains");
        let result = conn
            .revert_migration(migration.as_ref())
            .map(|_| ())
            .map_err(StoreError::Migration);
        assert_eq!(
            backend_versions(&conn.applied_migrations().map_err(StoreError::Migration)?),
            backend_before,
            "a chat-store downgrade must preserve every backend migration"
        );
        result
    }

    /// Isolate one migration's downgrade edge from later independent
    /// migrations, rather than assuming a fixed latest version or count:
    /// revert until `version` is the newest applied chat migration, so the
    /// next single revert rewinds exactly that migration. `version` is the
    /// ledger form (Diesel strips the directory date's hyphens).
    fn rewind_to_migration(
        conn: &mut diesel::SqliteConnection,
        version: &str,
    ) -> std::result::Result<(), StoreError> {
        use diesel::migration::{Migration, MigrationSource};
        use diesel::sqlite::Sqlite;
        let migrations: Vec<Box<dyn Migration<Sqlite>>> =
            MIGRATIONS.migrations().map_err(StoreError::Migration)?;
        let target = migrations
            .iter()
            .find(|migration| migration.name().version().to_string() == version)
            .expect("the target migration is embedded")
            .name()
            .version()
            .as_owned();
        loop {
            let applied = conn.applied_migrations().map_err(StoreError::Migration)?;
            assert!(
                applied.contains(&target),
                "target migration must remain applied"
            );
            let newer = migrations.iter().any(|migration| {
                let version = migration.name().version();
                version > target && applied.contains(&version)
            });
            if !newer {
                return Ok(());
            }
            revert_last_chat_migration(conn)?;
        }
    }

    #[tokio::test]
    async fn reaction_downgrade_keeps_the_latest_event_per_legacy_key() {
        let db = SqliteStore::open("file:reaction-downgrade?mode=memory&cache=shared")
            .await
            .unwrap();
        db.database()
            .provision_device(db.device_id())
            .await
            .unwrap();
        ChatStore::prepare(&db).await.unwrap();
        db.shared().run(|conn| {
            use crate::schema::reactions::dsl as r;
            rewind_to_migration(conn,"20261228100001")?;
            diesel::sql_query("INSERT INTO reactions(device_id,chat_jid,msg_id,sender_jid,emoji,ts_ms,target_author) VALUES
                (1,'group@g.us','first','reactor','a',10,'one'),(1,'group@g.us','first','reactor','b',11,'two'),
                (1,'group@g.us','second','reactor','',12,'one'),(1,'group@g.us','second','reactor','c',12,'two')")
                .execute(conn).map_err(crate::error::db_err)?;
            revert_last_chat_migration(conn)?;
            let values=r::reactions.order(r::msg_id).select(r::emoji).load::<String>(conn).map_err(crate::error::db_err)?;
            assert_eq!(values,["b",""]);
            conn.run_pending_migrations(MIGRATIONS).map_err(StoreError::Migration)?;
            Ok(())
        }).await.unwrap();
    }

    fn rewind_to_retirement_migration(
        conn: &mut diesel::SqliteConnection,
    ) -> std::result::Result<(), StoreError> {
        rewind_to_migration(conn, "20261026000001")
    }

    #[tokio::test]
    async fn stable_id_downgrade_round_trips_then_sender_identity_refuses() {
        let store = SqliteStore::open(&format!(
            "file:memdb_chat_store_downgrade_{}?mode=memory&cache=shared",
            std::process::id()
        ))
        .await
        .expect("create store");
        ChatStore::new(&store).await.expect("run migrations");
        store
            .shared()
            .run(rewind_to_retirement_migration)
            .await
            .expect("isolate the retirement downgrade edge");

        assert!(has_table(&store, "account_retirement").await);
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("an empty retirement journal downgrade is reversible");
        assert!(!has_table(&store, "account_retirement").await);
        assert!(has_table(&store, "session_recovery").await);
        // The version-targeted retirement rewind already removed newer metadata.
        assert!(!has_table(&store, "audio_played_pending").await);
        assert!(!has_table(&store, "audio_played_receipts").await);
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("session recovery downgrade is reversible");
        assert!(!has_table(&store, "session_recovery").await);
        assert!(has_table(&store, "shared_group_history").await);
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("shared-history downgrade is reversible");
        assert!(!has_table(&store, "shared_group_history").await);
        assert!(!has_column(&store, "messages", "received_as_shared_history").await);
        assert!(has_column(&store, "messages", "local_revoke_placeholder").await);
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("local-revoke-placeholder downgrade is reversible");
        assert!(!has_column(&store, "messages", "local_revoke_placeholder").await);

        // The typed hierarchy column is followed by chat-name provenance,
        // then the pending-alias queue, classifier metadata, and identity-
        // repair state before the older tested migration edges.
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("community-hierarchy downgrade is reversible");
        assert!(!has_column(&store, "chats", "group_hierarchy").await);

        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("chat-name-provenance downgrade is reversible");
        assert!(!has_column(&store, "chats", "name_from_address_book").await);
        assert!(!has_column(&store, "chats", "address_book_fallback").await);
        assert!(!has_table(&store, "contact_name_removals").await);

        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("identity-repair queue downgrade is reversible");
        assert!(!has_table(&store, "message_identity_repair_pending").await);
        assert!(has_table(&store, "message_identity_repair_state").await);

        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("message-kind repair metadata downgrade is reversible");
        assert!(!has_table(&store, "chat_store_meta").await);

        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("identity-repair marker downgrade is reversible");
        assert!(!has_table(&store, "message_identity_repair_state").await);

        // The next migration tracks which source last supplied mute/archive
        // preferences. Revert it so the historical assertions start at
        // account-cascade.
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("preference-provenance downgrade is reversible");
        assert!(!has_column(&store, "chats", "mute_appstate_seen").await);
        assert!(!has_column(&store, "chats", "archive_appstate_seen").await);

        // Reverted in reverse application order. On top is the account-cascade
        // follow-up: it only adds the `device` foreign key to the descriptors
        // and the labels table, so reverting it leaves both in place without
        // the constraint, which loses nothing durable.
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("account-cascade follow-up downgrade is reversible");
        assert!(
            has_table(&store, "avatar_descriptors").await
                && has_table(&store, "contact_labels").await,
            "reverting only the constraint must leave both tables"
        );

        // The labels migration holds device-local metadata with no source to
        // re-read it from, so its down migration drops the table, which is the
        // honest answer rather than a failed revert.
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("revert the reversible labels migration");
        assert!(!has_table(&store, "contact_labels").await);

        // The descriptors are derived state, so reverting their migration is
        // cheap and loses nothing durable: the table goes and a later start
        // refetches.
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("avatar-descriptor downgrade is reversible");
        assert!(!has_table(&store, "avatar_descriptors").await);

        // The stable-id rewrite is reversible: reverting it keeps the table
        // (without the `id`/`proto_codec` columns) rather than failing.
        store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect("stable-id downgrade is reversible");
        assert_eq!(table_count(&store).await, 1);
        assert!(!has_column(&store, "messages", "id").await);
        assert!(!has_column(&store, "messages", "proto_codec").await);

        // The sender-identity migration below those is not: collapsing the
        // identity key back cannot reunite rows that became distinct, so it
        // still refuses.
        let error = store
            .shared()
            .run(revert_last_chat_migration)
            .await
            .expect_err("irreversible migration must reject downgrade");
        assert!(error.to_string().contains("migration"));
        assert_eq!(table_count(&store).await, 1);
    }

    #[tokio::test]
    async fn retirement_downgrade_preserves_pending_cleanup_and_completed_redirects() {
        let store = SqliteStore::open(&format!(
            "file:retirement-downgrade-{}?mode=memory&cache=shared",
            std::process::id()
        ))
        .await
        .unwrap();
        ChatStore::prepare(&store).await.unwrap();
        store
            .shared()
            .run(rewind_to_retirement_migration)
            .await
            .expect("isolate the retirement downgrade edge");
        store.shared().run(|conn| {
            diesel::sql_query("INSERT INTO account_retirement (old_id, successor, pn, lid) VALUES (1, 2, '100001@s.whatsapp.net', '200001@lid')").execute(conn).map(|_| ()).map_err(crate::error::db_err)
        }).await.unwrap();
        for complete in [false, true] {
            if complete {
                ChatStore::finish_account_retirement(&store, 1)
                    .await
                    .unwrap();
            }
            store
                .shared()
                .run(revert_last_chat_migration)
                .await
                .expect_err("journal records cannot be silently discarded by downgrade");
            let records = ChatStore::account_retirements(&store).await.unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].complete, complete);
            assert!(
                !has_table(&store, "retirement_downgrade_guard").await,
                "failed migration must roll back its guard table"
            );
        }
    }

    async fn table_count(store: &SqliteStore) -> i64 {
        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            count: i64,
        }
        store
            .shared()
            .read(|conn| {
                diesel::sql_query(
                    "SELECT count(*) AS count FROM sqlite_master \
                     WHERE type = 'table' AND name = 'messages'",
                )
                .get_result::<Count>(conn)
                .map(|row| row.count)
                .map_err(crate::error::db_err)
            })
            .await
            .expect("inspect schema")
    }

    async fn has_table(store: &SqliteStore, table: &str) -> bool {
        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            count: i64,
        }
        let table = table.to_owned();
        store
            .shared()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT count(*) AS count FROM sqlite_master \
                     WHERE type = 'table' AND name = ?",
                )
                .bind::<diesel::sql_types::Text, _>(table)
                .get_result::<Count>(conn)
                .map(|row| row.count > 0)
                .map_err(crate::error::db_err)
            })
            .await
            .expect("inspect schema")
    }

    async fn has_column(store: &SqliteStore, table: &str, column: &str) -> bool {
        #[derive(QueryableByName)]
        struct Col {
            #[diesel(sql_type = diesel::sql_types::Text)]
            name: String,
        }
        let table = table.to_owned();
        let column = column.to_owned();
        let cols: Vec<Col> = store
            .shared()
            .read(move |conn| {
                diesel::sql_query(format!("SELECT name FROM pragma_table_info('{table}')"))
                    .load(conn)
                    .map_err(crate::error::db_err)
            })
            .await
            .expect("inspect columns");
        cols.iter().any(|col| col.name == column)
    }

    #[tokio::test]
    async fn account_device_cascade_removes_only_the_target_account() {
        let database = format!(
            "file:memdb_chat_store_cascade_{}?mode=memory&cache=shared",
            std::process::id()
        );
        let store_a = SqliteStore::open(&database).await.expect("create store A");
        let store_b =
            whatsapp_rust_sqlite_storage::SqliteDatabase::open(&database, Default::default())
                .await
                .expect("create store B")
                .store(2);
        store_a
            .database()
            .provision_device(store_a.device_id())
            .await
            .expect("create device A");
        store_b
            .database()
            .provision_device(store_b.device_id())
            .await
            .expect("create device B");
        ChatStore::new(&store_a).await.expect("run migrations");
        use wacore::store::traits::{LidPnMappingEntry, ProtocolStore};
        store_a
            .put_lid_mapping(&LidPnMappingEntry {
                lid: "111000011112222".into(),
                phone_number: "559900000001".into(),
                created_at: 1,
                updated_at: 1,
                learning_source: "test".into(),
            })
            .await
            .expect("insert mapping with pending repair");

        store_a
            .shared()
            .run(|conn| {
                for sql in [
                    "INSERT INTO chats (device_id, jid) VALUES (1, 'a@s.whatsapp.net'), (2, 'b@s.whatsapp.net')",
                    "INSERT INTO messages (device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind) VALUES (1, 'a@s.whatsapp.net', 'a', 'a@s.whatsapp.net', 1, 'text'), (2, 'b@s.whatsapp.net', 'b', 'b@s.whatsapp.net', 1, 'text')",
                    "INSERT INTO reactions (device_id, chat_jid, msg_id, sender_jid, emoji, ts_ms) VALUES (1, 'a@s.whatsapp.net', 'a', 'a@s.whatsapp.net', '👍', 1), (2, 'b@s.whatsapp.net', 'b', 'b@s.whatsapp.net', '👍', 1)",
                    "INSERT INTO contacts (device_id, jid) VALUES (1, 'a@s.whatsapp.net'), (2, 'b@s.whatsapp.net')",
                    "INSERT INTO message_receipts (device_id, chat_jid, msg_id, user_jid, receipt_type, ts_ms) VALUES (1, 'a@s.whatsapp.net', 'a', 'a@s.whatsapp.net', 3, 1), (2, 'b@s.whatsapp.net', 'b', 'b@s.whatsapp.net', 3, 1)",
                    "INSERT INTO media_refs (device_id, file_sha256, file_path, downloaded_at_ms) VALUES (1, X'01', 'a', 1), (2, X'02', 'b', 1)",
                ] {
                    diesel::sql_query(sql)
                        .execute(conn)
                        .map_err(crate::error::db_err)?;
                }
                diesel::sql_query("DELETE FROM device WHERE id = 1")
                    .execute(conn)
                    .map(|_| ())
                    .map_err(crate::error::db_err)
            })
            .await
            .expect("delete device A with cascading client rows");

        #[derive(QueryableByName)]
        struct Count {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            count: i64,
        }
        for table in [
            "chats",
            "messages",
            "reactions",
            "contacts",
            "message_receipts",
            "media_refs",
        ] {
            let counts: (i64, i64) = store_a
                .shared()
                .read(move |conn| {
                    let a = diesel::sql_query(format!(
                        "SELECT count(*) AS count FROM {table} WHERE device_id = 1"
                    ))
                    .get_result::<Count>(conn)
                    .map(|row| row.count)
                    .map_err(crate::error::db_err)?;
                    let b = diesel::sql_query(format!(
                        "SELECT count(*) AS count FROM {table} WHERE device_id = 2"
                    ))
                    .get_result::<Count>(conn)
                    .map(|row| row.count)
                    .map_err(crate::error::db_err)?;
                    Ok((a, b))
                })
                .await
                .expect("inspect cascaded rows");
            assert_eq!(counts, (0, 1), "unexpected rows in {table}");
        }
    }

    #[tokio::test]
    async fn ownership_upgrade_keeps_survivors_and_retries_after_migration() {
        for interrupted in [false, true] {
            let db = SqliteStore::open(&format!(
                "file:upgrade_revoke_seed_{interrupted}?mode=memory&cache=shared"
            ))
            .await
            .unwrap();
            db.database()
                .provision_device(db.device_id())
                .await
                .unwrap();
            ChatStore::prepare(&db).await.unwrap();
            db.shared().run(move |conn| {
                rewind_to_migration(conn, "20261223095959")?;
                revert_last_chat_migration(conn)?;
                for sql in [
                    "DELETE FROM chat_store_meta WHERE key = 'unread_non_messages'",
                    "INSERT INTO chats(device_id,jid,unread_count,last_message_ts) VALUES
                       (1,'survivor@lid',1,101000),(1,'old@lid',1,101000),(1,'partial@lid',4,101000),(1,'stub@lid',2,101000)",
                    "INSERT INTO messages(device_id,chat_jid,msg_id,sender_jid,timestamp_ms,kind,revoked) VALUES
                       (1,'survivor@lid','B','survivor@lid',100000,'text',0),
                       (1,'survivor@lid','A','survivor@lid',101000,'text',1),
                       (1,'old@lid','R','old@lid',101000,'unknown',1),
                       (1,'partial@lid','R','partial@lid',101000,'unknown',1),
                       (1,'stub@lid','M','stub@lid',100000,'text',0),
                       (1,'stub@lid','S','stub@lid',101000,'system',0)",
                ] {
                    diesel::sql_query(sql).execute(conn).map_err(crate::error::db_err)?;
                }
                if interrupted {
                    conn.run_pending_migrations(MIGRATIONS).map_err(StoreError::Migration)?;
                }
                Ok(())
            }).await.unwrap();
            ChatStore::prepare(&db).await.unwrap();
            let counts = db
                .shared()
                .run(|conn| {
                    use crate::schema::chats::dsl;
                    dsl::chats
                        .order(dsl::jid)
                        .select(dsl::unread_count)
                        .load::<i32>(conn)
                        .map_err(crate::error::db_err)
                })
                .await
                .unwrap();
            assert_eq!(counts, [0, 4, 1, 1], "interrupted={interrupted}");
        }
    }

    /// A legacy positive badge without a chat timestamp must not keep the
    /// seed frontier 0 the first seed migration left it: 0 reads as "no
    /// seed", so recounts could clear a badge whose rows never
    /// materialized. The fallback migration stamps migration time, and
    /// only for that shape.
    #[tokio::test]
    async fn seed_frontier_fallback_covers_legacy_badges_without_a_timestamp() {
        let store = SqliteStore::open(&format!(
            "file:memdb_chat_store_seed_fallback_{}?mode=memory&cache=shared",
            std::process::id()
        ))
        .await
        .expect("create store");
        store
            .database()
            .provision_device(store.device_id())
            .await
            .expect("create device");
        ChatStore::new(&store).await.expect("run migrations");
        // Migration time is whole seconds; the fallback seeds must land
        // in the window this re-migration runs in, not merely past the
        // fixtures' timestamps.
        let migration_window_start_ms = wacore::time::now_millis() - 999;
        store
            .shared()
            .run(|conn| {
                // The fallback migration is not the latest; rewind to it
                // before reverting, or the re-migration below never reruns
                // the fallback this test exercises.
                rewind_to_migration(conn, "20261223110000")?;
                revert_last_chat_migration(conn)?;
                for sql in [
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'legacy@s.whatsapp.net', 7, 0, 0)",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'stamped@s.whatsapp.net', 7, 1234, 1234)",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'local@s.whatsapp.net', 7, 1234, 0)",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'manual@s.whatsapp.net', -1, 0, 0)",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'materialized@s.whatsapp.net', 1, 0, 0)",
                    "INSERT INTO messages (device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind) VALUES (1, 'materialized@s.whatsapp.net', 'm', 'materialized@s.whatsapp.net', 5678, 'text')",
                    "INSERT INTO messages (device_id, chat_jid, msg_id, sender_jid, from_me, timestamp_ms, kind) VALUES (1, 'materialized@s.whatsapp.net', 'own', '', 1, 6789, 'text')",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'partial@s.whatsapp.net', 7, 0, 0)",
                    "INSERT INTO messages (device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind) VALUES (1, 'partial@s.whatsapp.net', 'm', 'partial@s.whatsapp.net', 5678, 'text')",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms, read_boundary_ms) VALUES (1, 'backfill@s.whatsapp.net', 7, 0, 0, 5678)",
                    "INSERT INTO messages (device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind) VALUES (1, 'backfill@s.whatsapp.net', 'm', 'backfill@s.whatsapp.net', 5678, 'text')",
                    "INSERT INTO chats (device_id, jid, unread_count, last_message_ts, unread_seed_ms) VALUES (1, 'future@s.whatsapp.net', 1, 0, 0)",
                    "INSERT INTO messages (device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind) VALUES (1, 'future@s.whatsapp.net', 'm', 'future@s.whatsapp.net', 9999999999999, 'text')",
                ] {
                    diesel::sql_query(sql)
                        .execute(conn)
                        .map_err(crate::error::db_err)?;
                }
                conn.run_pending_migrations(MIGRATIONS)
                    .map_err(StoreError::Migration)?;
                Ok(())
            })
            .await
            .expect("rewind, seed legacy rows, re-migrate");
        let migration_window_end_ms = wacore::time::now_millis();

        #[derive(QueryableByName)]
        struct Seed {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            unread_seed_ms: i64,
        }
        let seed_of = |jid: &'static str| {
            let store = store.clone();
            async move {
                store
                    .shared()
                    .read(move |conn| {
                        diesel::sql_query(format!(
                            "SELECT unread_seed_ms FROM chats WHERE jid = '{jid}'"
                        ))
                        .get_result::<Seed>(conn)
                        .map(|row| row.unread_seed_ms)
                        .map_err(crate::error::db_err)
                    })
                    .await
                    .expect("read seed frontier")
            }
        };
        let legacy = seed_of("legacy@s.whatsapp.net").await;
        assert!((migration_window_start_ms..=migration_window_end_ms).contains(&legacy));
        assert_eq!(seed_of("stamped@s.whatsapp.net").await, 1234);
        assert_eq!(seed_of("local@s.whatsapp.net").await, 0);
        assert_eq!(seed_of("manual@s.whatsapp.net").await, 0);
        // Materialized unread rows accounting for the whole badge carry
        // their own frontier; migration time would keep this badge past
        // read evidence that already covers it.
        // The frontier is the snapshot's newest message, own rows included,
        // as the history path derives it — not the newest unread row.
        assert_eq!(seed_of("materialized@s.whatsapp.net").await, 6789);
        // Rows that do not account for the badge (partial materialization,
        // already-read backfill) are not the seeded snapshot's frontier:
        // migration time stands in, so a zero snapshot covering only the
        // stored rows cannot clear a badge it never saw.
        for jid in ["partial@s.whatsapp.net", "backfill@s.whatsapp.net"] {
            let seed = seed_of(jid).await;
            assert!(
                (migration_window_start_ms..=migration_window_end_ms).contains(&seed),
                "{jid} seed {seed} outside migration window"
            );
        }
        // A future-dated row's frontier caps at migration time, matching
        // the clock cap on the read frontier it is compared against.
        let future = seed_of("future@s.whatsapp.net").await;
        assert!((migration_window_start_ms..=migration_window_end_ms).contains(&future));
    }
}

#[cfg(test)]
mod barrier_tests {
    use super::BarrierOutcome;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_new_failure_preserves_an_unreceived_admission_error() {
        let unreceived = Arc::new(Mutex::new(None));
        let cancelled = BarrierOutcome::publish(
            Some("writer admission overflow".into()),
            false,
            false,
            &unreceived,
        );
        drop(cancelled);
        let later = BarrierOutcome::publish(
            Some("backend durability barrier".into()),
            false,
            false,
            &unreceived,
        );
        assert_eq!(
            later.into_result().unwrap_err(),
            "writer admission overflow"
        );
        assert!(
            BarrierOutcome::publish(None, false, false, &unreceived)
                .into_result()
                .is_ok()
        );
    }

    #[test]
    fn an_older_response_cannot_clear_a_new_failure_with_different_text() {
        let unreceived = Arc::new(Mutex::new(None));
        let older = BarrierOutcome::publish(
            Some("writer admission overflow".into()),
            false,
            false,
            &unreceived,
        );
        let newer = BarrierOutcome::publish(
            Some("backend durability barrier".into()),
            false,
            false,
            &unreceived,
        );
        assert_eq!(
            older.into_result().unwrap_err(),
            "writer admission overflow"
        );
        assert_eq!(
            newer.into_result().unwrap_err(),
            "writer admission overflow"
        );
        assert!(
            BarrierOutcome::publish(None, false, false, &unreceived)
                .into_result()
                .is_ok()
        );
    }

    #[test]
    fn later_admission_loss_survives_cancellation_and_transient_failures() {
        let unreceived = Arc::new(Mutex::new(None));
        let older =
            BarrierOutcome::publish(Some("backend failure".into()), false, false, &unreceived);
        let cancelled =
            BarrierOutcome::publish(Some("lost writes".into()), true, false, &unreceived);
        drop(cancelled);
        let cancelled = BarrierOutcome::publish(Some("lost ACKs".into()), false, true, &unreceived);
        drop(cancelled);
        let latest = BarrierOutcome::publish(
            Some("another backend failure".into()),
            false,
            false,
            &unreceived,
        );
        assert_eq!(older.into_result().unwrap_err(), "backend failure");
        let message = latest.into_result().unwrap_err();
        assert!(message.contains("backend failure"));
        assert!(message.contains("writer admission overflow"));
        assert!(message.contains("unmatched ACK capacity exceeded"));
        assert!(
            BarrierOutcome::publish(None, false, false, &unreceived)
                .into_result()
                .is_ok()
        );
    }

    #[test]
    fn receiving_an_older_error_keeps_a_newer_identical_error() {
        let unreceived = Arc::new(Mutex::new(None));
        let older = BarrierOutcome::publish(Some("failed".into()), false, false, &unreceived);
        let newer = BarrierOutcome::publish(Some("failed".into()), false, false, &unreceived);
        assert!(older.into_result().is_err());
        assert!(
            BarrierOutcome::publish(None, false, false, &unreceived)
                .into_result()
                .is_err()
        );
        assert!(newer.into_result().is_err());
        assert!(
            BarrierOutcome::publish(None, false, false, &unreceived)
                .into_result()
                .is_ok()
        );
    }
}

#[cfg(test)]
mod writer_sender_tests {
    use super::{WriterHealth, WriterMsg, WriterSender};
    use std::sync::{Arc, Mutex};

    /// A waiting inbound caller holds its place in the permit queue: once
    /// queued, a local send cannot take the next released permit ahead of
    /// it, so sustained local saturation cannot starve the durability
    /// hook.
    #[tokio::test]
    async fn waiting_sender_is_not_overtaken_by_local_sends() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let capacity = Arc::new(tokio::sync::Semaphore::new(1));
        let sender = WriterSender {
            tx,
            capacity: Arc::clone(&capacity),
            barriers: Arc::new(tokio::sync::Semaphore::new(1)),
            rejected: Arc::new(Mutex::new(false)),
            health: Arc::new(WriterHealth::default()),
        };
        let held = Arc::clone(&capacity)
            .acquire_owned()
            .await
            .expect("hold the only permit");
        let waiter = {
            let sender = sender.clone();
            tokio::spawn(async move { sender.send_waiting(WriterMsg::ReconcileAll).await })
        };
        // Let the waiter join the queue before the permit frees up.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(held);
        assert!(
            sender.send(WriterMsg::ReconcileAll).is_err(),
            "local send must not overtake the queued waiter"
        );
        waiter.await.expect("waiter task").expect("waiter admitted");
        assert!(rx.try_recv().is_ok(), "waiter's write was queued");
    }
}
