//! The single owner of daemon state, and the single way out of it.
//!
//! Two things, and they used to be one type. [`StateStore`] is what the daemon
//! *knows*: the chats, the connection, the calls, the account, the plugins,
//! and the version that orders them. [`Fanout`] is where what it knows *goes*:
//! four channels with four different delivery disciplines, a `watch` for the
//! tray, and the count of clients that own a window. Neither names the other's
//! concerns, and the module headers on each argue their own half.
//!
//! [`StateHub`] is the pair, and the pairing is where the two meet: a mutation
//! records under the state lock and takes a claim on the publication order
//! before that lock goes, so frames leave in the order their versions were
//! assigned. That hand-over-hand is the one thing neither half could hold
//! alone, and it is why the store's mutating methods take a closure rather
//! than the hub asking for the order afterwards.
//!
//! One task mutates; everyone else observes. That is what keeps the state
//! consistent without a lock held across an await point, and it is why
//! [`StateHub::apply`] takes `&self` but is only ever called from the event
//! loop in `main`.

mod fanout;
mod store;

use std::sync::Arc;

use oxidezap_core::AccountId;
use oxidezap_ipc::{ChatSummary, ConnectionState, DaemonEvent, DaemonMessage, PROTOCOL_VERSION};
use oxidezap_ipc::{StateSnapshot, StateVersion};
use tokio::sync::{broadcast, watch};

pub use fanout::Delivery;
pub use store::{Change, StateStore, TrayState};

use fanout::{Claim, Fanout};
use store::Published;

/// What the daemon knows, and everyone it tells.
pub struct StateHub {
    account_id: AccountId,
    /// A process-unique identity, stable for this hub's whole life.
    ///
    /// What an out-of-band registry keyed by "which hub" must use. The hub's
    /// address is the obvious key and the wrong one: the allocator reuses it
    /// as soon as a hub drops, so a stale entry left under an address is read
    /// as belonging to whichever new hub lands there. [`crate::avatar`] maps
    /// selections by this, and on a target where the allocator reused
    /// addresses eagerly that showed up as a picture lookup attributed to the
    /// wrong hub — a receipt in one test reading another's recorded
    /// selection. A counter has no second life.
    id: u64,
    state: StateStore,
    out: Fanout,
}

/// One attached client that owns a window, counted while it is connected.
///
/// A guard rather than a pair of calls: a connection ends by returning, by
/// erroring and by being dropped, and only `Drop` covers all three.
pub struct WindowGuard(Arc<StateHub>);

impl Drop for WindowGuard {
    fn drop(&mut self) {
        self.0.out.detach_window();
    }
}

