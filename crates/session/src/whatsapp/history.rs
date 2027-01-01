//! Store rows read back as the chats a front end draws.
//!
//! The attach load, the reloader that answers store invalidations, and the
//! per-chat work both of them share with a page of the chat list: the PN/LID
//! collapse, reactions, sender names, the unread tail and the preview. They
//! are one file because every one of them is a decision about how much of the
//! store a single answer is allowed to cost — history is asked for rather than
//! pushed, a load is read in pages rather than in rows, and the debounce in
//! front of the reloader is there for bursts and not for askers.

use std::collections::HashSet;
use std::sync::Arc;

use log::warn;
use oxidezap_chat_store::{ChatEntry, ChatStore, StoreChange};
use whatsapp_rust::bot::Bot;
use whatsapp_rust::client::Client;
use whatsapp_rust::wacore_binary::jid::{Jid, JidExt, observe_str};

use oxidezap_core::{Chat, ChatMessage, UiEvent};

use super::WhatsAppClient;
use super::convert::{hydrate_my_poll_votes, poll_hydration_meta_of, stored_with_unread_tail};
use super::paging::chat_cursor;
use super::ui_queue::Sender as UiEventSender;
use crate::names::NameBook;

/// Linked devices send their own JID. Local writes use an empty sender.
/// Both must match the account identity used by the reaction picker.
pub(super) async fn reaction_sender(
    client: &Arc<Client>,
    names: &NameBook,
    sender: &Jid,
    from_me: bool,
) -> String {
    if from_me && let Some(own) = client.lid().or_else(|| client.pn()) {
        return own.to_string();
    }
    names.identity(client, sender).await.canonical_jid.clone()
}

/// What a history load has to say: the chats, whether they are the whole
/// list, and where the list continues.
///
/// The third is what makes a front end's first "load more" a page it does not
/// already have. A load has already walked the store's order to its limit, so
/// the position it stopped at costs nothing to carry; asking for it instead
/// is a hundred rows re-read, re-serialized and re-merged to learn one
/// string.
pub(super) struct LoadedHistory {
    pub(super) chats: Vec<oxidezap_core::Chat>,
    pub(super) complete: bool,
    pub(super) next: Option<String>,
}

impl LoadedHistory {
    /// The event a front end reads this as. One place, so a load cannot reach
    /// a window having quietly dropped where it ended.
    pub(super) fn into_event(self) -> UiEvent {
        UiEvent::HistoryLoaded {
            chats: self.chats,
            complete: self.complete,
            next: self.next,
        }
    }
}

/// What a debounced window of store invalidations forces a reload to cover.
///
/// The store names the chat behind every per-chat change, and a change
/// confined to one chat's rows leaves the list's membership and names
/// alone — so the window can be answered by rebuilding just those chats,
/// with every merge re-sorting them into place. Anything else in the window
/// (or a gap in it) widens the reload back to the whole list, because that
/// is the only load allowed to prune. The named chats stay alongside the
/// flag: a pin names its chat while a list-level change in the same window
/// widens the reload, and the whole-list load that results reads only the
/// first page — a chat unpinning dropped past that boundary still has to be
/// looked up by JID afterwards.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ReloadScope {
    /// A list-level change (or a gap) arrived: rebuild the display list.
    everything: bool,
    /// Chats named by per-chat changes in the window, kept even when it widens.
    chats: HashSet<String>,
    /// Rows named by per-row changes: carried by id alongside the page,
    /// because the page is only the newest rows and these may be older.
    rows: HashSet<(String, String)>,
}

impl ReloadScope {
    pub(super) fn empty() -> Self {
        Self::default()
    }

    /// Fold one invalidation in. `None` is a lagged receiver: what it dropped
    /// is unknowable, so it counts as everything.
    pub(super) fn widen(&mut self, change: Option<&StoreChange>) {
        match change {
            // Contacts too: a push name landing after the chat row must
            // refresh chats stuck on the JID placeholder, and naming is
            // resolved for the whole list at load time.
            None | Some(StoreChange::Chats | StoreChange::Contacts) => {
                self.everything = true;
            }
            Some(StoreChange::Messages { chat }) => {
                self.chats.insert(chat.to_non_ad_string());
            }
            Some(StoreChange::Message { chat, id }) => {
                self.chats.insert(chat.to_non_ad_string());
                self.rows.insert((chat.to_non_ad_string(), id.clone()));
            }
        }
    }

    /// The chats to rebuild, or `None` for the whole list.
    pub(super) fn chats(&self) -> Option<&HashSet<String>> {
        if self.everything {
            None
        } else {
            Some(&self.chats)
        }
    }

    /// Whether the window holds a list-level change: the reload rebuilds the
    /// display list rather than just the chats above.
    pub(super) fn everything(&self) -> bool {
        self.everything
    }

    /// The chats per-chat changes named, even when the window widened.
    pub(super) fn named(&self) -> &HashSet<String> {
        &self.chats
    }
}

/// Whether a whole-list reload owes the front ends a full-state catalog —
/// the favorites, the label catalog — rather than only its changes.
///
/// `last` is what this daemon last published, which says nothing about what
/// the asker holds: an explicit ask is a front end that has just attached
/// (or a fresh connection asking on its behalf), and a second window onto an
/// already-running daemon holds no catalog at all. Suppressing an unchanged
/// catalog there leaves its custom-list dropdown empty until the catalog
/// happens to change, so an ask always replays, empty included — that is
/// also what clears a stale catalog in a window that reconnects. A
/// store-driven reload keeps the dedup, initial empty included: nobody
/// attached, and everybody already holds what was last published.
pub(super) fn should_publish_catalog<T: PartialEq>(
    asked: bool,
    last: Option<&[T]>,
    current: &[T],
) -> bool {
    asked
        || match last {
            None => !current.is_empty(),
            Some(prev) => prev != current,
        }
}

impl WhatsAppClient {
    pub(super) const HISTORY_CHAT_LIMIT: i64 = 100;
    /// How many of a chat's newest messages the attach load carries.
    ///
    /// Not a timeline — a front end asks for that when it has somewhere to
    /// draw it. What stays is what this side needs to do its own job: the
    /// newest row, which the chat list draws its preview from, and the unread
    /// tail, which is the set of receipts a read owes and the second a read is
    /// bounded by. A chat nobody has an unread message in needs almost
    /// nothing; the floor is there so an ordinary same-second burst is
    /// covered rather than truncated.
    const ATTACH_FLOOR: i64 = 8;
    /// And no more than a page, however many are unread: past that the front
    /// end is asking for history anyway.
    const ATTACH_CEILING: i64 = 50;
    /// Quiet window before reloading: one history-sync chunk commits as many
    /// write batches, each emitting a change; reload once per burst.
    const RELOAD_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

