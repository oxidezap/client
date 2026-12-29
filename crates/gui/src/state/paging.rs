//! History, asked for rather than pushed.

use std::collections::{HashMap, HashSet};

use gpui::{App, Context};
use log::{debug, error};
use oxidezap_core::{Chat, ChatMessage};
use oxidezap_ipc::PageCursor;
use wacore_binary::jid::observe_str;

use super::{ChannelPage, WhatsAppApp};

/// How close to the end of the drawn rows is close enough to ask for more.
pub const LOOKAHEAD_ROWS: usize = 8;

/// Where a paged list continues, and whether it is asking.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Paging {
    #[default]
    Unasked,
    Loading {
        generation: u64,
        from: Option<PageCursor>,
    },
    More(PageCursor),
    Done {
        from: Option<PageCursor>,
    },
    Stalled {
        from: PageCursor,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatPageArrival {
    Ignored,
    Applied,
    Restarted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NotificationPagePlan {
    pub(super) active: Option<Option<PageCursor>>,
    pub(super) archived: Option<Option<PageCursor>>,
    pub(super) active_done: bool,
    pub(super) archived_done: bool,
}

impl NotificationPagePlan {
    pub(super) fn done(&self) -> bool {
        self.active_done && self.archived_done
    }
}

impl Paging {
    fn to_ask(&self) -> Option<Option<PageCursor>> {
        match self {
            Self::Unasked => Some(None),
            Self::More(cursor) => Some(Some(cursor.clone())),
            Self::Loading { .. } | Self::Done { .. } | Self::Stalled { .. } => None,
        }
    }

    fn arrived(from: Option<PageCursor>, next: Option<PageCursor>) -> Self {
        next.map_or(Self::Done { from }, Self::More)
    }

    fn reopened(&self) -> Self {
        match self {
            Self::Done { from: Some(cursor) } => Self::More(cursor.clone()),
            Self::Done { from: None } => Self::Unasked,
            Self::Stalled { from } => Self::More(from.clone()),
            unsettled => unsettled.clone(),
        }
    }

    fn lost(&self) -> Self {
        match self {
            Self::Loading {
                from: Some(cursor), ..
            } => Self::More(cursor.clone()),
            Self::Loading { from: None, .. } => Self::Unasked,
            settled => settled.clone(),
        }
    }
}

/// Where both paged lists stand, and nothing else.
pub struct Pages {
    timelines: TimelinePages,
    timeline_generation: u64,
    chats: Paging,
    archived_chats: Paging,
    restart_archived_after_load: bool,
    status_page_failed: bool,
    status_confirmed_in_flight: HashSet<String>,
}

impl Pages {
    pub fn new() -> Self {
        Self {
            timelines: TimelinePages::new(),
            timeline_generation: 0,
            chats: Paging::default(),
            archived_chats: Paging::default(),
            restart_archived_after_load: false,
            status_page_failed: false,
            status_confirmed_in_flight: HashSet::new(),
        }
    }

    fn chat_list(&mut self, archived: bool) -> &mut Paging {
        if archived {
            &mut self.archived_chats
        } else {
            &mut self.chats
        }
    }

    fn open_timeline(&mut self, jid: &str) -> bool {
        if jid == oxidezap_core::STATUS_BROADCAST_JID && self.status_page_failed {
            return false;
        }
        let paging = self.timelines.entry(jid.to_string()).or_default();
        if !matches!(paging, Paging::Unasked) {
            return false;
        }
        if jid == oxidezap_core::STATUS_BROADCAST_JID {
            self.status_confirmed_in_flight.clear();
        }
        self.timeline_generation = self.timeline_generation.wrapping_add(1);
        *paging = Paging::Loading {
            from: None,
            generation: self.timeline_generation,
        };
        true
    }

    fn older(&mut self, jid: &str) -> Option<PageCursor> {
        let paging = self.timelines.entry(jid.to_string()).or_default();
        let Some(Some(cursor)) = paging.to_ask() else {
            return None;
        };
        if jid == oxidezap_core::STATUS_BROADCAST_JID {
            self.status_confirmed_in_flight.clear();
        }
        self.timeline_generation = self.timeline_generation.wrapping_add(1);
        *paging = Paging::Loading {
            generation: self.timeline_generation,
            from: Some(cursor.clone()),
        };
        Some(cursor)
    }

    fn more_chats(&mut self, archived: bool) -> Option<Option<PageCursor>> {
        let list = self.chat_list(archived);
        let ask = list.to_ask()?;
        *list = Paging::Loading {
            from: ask.clone(),
            generation: 0,
        };
        Some(ask)
    }

    fn notification_page_plan(&mut self) -> NotificationPagePlan {
        let active = self.more_chats(false);
        let archived = self.more_chats(true);
        NotificationPagePlan {
            active,
            archived,
            active_done: matches!(self.chats, Paging::Done { .. }),
            archived_done: matches!(self.archived_chats, Paging::Done { .. }),
        }
    }

    pub(super) fn accepts_timeline(&self, jid: &str, request: u64) -> bool {
        matches!(self.timelines.get(jid), Some(Paging::Loading { generation, .. }) if *generation == request)
    }

    fn timeline_page_arrived(&mut self, jid: &str, next: Option<PageCursor>) -> bool {
        let Some(Paging::Loading { from, .. }) = self.timelines.get(jid) else {
            return false;
        };
        let asked_from = from.clone();
        if jid == oxidezap_core::STATUS_BROADCAST_JID {
            self.status_page_failed = false;
        }
        if let (Some(from), Some(returned)) = (asked_from.as_ref(), next.as_ref())
            && from == returned
        {
            self.timelines
                .insert(jid.to_string(), Paging::Stalled { from: from.clone() });
            return true;
        }
        self.timelines
            .insert(jid.to_string(), Paging::arrived(asked_from, next));
        true
    }

    fn chat_page_arrived(&mut self, archived: bool, next: Option<PageCursor>) -> ChatPageArrival {
        let Paging::Loading { from, .. } = self.chat_list(archived) else {
            return ChatPageArrival::Ignored;
        };
        let asked_from = from.clone();
        if archived && std::mem::take(&mut self.restart_archived_after_load) {
            self.archived_chats = Paging::Unasked;
            return ChatPageArrival::Restarted;
        }
        if let (Some(from), Some(returned)) = (asked_from.as_ref(), next.as_ref())
            && from == returned
        {
            *self.chat_list(archived) = Paging::Stalled { from: from.clone() };
            return ChatPageArrival::Rejected;
        }
        *self.chat_list(archived) = Paging::arrived(asked_from, next);
        ChatPageArrival::Applied
    }

    fn lost(&mut self, jid: Option<&str>, archived: bool) -> bool {
        match jid {
            Some(jid) => {
                let paging = self.timelines.entry(jid.to_string()).or_default();
                let status_failed = jid == oxidezap_core::STATUS_BROADCAST_JID
                    && matches!(paging, Paging::Loading { .. });
                *paging = paging.lost();
                if status_failed {
                    self.status_page_failed = true;
                    self.status_confirmed_in_flight.clear();
                }
                status_failed
            }
            None => {
                if archived && std::mem::take(&mut self.restart_archived_after_load) {
                    self.archived_chats = Paging::Unasked;
                    return true;
                }
                let list = self.chat_list(archived);
                *list = list.lost();
                false
            }
        }
    }

    fn forget_chats(&mut self, gone: &[String]) {
        for jid in gone {
            self.timelines.remove(jid);
            if jid == oxidezap_core::STATUS_BROADCAST_JID {
                self.status_page_failed = false;
                self.status_confirmed_in_flight.clear();
            }
        }
    }

    fn reopen(&mut self, loaded: &[String]) {
        for jid in loaded {
            if let Some(paging) = self.timelines.get_mut(jid) {
                *paging = paging.reopened();
            }
        }
        self.chats = self.chats.reopened();
        if matches!(self.archived_chats, Paging::Loading { .. }) {
            self.restart_archived_after_load = true;
        } else {
            self.archived_chats = Paging::Unasked;
        }
    }

    fn forget(&mut self) {
        self.timelines.clear();
        self.chats = Paging::Unasked;
        self.archived_chats = Paging::Unasked;
        self.restart_archived_after_load = false;
        self.status_page_failed = false;
        self.status_confirmed_in_flight.clear();
    }

    pub(super) fn note_status_confirmations(&mut self, agreed: &HashSet<String>) {
        if matches!(
            self.timelines.get(oxidezap_core::STATUS_BROADCAST_JID),
            Some(Paging::Loading { .. })
        ) {
            self.status_confirmed_in_flight
                .extend(agreed.iter().cloned());
        }
    }
}

impl Default for Pages {
    fn default() -> Self {
        Self::new()
    }
}

fn reconcile_departures(
    departed: &mut HashSet<String>,
    active: &HashSet<&str>,
    seen: &HashSet<String>,
    archived_deferred: Vec<String>,
) {
    departed.retain(|jid| active.contains(jid.as_str()) && !seen.contains(jid));
    departed.extend(archived_deferred);
}

/// Where a channel's next older posts come from. A channel has
/// two histories — the server's, paged by server id, and the
/// store's, paged by cursor — and scrolling, a jump, and a fetch
/// completion all have to agree on which one answers next, or
/// the saved posts become unreachable the moment a server page
/// exists and a jump stalls between pages nobody resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OlderChannelStep {
    /// Ask the server for the page before this server id.
    Server(u64),
    /// Ask the local store: its first page, or the page before
    /// the oldest post it already gave.
    Store,
    /// A page from one of the two histories is already in flight.
    Wait,
    /// Both histories are at their beginning.
    Exhausted,
    /// The store is at its beginning and the server cannot be
    /// asked right now — offline, or its last page failed and
    /// is parked until a reconnect or a reopen.
    Unavailable,
}

/// The one decision behind channel paging. Online, the server
/// answers first: it holds posts the store never saved. Offline
/// or after a failed server page, the store answers instead of
/// the attempt being swallowed — what was saved stays reachable
/// while WhatsApp is gone. A failed page is never re-asked from
/// here, so render near the top cannot hammer a dead fetch; a
/// reconnect un-parks it (see `retry_failed_channel_pages`).
pub(super) fn older_channel_step(
    page: Option<&ChannelPage>,
    connected: bool,
    store: Option<&Paging>,
) -> OlderChannelStep {
    match page {
        Some(ChannelPage::Loading { .. }) => return OlderChannelStep::Wait,
        Some(ChannelPage::More { oldest }) if connected => {
            return OlderChannelStep::Server(*oldest);
        }
        _ => {}
    }
    match store {
        None | Some(Paging::Unasked | Paging::More(_)) => OlderChannelStep::Store,
        Some(Paging::Loading { .. }) => OlderChannelStep::Wait,
        Some(Paging::Done { .. } | Paging::Stalled { .. }) => match page {
            // Only the server saying this is the beginning,
            // with the store agreeing, is exhaustion. No page
            // at all means the newest fetch never landed, and
            // a parked failure means it could not: both are
            // unavailable, not proof nothing older exists.
            Some(ChannelPage::Done) => OlderChannelStep::Exhausted,
            _ => OlderChannelStep::Unavailable,
        },
    }
}

impl WhatsAppApp {
    /// An already open Status view also needs its first page after reconnect.
    /// Automatically pulls up to three additional pages so users do not have
    /// to click a manual "Load more updates" button.
    pub fn ensure_status_page(&mut self, cx: &mut Context<Self>) {
        self.ensure_timeline_page(oxidezap_core::STATUS_BROADCAST_JID, cx);
        cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
            for _ in 0..3 {
                crate::platform::sleep(std::time::Duration::from_millis(350)).await;
                let should_continue = entity
                    .update(cx, |app, cx| {
                        if app.status_can_load_more(cx) {
                            app.load_more_status(cx);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !should_continue {
                    break;
                }
            }
        })
        .detach();
    }

    /// Whether the status feed has a page that can be requested or retried.
    pub fn status_can_load_more(&self, cx: &App) -> bool {
        self.client.is_some()
            && self
                .pages
                .read(cx)
                .timelines
                .get(oxidezap_core::STATUS_BROADCAST_JID)
                .is_none_or(|state| {
                    matches!(state, Paging::Stalled { .. }) || state.to_ask().is_some()
                })
    }

    /// Request one status page, retaining its cursor across a failed request.
    pub fn load_more_status(&mut self, cx: &mut Context<Self>) {
        let jid = oxidezap_core::STATUS_BROADCAST_JID;
        if self.client.is_none() {
            return;
        }
        self.pages.update(cx, |pages, _| {
            pages.status_page_failed = false;
            if let Some(Paging::Stalled { from }) = pages.timelines.get(jid) {
                pages
                    .timelines
                    .insert(jid.to_string(), Paging::More(from.clone()));
            }
        });
        if self
            .pages
            .read(cx)
            .timelines
            .get(jid)
            .is_none_or(|state| matches!(state, Paging::Unasked))
        {
            self.ensure_timeline_page(jid, cx);
        } else {
            self.want_older_messages(jid, cx);
        }
    }

    pub(super) fn ensure_timeline_page(&mut self, jid: &str, cx: &mut App) {
        let Some(client) = &self.client else {
            return;
        };
        if self.pages.update(cx, |pages, _| pages.open_timeline(jid)) {
            client.load_messages(
                jid.to_string(),
                None,
                self.pages.read(cx).timeline_generation,
            );
        }
    }

    /// Drive a pending jump one step: land it if its message has
    /// arrived, ask for the next older page if there is one, and
    /// give up visibly when the history is exhausted. Called when
    /// the jump is made and after every page for that chat.
    pub(super) fn chase_pending_jump(&mut self, jid: &str, cx: &mut Context<Self>) {
        let Some((chat, message_id)) = self.pending_jump.clone() else {
            return;
        };
        if chat != jid {
            return;
        }
        if self.selected_chat.as_deref() != Some(jid) {
            self.pending_jump = None;
            return;
        }
        if self
            .find_chat(jid)
            .is_some_and(|chat| chat.messages.iter().any(|m| m.id == message_id))
        {
            self.pending_jump = None;
            self.jump_to_message(&message_id, cx);
            return;
        }
        if self.client.is_none() {
            self.pending_jump = None;
            self.notify_user(
                "That message is not loaded, and this window is offline.",
                super::notices::Tone::Problem,
                cx,
            );
            cx.notify();
            return;
        }
        if jid.ends_with("@newsletter") {
            // A channel jump chases both histories through the
            // same step scrolling uses, and every page that
            // lands — server or store — calls back here, so a
            // target several pages back is reached page by page
            // instead of stalling after the first.
            match self.older_channel_step(jid, cx) {
                OlderChannelStep::Server(_) | OlderChannelStep::Store => {
                    self.want_older_messages(jid, cx)
                }
                OlderChannelStep::Wait => {}
                OlderChannelStep::Exhausted => {
                    self.pending_jump = None;
                    self.notify_user(
                        "That message is no longer in this chat.",
                        super::notices::Tone::Problem,
                        cx,
                    );
                    cx.notify();
                }
                OlderChannelStep::Unavailable => {
                    self.pending_jump = None;
                    self.notify_user(
                        "Could not load older messages to reach that message.",
                        super::notices::Tone::Problem,
                        cx,
                    );
                    cx.notify();
                }
            }
            return;
        }
        let state = self.pages.read(cx).timelines.get(jid).cloned();
        match state {
            None | Some(Paging::Unasked) => self.ensure_timeline_page(jid, cx),
            Some(Paging::More(_)) => self.want_older_messages(jid, cx),
            Some(Paging::Loading { .. }) => {}
            Some(Paging::Done { .. } | Paging::Stalled { .. }) => {
                self.pending_jump = None;
                self.notify_user(
                    "That message is no longer in this chat.",
                    super::notices::Tone::Problem,
                    cx,
                );
                cx.notify();
            }
        }
    }

    fn older_channel_step(&self, jid: &str, cx: &App) -> OlderChannelStep {
        let store = self.pages.read(cx).timelines.get(jid).cloned();
        older_channel_step(
            self.channel_pages.get(jid),
            self.is_connected(),
            store.as_ref(),
        )
    }

    /// A reconnect un-parks every failed channel page: the
    /// failure that parked it belonged to the connection that
    /// just came back, so scrolling may ask the server again.
    /// A jump still waiting on one of those channels resumes.
    pub(super) fn retry_failed_channel_pages(&mut self, cx: &mut Context<Self>) {
        for page in self.channel_pages.values_mut() {
            if let ChannelPage::Failed { oldest } = *page {
                *page = ChannelPage::More { oldest };
            }
        }
        if let Some((chat, _)) = self.pending_jump.clone() {
            self.chase_pending_jump(&chat, cx);
        }
    }

    pub(super) fn want_older_messages(&mut self, jid: &str, cx: &mut Context<Self>) {
        if jid.ends_with("@newsletter") {
            match self.older_channel_step(jid, cx) {
                OlderChannelStep::Server(oldest) => {
                    self.fetch_channel_messages(jid.to_string(), Some(oldest), false, cx);
                }
                OlderChannelStep::Store => self.want_older_store_messages(jid, cx),
                OlderChannelStep::Wait
                | OlderChannelStep::Exhausted
                | OlderChannelStep::Unavailable => {}
            }
            return;
        }
        self.want_older_store_messages(jid, cx);
    }

    /// The store's older page, or its first page when none was
    /// asked for yet — a channel whose server paging is parked
    /// or offline may never have asked the store at all.
    fn want_older_store_messages(&mut self, jid: &str, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        match self.pages.read(cx).timelines.get(jid) {
            None | Some(Paging::Unasked) => self.ensure_timeline_page(jid, cx),
            Some(Paging::More(_)) => {
                if let Some(cursor) = self.pages.update(cx, |pages, _| pages.older(jid)) {
                    client.load_messages(
                        jid.to_string(),
                        Some(cursor),
                        self.pages.read(cx).timeline_generation,
                    );
                }
            }
            Some(Paging::Loading { .. } | Paging::Done { .. } | Paging::Stalled { .. }) => {}
        }
    }

    /// Whether the active destination is waiting for another sidebar page.
    pub fn chat_list_loading(&self, cx: &App) -> bool {
        let pages = self.pages.read(cx);
        let state = if self.wants_archived_pages() {
            &pages.archived_chats
        } else {
            &pages.chats
        };
        matches!(state, Paging::Loading { .. })
    }

    /// Archived rows are paged separately: both the Archived destination
    /// and the Archived filter inside Chats draw from that page stream.
    fn wants_archived_pages(&self) -> bool {
        self.destination == super::Destination::Archived
            || (self.destination == super::Destination::Chats
                && self.chat_filter == super::ChatFilter::Archived)
    }

    /// Ask for more of the chat list.
    pub fn want_more_chats(&mut self, cx: &mut App) {
        let Some(client) = &self.client else {
            return;
        };
        let archived = self.wants_archived_pages();
        if let Some(ask) = self.pages.update(cx, |pages, _| pages.more_chats(archived)) {
            if archived && ask.is_none() {
                self.archived_scan.clear();
            }
            client.load_chats(ask, archived);
        }
    }

    pub(super) fn request_notification_pages(
        &mut self,
        cx: &mut App,
    ) -> Option<NotificationPagePlan> {
        let Some(client) = &self.client else {
            return None;
        };
        let result = self
            .pages
            .update(cx, |pages, _| pages.notification_page_plan());
        if let Some(ask) = &result.active {
            client.load_chats(ask.clone(), false);
        }
        if let Some(ask) = &result.archived {
            if ask.is_none() {
                self.archived_scan.clear();
            }
            client.load_chats(ask.clone(), true);
        }
        Some(result)
    }

    fn fail_sidebar_read(&mut self, jid: &str, cx: &mut Context<Self>) {
        if matches!(
            self.owed_reads.get(jid),
            Some(super::DeferredRead::Explicit { .. })
        ) {
            self.owed_reads.remove(jid);
            self.notify_user(
                crate::tr!(SidebarReadFailed),
                super::notices::Tone::Problem,
                cx,
            );
            cx.notify();
        }
    }

    pub(super) fn request_sidebar_boundary(&mut self, jid: &str, cx: &mut Context<Self>) {
        if !matches!(
            self.owed_reads.get(jid),
            Some(super::DeferredRead::Explicit { .. })
        ) {
            return;
        }
        match self.pages.read(cx).timelines.get(jid) {
            Some(Paging::Done { .. } | Paging::Stalled { .. }) => self.fail_sidebar_read(jid, cx),
            _ if self.client.is_none() || self.find_chat(jid).is_none() => {
                self.fail_sidebar_read(jid, cx)
            }
            Some(Paging::Loading { .. }) => {}
            None | Some(Paging::Unasked | Paging::More(_)) => {
                self.want_older_store_messages(jid, cx)
            }
        }
    }

    /// Fold one page of a conversation into it.
    pub(super) fn apply_message_page(
        &mut self,
        jid: String,
        mut messages: Vec<ChatMessage>,
        next: Option<PageCursor>,
        cx: &mut Context<Self>,
    ) {
        let (arrived, confirmed) = self.pages.update(cx, |pages, _| {
            let arrived = pages.timeline_page_arrived(&jid, next);
            let confirmed = if arrived && jid == oxidezap_core::STATUS_BROADCAST_JID {
                std::mem::take(&mut pages.status_confirmed_in_flight)
            } else {
                HashSet::new()
            };
            (arrived, confirmed)
        });
        if !arrived {
            debug!(
                "a page arrived for {}, which nobody asked for",
                observe_str(&jid)
            );
            return;
        }
        if messages.is_empty() && self.find_chat(&jid).is_none() {
            self.fail_sidebar_read(&jid, cx);
            if jid == oxidezap_core::STATUS_BROADCAST_JID {
                cx.notify();
            }
            self.chase_pending_jump(&jid, cx);
            return;
        }
        if jid == oxidezap_core::STATUS_BROADCAST_JID {
            let agreed: HashSet<&str> = messages
                .iter()
                .filter(|m| m.is_read)
                .map(|m| m.id.as_str())
                .collect();
            self.watched_status
                .retain(|id| !agreed.contains(id.as_str()));
            for message in &mut messages {
                if !message.is_from_me
                    && (self.watched_status.contains(&message.id)
                        || confirmed.contains(&message.id))
                {
                    message.is_read = true;
                }
            }
        }
        if jid == oxidezap_core::STATUS_BROADCAST_JID && self.find_chat(&jid).is_none() {
            let status = Chat::from_store(jid.clone(), crate::tr!(Status).into(), 0);
            self.chats.push(std::sync::Arc::new(status));
        }
        // A page for the chat on screen materializes its row
        // instead of being
        // dropped: a group contact's direct chat may have no row
        // until this page lands. Any other missing row is a chat
        // that went away, and its page goes with it.
        if self.find_chat(&jid).is_none()
            && page_materializes_row(&jid, self.selected_chat.as_deref())
        {
            self.ensure_chat_row(&jid);
        }
        let Some(chat) = self.find_chat_mut(&jid) else {
            debug!("a page arrived for {}, which is gone", observe_str(&jid));
            self.fail_sidebar_read(&jid, cx);
            self.chase_pending_jump(&jid, cx);
            return;
        };
        let mut moved = false;
        for message in messages {
            moved |= chat.insert_history_message(message);
        }
        self.finish_deferred_read(&jid, cx);
        self.request_sidebar_boundary(&jid, cx);
        if !moved {
            if jid == oxidezap_core::STATUS_BROADCAST_JID {
                cx.notify();
            }
            self.chase_pending_jump(&jid, cx);
            return;
        }
        self.invalidate_message_cache(&jid, cx);
        self.invalidate_chat_cache();
        cx.notify();
        self.chase_pending_jump(&jid, cx);
    }

    /// Fold one page of the chat list into it.
    pub(super) fn apply_chat_page(
        &mut self,
        chats: Vec<Chat>,
        next: Option<PageCursor>,
        archived: bool,
        cx: &mut Context<Self>,
    ) {
        let archived_scan_finished = archived && next.is_none();
        match self
            .pages
            .update(cx, |pages, _| pages.chat_page_arrived(archived, next))
        {
            ChatPageArrival::Ignored => {
                debug!("a chat page arrived that nobody asked for");
                return;
            }
            ChatPageArrival::Restarted => {
                cx.notify();
                return;
            }
            ChatPageArrival::Rejected => {
                error!("chat page returned a non-advancing cursor");
                return;
            }
            ChatPageArrival::Applied => {}
        }
        if chats.is_empty() {
            if archived_scan_finished {
                self.finish_archived_scan(cx);
            }
            return;
        }
        if archived {
            self.archived_scan
                .extend(chats.iter().map(|chat| chat.jid.clone()));
        }
        self.install_chats(chats, &std::collections::HashSet::new(), cx);
        if archived_scan_finished {
            self.finish_archived_scan(cx);
        }
        self.want_every_chat_for_search(cx);
        cx.notify();
    }

    pub(super) fn want_every_chat_for_search(&mut self, cx: &mut Context<Self>) {
        let searching =
            !self.search.read(cx).list_query().is_empty() || self.forward_pick.is_some();
        if searching {
            self.want_more_chats(cx);
            self.want_more_archived_chats(cx);
        }
    }

    fn want_more_archived_chats(&mut self, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        if let Some(ask) = self.pages.update(cx, |pages, _| pages.more_chats(true)) {
            if ask.is_none() {
                self.archived_scan.clear();
            }
            client.load_chats(ask, true);
        }
    }

    fn finish_archived_scan(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible_chat.clone();
        let mut deferred = Vec::new();
        let mut dropped = Vec::new();
        {
            let mut cache = self.message_list_cache.borrow_mut();
            self.chats.retain(|chat| {
                match super::survives_archived_scan(chat, &self.archived_scan, visible.as_deref()) {
                    super::Survival::Keep => true,
                    super::Survival::Defer => {
                        deferred.push(chat.jid.clone());
                        true
                    }
                    super::Survival::Drop => {
                        cache.remove(&chat.jid);
                        dropped.push(chat.jid.clone());
                        false
                    }
                }
            });
        }
        let active = self
            .chats
            .iter()
            .filter(|chat| !chat.archived)
            .map(|chat| chat.jid.as_str())
            .collect();
        reconcile_departures(
            &mut self.departed_chats,
            &active,
            &self.archived_scan,
            deferred,
        );
        if dropped.is_empty() {
            return;
        }
        self.forget_chat_paging(&dropped, cx);
        self.forget_missing_selection(cx);
        self.invalidate_chat_cache();
        cx.notify();
    }

    pub(super) fn page_lost(
        &mut self,
        jid: Option<String>,
        archived: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .pages
            .update(cx, |pages, _| pages.lost(jid.as_deref(), archived))
        {
            cx.notify();
        }
        if let Some(jid) = jid.as_deref() {
            self.fail_sidebar_read(jid, cx);
        }
        // A jump waiting on that page gives up rather than re-asking
        // in a loop against a daemon that just refused.
        if let Some(jid) = jid
            && self
                .pending_jump
                .as_ref()
                .is_some_and(|(chat, _)| chat == &jid)
        {
            self.pending_jump = None;
            self.notify_user(
                "Could not load older messages to reach that message.",
                super::notices::Tone::Problem,
                cx,
            );
            cx.notify();
        }
    }

    pub(super) fn forget_chat_paging(&mut self, gone: &[String], cx: &mut App) {
        self.pages.update(cx, |pages, _| pages.forget_chats(gone));
    }

    pub(super) fn reopen_finished_pages(&mut self, loaded: &[String], cx: &mut App) {
        self.pages.update(cx, |pages, _| pages.reopen(loaded));
    }

    pub(super) fn note_chat_list_end(
        &mut self,
        complete: bool,
        next: Option<String>,
        cx: &mut App,
    ) {
        self.pages.update(cx, |pages, _| {
            settle_chat_list_end(&mut pages.chats, complete, next);
        });
    }

    pub(super) fn forget_paging(&mut self, cx: &mut App) {
        self.pages.update(cx, |pages, _| pages.forget());
    }
}

fn settle_chat_list_end(pages: &mut Paging, complete: bool, next: Option<String>) {
    if matches!(pages, Paging::Loading { .. }) {
        return;
    }
    match (complete, next) {
        (true, _) => *pages = Paging::Done { from: None },
        (false, Some(cursor)) if matches!(pages, Paging::Unasked) => {
            *pages = Paging::More(PageCursor::new(&cursor));
        }
        _ => {}
    }
}

/// Whether a list showing rows up to `visible_end` out of `drawn` is close
/// enough to its far end to ask for the next page.
pub fn nearing_end(visible_end: usize, drawn: usize) -> bool {
    visible_end + LOOKAHEAD_ROWS >= drawn
}

/// Whether a list whose topmost drawn row is `visible_start` is close enough
/// to its beginning to ask for the page before it.
pub(super) fn nearing_start(visible_start: usize) -> bool {
    visible_start <= LOOKAHEAD_ROWS
}

pub(super) fn timeline_nearing_start(visible_start: usize, rows: usize, can_scroll: bool) -> bool {
    nearing_start(visible_start) || (visible_start >= rows && !can_scroll)
}

pub type TimelinePages = HashMap<String, Paging>;

/// Whether a message page for a chat with no row creates the row:
/// only for the chat being shown (a jump selects its chat first),
/// never for one that was deleted while its page was in flight.
fn page_materializes_row(jid: &str, selected: Option<&str>) -> bool {
    selected == Some(jid)
}

#[cfg(test)]
mod tests {
    use super::{OlderChannelStep, Paging, older_channel_step, page_materializes_row};
    use crate::state::ChannelPage;
    use oxidezap_ipc::PageCursor;

    #[gpui::test]
    fn sidebar_read_fails_on_lost_or_exhausted_pages_and_never_replays(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::state::{DeferredRead, WhatsAppApp};
        use gpui::AppContext as _;
        use oxidezap_core::fixtures;
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            for (index, jid) in ["1@lid", "2@lid", "3@lid"].into_iter().enumerate() {
                app.chats.push(std::sync::Arc::new(fixtures::chat(jid, 1)));
                app.owed_reads.insert(
                    jid.into(),
                    DeferredRead::Explicit {
                        through: Some(fixtures::at(10)),
                        unread: 1,
                    },
                );
                app.pages
                    .update(cx, |pages, _| assert!(pages.open_timeline(jid)));
                if index == 0 {
                    app.page_lost(Some(jid.into()), false, cx);
                } else {
                    let messages = if index == 1 {
                        vec![]
                    } else {
                        vec![fixtures::message("local_1", jid, "local")]
                    };
                    app.apply_message_page(jid.into(), messages, None, cx);
                }
                assert!(!app.owed_reads.contains_key(jid));
                assert!(
                    app.notices
                        .read(cx)
                        .has_problem(crate::tr!(SidebarReadFailed))
                );
                assert_eq!(app.find_chat(jid).unwrap().unread_count, 1);
                app.merge_chats(vec![fixtures::chat(jid, 1)], cx);
                assert!(!app.owed_reads.contains_key(jid));
                app.notices.update(cx, |n, _| n.forget());
            }
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn empty_page_consumes_a_boundary_delivered_by_history(cx: &mut gpui::TestAppContext) {
        use crate::state::{DeferredRead, WhatsAppApp};
        use gpui::AppContext as _;
        use oxidezap_core::fixtures;
        use std::io::BufRead as _;
        let path =
            std::env::temp_dir().join(format!("oxidezap-sidebar-{}.sock", std::process::id()));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let endpoint = oxidezap_ipc::Endpoint::connect_at(&path).unwrap();
        let (peer, _) = listener.accept().unwrap();
        std::fs::remove_file(path).unwrap();
        let (_reader, writer) = endpoint.split().unwrap();
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let jid = fixtures::PEER;
            app.client = Some(crate::session::Session::with_test_writer(writer));
            app.chats.push(std::sync::Arc::new(fixtures::chat(jid, 1)));
            app.owed_reads.insert(
                jid.into(),
                DeferredRead::Explicit {
                    through: Some(fixtures::at(10)),
                    unread: 1,
                },
            );
            app.pages
                .update(cx, |pages, _| assert!(pages.open_timeline(jid)));
            let mut loaded = fixtures::chat(jid, 1);
            loaded
                .messages
                .push(fixtures::message("boundary", jid, "loaded"));
            app.merge_chats(vec![loaded], cx);
            assert!(app.owed_reads.contains_key(jid));
            app.apply_message_page(jid.into(), vec![], None, cx);
            assert!(!app.owed_reads.contains_key(jid));
            assert!(app.notices.read(cx).shown().is_empty());
        });
        peer.set_nonblocking(true).unwrap();
        let line = std::io::BufReader::new(peer)
            .lines()
            .next()
            .unwrap()
            .unwrap();
        let request: oxidezap_ipc::Request = serde_json::from_str(&line).unwrap();
        let oxidezap_ipc::ClientRequest::MarkRead(read) = request.request else {
            panic!("expected read")
        };
        assert_eq!(read.through_message_id.as_deref(), Some("boundary"));
        assert_eq!(read.expected_unread, Some(1));
    }

    #[test]
    fn clearing_a_chat_rejects_its_old_page_even_after_a_new_request() {
        let mut pages = super::Pages::new();
        let jid = "chat";
        assert!(pages.open_timeline(jid));
        let first = pages.timeline_generation;
        assert!(pages.accepts_timeline(jid, first));
        pages.forget_chats(&[jid.to_owned()]);
        assert!(pages.open_timeline(jid));
        assert!(!pages.accepts_timeline(jid, first));
        assert!(pages.accepts_timeline(jid, pages.timeline_generation));
    }

    #[test]
    fn search_then_timeline_share_the_first_request() {
        let mut pages = super::Pages::new();
        assert!(pages.open_timeline("1@lid"));
        assert!(!pages.open_timeline("1@lid"));
        assert!(page_materializes_row("1@lid", Some("1@lid")));
    }

    #[test]
    fn a_page_only_materializes_the_row_being_shown_or_jumped_to() {
        assert!(page_materializes_row("a@g.us", Some("a@g.us")));
        assert!(!page_materializes_row("a@g.us", Some("b@g.us")));
        assert!(!page_materializes_row("a@g.us", None));
    }

    fn store_more() -> Paging {
        Paging::More(PageCursor::new("m1:1000:7"))
    }

    /// Saved posts stay reachable when the server cannot answer:
    /// offline, after a failed page, and past the server's
    /// beginning, the store is asked instead of the attempt
    /// being swallowed by the channel's server paging state.
    #[test]
    fn older_channel_posts_fall_back_to_the_store() {
        let more = ChannelPage::More { oldest: 100 };
        let failed = ChannelPage::Failed { oldest: 100 };
        // Online, the server answers first.
        assert_eq!(
            older_channel_step(Some(&more), true, Some(&store_more())),
            OlderChannelStep::Server(100)
        );
        // Offline with a server cursor held, the store answers.
        assert_eq!(
            older_channel_step(Some(&more), false, Some(&store_more())),
            OlderChannelStep::Store
        );
        // A failed server page falls back instead of parking
        // scrolling forever, connected or not.
        for connected in [true, false] {
            assert_eq!(
                older_channel_step(Some(&failed), connected, Some(&store_more())),
                OlderChannelStep::Store
            );
        }
        // Past the server's beginning, saved posts still page.
        assert_eq!(
            older_channel_step(Some(&ChannelPage::Done), true, Some(&store_more())),
            OlderChannelStep::Store
        );
        // Never fetched, never asked the store: ask it now.
        assert_eq!(
            older_channel_step(None, false, Some(&Paging::Unasked)),
            OlderChannelStep::Store
        );
        assert_eq!(
            older_channel_step(None, false, None),
            OlderChannelStep::Store
        );
    }

    /// The step a jump chases page by page: each landed page
    /// re-decides, so a target two server pages back asks for
    /// the second page, and exhaustion or failure settles the
    /// jump instead of leaving it pending.
    #[test]
    fn a_channel_jump_steps_until_it_lands_or_settles() {
        let store_done = Paging::Done { from: None };
        // First page landed, target still older: ask again.
        assert_eq!(
            older_channel_step(
                Some(&ChannelPage::More { oldest: 70 }),
                true,
                Some(&store_done)
            ),
            OlderChannelStep::Server(70)
        );
        // A page in flight is waited on, whichever history.
        assert_eq!(
            older_channel_step(
                Some(&ChannelPage::Loading {
                    before: Some(70),
                    resume: None,
                    generation: 1,
                }),
                true,
                Some(&store_done)
            ),
            OlderChannelStep::Wait
        );
        // Both histories at their beginning: exhausted.
        assert_eq!(
            older_channel_step(Some(&ChannelPage::Done), true, Some(&store_done)),
            OlderChannelStep::Exhausted
        );
        // Failure or offline with nothing saved older:
        // unavailable, never a silent stall and never a
        // re-ask of the parked fetch.
        assert_eq!(
            older_channel_step(
                Some(&ChannelPage::Failed { oldest: 70 }),
                true,
                Some(&store_done)
            ),
            OlderChannelStep::Unavailable
        );
        assert_eq!(
            older_channel_step(
                Some(&ChannelPage::More { oldest: 70 }),
                false,
                Some(&store_done)
            ),
            OlderChannelStep::Unavailable
        );
        assert_eq!(
            older_channel_step(None, false, Some(&store_done)),
            OlderChannelStep::Unavailable
        );
    }
}