impl StateHub {
    /// Construct the state and fanout for one immutable account scope.
    pub fn for_account(account_id: AccountId) -> Arc<Self> {
        use portable_atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Self {
            account_id,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            state: StateStore::new(),
            out: Fanout::new(),
        })
    }

    /// The legacy constructor remains for account-local unit tests and callers
    /// that have not yet been moved to the runtime registry.
    pub fn new() -> Arc<Self> {
        Self::for_account(AccountId::LEGACY)
    }

    /// The account this hub can ever publish state for.
    #[must_use]
    pub fn account_id(&self) -> AccountId {
        self.account_id
    }

    /// This hub's process-unique identity. See [`StateHub::id`].
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Subscribe before snapshotting.
    ///
    /// Callers must take the receiver first and the snapshot second. Anything
    /// published in between arrives on the receiver *and* is already in the
    /// snapshot, and the version on each frame is what lets the client drop
    /// the overlap. The reverse order would lose those events entirely.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<str>> {
        self.out.subscribe_updates()
    }

    /// Subscribe to the frames that are not state.
    ///
    /// Never resubscribed and never paused: unlike `updates`, dropping one of
    /// these loses it for good, so a client keeps reading them through a
    /// resync.
    pub fn subscribe_signals(&self) -> broadcast::Receiver<Arc<str>> {
        self.out.subscribe_signals()
    }

    /// Subscribe to the session's own events.
    pub fn subscribe_sessions(&self) -> broadcast::Receiver<Arc<str>> {
        self.out.subscribe_sessions()
    }

    /// Whether preparing a session event is worth it.
    ///
    /// Asked before the work of building one: media has to be written to the
    /// cache before an event can be serialized, and with nobody attached that
    /// is a copy of every photo in the account for no reader.
    pub fn wants_session_events(&self) -> bool {
        self.out.session_events_wanted()
    }

    /// Subscribe to the live call's video.
    pub fn subscribe_video(&self) -> broadcast::Receiver<Arc<str>> {
        self.out.subscribe_video()
    }

    /// Publish one video frame, and say whether anybody took it.
    ///
    /// The answer is the producer's flow control: nothing announces the last
    /// window going away, so a session finds out by offering a frame and being
    /// told it was [`Delivery::Unwanted`]. See that type for what asking
    /// beforehand cost.
    pub fn publish_video(&self, frame: oxidezap_core::CallVideoFrame) -> Delivery {
        self.out.publish_video(frame)
    }

    /// Publish one session event, already serialized.
    ///
    /// Takes a frame rather than the event because preparing it is not free —
    /// see [`StateHub::wants_session_events`] — and the caller is the only one
    /// that can do it.
    pub fn publish_session(&self, frame: String) {
        self.out.publish_session(frame);
    }

    /// Recompute mute expiry without changing messages or their read state.
    pub fn refresh_tray(&self) {
        self.state
            .refresh_tray(|tray| self.out.claim().publish_tray(tray));
    }

    /// The next finite active mute deadline for this account.
    pub fn next_mute_expiry(&self, now_ms: i64) -> Option<i64> {
        self.state.next_mute_expiry(now_ms)
    }

    /// Subscribe to the latest tray state.
    pub fn watch_tray(&self) -> watch::Receiver<TrayState> {
        self.out.watch_tray()
    }

    /// The current state, as the first frame of a connection.
    pub fn hello_frame(&self) -> Result<String, serde_json::Error> {
        let snapshot = self.snapshot();
        serde_json::to_string(&DaemonMessage::Hello {
            protocol: PROTOCOL_VERSION,
            snapshot: Box::new(snapshot),
        })
    }

    pub(crate) fn snapshot(&self) -> StateSnapshot {
        self.state.snapshot()
    }

    /// Record who this device is linked as, and tell everyone.
    ///
    /// Through [`Self::apply`] like any other state, because it *is* state:
    /// held here, carried in the snapshot, and recoverable from it. Written
    /// without an event it reached only clients that attached afterwards, so
    /// a window open through pairing kept an unlinked account row for the rest
    /// of its life.
    ///
    /// A re-announcement of the same identity is not news and consumes no
    /// version.
    pub fn set_account(&self, account: oxidezap_ipc::AccountIdentity) {
        if self.state.holds_account(&account) {
            return;
        }
        self.apply(Change::live(DaemonEvent::AccountChanged(account)));
    }

    /// Everything this account had, gone with it. See
    /// [`StateStore::forget_account`].
    pub fn forget_account(&self) {
        self.state.forget_account();
    }

    /// Which account the hub is holding, for a task that has to outlive its
    /// own answer. See [`Self::forget_account`].
    pub fn account_generation(&self) -> usize {
        self.state.account_generation()
    }

    /// Record what the plugins are now, and tell everyone.
    ///
    /// Called from a plugin's own thread rather than from the event loop,
    /// which is the one place in this file that is true. The state lock
    /// already covers the mutation and the version bump together, so it costs
    /// nothing beyond the note: a plugin republishing its tree is a writer
    /// like the bridge is.
    ///
    /// A set that did not change consumes no version and sends no frame — a
    /// plugin that redraws the same button on every message is the ordinary
    /// case, not the exception.
    pub fn set_plugins(&self, plugins: Vec<oxidezap_core::PluginSurface>) {
        if self.state.holds_plugins(&plugins) {
            return;
        }
        self.apply(Change::live(DaemonEvent::PluginsChanged { plugins }));
    }

    /// Change what is happening on the call front, and tell everyone.
    ///
    /// The transitions live in [`oxidezap_core::CallState`], so the daemon and
    /// the front end cannot disagree about what a call is. Publishing them is
    /// what keeps a *second* front end in step: the daemon answers a call
    /// itself — it owns the microphone — and no later session event replays
    /// that, so a window that did not press Accept would go on ringing an
    /// offer that is already connected.
    ///
    /// A change that leaves the state identical consumes no version and sends
    /// no frame: a mute already muted is not news.
    pub fn calls(&self, change: impl FnOnce(&mut oxidezap_core::CallState)) {
        if let Some(published) = self.state.change_calls(change, || self.out.claim()) {
            Self::deliver(published);
        }
    }

    /// Send the call state again, unchanged.
    ///
    /// For a front end that drew a call this daemon then refused. See
    /// [`StateStore::republish_calls`].
    pub fn republish_calls(&self) {
        Self::deliver(self.state.republish_calls(|| self.out.claim()));
    }

    /// What is happening on the call front right now.
    ///
    /// The snapshot reads the state directly; this is for a caller that wants
    /// only the calls — the bridge asks before placing one, because whether
    /// this account is already on a call is the daemon's fact, not a window's.
    pub fn call_state(&self) -> oxidezap_core::CallState {
        self.state.call_state()
    }

    /// Where the connection stands right now.
    ///
    /// The server reads this to refuse a command the session cannot carry out
    /// yet, rather than accepting it into a channel whose other end will fail
    /// silently.
    pub fn connection(&self) -> ConnectionState {
        self.state.connection()
    }

    /// Whether the server has rejected this account's stored credentials.
    ///
    /// Read by the session teardown, before it clears the account, so the end
    /// of a run loop can be classified: a logout is terminal until the user
    /// pairs again, where every other natural end is a fault worth retrying.
    pub fn is_logged_out(&self) -> bool {
        self.state.is_logged_out()
    }

    /// The summary held for `jid`, if any.
    ///
    /// Lets a caller build the next summary from the current one, which is how
    /// a live message updates a chat without waiting for the store to hand
    /// back a whole reloaded list.
    pub fn chat(&self, jid: &str) -> Option<ChatSummary> {
        self.state.chat(jid)
    }

    /// Whether the active store list deliberately excluded this chat.
    pub fn chat_is_inactive(&self, jid: &str) -> bool {
        self.state.chat_is_inactive(jid)
    }

    /// The JIDs a complete store reload is allowed to contradict. See
    /// [`StateStore::store_backed_chat_jids`].
    pub fn store_backed_chat_jids(&self) -> Vec<String> {
        self.state.store_backed_chat_jids()
    }

    /// Publish a frame that is not state.
    pub fn signal(&self, message: &DaemonMessage) {
        self.out.signal(message);
    }

    /// Count this connection as owning a window until the guard drops.
    pub fn attach_window(self: &Arc<Self>) -> WindowGuard {
        self.out.attach_window();
        WindowGuard(Arc::clone(self))
    }

    /// Whether any attached client owns a window.
    ///
    /// What [`crate::window::show`] asks before starting a front end. The
    /// clients say so themselves in their hello, because nothing the daemon
    /// can observe distinguishes a window from any other subscriber.
    pub fn windows_attached(&self) -> bool {
        self.out.windows_attached()
    }

    /// Record a change and publish it.
    ///
    /// Returns the version it produced. The state lock covers the mutation and
    /// the version bump together, so no two events can share a version and no
    /// observer can read a state whose version has not caught up.
    pub fn apply(&self, change: Change) -> StateVersion {
        let published = self
            .state
            .apply_unless_stale(change, None, || self.out.claim())
            .expect("an unconditional apply always applies");
        Self::deliver(published)
    }

    /// The same, for a change belonging to a particular account.
    ///
    /// Answers whether it applied. See [`StateStore::apply_unless_stale`].
    pub fn apply_for(&self, generation: usize, change: Change) -> bool {
        match self
            .state
            .apply_unless_stale(change, Some(generation), || self.out.claim())
        {
            Some(published) => {
                Self::deliver(published);
                true
            }
            None => false,
        }
    }

    /// Record a chat deletion going to the session, naming it for its
    /// answer. See [`StateStore::begin_delete_chat`].
    pub fn begin_delete_chat(&self, jid: &str) -> u64 {
        self.state.begin_delete_chat(jid)
    }

    /// A chat deletion was refused or never answered. See
    /// [`StateStore::abandon_delete_chat`].
    pub fn abandon_delete_chat(&self, jid: &str, flight: u64) {
        self.state.abandon_delete_chat(jid, flight);
    }

    /// A chat deletion was acknowledged by `generation`'s session:
    /// remove the chat if nothing about it changed while the deletion
    /// was in flight, and say whether it was removed. See
    /// [`StateStore::finish_delete_chat`].
    pub fn finish_delete_chat(&self, jid: &str, flight: u64, generation: usize) -> bool {
        match self
            .state
            .finish_delete_chat(jid, flight, generation, || self.out.claim())
        {
            Some(published) => {
                Self::deliver(published);
                true
            }
            None => false,
        }
    }

    /// Hand one recorded change to the readers, under the claim it was
    /// recorded with.
    fn deliver(published: Published<Claim<'_>>) -> StateVersion {
        let Published {
            version,
            event,
            tray,
            claim,
        } = published;
        claim.publish(version, event, tray);
        version
    }
}
#[cfg(test)]
mod tests {
    use super::fanout::{BROADCAST_CAPACITY, VIDEO_CAPACITY};
    use super::*;
    use oxidezap_ipc::MessagePreview;