    /// One task for the whole session: chat-store invalidations -> debounced
    /// load_history -> HistoryLoaded.
    ///
    /// Exits when the session does, which is `stopping` and not the store: it
    /// holds an `Arc<ChatStore>` itself, and that store owns the sender its
    /// receiver is waiting on — so "the store went away" is a thing this task
    /// makes impossible by existing. On a desktop that never showed, because
    /// dropping the runtime took the task with it; on a page nothing does.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_history_reloader(
        mut changes: tokio::sync::broadcast::Receiver<oxidezap_chat_store::StoreChange>,
        chat_store: Arc<ChatStore>,
        bot: &Bot,
        ui_tx: &UiEventSender,
        reload: Arc<tokio::sync::Notify>,
        history_budget: Arc<super::ui_queue::HistoryBudget>,
        names: Arc<NameBook>,
        mut stopping: tokio::sync::watch::Receiver<()>,
    ) {
        use tokio::sync::broadcast::error::RecvError;

        let client = bot.client();
        let ui_tx = ui_tx.clone();
        crate::exec::spawn_owned(async move {
            let mut open = true;
            let mut last_favorites: Option<Vec<String>> = None;
            let mut last_labels: Option<Vec<oxidezap_core::ChatLabel>> = None;
            while open {
                let mut scope = ReloadScope::empty();
                // Either a store change or somebody asking outright. An
                // explicit ask widens to everything, because the asker is a
                // front end that has just attached and holds nothing.
                let mut asked = false;
                tokio::select! {
                    change = changes.recv() => match change {
                        Ok(change) => scope.widen(Some(&change)),
                        Err(RecvError::Lagged(_)) => scope.widen(None),
                        Err(RecvError::Closed) => break,
                    },
                    () = reload.notified() => {
                        scope.widen(None);
                        asked = true;
                    }
                    // Without a final load: the session is going, and a
                    // reload would read a store that is about to be deleted
                    // and publish it at a front end that has already left.
                    _ = stopping.changed() => break,
                }
                // Drain the burst; a quiet window flushes the reload.
                //
                // Not entered, and broken out of, when somebody asks outright.
                // The debounce is there to fold a history sync's many
                // committed batches into one load, and the cost of folding is
                // a fifth of a second before the first query runs. A front end
                // that has just attached is holding nothing and is the one
                // caller that waits on this — and there is nothing to
                // coalesce for it, because it asked for everything.
                //
                // The ask has to be watched *here* as well as in the select
                // above, not only skipped when it happened to win it: during a
                // history sync the changes never stop arriving, so a drain
                // that waits on them alone has no quiet window to end on and
                // the asker waits out the whole sync.
                while !asked {
                    tokio::select! {
                        _ = stopping.changed() => return,
                        change = crate::exec::with_timeout(changes.recv(), Self::RELOAD_DEBOUNCE) => {
                            match change {
                                Some(Ok(change)) => scope.widen(Some(&change)),
                                Some(Err(RecvError::Lagged(_))) => scope.widen(None),
                                Some(Err(RecvError::Closed)) => {
                                    // Reload once more: these changes were committed.
                                    open = false;
                                    break;
                                }
                                // The quiet window: flush what has piled up.
                                None => break,
                            }
                        }
                        () = reload.notified() => {
                            scope.widen(None);
                            asked = true;
                        }
                    }
                }
                // An empty COMPLETE load still goes out: the UI prunes
                // against the loaded set, so deleting/archiving the last chat
                // elsewhere must clear the list here too. An empty narrowed
                // one names nothing the list shows (an archived chat, or one
                // past the window) and has nothing to say.
                let (chat_limit, message_limit) = history_budget.limits();
                match Self::load_history_for_scope(
                    &chat_store,
                    &client,
                    &scope,
                    &names,
                    chat_limit,
                    message_limit,
                )
                .await
                {
                    Ok(loaded) if loaded.chats.is_empty() && !loaded.complete => {}
                    Ok(loaded) => {
                        if ui_tx.send(loaded.into_event()).is_err() {
                            if ui_tx.is_closed() {
                                break;
                            }
                            // A full control lane re-notifies `reload` during
                            // rejection. Do not let that notification bypass
                            // the quiet window and spin on full store loads.
                            tokio::select! {
                                _ = stopping.changed() => break,
                                () = crate::exec::sleep(Self::RELOAD_DEBOUNCE) => {}
                            }
                        } else if scope.everything() {
                            if let Some(own_pn) = client.pn().map(|j| j.to_non_ad_string())
                                && let Ok(descriptors) = chat_store
                                    .avatar_descriptors_for(std::slice::from_ref(&own_pn))
                                    .await
                                && let Some(descriptor) = descriptors.into_iter().next()
                                && !descriptor.cache_key.is_empty()
                            {
                                let _ = ui_tx.send(UiEvent::AvatarReady {
                                    jid: own_pn,
                                    key: descriptor.cache_key,
                                });
                            }
                            let mut fav_set: Vec<String> =
                                chat_store.favorites().await.unwrap_or_default();
                            let mut label_catalog: Vec<oxidezap_core::ChatLabel> = chat_store
                                .all_labels()
                                .await
                                .map(|ls| ls.into_iter().map(Into::into).collect())
                                .unwrap_or_default();
                            let mut label_memberships: std::collections::HashMap<
                                String,
                                Vec<String>,
                            > = std::collections::HashMap::new();
                            if let Ok(guard) = client.labels().guard()
                                && let Ok(view) = guard.view_all().await
                            {
                                let fav_label_id = view
                                    .labels
                                    .iter()
                                    .find(|l| {
                                        l.list_type_enum()
                                            == Some(
                                                whatsapp_rust::waproto::whatsapp::sync_action_value::label_edit_action::ListType::FAVORITES,
                                            )
                                    })
                                    .map(|l| l.id.clone());
                                for label in &view.labels {
                                    if label.is_custom()
                                        && !label_catalog.iter().any(|c| c.id == label.id)
                                    {
                                        label_catalog.push(oxidezap_core::ChatLabel {
                                            id: label.id.clone(),
                                            name: label.name.clone(),
                                            color: label.color.unwrap_or(0) as u32,
                                            predefined_id: label.predefined_id,
                                        });
                                    }
                                }
                                for membership in &view.memberships {
                                    let canonical = names
                                        .identity(&client, &membership.chat_jid)
                                        .await
                                        .canonical_jid
                                        .clone();
                                    if fav_label_id.as_deref() == Some(membership.label_id.as_str())
                                    {
                                        if !fav_set.contains(&canonical) {
                                            fav_set.push(canonical.clone());
                                        }
                                    } else {
                                        let entry = label_memberships.entry(canonical).or_default();
                                        if !entry.contains(&membership.label_id) {
                                            entry.push(membership.label_id.clone());
                                        }
                                    }
                                }
                            }
                            // Recorded only once published: `last_*` is the
                            // dedup's memory of what front ends were told,
                            // and a catalog the queue refused was told to
                            // nobody, so the next reload still owes it.
                            if should_publish_catalog(asked, last_favorites.as_deref(), &fav_set)
                                && ui_tx
                                    .send(UiEvent::FavoritesUpdated {
                                        jids: fav_set.clone(),
                                    })
                                    .is_ok()
                            {
                                last_favorites = Some(fav_set);
                            }
                            if should_publish_catalog(asked, last_labels.as_deref(), &label_catalog)
                                && ui_tx
                                    .send(UiEvent::LabelsUpdated {
                                        labels: label_catalog.clone(),
                                    })
                                    .is_ok()
                            {
                                last_labels = Some(label_catalog);
                            }
                            for (chat_jid, label_ids) in label_memberships {
                                let _ = ui_tx.send(UiEvent::ChatLabelsChanged {
                                    chat_jid,
                                    label_ids,
                                });
                            }
                        }
                    }
                    Err(e) => warn!("failed to reload history after store change: {e}"),
                }
            }
        });
    }

    /// Build the UI chat list from the durable store: chats in display order,
    /// each with its most recent page of messages. Media bodies are not
    /// hydrated here (the proto is in the store; download stays on demand).
    /// The returned flag says whether this is the store's WHOLE display list;
    /// it comes from the raw entry count, since PN/LID collapsing can shrink
    /// a truncated fetch back under the limit.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) async fn load_history(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        names: &NameBook,
    ) -> Result<LoadedHistory, oxidezap_chat_store::ChatStoreError> {
        Self::load_history_scoped(chat_store, client, None, names).await
    }

    /// [`load_history`](Self::load_history), restricted to the chats `only`
    /// names when it names any.
    ///
    /// The whole-list rebuild is what every invalidation used to cost: one
    /// message page, its reactions and its sender names per chat, for all of
    /// them, and receipts alone fire it several times per sent message. A
    /// receipt or an ack moves rows inside one conversation and leaves the
    /// list's order, membership and names exactly as they were, so the load
    /// it triggers can be that conversation's.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) async fn load_history_scoped(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        only: Option<&HashSet<String>>,
        names: &NameBook,
    ) -> Result<LoadedHistory, oxidezap_chat_store::ChatStoreError> {
        Self::load_history_scoped_with_limits(
            chat_store,
            client,
            only,
            names,
            Self::HISTORY_CHAT_LIMIT as usize,
            Self::ATTACH_CEILING as usize,
        )
        .await
    }

    /// Answer one debounced window of invalidations: the whole list when it
    /// widened, plus the named chats the first page missed.
    ///
    /// One caller — the reloader above — plus the regression test that feeds
    /// it a coalesced window. A narrowed load already looks its chats up by
    /// JID past the page; a widened one did not, so a quiet chat that
    /// unpinning dropped beyond the boundary stayed pinned in every front
    /// end until unrelated traffic brought it back.
    pub(super) async fn load_history_for_scope(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        scope: &ReloadScope,
        names: &NameBook,
        chat_limit: usize,
        message_limit: usize,
    ) -> Result<LoadedHistory, oxidezap_chat_store::ChatStoreError> {
        let mut loaded = Self::load_history_scoped_with_limits(
            chat_store,
            client,
            scope.chats(),
            names,
            chat_limit,
            message_limit,
        )
        .await?;
        if scope.everything() && !scope.named().is_empty() {
            let have: HashSet<&str> = loaded.chats.iter().map(|chat| chat.jid.as_str()).collect();
            let missing: HashSet<String> = scope
                .named()
                .iter()
                .filter(|jid| !have.contains(jid.as_str()))
                .cloned()
                .collect();
            if !missing.is_empty() {
                match Self::load_history_scoped_with_limits(
                    chat_store,
                    client,
                    Some(&missing),
                    names,
                    chat_limit,
                    message_limit,
                )
                .await
                {
                    Ok(extra) => loaded.chats.extend(extra.chats),
                    Err(e) => {
                        warn!("failed to reload named chats after a coalesced invalidation: {e}")
                    }
                }
            }
        }
        // Rows the store named individually ride along even when the page
        // above stopped short of them: a scheduled outcome lands on a row
        // drawn weeks ago, and a front end still holding that bubble has
        // no other way to learn it failed, revealed, or was cancelled.
        // A named chat the page excluded — an archived conversation the
        // scoped load must not restore to the inbox — still owes its
        // row: hydrate its entry with no page, archived flag and all, so
        // the row reaches the open conversation without unarchiving it.
        {
            let mut missing: Vec<ChatEntry> = Vec::new();
            for (chat, _) in &scope.rows {
                let Ok(parsed) = chat.parse::<Jid>() else {
                    continue;
                };
                let canonical = names.identity(client, &parsed).await.canonical_jid.clone();
                if loaded.chats.iter().any(|c| c.jid == canonical)
                    || missing
                        .iter()
                        .any(|e| e.jid.to_non_ad_string() == parsed.to_non_ad_string())
                {
                    continue;
                }
                match chat_store.chat(&parsed).await {
                    Ok(Some(entry)) => missing.push(entry),
                    Ok(None) => {}
                    Err(e) => warn!("failed to look up named row's chat: {e}"),
                }
            }
            if !missing.is_empty() {
                match Self::hydrate_entries(chat_store, client, names, missing, |_| 0).await {
                    Ok(extra) => loaded.chats.extend(extra),
                    Err(e) => warn!("failed to hydrate named rows' chats: {e}"),
                }
            }
        }
        for (chat, id) in &scope.rows {
            let Ok(parsed) = chat.parse::<Jid>() else {
                continue;
            };
            let canonical = names.identity(client, &parsed).await.canonical_jid.clone();
            let Some(target) = loaded.chats.iter_mut().find(|c| c.jid == canonical) else {
                continue;
            };
            if target.messages.iter().any(|m| &m.id == id) {
                continue;
            }
            match chat_store.message(&parsed, id).await {
                Ok(Some(row)) => {
                    if let Some(mut message) = stored_with_unread_tail(vec![row], 0).pop() {
                        // The same sender canonicalization page hydration
                        // applies, or a group row's author would not match
                        // the loaded bubble it is meant to update.
                        if target.is_group || target.is_status {
                            Self::hydrate_sender_names(
                                chat_store,
                                client,
                                std::slice::from_mut(&mut message),
                                names,
                                true,
                            )
                            .await;
                        }
                        // In timestamp order, never appended: the last
                        // row is what previews are read from.
                        let at = target.messages.partition_point(|m| {
                            (m.timestamp, m.id.as_str()) < (message.timestamp, message.id.as_str())
                        });
                        target.messages.insert(at, message);
                    }
                }
                Ok(None) => {}
                Err(e) => warn!("failed to reload named row {id}: {e}"),
            }
        }
        Ok(loaded)
    }

    pub(super) async fn load_history_scoped_with_limits(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        only: Option<&HashSet<String>>,
        names: &NameBook,
        chat_limit: usize,
        message_limit: usize,
    ) -> Result<LoadedHistory, oxidezap_chat_store::ChatStoreError> {
        Self::load_history_scoped_with_limits_impl(
            chat_store,
            client,
            only,
            names,
            chat_limit,
            message_limit,
        )
        .await
    }

    pub(super) async fn load_history_before_connection(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        names: &NameBook,
        chat_limit: usize,
        message_limit: usize,
    ) -> Result<LoadedHistory, oxidezap_chat_store::ChatStoreError> {
        Self::load_history_scoped_with_limits_impl(
            chat_store,
            client,
            None,
            names,
            chat_limit,
            message_limit,
        )
        .await
    }

    async fn load_history_scoped_with_limits_impl(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        only: Option<&HashSet<String>>,
        names: &NameBook,
        chat_limit: usize,
        message_limit: usize,
    ) -> Result<LoadedHistory, oxidezap_chat_store::ChatStoreError> {
        // A whole-list load is the pass that re-reads the address book, so it
        // is the one that drops what the book remembers: a contact renamed on
        // the phone appears under its new name without a restart, and the
        // scoped loads in between — which run per receipt — still pay nothing.
        if only.is_none() {
            names.forget();
        }
        let chat_limit = chat_limit.max(1).min(Self::HISTORY_CHAT_LIMIT as usize) as i64;
        let mut entries = chat_store.chats(false, chat_limit).await?;
        // A narrowed load says nothing about the chats it left out, so it is
        // never the whole display list and must never drive the UI's prune.
        let complete = only.is_none() && (entries.len() as i64) < chat_limit;
        // Where this load stopped, so the front end's first "load more" is a
        // page it does not have rather than the page it was just handed. Taken
        // from the raw entries, before the alias filter below and before the
        // PN/LID collapse: a cursor is a position in the store's own order,
        // and both of those change what the list looks like without moving
        // that position. A complete load has nothing after it, and a narrowed
        // one is not a position in the list at all.
        let next = (only.is_none() && !complete)
            .then(|| entries.last().map(chat_cursor))
            .flatten();
        if let Some(only) = only {
            let wanted = Self::alias_closure(client, &entries, only, names).await;
            entries.retain(|entry| wanted.contains(&entry.jid.to_non_ad_string()));
            // The page above is the hundred most recently active chats, and a
            // narrowed load is about the chats somebody named — which is not
            // the same set. A chat that has fallen past that window would be
            // filtered down to nothing here, and a load with nothing in it
            // publishes nothing: the invalidation that asked for it would be
            // silently spent, leaving every front end on rows that changed.
            // Asked for by name instead, and only for what the page missed.
            let found: HashSet<String> = entries
                .iter()
                .map(|entry| entry.jid.to_non_ad_string())
                .collect();
            for jid in only.iter().filter(|jid| !found.contains(*jid)) {
                let Ok(parsed) = jid.parse::<Jid>() else {
                    continue;
                };
                match chat_store.chat(&parsed).await {
                    // A pin on an archived chat must not resurrect it in the
                    // main list: the page above excludes archived rows. The
                    // explicit include-archived request hydrates these rows;
                    // an ordinary scoped reload must keep the same boundary.
                    Ok(Some(entry)) if entry.archived => {}
                    Ok(Some(entry)) => entries.push(entry),
                    // No row: the chat is live-only, or gone. Either way this
                    // load has nothing to say about it, which is what a
                    // narrowed load is allowed to be.
                    Ok(None) => {}
                    Err(e) => warn!(
                        "failed to look up {} for a scoped load: {e}",
                        observe_str(jid)
                    ),
                }
            }
        }
        // The other half of every row this load carries. A PN/LID pair is one
        // conversation and the collapse below is what makes its unread count
        // the pair's sum — but only over the rows it is given, and the window
        // above ends wherever the store's order puts it. Half a pair alone is
        // a chat with half the pair's unread count, and now that a front end
        // continues *past* this window rather than re-fetching it, nothing
        // else would go back for the other half. The cursor is already taken
        // from the raw boundary, so this cannot move where the list continues.
        let entries = if only.is_none() {
            Self::with_alias_rows(chat_store, client, names, entries).await
        } else {
            // A narrowed load has its own closure, which starts from the
            // chats somebody named rather than from a page.
            entries
        };
        let mut chats = Self::hydrate_entries(chat_store, client, names, entries, |entry| {
            Self::attach_page_with_ceiling(entry, message_limit as i64)
        })
        .await?;
        // Local, and always: a durable descriptor is what lets a restart draw
        // the picture it had before the network came up. The *network* lookup
        // is the resolver's job and is never started from here.
        Self::attach_avatar_descriptors(chat_store, &mut chats).await;
        Ok(LoadedHistory {
            chats,
            complete,
            next,
        })
    }

    /// Give each chat the picture a durable descriptor says it is showing.
    ///
    /// Local, and keyed by the chats this load actually carries rather than
    /// the whole account: a scoped reload is a receipt or an ack about one
    /// conversation, and reading every descriptor to look up one row is a full
    /// scan per acknowledgement. What it buys is the cold start that draws the
    /// avatar it had before the process restarted, without waiting for the
    /// network. A chat with no descriptor is left blank rather than cleared,
    /// because this load is not an answer about pictures.
    pub(super) async fn attach_avatar_descriptors(
        chat_store: &Arc<ChatStore>,
        chats: &mut [oxidezap_core::Chat],
    ) {
        if chats.is_empty() {
            return;
        }
        let jids: Vec<String> = chats.iter().map(|chat| chat.jid.clone()).collect();
        let Ok(descriptors) = chat_store.avatar_descriptors_for(&jids).await else {
            // The read failed; the chats are still drawn, just without the
            // pictures a later refresh will supply.
            return;
        };
        let by_jid: std::collections::HashMap<String, oxidezap_chat_store::AvatarDescriptor> =
            descriptors
                .into_iter()
                .map(|descriptor| (descriptor.jid.to_string(), descriptor))
                .collect();
        for chat in chats.iter_mut() {
            let Some(descriptor) = by_jid.get(&chat.jid) else {
                continue;
            };
            chat.avatar_picture_id = Some(descriptor.picture_id.clone());
            chat.avatar_cache_key = Some(descriptor.cache_key.clone());
            // `loaded` says the picture is *known*, not that its bytes are
            // still on disk. A reader that misses the cache asks the daemon
            // to fetch it, which is the refresh the descriptor describes.
            chat.avatar_loaded = true;
        }
    }

    /// Turn store rows into the chats a front end draws.
    ///
    /// The shared half of every read that produces chats: one page per chat
    /// in one read, the PN/LID collapse, reactions, sender names, the unread
    /// tail and the preview. `page_for` says how many messages each chat's
    /// page carries, because the two callers want different amounts — an
    /// attach carries what this side needs of a chat, a list page carries the
    /// row and nothing else.
    pub(super) async fn hydrate_entries(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        names: &NameBook,
        entries: Vec<ChatEntry>,
        page_for: impl Fn(&ChatEntry) -> i64,
    ) -> Result<Vec<oxidezap_core::Chat>, oxidezap_chat_store::ChatStoreError> {
        // Every chat's page in one read, before the loop that needs them: the
        // per-chat call is a permit, a blocking task and a transaction each,
        // and an attaching front end asks for a hundred of them at once.
        // Sized per chat by what this side needs of it — see `attach_page`.
        let mut pages = chat_store
            .pages(
                entries
                    .iter()
                    .map(|entry| (entry.jid.clone(), page_for(entry)))
                    .collect(),
            )
            .await?;
        let mut chats: Vec<oxidezap_core::Chat> = Vec::with_capacity(entries.len());
        // Updates whose stored ack says they were watched here. Gathered from
        // the rows as they are read and applied once at the end; see the call
        // to `apply_status_views` below for why it cannot be done in place.
        let mut status_views: HashSet<String> = HashSet::new();
        for entry in entries {
            // Same PN->LID mapping live events go through, or the restored
            // chat and the next live message split into two conversations.
            // A PN/LID pair of stored rows collapses into one chat: the most
            // recently active row (entries arrive in display order) keeps the
            // metadata, the older row's messages merge in.
            let identity = names.identity(client, &entry.jid).await;
            let (name, name_priority) = names
                .resolve(chat_store, &entry.jid, entry.name.as_deref(), &identity)
                .await;
            let jid_str = identity.canonical_jid.clone();
            if let Some(existing) = chats.iter_mut().find(|c| c.jid == jid_str) {
                let mut page = pages.remove(&entry.jid.to_string()).unwrap_or_default();
                page.reverse();
                if existing.is_status {
                    status_views.extend(watched_ids(&page));
                }
                let mention_lists = crate::mentions::mention_lists_of(&page);
                let quoted_lists = crate::mentions::quoted_mention_lists_of(&page);
                let poll_meta = poll_hydration_meta_of(&page);
                let mut msgs: Vec<ChatMessage> =
                    stored_with_unread_tail(page, entry.unread_count.max(0) as u32);
                if entry.jid.is_newsletter() {
                    msgs.retain(|m| {
                        !(m.channel_server_id.is_none()
                            && m.is_from_me
                            && m.status == oxidezap_core::MessageStatus::Pending)
                    });
                }
                hydrate_my_poll_votes(client, chat_store, &entry.jid, &poll_meta, &mut msgs).await;
                crate::mentions::hydrate_mention_lists(client, names, &mention_lists, &mut msgs)
                    .await;
                crate::mentions::hydrate_quoted_mention_lists(
                    client,
                    names,
                    &quoted_lists,
                    &mut msgs,
                )
                .await;
                Self::hydrate_reactions(chat_store, client, names, &entry.jid, &mut msgs).await;
                Self::hydrate_quoted_authors(client, names, &mut msgs).await;
                // Groups *and* the status broadcast: both carry rows written
                // by many people, and a hydrated row has no push name on it.
                if existing.is_group || existing.is_status {
                    Self::hydrate_sender_names(chat_store, client, &mut msgs, names, true).await;
                }
                // Each alias still needs its unread tail marked for receipts,
                // but PN/LID counters describe the same logical chat.
                merge_alias_history_messages(existing, msgs, entry.unread_count.max(0) as u32);
                // A page is assigned rather than added a row at a time, so
                // the naming `add_message` does per row has to be run over it.
                existing.name_quoted_authors();
                existing.manually_unread |= entry.unread_count < 0;
                // One conversation, two stored rows: pinned on either half
                // pins the chat, and the later pin time is the one the list
                // sorts by.
                if entry.pinned_at > existing.pinned_at {
                    existing.pinned_at = entry.pinned_at;
                }
                if entry.muted_until > existing.muted_until {
                    existing.muted_until = entry.muted_until;
                }
                // An active alias keeps the logical conversation active,
                // regardless of which PN/LID row leads display order.
                existing.archived &= entry.archived;
                existing.is_saved_contact |= entry.is_saved_contact;
                existing.is_favorite |= entry.is_favorite;
                for label_id in &entry.label_ids {
                    if !existing.label_ids.contains(label_id) {
                        existing.label_ids.push(label_id.clone());
                    }
                }
                if existing.ephemeral_expiration.is_none() {
                    existing.ephemeral_expiration = entry.ephemeral_expiration;
                }
                if !entry.pinned_messages.is_empty() {
                    for pin in &entry.pinned_messages {
                        let mut normalized = pin.clone();
                        normalized.chat_jid = existing.jid.clone();
                        if let Some(pos) = existing
                            .pinned_messages
                            .iter()
                            .position(|p| p.message_id == normalized.message_id)
                        {
                            if normalized.pinned_at_ms > existing.pinned_messages[pos].pinned_at_ms
                            {
                                existing.pinned_messages[pos] = normalized;
                            }
                        } else {
                            existing.pinned_messages.push(normalized);
                        }
                    }
                    existing
                        .pinned_messages
                        .sort_by_key(|a| std::cmp::Reverse(a.pinned_at_ms));
                }
                if entry.group_hierarchy.is_some() {
                    existing.group_hierarchy = entry.group_hierarchy.clone();
                }
                if entry.channel_info.is_some() {
                    existing.channel_info = entry.channel_info.clone();
                }
                existing.set_name_if_better(name, name_priority);
                continue;
            }
            // Store-originated: the HistoryLoaded prune may drop it when a
            // later complete load no longer returns it.
            let mut chat = oxidezap_core::Chat::from_store(jid_str.clone(), name, name_priority);
            chat.pinned_at = entry.pinned_at;
            chat.muted_until = entry.muted_until;
            chat.archived = entry.archived;
            chat.is_saved_contact = entry.is_saved_contact;
            chat.is_favorite = entry.is_favorite;
            chat.label_ids = entry.label_ids.clone();
            chat.ephemeral_expiration = entry.ephemeral_expiration;
            chat.pinned_messages = entry
                .pinned_messages
                .iter()
                .map(|pin| {
                    let mut normalized = pin.clone();
                    normalized.chat_jid = jid_str.clone();
                    normalized
                })
                .collect();
            chat.group_hierarchy = entry.group_hierarchy.clone();
            chat.channel_info = entry.channel_info.clone();
            chat.unread_count = entry.unread_count.max(0) as u32;
            // -1 = manually marked unread (WA Web convention); .max(0) above
            // must not silently eat the flag.
            chat.manually_unread = entry.unread_count < 0;
            chat.last_message_time = entry.last_message_at;

            let mut page = pages.remove(&entry.jid.to_string()).unwrap_or_default();
            page.reverse(); // store returns newest-first; the UI renders oldest-first
            if chat.is_status {
                status_views.extend(watched_ids(&page));
            }
            let mention_lists = crate::mentions::mention_lists_of(&page);
            let quoted_lists = crate::mentions::quoted_mention_lists_of(&page);
            let poll_meta = poll_hydration_meta_of(&page);
            chat.messages = stored_with_unread_tail(page, chat.unread_count);
            if entry.jid.is_newsletter() {
                chat.messages.retain(|m| {
                    !(m.channel_server_id.is_none()
                        && m.is_from_me
                        && m.status == oxidezap_core::MessageStatus::Pending)
                });
            }
            hydrate_my_poll_votes(
                client,
                chat_store,
                &entry.jid,
                &poll_meta,
                &mut chat.messages,
            )
            .await;
            crate::mentions::hydrate_mention_lists(
                client,
                names,
                &mention_lists,
                &mut chat.messages,
            )
            .await;
            crate::mentions::hydrate_quoted_mention_lists(
                client,
                names,
                &quoted_lists,
                &mut chat.messages,
            )
            .await;
            Self::hydrate_reactions(chat_store, client, names, &entry.jid, &mut chat.messages)
                .await;
            Self::hydrate_quoted_authors(client, names, &mut chat.messages).await;
            if chat.is_group || chat.is_status {
                Self::hydrate_sender_names(chat_store, client, &mut chat.messages, names, true)
                    .await;
            }
            // After the sender names, because the best answer for "who wrote
            // the message this is replying to" is usually the reply's own
            // neighbour, and it has only just been named.
            chat.name_quoted_authors();
            chat.ephemeral_expiration = entry.ephemeral_expiration;
            chat.preview_kind = chat.messages.last().and_then(ChatMessage::preview_kind);
            chat.last_message = if entry.jid.is_newsletter() {
                history_preview(None, chat.messages.last())
            } else if entry
                .last_message_kind
                .as_ref()
                .is_some_and(|k| k.as_str() == "reaction")
                && entry.last_message_preview.is_some()
            {
                chat.preview_kind = Some(oxidezap_core::PreviewKind::Reaction);
                entry.last_message_preview.clone()
            } else {
                history_preview(entry.last_message_preview.clone(), chat.messages.last())
            };
            chats.push(chat);
        }
        // The views come off the rows that were just read, not from a second
        // query: a watched update is one whose stored ack reached `Read`.
        // Applied in one pass at the end rather than inside the branches
        // above, because the alias merge re-marks rows unread from the chat
        // it merges into and would undo a fix applied before it.
        apply_status_views(&mut chats, &status_views);
        let since_ms = whatsapp_rust::wacore::time::now_millis().saturating_sub(86_400_000);
        if let Ok(status_counts) = chat_store.active_status_counts(since_ms).await {
            for chat in &mut chats {
                if let Some(&count) = status_counts.get(&chat.jid) {
                    chat.status_count = count;
                }
            }
        }
        Ok(chats)
    }

    /// A page of chats, with each row's other half beside it.
    ///
    /// A PN/LID pair is one conversation and `hydrate_entries` is what
    /// collapses it — but only over the rows it is given, and a page boundary
    /// falls wherever the store's order puts it. Half a pair alone hydrates
    /// into a chat carrying half the pair's unread count, which the window
    /// merges over the whole one it already had.
    ///
    /// Both halves are pulled in, from whichever half the page holds, so the
    /// answer is the same collapsed chat either way: a page that lands after
    /// one that already carried this person repeats it rather than reducing
    /// it. Costs one read per row that has an alias the page does not.
    pub(super) async fn with_alias_rows(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        names: &NameBook,
        entries: Vec<ChatEntry>,
    ) -> Vec<ChatEntry> {
        let mut have: HashSet<String> = entries.iter().map(|e| e.jid.to_string()).collect();
        let mut wanted: Vec<Jid> = Vec::new();
        for entry in &entries {
            let identity = names.identity(client, &entry.jid).await;
            for alias in &identity.contact_jids {
                // `have` is what this page holds plus what has already been
                // asked for, so a pair whose halves are both on the page
                // costs nothing and neither half is asked for twice.
                if have.insert(alias.to_string()) {
                    wanted.push(alias.clone());
                }
            }
        }
        let mut entries = entries;
        if !wanted.is_empty() {
            // One read for the page, not one per alias: most people have a
            // single row, and finding that out a hundred times over is a
            // hundred permits and transactions spent on nothing.
            match chat_store.chats_by_jids(wanted).await {
                Ok(rows) => entries.extend(rows),
                Err(e) => log::warn!("could not read the aliases of a page of chats: {e}"),
            }
        }
        // Display order again, because that is what decides which half of a
        // pair keeps the metadata — the rows appended above are behind the
        // page's own until they are put back in it.
        entries.sort_by(|a, b| {
            let key = |e: &ChatEntry| {
                (
                    e.pinned_at.map(|t| t.timestamp_millis()),
                    e.last_message_at.map(|t| t.timestamp_millis()),
                )
            };
            key(b)
                .cmp(&key(a))
                .then_with(|| b.jid.to_string().cmp(&a.jid.to_string()))
        });
        entries
    }

    /// How many of one chat's newest messages the attach load carries.
    ///
    /// The unread tail, because those are the receipts a read owes and the
    /// second it is bounded by, with a floor that covers a same-second burst
    /// and the newest row the list previews from. The status broadcast is the
    /// exception: its feed *is* those rows — there is no conversation to open
    /// that would ask for more — so it keeps a whole page.
    pub(super) fn attach_page(entry: &ChatEntry) -> i64 {
        Self::attach_page_with_ceiling(entry, Self::ATTACH_CEILING)
    }

    fn attach_page_with_ceiling(entry: &ChatEntry, ceiling: i64) -> i64 {
        if is_status_broadcast(entry) {
            return Self::MESSAGE_PAGE.min(ceiling.max(1));
        }
        i64::from(entry.unread_count.max(0)).clamp(Self::ATTACH_FLOOR.min(ceiling), ceiling.max(1))
    }

    /// Every storage key the invalidated chats are held under.
    ///
    /// A PN/LID pair collapses into one chat on load, and the collapse is what
    /// makes its unread counter the pair's sum: rebuilding one half alone
    /// would not be a smaller answer but a wrong one. The expansion runs off
    /// the entries the invalidated keys match, so it costs a mapping lookup
    /// per named chat rather than one per chat in the list.
    async fn alias_closure(
        client: &Arc<Client>,
        entries: &[ChatEntry],
        only: &HashSet<String>,
        names: &NameBook,
    ) -> HashSet<String> {
        let mut wanted = only.clone();
        for entry in entries {
            if !only.contains(&entry.jid.to_non_ad_string()) {
                continue;
            }
            let identity = names.identity(client, &entry.jid).await;
            wanted.insert(identity.canonical_jid.clone());
            wanted.extend(identity.contact_jids.iter().map(Jid::to_string));
        }
        wanted
    }

    /// Restore reactions for a page with one store query. A sticker's CDN
    /// reference travels with the row so that history hydration stays offline.
    pub(super) async fn hydrate_reactions(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        names: &NameBook,
        chat_jid: &Jid,
        msgs: &mut [ChatMessage],
    ) {
        // One query for the page. A message with no reactions is the common
        // case by a wide margin, and asking per message spent a pooled read on
        // each of them.
        let ids: Vec<String> = msgs.iter().map(|msg| msg.id.clone()).collect();
        let mut by_message = match chat_store.reactions_for(chat_jid, ids).await {
            Ok(found) => found,
            Err(e) => {
                warn!(
                    "failed to hydrate reactions for {}: {e}",
                    observe_str(&chat_jid.to_string())
                );
                return;
            }
        };
        for msg in msgs.iter_mut() {
            let Some(entries) = by_message.get_mut(&msg.id) else {
                continue;
            };
            // The store keeps one row per sender, and the live path publishes
            // reactors under their canonical JID — so a row stored under one
            // alias has to be read back under the same name, or a later
            // replacement or removal cannot find it and the two aliases stand
            // as two people. Coalesced here as well as renamed: two rows *are*
            // two rows in the table, and the answer is the same one the live
            // path gives, which is that the newest wins. Rows arrive oldest
            // first, so the last write is it.
            //
            // A linear scan rather than a map: a message has a handful of
            // reactors, and keeping the order they were stored in is what
            // makes a reloaded row draw them the way the live one did.
            let mut latest: Vec<(String, oxidezap_chat_store::ReactionEntry)> = Vec::new();
            for entry in entries.extract_if(.., |entry| {
                msg.accepts_reaction(entry.target_author.as_deref())
            }) {
                let canonical = if let Some(n) = entry.count {
                    format!("count:{n}:{}", entry.emoji)
                } else {
                    reaction_sender(
                        client,
                        names,
                        &entry.sender_jid,
                        entry.sender_jid.user.is_empty(),
                    )
                    .await
                };
                match latest.iter_mut().find(|(jid, _)| *jid == canonical) {
                    Some((_, previous)) => *previous = entry,
                    None => latest.push((canonical, entry)),
                }
            }
            // Through `add_reaction` rather than into the map, because the
            // bounds on a message's reactions live there: writing the rows
            // straight in restored every stored reactor, so a message the
            // live path had capped came back over the cap after a reload —
            // and drew a different set from the copy beside it.
            for (sender, entry) in latest {
                if let Some(download) = entry
                    .sticker_proto
                    .as_deref()
                    .and_then(|bytes| whatsapp_rust::waproto::codec::message_decode(bytes).ok())
                    .and_then(|message| {
                        super::media::downloadable_of(
                            message.sticker_message.as_option()?,
                            "image/webp",
                            None,
                        )
                    })
                {
                    let key = format!(
                        "sticker:{}",
                        oxidezap_core::base64::encode(download.content_hash())
                    );
                    msg.add_reaction(key.clone(), sender);
                    if msg.reactions.contains_key(&key) {
                        msg.reaction_stickers.entry(key).or_insert_with(|| {
                            oxidezap_core::ReactionSticker {
                                download,
                                thumbnail: entry.emoji.strip_prefix("webp:").map(str::to_owned),
                            }
                        });
                    }
                } else {
                    msg.add_reaction(entry.emoji, sender);
                }
            }
        }
    }

    /// File a quote's author under the identity their own bubbles are filed
    /// under, and name them from the same book those bubbles are named from.
    ///
    /// Every other sender field on a message goes through
    /// `identity.canonical_jid`; the one on a quote came straight off the
    /// envelope, which is a phone number where the chat is keyed by a LID and
    /// carries the sending device's suffix besides. `Chat::quoted_author`
    /// looks a participant up by exact string, so the bar above a reply read
    /// "Unknown contact" — or a bare number — over bubbles from the same
    /// person, named from the address book, an inch above it.
    ///
    /// Canonical is not enough on its own: the participant map only holds
    /// whoever has a row on the loaded page, so a reply to a message that
    /// scrolled past — or was never loaded — still had nobody to be named by,
    /// while the address book knew them all along. That book is what names a
    /// bubble, so it is what names the bar above one.
    ///
    /// Whoever this account is stays unnamed here on purpose:
    /// `Chat::quoted_author` calls them "You", which is the better answer and
    /// the one a reader expects over their own message.
    pub(super) async fn hydrate_quoted_authors(
        client: &Arc<Client>,
        names: &NameBook,
        msgs: &mut [ChatMessage],
    ) {
        let me = own_jids(client);
        for msg in msgs.iter_mut() {
            let Some(quoted) = msg.quoted.as_mut() else {
                continue;
            };
            let Ok(jid) = quoted.sender.parse::<Jid>() else {
                continue;
            };
            let identity = names.identity(client, &jid).await;
            quoted.sender.clone_from(&identity.canonical_jid);
            if quoted.sender_name.is_empty()
                && !me.iter().any(|own| *own == identity.canonical_jid)
                && let Some(name) = names.known(client, &jid, None).await
            {
                quoted.sender_name = name;
            }
        }
    }

    /// Group bubbles label their sender, but a hydrated row carries no push
    /// name; the book answers from the same order the live path uses, so a
    /// reloaded bubble and the one that arrived a moment ago agree.
    ///
    /// A group page names the same handful of people over and over and the
    /// book memoizes per JID, so a page costs one lookup per unique sender
    /// rather than one per row.
    pub(super) async fn hydrate_sender_names(
        chat_store: &Arc<ChatStore>,
        client: &Arc<Client>,
        msgs: &mut [ChatMessage],
        names: &NameBook,
        canonicalize_sender: bool,
    ) {
        for msg in msgs.iter_mut() {
            if let Some(oxidezap_core::SystemNotice::GroupMembership(event)) = &mut msg.system {
                super::membership::resolve(client, names, chat_store, event).await;
                msg.content = event.summary();
                continue;
            }
            if msg.is_from_me || (!canonicalize_sender && msg.sender_name.is_some()) {
                continue;
            }
            let Ok(jid) = msg.sender.parse::<Jid>() else {
                continue;
            };
            let identity = names.identity(client, &jid).await;
            if canonicalize_sender {
                msg.sender.clone_from(&identity.canonical_jid);
            }
            if msg.sender_name.is_some() {
                continue;
            }
            // The same answer the live path gives, and for the same reason a
            // number is not one: this field only ever gains a value, because
            // `Chat::update_participant` fills blanks. A row stamped with a
            // phone number could never be renamed by the push name that
            // arrives a second later, and the same person would read as a
            // number on their reloaded bubbles and by name on their new ones.
            // Drawing a number where nothing is known is the *renderer's* job.
            msg.sender_name = names.named(chat_store, &jid, None, &identity).await;
        }
    }
}