    fn chat(jid: &str, unread: u32, ts: i64) -> ChatSummary {
        ChatSummary {
            jid: jid.into(),
            name: jid.into(),
            unread,
            manually_unread: false,
            pinned_at_ms: None,
            muted_until_ms: None,
            group_hierarchy: None,
            archived: false,
            is_saved_contact: false,
            is_favorite: false,
            label_ids: Vec::new(),
            ephemeral_expiration: None,
            channel_info: None,
            last_message: Some(MessagePreview {
                participant: None,
                rsvp_count: 0,
                id: Some(format!("{jid}-newest")),
                text: "t".into(),
                from_me: false,
                timestamp_ms: ts,
            }),
        }
    }

    fn live(summary: ChatSummary) -> Change {
        Change::live(DaemonEvent::ChatUpdated(summary))
    }

    fn stored(summary: ChatSummary) -> Change {
        Change::from_store(DaemonEvent::ChatUpdated(summary))
    }

    fn removed(jid: &str) -> Change {
        Change::live(DaemonEvent::ChatRemoved { jid: jid.into() })
    }

    /// A minimal library offer, so a test can ring a call the way the session
    /// does. `IncomingCall::new` takes one and the type is `#[non_exhaustive]`.
    fn offer(id: &str) -> wacore::types::call::IncomingCall {
        let jid: wacore_binary::jid::Jid = "a@s.whatsapp.net".parse().expect("valid jid");
        wacore::types::call::IncomingCall::builder()
            .from(jid.clone())
            .stanza_id(id.to_string())
            .timestamp(wacore::time::now_utc())
            .offline(false)
            .action(wacore::types::call::CallAction::Offer {
                call_id: id.to_string(),
                call_creator: jid,
                caller_pn: None,
                caller_country_code: None,
                device_class: None,
                joinable: true,
                is_video: false,
                audio: Vec::new(),
                group_jid: None,
            })
            .build()
    }

    /// A store read is answered from a task of its own, so a page of the old
    /// account's chats can be in flight when the account goes. Asked and
    /// written under one lock; asked separately, the question and the write
    /// are two steps a logout can land between, and the summaries then reach
    /// a hub that has just been emptied, where the next pairing's first
    /// snapshot hands them to a window.
    #[test]
    fn a_page_from_the_account_that_left_is_not_applied() {
        let hub = StateHub::new();
        let asked_as = hub.account_generation();
        let page = |jid: &str| Change::from_store(DaemonEvent::ChatUpdated(chat(jid, 0, 10)));

        assert!(
            hub.apply_for(asked_as, page("1@s.whatsapp.net")),
            "the account that asked is the account that is here"
        );
        assert_eq!(hub.snapshot().chats.len(), 1);

        hub.forget_account();

        assert!(
            !hub.apply_for(asked_as, page("2@s.whatsapp.net")),
            "and a page it asked for lands nowhere once it has gone"
        );
        assert!(hub.snapshot().chats.is_empty());
    }

    /// A delete is ranged at the newest stored message, so a message
    /// arriving while it is in flight is outside the range and the store
    /// keeps the chat with the survivor in it. The acknowledgement used
    /// to remove the chat from the hub anyway — and forget its read
    /// state — whenever the reload carrying the survivor landed first,
    /// with no further store change coming to put it back.
    #[test]
    fn a_chat_that_gained_a_message_during_its_deletion_survives_the_ack() {
        let hub = StateHub::new();
        let jid = "1@s.whatsapp.net";
        hub.apply(stored(chat(jid, 0, 10)));
        let asked_as = hub.account_generation();
        let flight = hub.begin_delete_chat(jid);

        // The survivor, as the store reload after the ranged delete
        // publishes it: newer preview, its badge still up.
        hub.apply(stored(chat(jid, 1, 20)));

        assert!(
            !hub.finish_delete_chat(jid, flight, asked_as),
            "the ack covers the range it was anchored at, not the survivor"
        );
        assert_eq!(hub.chat(jid).map(|summary| summary.unread), Some(1));
        assert!(!hub.chat_is_inactive(jid));
    }

    /// The other half: nothing touched the chat while its deletion was
    /// in flight, so the acknowledgement is the answer and the chat
    /// leaves — including one the hub never held, whose removal is what
    /// tells a front end holding it past the loaded window to drop it.
    #[test]
    fn a_quiet_chat_is_removed_by_its_delete_ack() {
        let hub = StateHub::new();
        let jid = "1@s.whatsapp.net";
        hub.apply(stored(chat(jid, 0, 10)));
        let asked_as = hub.account_generation();

        let flight = hub.begin_delete_chat(jid);
        // A reload republishing the chat exactly as it was is the state
        // the delete was asked about, not a change under it.
        hub.apply(stored(chat(jid, 0, 10)));
        assert!(hub.finish_delete_chat(jid, flight, asked_as));
        assert!(hub.chat(jid).is_none());
        assert!(hub.chat_is_inactive(jid));

        let flight = hub.begin_delete_chat("2@s.whatsapp.net");
        assert!(hub.finish_delete_chat("2@s.whatsapp.net", flight, asked_as));
        assert!(hub.chat_is_inactive("2@s.whatsapp.net"));
    }

    /// A chat the hub did not hold when its deletion was asked for, and
    /// that arrives during the flight, is a survivor like any other:
    /// its first appearance is the change.
    #[test]
    fn a_chat_that_arrives_during_its_deletion_survives_the_ack() {
        let hub = StateHub::new();
        let jid = "1@s.whatsapp.net";
        let asked_as = hub.account_generation();
        let flight = hub.begin_delete_chat(jid);
        hub.apply(live(chat(jid, 1, 20)));
        assert!(!hub.finish_delete_chat(jid, flight, asked_as));
        assert!(hub.chat(jid).is_some());
    }

    /// The store got there first: a complete reload pruned the chat
    /// while its deletion was in flight. The acknowledgement must not
    /// remove it a second time — the caller forgets read state on a
    /// removal, and a chat recreated since would lose its own.
    #[test]
    fn a_chat_the_store_already_pruned_is_not_removed_again_by_the_ack() {
        let hub = StateHub::new();
        let jid = "1@s.whatsapp.net";
        hub.apply(stored(chat(jid, 0, 10)));
        let asked_as = hub.account_generation();
        let flight = hub.begin_delete_chat(jid);
        hub.apply(removed(jid));
        assert!(!hub.finish_delete_chat(jid, flight, asked_as));
        assert!(hub.chat(jid).is_none());
    }

    /// Two deletions of one chat in flight at once: the first answer
    /// defers to the second, whose range was anchored later and is the
    /// one that covers whatever the first left behind. A refused
    /// deletion leaves no flight behind to poison the next one.
    #[test]
    fn overlapping_deletions_defer_to_the_last_answer() {
        let hub = StateHub::new();
        let jid = "1@s.whatsapp.net";
        hub.apply(stored(chat(jid, 0, 10)));
        let asked_as = hub.account_generation();

        let refused = hub.begin_delete_chat(jid);
        hub.abandon_delete_chat(jid, refused);

        let first = hub.begin_delete_chat(jid);
        let second = hub.begin_delete_chat(jid);
        assert!(!hub.finish_delete_chat(jid, first, asked_as));
        assert!(hub.chat(jid).is_some(), "the second delete still owns it");
        assert!(hub.finish_delete_chat(jid, second, asked_as));
        assert!(hub.chat(jid).is_none());
    }

    /// A window can attach before there is an account to name: during
    /// pairing there is not one yet, and the snapshot it got said so. The
    /// answer has to reach it when it arrives.
    #[tokio::test]
    async fn an_account_learned_after_a_window_attached_reaches_it() {
        let hub = StateHub::new();
        let mut window = hub.subscribe();
        let account = oxidezap_ipc::AccountIdentity {
            name: Some("Ana".to_string()),
            jid: Some("a@s.whatsapp.net".to_string()),
            lid: None,
        };

        hub.set_account(account.clone());
        // The same identity again is not news.
        hub.set_account(account.clone());

        let frame: DaemonMessage = serde_json::from_str(&window.recv().await.unwrap()).unwrap();
        assert!(matches!(
            &frame,
            DaemonMessage::Update { event, .. }
                if matches!(event.as_ref(), DaemonEvent::AccountChanged(sent) if *sent == account)
        ));
        assert!(
            window.try_recv().is_err(),
            "the second announcement said nothing new"
        );
        assert_eq!(hub.snapshot().account, Some(account));
    }