/// Both addresses this account answers to, as they are written on a row.
///
/// A device that has paired but never synced has neither, which is the same
/// as not recognising itself — and a message of one's own is labelled from
/// its own `is_from_me` rather than from this, so nothing depends on it.
pub(super) fn own_jids(client: &Arc<Client>) -> Vec<String> {
    let device = client.persistence_manager().get_device_snapshot();
    [device.pn.as_ref(), device.lid.as_ref()]
        .into_iter()
        .flatten()
        .map(|jid| jid.to_non_ad_string())
        .collect()
}

/// The one chat nobody opens as a conversation.
fn is_status_broadcast(entry: &ChatEntry) -> bool {
    entry.jid.to_non_ad_string() == oxidezap_core::STATUS_BROADCAST_JID
}

pub(super) fn merge_alias_history_messages(
    chat: &mut Chat,
    mut messages: Vec<ChatMessage>,
    alias_unread: u32,
) {
    // Alias rows may be disjoint or repeated; only loaded message IDs prove
    // that two unread counters overlap.
    let existing_unread_ids: HashSet<String> = chat
        .messages
        .iter()
        .filter(|message| message.is_unread_incoming())
        .map(|message| message.id.clone())
        .collect();
    let duplicate_unread = messages
        .iter()
        .filter(|message| message.is_unread_incoming() && existing_unread_ids.contains(&message.id))
        .count() as u32;

    for message in &mut messages {
        if !message.is_from_me
            && !message.revoked
            && message.system.is_none()
            && existing_unread_ids.contains(&message.id)
        {
            message.is_read = false;
        }
    }
    for message in messages {
        chat.insert_history_message(message);
    }

    let visible_unread = chat
        .messages
        .iter()
        .filter(|message| message.is_unread_incoming())
        .count() as u32;
    chat.unread_count = chat
        .unread_count
        .saturating_add(alias_unread)
        .saturating_sub(duplicate_unread)
        .max(visible_unread);
}