    /// The session says what the microphone is really doing after every
    /// request that reaches the device, not only when it disagrees with what
    /// was asked — that is what keeps the newest request the last one heard,
    /// instead of a failed announcement's answer standing over the retry that
    /// succeeded behind it. It is only affordable because the ordinary case,
    /// where the device did exactly what was asked, is not news.
    #[tokio::test]
    async fn a_mute_that_did_what_was_asked_sends_no_frame() {
        let hub = StateHub::new();
        let mut window = hub.subscribe();

        let call_id: oxidezap_core::CallId = "call-1".to_string();
        let call = oxidezap_core::IncomingCall::new(
            call_id.clone(),
            "Ana".to_string(),
            "a@s.whatsapp.net".to_string(),
            false,
            &offer("call-1"),
        );
        hub.calls(|calls| {
            calls.set_incoming(call);
        });
        hub.calls(|calls| {
            calls.connect(&call_id);
        });
        // What the front end asked for, taken optimistically.
        hub.calls(|calls| {
            calls.set_muted(&call_id, true);
        });
        for _ in 0..3 {
            window.recv().await.unwrap();
        }
        let settled = hub.snapshot().version;

        // The announcement went through, so the session's word for what the
        // device holds is the state's own.
        hub.calls(|calls| {
            calls.set_muted(&call_id, true);
        });
        assert!(
            window.try_recv().is_err(),
            "agreement is not news, so speaking every time costs nothing"
        );
        assert_eq!(hub.snapshot().version, settled, "and spends no version");

        // A device that did something else does spend one.
        hub.calls(|calls| {
            calls.set_muted(&call_id, false);
        });
        window.recv().await.unwrap();
        assert_ne!(hub.snapshot().version, settled);
    }

    /// Two windows, and only one of them pressed Accept. The daemon is what
    /// answered — it owns the microphone — so the other window learns about it
    /// here or not at all.
    #[tokio::test]
    async fn answering_a_call_in_one_window_reaches_the_other() {
        let hub = StateHub::new();
        let mut other = hub.subscribe();

        let call_id: oxidezap_core::CallId = "call-1".to_string();
        let call = oxidezap_core::IncomingCall::new(
            call_id.clone(),
            "Ana".to_string(),
            "a@s.whatsapp.net".to_string(),
            false,
            &offer("call-1"),
        );
        hub.calls(|calls| {
            calls.set_incoming(call);
        });
        hub.calls(|calls| {
            calls.connect(&call_id);
        });

        let ringing: DaemonMessage = serde_json::from_str(&other.recv().await.unwrap()).unwrap();
        let answered: DaemonMessage = serde_json::from_str(&other.recv().await.unwrap()).unwrap();
        assert!(matches!(
            &ringing,
            DaemonMessage::Update { event, .. }
                if matches!(event.as_ref(), DaemonEvent::CallsChanged(calls) if calls.incoming().is_some())
        ));
        let DaemonMessage::Update { event, version } = answered else {
            panic!("the answer is a versioned state update");
        };
        let DaemonEvent::CallsChanged(calls) = *event else {
            panic!("the answer is a versioned state update");
        };
        assert!(
            calls.active().is_some(),
            "the other window sees a live call"
        );
        assert_eq!(hub.snapshot().version, version, "and can order it");
    }

    /// A transition that changes nothing is not news: it must not consume a
    /// version, or a client that resynchronised would be told to catch up on
    /// a state identical to the one it already has.
    #[tokio::test]
    async fn a_call_change_that_changes_nothing_is_not_published() {
        let hub = StateHub::new();
        let before = hub.snapshot().version;
        hub.calls(|calls| {
            calls.end(&"nobody-is-calling".to_string());
        });
        assert_eq!(hub.snapshot().version, before);
    }

    #[test]
    fn every_event_gets_its_own_increasing_version() {
        let hub = StateHub::new();
        let a = hub.apply(live(chat("a@s.whatsapp.net", 1, 10)));
        let b = hub.apply(Change::live(DaemonEvent::ConnectionChanged(
            ConnectionState::Connected,
        )));
        assert!(a < b, "versions must be strictly increasing");
        assert_eq!(hub.snapshot().version, b, "snapshot reports the latest");
    }

    /// The ordering contract clients rely on: subscribe, then snapshot, and
    /// the overlap is discardable rather than lost.
    #[tokio::test]
    async fn subscribing_before_snapshotting_loses_nothing() {
        let hub = StateHub::new();
        let mut rx = hub.subscribe();

        // Published in the window between subscribe and snapshot.
        let during = hub.apply(live(chat("a@s.whatsapp.net", 1, 10)));
        let snapshot = hub.snapshot();
        let after = hub.apply(live(chat("b@s.whatsapp.net", 2, 20)));

        assert_eq!(snapshot.version, during, "the snapshot already has it");
        assert!(during.is_covered_by(snapshot.version), "so it is dropped");
        assert!(
            !after.is_covered_by(snapshot.version),
            "this one is applied"
        );

        // Both frames are on the wire; the client filters by version.
        let first: DaemonMessage = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        let second: DaemonMessage = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert!(matches!(first, DaemonMessage::Update { version, .. } if version == during));
        assert!(matches!(second, DaemonMessage::Update { version, .. } if version == after));
    }

    /// Ties break by JID descending, matching `ChatStore::chats_page` (which
    /// ranks equal rows by `jid DESC`) and the GUI's `chat_list_order`: the
    /// snapshot's head must be the rows the truncated history load hydrates.
    #[test]
    fn chats_are_ordered_newest_first_and_ties_break_deterministically() {
        let hub = StateHub::new();
        hub.apply(live(chat("b@s.whatsapp.net", 0, 100)));
        hub.apply(live(chat("a@s.whatsapp.net", 0, 100)));
        hub.apply(live(chat("c@s.whatsapp.net", 0, 300)));

        let jids: Vec<String> = hub.snapshot().chats.into_iter().map(|c| c.jid).collect();
        assert_eq!(
            jids,
            ["c@s.whatsapp.net", "b@s.whatsapp.net", "a@s.whatsapp.net"],
            "newest first, then JID descending like the store page"
        );
    }

    #[test]
    fn a_removed_chat_stops_counting_toward_unread() {
        let hub = StateHub::new();
        hub.apply(live(chat("a@s.whatsapp.net", 3, 10)));
        hub.apply(live(chat("b@s.whatsapp.net", 4, 20)));
        let mut tray = hub.watch_tray();
        assert_eq!(tray.borrow_and_update().unread, 7);

        hub.apply(removed("a@s.whatsapp.net"));
        assert_eq!(tray.borrow_and_update().unread, 4);
    }

    #[test]
    fn a_removed_chat_stays_inactive_until_the_store_restores_it() {
        let hub = StateHub::new();
        hub.apply(stored(chat("a@s.whatsapp.net", 1, 10)));
        hub.apply(removed("a@s.whatsapp.net"));
        assert!(hub.chat_is_inactive("a@s.whatsapp.net"));

        // A store-backed row is the authoritative answer that this address
        // is active again (unarchived or recreated).
        hub.apply(stored(chat("a@s.whatsapp.net", 1, 20)));
        assert!(!hub.chat_is_inactive("a@s.whatsapp.net"));
    }

    /// Receipts and typing churn state constantly. The tray must not wake for
    /// changes it cannot render, or the icon redraws for nothing all day.
    #[tokio::test]
    async fn the_tray_ignores_changes_it_cannot_see() {
        let hub = StateHub::new();
        hub.apply(live(chat("a@s.whatsapp.net", 1, 10)));

        let mut tray = hub.watch_tray();
        let _ = tray.borrow_and_update();

        // Same unread, same connection: nothing the tray renders differs.
        hub.apply(live(chat("a@s.whatsapp.net", 1, 99)));
        assert!(
            !tray.has_changed().unwrap(),
            "a new timestamp alone must not wake the tray"
        );

        hub.apply(live(chat("a@s.whatsapp.net", 2, 99)));
        assert!(tray.has_changed().unwrap(), "a new unread count must");
    }

    /// The status broadcast is not a conversation and its counter is never
    /// cleared by watching an update — the ack goes on the message. Counted,
    /// the tray said "3 unread messages" over a chat list with nothing unread
    /// in it, and nothing could ever bring it back down.
    #[tokio::test]
    async fn status_updates_do_not_raise_the_tray_badge() {
        let hub = StateHub::new();
        let mut tray = hub.watch_tray();

        hub.apply(live(chat("a@s.whatsapp.net", 2, 10)));
        assert_eq!(tray.borrow_and_update().unread, 2);

        hub.apply(live(chat(oxidezap_core::STATUS_BROADCAST_JID, 7, 20)));
        assert_eq!(
            tray.borrow_and_update().unread,
            2,
            "seven unread status updates are not seven unread messages"
        );
        assert!(
            hub.snapshot()
                .chats
                .iter()
                .any(|c| c.jid == oxidezap_core::STATUS_BROADCAST_JID),
            "and the chat itself still reaches a client, which draws its own feed"
        );
    }

    /// A chat marked unread by hand carries a badge with no number. Counting
    /// only the numeric field would render it as read.
    #[tokio::test]
    async fn a_manually_unread_chat_reaches_the_tray() {
        let hub = StateHub::new();
        let mut summary = chat("a@s.whatsapp.net", 0, 10);
        summary.manually_unread = true;
        hub.apply(live(summary));

        let mut tray = hub.watch_tray();
        assert_eq!(
            tray.borrow_and_update().unread,
            1,
            "badge-only chats count as one"
        );
    }

    /// A complete reload is the store's whole truth, so what it omits is gone.
    /// The daemon has to be able to see which chats those are.
    #[test]
    fn store_backed_jids_report_what_a_complete_reload_must_be_diffed_against() {
        let hub = StateHub::new();
        hub.apply(stored(chat("a@s.whatsapp.net", 0, 10)));
        hub.apply(stored(chat("b@s.whatsapp.net", 0, 20)));

        let mut known = hub.store_backed_chat_jids();
        known.sort();
        assert_eq!(known, ["a@s.whatsapp.net", "b@s.whatsapp.net"]);

        hub.apply(removed("a@s.whatsapp.net"));
        assert_eq!(hub.store_backed_chat_jids(), ["b@s.whatsapp.net"]);
    }

    /// During pairing the store is still empty while live messages already
    /// populate the hub, and an early complete-but-empty reload must not wipe
    /// them. A chat nothing has published cannot be contradicted by absence.
    #[test]
    fn a_live_only_chat_is_not_something_a_reload_can_contradict() {
        let hub = StateHub::new();
        hub.apply(live(chat("live@s.whatsapp.net", 1, 10)));
        assert!(
            hub.store_backed_chat_jids().is_empty(),
            "nothing the store has vouched for yet"
        );
        assert!(hub.chat("live@s.whatsapp.net").is_some(), "still held");

        // Once the store publishes it, absence from a later complete reload
        // does mean deleted, and it becomes prunable.
        hub.apply(stored(chat("live@s.whatsapp.net", 1, 10)));
        assert_eq!(hub.store_backed_chat_jids(), ["live@s.whatsapp.net"]);
    }

    /// Sticky provenance: one more message arriving in a chat the store
    /// already published must not make it live-only again, or a deletion on
    /// another device would stop being prunable the moment the chat was busy.
    #[test]
    fn a_live_update_does_not_unpublish_a_stored_chat() {
        let hub = StateHub::new();
        hub.apply(stored(chat("a@s.whatsapp.net", 0, 10)));
        hub.apply(live(chat("a@s.whatsapp.net", 1, 20)));
        assert_eq!(hub.store_backed_chat_jids(), ["a@s.whatsapp.net"]);
    }