/// The updates in `page` whose stored ack says they were watched here.
///
/// `Read` on an incoming row means exactly that and nothing else: the column
/// is written once at insert as `Delivered`, peer receipts only advance our
/// own messages, and a redelivery refreshes content without touching it. The
/// same field WhatsApp Web moves to `ACK.READ` when a status is viewed.
fn watched_ids(page: &[oxidezap_chat_store::StoredMessage]) -> impl Iterator<Item = String> + '_ {
    page.iter()
        .filter(|stored| {
            !stored.from_me
                && matches!(
                    stored.status,
                    oxidezap_chat_store::MessageStatus::Read
                        | oxidezap_chat_store::MessageStatus::Played
                )
        })
        .map(|stored| stored.id.clone())
}

/// Mark the watched updates read, in the broadcast and nowhere else.
///
/// Our own updates are left alone: they are never unseen to begin with, and a
/// row from us carries the peer-read ticks in `is_read`, which a local view has
/// no business setting.
pub(super) fn apply_status_views(chats: &mut [oxidezap_core::Chat], watched: &HashSet<String>) {
    if watched.is_empty() {
        return;
    }
    for chat in chats.iter_mut().filter(|chat| chat.is_status) {
        for message in &mut chat.messages {
            if !message.is_from_me && watched.contains(&message.id) {
                message.is_read = true;
            }
        }
    }
}

/// The chat-list preview for a hydrated chat.
///
/// The store's `last_message_preview` is the newest message's TEXT, and plenty
/// of messages have none: a photo or a voice note without a caption, a revoked
/// message whose content was tombstoned. The bubble still has a label — the
/// same one the live path puts in the list — so it answers where the column
/// cannot, and a chat that plainly has messages stops rendering as "No
/// messages".
///
/// The newest row answers first for a second reason: its text went through
/// the same naming the live path applies — `@`-mentions rewritten to names —
/// while the column holds the wire's verbatim digits.
fn history_preview(stored: Option<String>, newest: Option<&ChatMessage>) -> Option<String> {
    newest.map(ChatMessage::preview_text).or(stored)
}