    fn surface(id: &str, label: &str) -> oxidezap_core::PluginSurface {
        oxidezap_core::PluginSurface {
            id: id.into(),
            name: id.into(),
            capabilities: vec!["send messages".into()],
            gated: vec!["send messages".into()],
            approved: true,
            roots: vec![oxidezap_core::PluginRoot {
                slot: oxidezap_core::PluginSlot::ChatHeader,
                node: oxidezap_core::PluginNode {
                    widget: oxidezap_core::PluginWidget::Button,
                    id: "go".into(),
                    label: label.into(),
                    value: String::new(),
                    enabled: true,
                    checked: false,
                    children: Vec::new(),
                },
            }],
            stopped: None,
            refused: None,
        }
    }

    /// A plugin's interface is state, so it has to be in the snapshot a
    /// window attaching an hour later is handed: nothing replays the moment a
    /// plugin published it.
    #[test]
    fn a_plugins_interface_reaches_a_client_that_attached_afterwards() {
        let hub = StateHub::new();
        hub.set_plugins(vec![surface("autoreply", "Answer")]);
        let snapshot = hub.snapshot();
        assert_eq!(snapshot.plugins.len(), 1);
        assert_eq!(snapshot.plugins[0].roots[0].node.label, "Answer");
    }

    /// A plugin republishes its whole tree whenever anything of its own
    /// changes, which for one that redraws on every message is most of them.
    /// Consuming a version for a set that did not move would wake every front
    /// end for a redraw of the same buttons.
    #[test]
    fn republishing_the_same_plugins_consumes_no_version() {
        let hub = StateHub::new();
        hub.set_plugins(vec![surface("autoreply", "Answer")]);
        let after_first = hub.snapshot().version;

        hub.set_plugins(vec![surface("autoreply", "Answer")]);
        assert_eq!(hub.snapshot().version, after_first, "nothing moved");

        hub.set_plugins(vec![surface("autoreply", "Reply")]);
        assert!(hub.snapshot().version > after_first, "a label did");
    }

    /// With nobody connected the daemon still tracks state, but must not pay
    /// to format frames that have no reader.
    #[test]
    fn no_subscribers_means_no_serialization() {
        let hub = StateHub::new();
        assert!(!hub.out.updates_wanted(), "nobody is listening");
        let version = hub.apply(live(chat("a@s.whatsapp.net", 1, 10)));
        assert_eq!(hub.snapshot().version, version, "state still advanced");
    }

    fn video_frame(call_id: &str) -> oxidezap_core::CallVideoFrame {
        oxidezap_core::CallVideoFrame::new(
            call_id.to_string(),
            oxidezap_core::VideoStream::Remote,
            vec![0, 0, 0, 1, 0x65],
            true,
            0,
        )
    }

    /// Video is a stream, not state and not news: it consumes no version, so
    /// a client that skipped a frame has not missed anything a snapshot would
    /// have to carry.
    #[tokio::test]
    async fn a_video_frame_carries_no_version() {
        let hub = StateHub::new();
        let mut video = hub.subscribe_video();
        let before = hub.snapshot().version;

        assert_eq!(hub.publish_video(video_frame("call")), Delivery::Taken);

        assert_eq!(hub.snapshot().version, before, "state did not move");
        let frame: DaemonMessage = serde_json::from_str(&video.recv().await.unwrap()).unwrap();
        let DaemonMessage::CallVideo(frame) = frame else {
            panic!("expected a video frame");
        };
        assert_eq!(*frame, video_frame("call"));
    }

    /// A daemon holding a call with every window closed must not spend base64
    /// and a JSON pass on every access unit of it.
    #[test]
    fn nobody_watching_means_nothing_is_serialized() {
        let hub = StateHub::new();
        assert_eq!(
            hub.publish_video(video_frame("call")),
            Delivery::Unwanted,
            "nobody took it, so nothing was serialized to give them"
        );
        // Subscribing afterwards proves the channel is empty rather than
        // holding a backlog for a reader that did not exist.
        let mut video = hub.subscribe_video();
        assert!(video.try_recv().is_err());
    }

    /// The one channel where falling behind is *correct*: the reader keeps
    /// its subscription and picks up at the newest frame, rather than being
    /// told to throw its state away and start again.
    #[tokio::test]
    async fn a_reader_that_falls_behind_on_video_skips_rather_than_resyncs() {
        let hub = StateHub::new();
        let mut video = hub.subscribe_video();

        for index in 0..(VIDEO_CAPACITY + 4) {
            let _ = hub.publish_video(video_frame(&format!("call-{index}")));
        }

        assert!(
            matches!(
                video.try_recv(),
                Err(broadcast::error::TryRecvError::Lagged(_))
            ),
            "the backlog was dropped rather than queued"
        );
        let frame: DaemonMessage = serde_json::from_str(&video.recv().await.unwrap()).unwrap();
        let DaemonMessage::CallVideo(frame) = frame else {
            panic!("expected a video frame");
        };
        assert_eq!(
            frame.call_id, "call-4",
            "the reader resumes at the oldest frame still held, not at the start"
        );
    }

    /// A pass-through frame changes nothing, so it must not consume a version:
    /// a client that dropped it would otherwise think it had missed state.
    #[tokio::test]
    async fn a_pass_through_frame_carries_no_version() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        let before = hub.snapshot().version;

        hub.signal(&DaemonMessage::ShowWindow);

        assert_eq!(hub.snapshot().version, before, "state did not move");
        let frame: DaemonMessage = serde_json::from_str(&signals.recv().await.unwrap()).unwrap();
        assert_eq!(frame, DaemonMessage::ShowWindow);
    }

    /// The two channels exist so a client that has stopped reading state can
    /// still be reached. Sharing one would drop a window request exactly
    /// while the front end was resynchronizing — and nothing would ever
    /// redeliver it, because it has no version and no snapshot holds it.
    #[tokio::test]
    async fn a_signal_reaches_a_client_that_is_not_reading_state() {
        let hub = StateHub::new();
        let mut signals = hub.subscribe_signals();
        // The state receiver exists but is never read: a client awaiting the
        // snapshot it was told to ask for.
        let _updates = hub.subscribe();

        for i in 0..(BROADCAST_CAPACITY + 10) {
            hub.apply(live(chat("a@s.whatsapp.net", i as u32, i as i64)));
        }
        hub.signal(&DaemonMessage::ShowWindow);

        let frame: DaemonMessage = serde_json::from_str(&signals.recv().await.unwrap()).unwrap();
        assert_eq!(
            frame,
            DaemonMessage::ShowWindow,
            "a state backlog did not push it out"
        );
    }

    /// A client that stalls must not grow the daemon without bound; it gets
    /// truncated and told to resync instead.
    #[tokio::test]
    async fn a_stalled_client_is_truncated_rather_than_buffered_forever() {
        let hub = StateHub::new();
        let mut rx = hub.subscribe();

        for i in 0..(BROADCAST_CAPACITY + 10) {
            hub.apply(live(chat("a@s.whatsapp.net", i as u32, i as i64)));
        }

        assert!(
            matches!(
                rx.recv().await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
            ),
            "overrun surfaces as Lagged so the server can send Resync"
        );
    }
    #[tokio::test]
    async fn mute_unmute_and_expiry_recompute_tray_without_marking_read() {
        let hub = StateHub::new();
        hub.apply(Change::live(DaemonEvent::ConnectionChanged(
            ConnectionState::Connected,
        )));
        let mut summary = chat("channel@newsletter", 7, 0);
        summary.muted_until_ms = Some(i64::MAX);
        hub.apply(Change::from_store(DaemonEvent::ChatUpdated(
            summary.clone(),
        )));
        let mut tray = hub.watch_tray();
        assert_eq!(tray.borrow_and_update().unread, 0);
        assert_eq!(hub.chat(&summary.jid).unwrap().unread, 7);
        summary.muted_until_ms = None;
        hub.apply(Change::from_store(DaemonEvent::ChatUpdated(
            summary.clone(),
        )));
        assert_eq!(tray.borrow_and_update().unread, 7);
        let until = wacore::time::now_millis() + 30;
        summary.muted_until_ms = Some(until);
        hub.apply(Change::from_store(DaemonEvent::ChatUpdated(
            summary.clone(),
        )));
        assert_eq!(tray.borrow_and_update().unread, 0);
        assert_eq!(hub.next_mute_expiry(until - 1), Some(until));
        oxidezap_platform::sleep(std::time::Duration::from_millis(40)).await;
        hub.refresh_tray();
        assert_eq!(tray.borrow_and_update().unread, 7);
        assert_eq!(hub.chat(&summary.jid).unwrap().unread, 7);
    }

    #[test]
    fn favorites_labels_and_app_state_events_update_snapshot_and_clear_on_forget() {
        let hub = StateHub::new();
        hub.apply(stored(chat("a@s.whatsapp.net", 0, 10)));
        hub.apply(stored(chat("b@s.whatsapp.net", 0, 20)));

        let label = oxidezap_core::ChatLabel {
            id: "lbl-1".into(),
            name: "VIP".into(),
            color: 3,
            predefined_id: None,
        };
        hub.apply(Change::live(DaemonEvent::LabelsUpdated {
            labels: vec![label.clone()],
        }));
        hub.apply(Change::live(DaemonEvent::FavoritesUpdated {
            jids: vec!["a@s.whatsapp.net".into()],
        }));
        hub.apply(Change::live(DaemonEvent::ChatLabelsChanged {
            chat_jid: "a@s.whatsapp.net".into(),
            label_ids: vec!["lbl-1".into()],
        }));
        hub.apply(Change::live(DaemonEvent::PinnedMessagesUpdated {
            chat_jid: "a@s.whatsapp.net".into(),
            pins: Vec::new(),
        }));
        hub.apply(Change::live(DaemonEvent::MessageStarred {
            chat_jid: "a@s.whatsapp.net".into(),
            message_id: "m1".into(),
            starred: true,
        }));

        let snap = hub.snapshot();
        assert_eq!(snap.favorites, vec!["a@s.whatsapp.net"]);
        assert_eq!(snap.labels, vec![label]);
        let a = hub.chat("a@s.whatsapp.net").unwrap();
        let b = hub.chat("b@s.whatsapp.net").unwrap();
        assert!(a.is_favorite);
        assert!(!b.is_favorite);
        assert_eq!(a.label_ids, vec!["lbl-1"]);

        // Removing from favorites clears ChatSummary::is_favorite.
        hub.apply(Change::live(DaemonEvent::FavoritesUpdated {
            jids: vec!["b@s.whatsapp.net".into()],
        }));
        assert!(!hub.chat("a@s.whatsapp.net").unwrap().is_favorite);
        assert!(hub.chat("b@s.whatsapp.net").unwrap().is_favorite);

        hub.forget_account();
        let wiped = hub.snapshot();
        assert!(wiped.favorites.is_empty());
        assert!(wiped.labels.is_empty());
    }
}
