//! Cache-only hydration owned by the surface that is actually drawn.
//!
//! One system with the retained-media sweep in `media_ctl`: the
//! sweep decides what may stay resident under one byte budget,
//! and hydration here decides what to ask for, in the same
//! priority order — what is on screen first, in display order,
//! then the newest of the rest — and only while the budget can
//! hold it. Demand that ignored the budget and a sweep that
//! ignored the viewport fought each other: visible tiles loaded
//! past the allowance, the sweep evicted a visible neighbour to
//! pay for each refill, and the viewport asked for it again.

use super::*;
use oxidezap_core::STATUS_BROADCAST_JID;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_DEMAND: usize = 64;
const BUDGET: usize = oxidezap_core::RETAINED_MEDIA_BUDGET_BYTES as usize;
const FULL_CAP: usize = oxidezap_core::WEB_MEDIA_BUDGET_BYTES as usize;
/// What an inline thumbnail is assumed to weigh before it lands,
/// for budget admission. The sweep records the real weight of
/// anything it evicts from the viewport, and admission uses
/// that instead, so an underestimate cannot loop.
const PREVIEW_ESTIMATE: usize = 128 * 1024;
const FULL_ESTIMATE: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Owner {
    Conversation(String),
    Status(String),
    Viewer(String, String),
    /// A media gallery: the hub scoped to one chat, the global
    /// hub (`None`, tiles from every chat), or an info drawer's
    /// strip. Its tiles are shared items the timeline may never
    /// have loaded, and nothing else hydrates those.
    Gallery(Option<String>),
}

/// One cache reference a target can be filled from, in asking
/// order. A photo names two — its preview and its full file —
/// and a miss on the first is not a miss on the photo: the
/// preview entry can be evicted while the full file is still
/// cached, and asking only the preview left that tile blank
/// beside bytes the cache was holding.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reference {
    key: String,
    preview: bool,
    /// The most this surface may read for one item: a tile never
    /// needs more than the whole retained budget, and reading a
    /// 48 MiB original into a thumbnail slot blew it alone.
    cap: usize,
    estimate: usize,
}

#[derive(Clone)]
struct Target {
    owner: Owner,
    generation: u64,
    account: (Option<String>, Option<String>),
    jid: String,
    id: String,
    expected: MediaContent,
    references: Vec<Reference>,
    attempt: usize,
}

/// Identity is the message and the media it was asked for, not
/// which reference is being tried: regenerating demand while a
/// fallback reference is in flight must not cancel it, and a
/// target that exhausted every reference stays failed however
/// demand is re-asked.
impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.generation == other.generation
            && self.account == other.account
            && self.jid == other.jid
            && self.id == other.id
            && self.expected == other.expected
    }
}
impl Eq for Target {}

fn estimate(media: &MediaContent, preview: bool, cap: usize) -> usize {
    let named = if preview {
        media
            .preview_downloadable
            .as_ref()
            .map(|downloadable| downloadable.file_length)
    } else {
        media
            .downloadable
            .as_ref()
            .map(|downloadable| downloadable.file_length)
    };
    match named {
        Some(length) if length > 0 => usize::try_from(length).unwrap_or(cap).min(cap),
        _ if preview => PREVIEW_ESTIMATE.min(cap),
        _ => FULL_ESTIMATE.min(cap),
    }
}

fn references(
    media: &MediaContent,
    ordered: Vec<(Option<&String>, bool, usize)>,
) -> Vec<Reference> {
    let mut references: Vec<Reference> = Vec::new();
    for (key, preview, cap) in ordered {
        let Some(key) = key else { continue };
        if references.iter().any(|held| held.key == *key) {
            continue;
        }
        references.push(Reference {
            estimate: estimate(media, preview, cap),
            key: key.clone(),
            preview,
            cap,
        });
    }
    references
}

impl Target {
    fn timeline_jid(&self) -> &str {
        match &self.owner {
            Owner::Conversation(jid) => jid,
            _ => &self.jid,
        }
    }

    fn key(&self) -> &str {
        &self.references[self.attempt].key
    }

    fn preview(&self) -> bool {
        self.references[self.attempt].preview
    }

    fn cap(&self) -> usize {
        self.references[self.attempt].cap
    }

    /// What admission must reserve for this target from
    /// `attempt` on: the largest reference it may still land,
    /// not the first it asks for. A gallery tile admitted as
    /// a 128 KiB preview whose preview entry is gone loads
    /// the full original behind it; charging only the preview
    /// let two such tiles in under one budget, and the second
    /// original then evicted the first, higher-priority tile.
    fn reserve(&self, attempt: usize) -> usize {
        self.references[attempt..]
            .iter()
            .map(|reference| reference.estimate)
            .max()
            .unwrap_or(0)
    }

    /// The earliest attempt whose reserve fits `remaining`,
    /// with that reserve: a conversation photo whose full
    /// file cannot fit is asked for its cached thumbnail
    /// instead of being skipped whole — skipping it also
    /// left it neither run nor failed, which blocked the
    /// automatic preview request behind it.
    fn fit(&self, remaining: usize) -> Option<(usize, usize)> {
        (self.attempt..self.references.len()).find_map(|attempt| {
            let reserve = self.reserve(attempt);
            (reserve <= remaining).then_some((attempt, reserve))
        })
    }

    /// A timeline row: the full file, or the inline preview
    /// behind it when the full entry is gone and nothing is in
    /// hand yet.
    fn reference(message: &ChatMessage) -> Vec<Reference> {
        let Some(media) = message.media.as_ref() else {
            return Vec::new();
        };
        if message.revoked || (!media.data.is_empty() && !media.data_is_preview) {
            return Vec::new();
        }
        references(
            media,
            vec![
                (media.cache_key.as_ref(), false, FULL_CAP),
                (
                    media
                        .data
                        .is_empty()
                        .then_some(media.preview_cache_key.as_ref())
                        .flatten(),
                    true,
                    BUDGET,
                ),
            ],
        )
    }

    /// What the viewer can show from cache: a photo's full
    /// bytes, or a video's poster. A video's full-file key is
    /// never a poster, and reading it here would put the whole
    /// film in `data` where a still is expected.
    fn gallery_reference(message: &ChatMessage) -> Vec<Reference> {
        let Some(media) = message.media.as_ref() else {
            return Vec::new();
        };
        if message.revoked || (!media.data.is_empty() && !media.data_is_preview) {
            return Vec::new();
        }
        match media.media_type {
            oxidezap_core::MediaType::Image => references(
                media,
                vec![
                    (media.cache_key.as_ref(), false, FULL_CAP),
                    (
                        media
                            .data
                            .is_empty()
                            .then_some(media.preview_cache_key.as_ref())
                            .flatten(),
                        true,
                        BUDGET,
                    ),
                ],
            ),
            oxidezap_core::MediaType::Video => references(
                media,
                vec![(
                    media
                        .data
                        .is_empty()
                        .then_some(media.preview_cache_key.as_ref())
                        .flatten(),
                    true,
                    BUDGET,
                )],
            ),
            _ => Vec::new(),
        }
    }

    /// What a gallery tile can show: a preview already in hand
    /// is enough for a tile, so it never upgrades itself to the
    /// full photo; with nothing in hand the preview key wins,
    /// and the full key is the fallback when the preview entry
    /// is gone. Both reads are capped at the retained budget —
    /// a tile is not the viewer.
    fn tile_reference(message: &ChatMessage) -> Vec<Reference> {
        let Some(media) = message.media.as_ref() else {
            return Vec::new();
        };
        if message.revoked || !media.data.is_empty() {
            return Vec::new();
        }
        match media.media_type {
            oxidezap_core::MediaType::Image => references(
                media,
                vec![
                    (media.preview_cache_key.as_ref(), true, BUDGET),
                    (media.cache_key.as_ref(), false, BUDGET),
                ],
            ),
            oxidezap_core::MediaType::Video => references(
                media,
                vec![(media.preview_cache_key.as_ref(), true, BUDGET)],
            ),
            _ => Vec::new(),
        }
    }

    fn new(app: &WhatsAppApp, owner: Owner, jid: &str, message: &ChatMessage) -> Option<Self> {
        Self::with_references(app, owner, jid, message, Self::reference(message))
    }

    fn new_gallery_tile(
        app: &WhatsAppApp,
        owner: Owner,
        jid: &str,
        message: &ChatMessage,
    ) -> Option<Self> {
        Self::with_references(app, owner, jid, message, Self::tile_reference(message))
    }

    fn new_gallery(
        app: &WhatsAppApp,
        owner: Owner,
        jid: &str,
        message: &ChatMessage,
    ) -> Option<Self> {
        Self::with_references(app, owner, jid, message, Self::gallery_reference(message))
    }

    fn with_references(
        app: &WhatsAppApp,
        owner: Owner,
        jid: &str,
        message: &ChatMessage,
        references: Vec<Reference>,
    ) -> Option<Self> {
        let media = message.media.as_ref()?;
        if references.is_empty() {
            return None;
        }
        Some(Self {
            owner,
            generation: app.document_state_generation,
            account: (app.account_jid.clone(), app.account_lid.clone()),
            // The canonical spelling: a drawer-scoped gallery
            // asks under the PN alias while the timeline and the
            // shared items live under the LID, and adopting into
            // the alias found neither copy.
            jid: app.resolve_media_key(jid, &message.id).chat().to_string(),
            id: message.id.clone(),
            expected: media.clone(),
            references,
            attempt: 0,
        })
    }

    fn matches(&self, message: &ChatMessage) -> bool {
        message.id == self.id && !message.revoked && message.media.as_ref() == Some(&self.expected)
    }
}

struct Running {
    ticket: u64,
    target: Target,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
pub(super) struct Materialization {
    owner: Option<Owner>,
    /// The tiles the last gallery paint actually showed, in
    /// display order, each named by its chat as well as its id:
    /// ids repeat across chats, and a bare id protected — and
    /// hydrated — unrelated chats' files. Demand and eviction
    /// follow these, not the newest tiles.
    gallery_visible: Vec<MediaKey>,
    /// The same for the open conversation's viewport, album
    /// children included: without it each album refill protected
    /// only itself and evicted the visible tile beside it, which
    /// the next paint asked for again, forever.
    conversation_visible: Vec<MediaKey>,
    /// Real weights of visible items the sweep evicted for
    /// exceeding the budget, so admission does not re-ask for
    /// what cannot fit and flicker. Cleared when the viewport
    /// or the surface changes.
    evicted_visible: HashMap<MediaKey, usize>,
    reserved_offscreen: usize,
    reserved_playback: Option<(ActiveMedia, Option<PendingMedia>)>,
    desired: Vec<Target>,
    failed: Vec<Target>,
    running: Option<Running>,
    ticket: u64,
}

impl Drop for Materialization {
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.cancelled.store(true, Ordering::Release);
        }
    }
}

impl Materialization {
    pub(super) fn record_reservation(
        &mut self,
        bytes: usize,
        active: &ActiveMedia,
        pending: Option<&PendingMedia>,
    ) {
        self.reserved_offscreen = bytes;
        self.reserved_playback = (bytes > 0
            && (!matches!(active, ActiveMedia::None) || pending.is_some()))
        .then(|| (active.clone(), pending.cloned()));
    }

    fn playback_changed(&self, active: &ActiveMedia, pending: Option<&PendingMedia>) -> bool {
        self.reserved_playback
            .as_ref()
            .is_some_and(|(playing, loading)| playing != active || loading.as_ref() != pending)
    }

    fn visible_charge(&self, visible: usize) -> usize {
        visible.saturating_add(self.reserved_offscreen)
    }

    fn surface(&mut self, owner: Option<Owner>) {
        if self.owner == owner {
            return;
        }
        self.owner = owner;
        self.reserved_offscreen = 0;
        self.reserved_playback = None;
        self.gallery_visible.clear();
        self.conversation_visible.clear();
        self.evicted_visible.clear();
        // A cache miss is remembered for this surface's epoch
        // only: leaving and returning may find the bytes cached
        // by then, and the set cannot grow across surfaces.
        self.failed.clear();
        self.set_desired(Vec::new());
    }

    fn set_gallery_visible(&mut self, visible: Vec<MediaKey>) -> bool {
        if self.gallery_visible == visible {
            return false;
        }
        self.gallery_visible = visible;
        self.evicted_visible.clear();
        true
    }

    fn set_conversation_visible(&mut self, visible: Vec<MediaKey>) -> bool {
        if self.conversation_visible == visible {
            return false;
        }
        self.conversation_visible = visible;
        self.evicted_visible.clear();
        true
    }

    pub(super) fn note_evicted_visible(&mut self, key: MediaKey, weight: usize) {
        self.evicted_visible.insert(key, weight);
    }

    /// The canonical key follows the gallery. Conversation visibility and
    /// the owner still identify the timeline that requested the bytes.
    pub(super) fn rekey(&mut self, alias: &MediaKey, canonical: &MediaKey) {
        for key in &mut self.gallery_visible {
            if key == alias {
                *key = canonical.clone();
            }
        }
        if let Some(weight) = self.evicted_visible.remove(alias) {
            let held = self.evicted_visible.entry(canonical.clone()).or_default();
            *held = (*held).max(weight);
        }
        for target in self
            .desired
            .iter_mut()
            .chain(self.failed.iter_mut())
            .chain(self.running.iter_mut().map(|read| &mut read.target))
        {
            if target.jid == alias.chat() && target.id == alias.message_id() {
                target.jid = canonical.chat().to_string();
            }
        }
    }

    fn admission_estimate(&self, key: &MediaKey, estimate: usize) -> usize {
        self.evicted_visible
            .get(key)
            .copied()
            .unwrap_or(0)
            .max(estimate)
    }

    fn set_desired(&mut self, desired: Vec<Target>) {
        // Misses never occupy demand slots: the next candidates
        // behind them are asked instead of the same miss forever.
        // A target already advanced to its fallback reference
        // keeps that attempt: regenerating demand from the
        // message would restart at the reference that missed.
        let advanced: Vec<Target> = self
            .desired
            .iter()
            .chain(self.running.iter().map(|running| &running.target))
            .filter(|target| target.attempt > 0)
            .cloned()
            .collect();
        self.desired = desired
            .into_iter()
            .filter(|target| !self.failed.contains(target))
            .map(|target| {
                advanced
                    .iter()
                    .find(|held| *held == &target)
                    .cloned()
                    .unwrap_or(target)
            })
            .take(MAX_DEMAND)
            .collect();
        if let Some(running) = &self.running
            && !self.desired.contains(&running.target)
        {
            running.cancelled.store(true, Ordering::Release);
        }
    }

    fn start(&mut self) -> Option<(u64, Target, Arc<AtomicBool>)> {
        if self.running.is_some() {
            return None;
        }
        let target = self
            .desired
            .iter()
            .find(|target| !self.failed.contains(target))?
            .clone();
        self.ticket = self.ticket.wrapping_add(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.running = Some(Running {
            ticket: self.ticket,
            target: target.clone(),
            cancelled: Arc::clone(&cancelled),
        });
        Some((self.ticket, target, cancelled))
    }

    /// `None` when the answer is spent here: a miss with another
    /// reference to try re-queues itself at the front, and the
    /// caller's next pump asks that reference instead.
    fn finish(&mut self, ticket: u64, succeeded: bool) -> Option<Target> {
        if self.running.as_ref()?.ticket != ticket {
            return None;
        }
        let mut running = self.running.take()?;
        let wanted =
            self.desired.contains(&running.target) && !running.cancelled.load(Ordering::Acquire);
        if !wanted {
            return None;
        }
        if !succeeded && running.target.attempt + 1 < running.target.references.len() {
            running.target.attempt += 1;
            if let Some(at) = self
                .desired
                .iter()
                .position(|target| target == &running.target)
            {
                self.desired[at] = running.target;
            } else {
                self.desired.insert(0, running.target);
            }
            return None;
        }
        // Only a miss is remembered. A success whose bytes are
        // later released under memory pressure must be asked
        // for again when its surface returns.
        if !succeeded {
            self.failed.push(running.target.clone());
        } else {
            let key = MediaKey::new(running.target.jid.clone(), running.target.id.clone());
            self.evicted_visible.remove(&key);
        }
        Some(running.target)
    }

    /// Remember a target admission can never take, like a
    /// cache miss: it must not occupy demand or hold
    /// `awaiting_cached_media` open for this surface's epoch.
    fn note_failed(&mut self, target: Target) {
        if !self.failed.contains(&target) {
            self.failed.push(target);
        }
    }
}

/// Which gallery tiles to hydrate, in asking order, under the
/// budget the sweep will enforce: the ones on screen first, in
/// display order, while they fit beside what the viewport
/// already holds — visible tiles are not exempt from the
/// allowance, or a screen of full-size originals held multiples
/// of it — then the newest of the rest while the total held
/// fits. A tile that does not fit is skipped, not fatal: a
/// smaller neighbour behind it may still fit, and the sweep
/// makes room for the visible ones by releasing off-screen
/// bytes except those pinned or unavailable for reload.
fn gallery_candidate_order(
    candidates: &[(i64, MediaKey, usize)],
    visible: &[MediaKey],
    held_visible: usize,
    held_total: usize,
    budget_bytes: usize,
) -> Vec<MediaKey> {
    let mut order: Vec<MediaKey> = Vec::new();
    let mut visible_weight = held_visible;
    for key in visible {
        let Some((_, _, estimate)) = candidates.iter().find(|(_, candidate, _)| candidate == key)
        else {
            continue;
        };
        if !order.contains(key) && visible_weight.saturating_add(*estimate) <= budget_bytes {
            visible_weight = visible_weight.saturating_add(*estimate);
            order.push(key.clone());
        }
    }
    let mut total = held_total.max(visible_weight);
    let mut rest: Vec<&(i64, MediaKey, usize)> = candidates
        .iter()
        .filter(|(_, key, _)| !order.contains(key) && !visible.contains(key))
        .collect();
    rest.sort_by_key(|(timestamp_ms, _, _)| std::cmp::Reverse(*timestamp_ms));
    for (_, key, estimate) in rest {
        if total.saturating_add(*estimate) > budget_bytes {
            continue;
        }
        total = total.saturating_add(*estimate);
        if !order.contains(key) {
            order.push(key.clone());
        }
    }
    order
}

impl WhatsAppApp {
    /// Whether this message's bytes can be read back by key:
    /// a cache reference is held and a cache is attached to
    /// answer it, on every transport.
    pub fn has_media_reference(&self, message: &ChatMessage) -> bool {
        !Target::reference(message).is_empty() && self.media_cache().is_some()
    }

    /// Let cache-only hydration finish before automatic network improvements.
    pub fn awaiting_cached_media(&self, jid: &str, message: &ChatMessage) -> bool {
        self.has_media_reference(message)
            && !self.media_materialization.failed.iter().any(|target| {
                target.generation == self.document_state_generation
                    && target.account.0 == self.account_jid
                    && target.account.1 == self.account_lid
                    && target.jid == self.resolve_media_key(jid, &message.id).chat()
                    && target.matches(message)
            })
    }

    fn materialization_owner(&self, cx: &App) -> Option<Owner> {
        if self.showing_settings(cx)
            || self.paste_preview_showing()
            || !matches!(
                self.app_state,
                AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. }
            )
        {
            return None;
        }
        let viewer = self.viewer.read(cx);
        if let (Some(jid), Some(id)) = (viewer.jid(), viewer.current_id()) {
            return Some(Owner::Viewer(jid.into(), id.into()));
        }
        if self.destination == Destination::Status {
            return self.status_pane.shown().map(|id| Owner::Status(id.into()));
        }
        if let Some(scope) = self.gallery_scope() {
            return Some(Owner::Gallery(scope));
        }
        self.visible_chat.clone().map(Owner::Conversation)
    }

    /// The gallery surface that is up, if any, and its scope:
    /// `Some(None)` is the global hub, whose tiles come from
    /// every chat; `Some(Some(jid))` a hub scoped to one chat
    /// or an info drawer's strip. One decision for hydration
    /// demand and for retained-media allowance. The global hub
    /// used to answer `None` here, so its tiles were never
    /// reported visible, never hydrated, and stayed blank
    /// wherever the sweep had cleared their bytes.
    pub(super) fn gallery_scope(&self) -> Option<Option<String>> {
        if self.media_hub_open && self.media_hub_tab == MediaHubTab::Media {
            return Some(self.media_hub_chat.clone());
        }
        if let Some(info) = &self.contact_info {
            return Some(Some(info.jid.clone()));
        }
        self.group_info.as_ref().map(|info| Some(info.jid.clone()))
    }

    pub(super) fn reconcile_media_owner(&mut self, cx: &mut App) {
        // The owner is tracked on every transport, not only
        // where frames defer their media: on the web the
        // gallery owner was never recorded, so closing the
        // gallery never ran the cleanup below and its pages
        // held their media for the life of the tab.
        let owner = self.materialization_owner(cx);
        let previous = self.media_materialization.owner.clone();
        self.media_materialization.surface(owner.clone());
        // Leaving a gallery or the viewer releases what that
        // surface was holding beyond the retained budget, instead
        // of waiting for some unrelated event to sweep.
        if self
            .media_materialization
            .playback_changed(&self.active_media, self.pending_media_request.as_ref())
            || (previous != owner
                && matches!(previous, Some(Owner::Gallery(_) | Owner::Viewer(..))))
        {
            self.sweep_retained_media(cx);
        }
    }

    /// A message wherever this window holds it: timeline row,
    /// shared page, or the viewer's fallback copy.
    fn held_message(&self, jid: &str, id: &str, cx: &App) -> Option<ChatMessage> {
        self.chat_named(jid)
            .and_then(|chat| chat.messages.iter().find(|m| m.id == id).cloned())
            .or_else(|| self.shared_message(jid, id))
            .or_else(|| {
                self.viewer
                    .read(cx)
                    .showing()
                    .and_then(|viewer| viewer.fallback_message(id).cloned())
            })
    }

    /// Called after the connected view has reconciled its visible surfaces.
    pub fn note_media_surface(&mut self, cx: &mut Context<Self>) {
        self.reconcile_media_owner(cx);
        let owner = self.media_materialization.owner.clone();
        if owner.is_none() {
            return;
        }
        let row = match &owner {
            Some(Owner::Status(id)) => Some((STATUS_BROADCAST_JID.to_string(), id.clone())),
            Some(Owner::Viewer(jid, id)) => Some((jid.clone(), id.clone())),
            _ => None,
        };
        if let Some((jid, id)) = row {
            let canonical = self.resolve_media_key(&jid, &id).chat().to_string();
            let in_timeline = self
                .chat_named(&canonical)
                .is_some_and(|chat| chat.messages.iter().any(|m| m.id == id));
            let targets = self
                .held_message(&canonical, &id, cx)
                .and_then(|message| {
                    let owner = owner.clone().expect("row has an owner");
                    // A shared item the timeline never loaded
                    // hydrates like a gallery tile; a timeline row
                    // keeps the timeline's own reference.
                    if in_timeline {
                        Target::new(self, owner, &canonical, &message)
                    } else {
                        Target::new_gallery(self, owner, &canonical, &message)
                    }
                })
                .into_iter()
                .collect();
            self.media_materialization.set_desired(targets);
        }
        if let Some(Owner::Gallery(scope)) = &owner {
            let targets = self.gallery_targets(scope.as_deref(), owner.clone().expect("gallery"));
            self.media_materialization.set_desired(targets);
        }
        if !matches!(owner, Some(Owner::Conversation(_))) {
            self.pump_materialization(cx);
        }
    }

    /// The gallery tiles still missing their bytes that the
    /// budget admits, from the shared page and the loaded
    /// timelines alike. Demand is bounded by bytes as well as
    /// count, in the sweep's own priority order, so a long
    /// gallery cannot pile full photos into memory by re-asking
    /// on every render, and scrolling to older tiles replaces
    /// what is resident instead of finding the budget spent.
    fn gallery_targets(&self, scope: Option<&str>, owner: Owner) -> Vec<Target> {
        // The chats whose tiles this gallery draws: the scoped
        // chat under either spelling, or every chat for the
        // global hub, mirroring what the hub renders.
        let scoped_chats: Vec<String> = match scope {
            Some(jid) => {
                let mut chats = vec![jid.to_string()];
                if let Some(page) = self.shared_media_page(jid, MediaHubTab::Media) {
                    for item in &page.items {
                        if !chats.contains(&item.chat_jid) {
                            chats.push(item.chat_jid.clone());
                        }
                    }
                }
                chats
            }
            None => Vec::new(),
        };
        // Payloads already resident, counted once however many
        // holders name them, and the viewport's share of them.
        let mut held_payloads: HashMap<usize, usize> = HashMap::new();
        let mut held_visible_payloads: HashMap<usize, usize> = HashMap::new();
        let visible = &self.media_materialization.gallery_visible;
        // Admission counts what the sweep would keep ahead of
        // these candidates: the viewport, this gallery's own
        // chats, and irreplaceable bytes anywhere. Evictable
        // bytes in other chats yield to the gallery and do not
        // block its tiles — counting them left a drawer's
        // thumbnails blank behind the conversation behind it.
        let global = scope.is_none();
        let mut note_held = |key: &MediaKey, media: &MediaContent| {
            if media.data.is_empty() {
                return;
            }
            let payload = Arc::as_ptr(&media.data) as usize;
            if visible.contains(key) {
                held_visible_payloads.insert(payload, media.data.len());
            }
            if global
                || scoped_chats.iter().any(|chat| chat == key.chat())
                || visible.contains(key)
                || !super::media_ctl::media_recoverable(media)
            {
                held_payloads.insert(payload, media.data.len());
            }
        };
        for chat in &self.chats {
            for message in &chat.messages {
                if let Some(media) = &message.media {
                    note_held(&MediaKey::new(chat.jid.clone(), message.id.clone()), media);
                }
            }
        }
        for page in self.shared_media.values() {
            for item in &page.items {
                if let Some(media) = &item.media {
                    note_held(
                        &MediaKey::new(item.chat_jid.clone(), item.message_id.clone()),
                        media,
                    );
                }
            }
        }
        let held_total: usize = held_payloads.values().sum();
        let held_visible: usize = held_visible_payloads.values().sum();

        let mut candidates: Vec<(i64, MediaKey, std::borrow::Cow<'_, ChatMessage>)> = Vec::new();
        let mut seen: Vec<MediaKey> = Vec::new();
        fn consider<'a>(
            seen: &mut Vec<MediaKey>,
            timestamp_ms: i64,
            key: MediaKey,
            message: std::borrow::Cow<'a, ChatMessage>,
            candidates: &mut Vec<(i64, MediaKey, std::borrow::Cow<'a, ChatMessage>)>,
        ) {
            if !seen.contains(&key) && !Target::tile_reference(&message).is_empty() {
                seen.push(key.clone());
                candidates.push((timestamp_ms, key, message));
            }
        }
        if let Some(jid) = scope
            && let Some(page) = self.shared_media_page(jid, MediaHubTab::Media)
        {
            for item in &page.items {
                let key = MediaKey::new(item.chat_jid.clone(), item.message_id.clone());
                consider(
                    &mut seen,
                    item.timestamp_ms,
                    key,
                    std::borrow::Cow::Owned(shared_item_message(item)),
                    &mut candidates,
                );
            }
        }
        for chat in &self.chats {
            let drawn = match scope {
                Some(_) => scoped_chats.contains(&chat.jid),
                None => !chat.is_status && !chat.jid.ends_with("@newsletter"),
            };
            if !drawn {
                continue;
            }
            for message in &chat.messages {
                let key = MediaKey::new(chat.jid.clone(), message.id.clone());
                consider(
                    &mut seen,
                    message.timestamp.timestamp_millis(),
                    key,
                    std::borrow::Cow::Borrowed(message),
                    &mut candidates,
                );
            }
        }
        // Failed targets are out before admission charges
        // anything: a missing original with no preview key
        // used to consume the whole allowance in the ordering
        // and then be filtered from the output, keeping
        // smaller cached neighbours blank on every recompute.
        // The charge is the reserve — the largest reference
        // the tile may land — not the preview it asks first.
        let order = gallery_candidate_order(
            &candidates
                .iter()
                .filter(|(_, key, message)| {
                    Target::new_gallery_tile(self, owner.clone(), key.chat(), message)
                        .is_some_and(|target| !self.media_materialization.failed.contains(&target))
                })
                .map(|(timestamp_ms, key, message)| {
                    let estimate = Target::tile_reference(message)
                        .iter()
                        .map(|reference| reference.estimate)
                        .max()
                        .unwrap_or(PREVIEW_ESTIMATE);
                    (
                        *timestamp_ms,
                        key.clone(),
                        self.media_materialization.admission_estimate(key, estimate),
                    )
                })
                .collect::<Vec<_>>(),
            visible,
            self.media_materialization.visible_charge(held_visible),
            held_total,
            BUDGET,
        );
        let mut by_key: HashMap<MediaKey, std::borrow::Cow<'_, ChatMessage>> = HashMap::new();
        for (_, key, message) in candidates {
            by_key.entry(key).or_insert(message);
        }
        order
            .into_iter()
            .filter_map(|key| {
                let message = by_key.remove(&key)?;
                Target::new_gallery_tile(self, owner.clone(), key.chat(), &message)
            })
            .filter(|target| !self.media_materialization.failed.contains(target))
            .take(MAX_DEMAND)
            .collect()
    }

    /// The tiles a gallery paint showed, each with its chat.
    /// Scrolling reports the new viewport here, and demand plus
    /// eviction re-aim at it: off-screen bytes beyond the budget
    /// are released so the tiles now on screen can hydrate,
    /// however old they are. The global hub reports too, with
    /// no scope.
    pub fn note_visible_gallery_tiles(
        &mut self,
        scope: Option<String>,
        tiles: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let owner = self.materialization_owner(cx);
        if owner != Some(Owner::Gallery(scope.clone())) {
            return;
        }
        self.media_materialization.surface(owner.clone());
        let visible: Vec<MediaKey> = tiles
            .iter()
            .map(|(chat, id)| self.resolve_media_key(chat, id))
            .collect();
        if !self.media_materialization.set_gallery_visible(visible) {
            return;
        }
        self.sweep_retained_media(cx);
        let targets = self.gallery_targets(scope.as_deref(), owner.expect("gallery owner"));
        self.media_materialization.set_desired(targets);
        self.pump_materialization(cx);
    }

    /// Visible gallery tiles, for the retained-media sweep to
    /// keep while it releases everything off screen.
    pub(super) fn gallery_visible_keys(&self) -> &[MediaKey] {
        if matches!(self.media_materialization.owner, Some(Owner::Gallery(_))) {
            &self.media_materialization.gallery_visible
        } else {
            &[]
        }
    }

    pub(super) fn conversation_visible_keys(&self) -> &[MediaKey] {
        if matches!(
            self.media_materialization.owner,
            Some(Owner::Conversation(_))
        ) {
            &self.media_materialization.conversation_visible
        } else {
            &[]
        }
    }

    pub(super) fn note_evicted_visible(&mut self, key: MediaKey, weight: usize) {
        self.media_materialization.note_evicted_visible(key, weight);
    }

    /// The list reports only rows intersecting its viewport,
    /// excluding overdraw. The reported set is also the sweep's
    /// keep set, and admission follows the budget in display
    /// order: an album whose tiles cannot all fit loads the
    /// ones that can instead of each refill evicting its
    /// visible neighbour.
    pub fn note_visible_media(&mut self, jid: String, ids: Vec<String>, cx: &mut Context<Self>) {
        let owner = self.materialization_owner(cx);
        if owner != Some(Owner::Conversation(jid.clone())) {
            return;
        }
        self.media_materialization.surface(owner.clone());
        let visible: Vec<MediaKey> = ids
            .iter()
            .map(|id| MediaKey::new(jid.clone(), id.clone()))
            .collect();
        if self.media_materialization.set_conversation_visible(visible) {
            self.sweep_retained_media(cx);
        }
        let Some(chat) = self.chat_named(&jid) else {
            return;
        };
        let held_visible: usize = ids
            .iter()
            .filter_map(|id| chat.messages.iter().find(|m| &m.id == id))
            .filter_map(|message| message.media.as_ref())
            .map(|media| media.data.len())
            .sum();
        let mut weight = self.media_materialization.visible_charge(held_visible);
        let mut targets = Vec::new();
        let mut unadmittable = Vec::new();
        for id in &ids {
            let Some(message) = chat.messages.iter().find(|m| &m.id == id) else {
                continue;
            };
            let Some(mut target) = Target::new(
                self,
                owner.clone().expect("conversation owner checked"),
                &jid,
                message,
            ) else {
                continue;
            };
            // A failed target charges nothing: its estimate
            // used to consume the allowance before demand
            // filtering dropped it, blanking smaller neighbours.
            if self.media_materialization.failed.contains(&target) {
                continue;
            }
            let key = self.resolve_media_key(&jid, id);
            let evicted = self.media_materialization.admission_estimate(&key, 0);
            let remaining = BUDGET.saturating_sub(weight);
            // The earliest reference whose reserve fits what
            // is left: a full file over the remaining budget
            // falls back to its cached thumbnail instead of
            // skipping the photo whole.
            match target.fit(remaining).filter(|_| evicted <= remaining) {
                Some((attempt, reserve)) => {
                    target.attempt = attempt;
                    weight = weight.saturating_add(evicted.max(reserve));
                    targets.push(target);
                }
                None => {
                    // No reference could ever fit the budget,
                    // even an empty viewport: record the miss
                    // instead of leaving the target neither run
                    // nor failed, which held
                    // `awaiting_cached_media` true and blocked
                    // the automatic preview request forever.
                    if target.fit(BUDGET).is_none() {
                        unadmittable.push(target);
                    }
                }
            }
        }
        for target in unadmittable {
            self.media_materialization.note_failed(target);
        }
        self.media_materialization.set_desired(targets);
        self.pump_materialization(cx);
    }

    fn target_is_current(&self, target: &Target, cx: &App) -> bool {
        target.generation == self.document_state_generation
            && target.account == (self.account_jid.clone(), self.account_lid.clone())
            && self.materialization_owner(cx).as_ref() == Some(&target.owner)
            && self
                .held_message(target.timeline_jid(), &target.id, cx)
                .is_some_and(|message| target.matches(&message))
    }

    fn pump_materialization(&mut self, cx: &mut Context<Self>) {
        self.reconcile_media_owner(cx);
        let Some(cache) = self.media_cache() else {
            return;
        };
        let desired = self
            .media_materialization
            .desired
            .iter()
            .filter(|target| self.target_is_current(target, cx))
            .cloned()
            .collect();
        self.media_materialization.set_desired(desired);
        let Some((ticket, target, cancelled)) = self.media_materialization.start() else {
            return;
        };
        // Asked here, on the UI thread, and only awaited in the
        // spawn below: the web cache answers by `spawn_local`
        // and a `window` fetch, neither of which exists on
        // GPUI's background workers, where this call used to run
        // and never answer — one stuck refill blocked every
        // later read behind it. The native directory moves its
        // disk read onto its own thread inside the call.
        let read = if cancelled.load(Ordering::Acquire) {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = tx.send(Err("materialization lost its owner".to_string()));
            rx
        } else {
            cache.read_deferred(target.key(), target.cap())
        };
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let result = read
                .await
                .map_err(|_| "the media cache stopped answering".to_string())
                .and_then(|answer| answer);
            let _ = entity.update(cx, |app, cx| {
                app.reconcile_media_owner(cx);
                if let Some(target) = app.media_materialization.finish(ticket, result.is_ok())
                    && app.target_is_current(&target, cx)
                {
                    if let Ok(bytes) = result {
                        let recipients: Vec<_> = app
                            .media_materialization
                            .desired
                            .iter()
                            .filter(|other| {
                                other.key() == target.key() && app.target_is_current(other, cx)
                            })
                            .cloned()
                            .collect();
                        for recipient in recipients {
                            // Every holder of this message takes the
                            // bytes: timeline row, shared page, and
                            // the viewer's fallback copy, so no
                            // surface keeps the placeholder another
                            // just filled. Only copies still matching
                            // the target are touched, and only this
                            // chat's: ids repeat across chats.
                            // The cache key stays: it is what makes
                            // releasing these bytes under memory
                            // pressure reversible, by asking the
                            // cache again when the surface returns.
                            let adopt = |media: &mut MediaContent| {
                                if recipient.preview() {
                                    media.data = Arc::clone(&bytes);
                                } else {
                                    media.adopt_full_bytes(Arc::clone(&bytes));
                                }
                            };
                            let source = recipient.timeline_jid();
                            for jid in std::iter::once(source)
                                .chain((source != recipient.jid).then_some(recipient.jid.as_str()))
                            {
                                if let Some(message) = app
                                    .find_chat_mut(jid)
                                    .and_then(|chat| {
                                        chat.messages.iter_mut().find(|m| m.id == recipient.id)
                                    })
                                    .filter(|message| recipient.matches(message))
                                {
                                    if let Some(media) = &mut message.media {
                                        adopt(media);
                                    }
                                    app.invalidate_message_cache(jid, cx);
                                }
                            }
                            for ((chat, _), page) in app.shared_media.iter_mut() {
                                for item in page.items.iter_mut().filter(|item| {
                                    item.message_id == recipient.id
                                        && (item.chat_jid == recipient.jid
                                            || chat == &recipient.jid)
                                }) {
                                    if let Some(media) = item
                                        .media
                                        .as_mut()
                                        .filter(|media| **media == recipient.expected)
                                    {
                                        adopt(media);
                                    }
                                }
                            }
                            app.viewer.update(cx, |viewer, cx| {
                                viewer.adopt_fallback_bytes(
                                    &recipient.id,
                                    &recipient.expected,
                                    Arc::clone(&bytes),
                                    recipient.preview(),
                                    cx,
                                );
                            });
                            app.decoded_images.borrow_mut().shift_remove(&recipient.id);
                            app.sticker_validation
                                .borrow_mut()
                                .shift_remove(&recipient.id);
                        }
                        // No pin for the just-landed target: it
                        // already holds its priority tier, and
                        // pinning it let a later, lower-priority
                        // original evict the visible tile ahead
                        // of it whenever the landed bytes
                        // outweighed their estimate.
                        app.sweep_retained_media(cx);
                    }
                    if matches!(target.owner, Owner::Status(_)) {
                        app.fetch_shown_status_after_cache(cx);
                    }
                    cx.notify();
                }
                app.pump_materialization(cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Materialization, Owner, Reference, Target, gallery_candidate_order};
    use crate::state::MediaKey;
    use oxidezap_core::{MediaType, fixtures};

    fn message(media_type: MediaType) -> oxidezap_core::ChatMessage {
        let mut message = fixtures::message("m1", fixtures::PEER, "");
        message.media = Some(fixtures::media(media_type));
        message
    }

    fn keys(references: &[Reference]) -> Vec<(&str, bool)> {
        references
            .iter()
            .map(|reference| (reference.key.as_str(), reference.preview))
            .collect()
    }

    #[test]
    fn a_gallery_tile_hydrates_a_photo_or_a_poster_never_a_film() {
        // Cached photo: the tile asks the thumbnail first and
        // the full photo behind it, the viewer the reverse, so
        // an evicted preview entry does not blank a tile whose
        // full file is still cached.
        let mut photo = message(MediaType::Image);
        photo.media.as_mut().unwrap().cache_key = Some("full".into());
        photo.media.as_mut().unwrap().preview_cache_key = Some("thumb".into());
        assert_eq!(
            keys(&Target::tile_reference(&photo)),
            [("thumb", true), ("full", false)]
        );
        assert_eq!(
            keys(&Target::gallery_reference(&photo)),
            [("full", false), ("thumb", true)]
        );
        // A tile's reads are capped at the retained budget.
        assert!(
            Target::tile_reference(&photo)
                .iter()
                .all(|reference| reference.cap == super::BUDGET)
        );
        // A preview in hand is enough for a tile: no upgrade.
        photo.media.as_mut().unwrap().data = std::sync::Arc::new(vec![1]);
        photo.media.as_mut().unwrap().data_is_preview = true;
        assert!(Target::tile_reference(&photo).is_empty());
        photo.media.as_mut().unwrap().data = std::sync::Arc::new(Vec::new());
        photo.media.as_mut().unwrap().data_is_preview = false;
        // Preview-only photo: the thumbnail.
        photo.media.as_mut().unwrap().cache_key = None;
        assert_eq!(keys(&Target::gallery_reference(&photo)), [("thumb", true)]);
        // Video: the poster, even when the film itself is cached.
        let mut video = message(MediaType::Video);
        video.media.as_mut().unwrap().cache_key = Some("film".into());
        video.media.as_mut().unwrap().preview_cache_key = Some("poster".into());
        assert_eq!(keys(&Target::gallery_reference(&video)), [("poster", true)]);
        // Film cached but no poster: nothing a tile can show.
        video.media.as_mut().unwrap().preview_cache_key = None;
        assert!(Target::gallery_reference(&video).is_empty());
        // Bytes already in hand need no hydration.
        photo.media.as_mut().unwrap().data = std::sync::Arc::new(vec![1]);
        photo.media.as_mut().unwrap().data_is_preview = false;
        assert!(Target::gallery_reference(&photo).is_empty());
    }

    #[test]
    fn finished_playback_releases_the_reservation_without_scrolling() {
        use super::ActiveMedia;
        let playing = ActiveMedia::Audio {
            message_id: "voice".into(),
        };
        let mut state = Materialization::default();
        state.record_reservation(6, &playing, None);
        assert!(!state.playback_changed(&playing, None));
        assert!(state.playback_changed(&ActiveMedia::None, None));
        state.record_reservation(0, &ActiveMedia::None, None);
        assert_eq!(state.visible_charge(0), 0);
    }

    #[test]
    fn rekey_keeps_the_source_timeline_of_a_running_read() {
        let mut state = Materialization::default();
        let mut pending = target("m1");
        pending.owner = Owner::Conversation("chat".into());
        state.set_desired(vec![pending]);
        let (ticket, _, _) = state.start().unwrap();
        state.rekey(
            &MediaKey::new("chat", "m1"),
            &MediaKey::new("123@lid", "m1"),
        );
        let landed = state.finish(ticket, true).unwrap();
        assert_eq!(landed.timeline_jid(), "chat");
        assert_eq!(landed.jid, "123@lid");
    }

    fn target(id: &str) -> Target {
        target_with(id, vec![("key", false)])
    }

    fn target_with(id: &str, references: Vec<(&str, bool)>) -> Target {
        let message = message(MediaType::Image);
        Target {
            owner: Owner::Gallery(Some("chat".into())),
            generation: 0,
            account: (None, None),
            jid: "chat".into(),
            id: id.into(),
            expected: message.media.unwrap(),
            references: references
                .into_iter()
                .map(|(key, preview)| Reference {
                    key: format!("{key}-{id}"),
                    preview,
                    cap: super::BUDGET,
                    estimate: 1,
                })
                .collect(),
            attempt: 0,
        }
    }

    /// Visible tiles are admitted first, in display order, but
    /// not past the allowance: a screen of originals used to
    /// load multiples of the budget, and scrolling to older
    /// tiles stacked them on top of the newest already held.
    #[test]
    fn visible_gallery_tiles_are_admitted_within_the_budget() {
        let key = |id: &str| MediaKey::new("chat", id);
        // Newest first by timestamp: n3, n2, n1, then the
        // older tiles a scroll brought into view. Each weighs 4
        // against a budget of 12.
        let candidates: Vec<(i64, MediaKey, usize)> = [
            (300, "n3"),
            (200, "n2"),
            (100, "n1"),
            (20, "o2"),
            (10, "o1"),
        ]
        .into_iter()
        .map(|(timestamp, id)| (timestamp, key(id), 4))
        .collect();
        let visible = vec![key("o2"), key("o1")];
        let mut state = Materialization::default();
        state.surface(Some(Owner::Gallery(None)));
        state.reserved_offscreen = 6;
        let held = state.visible_charge(0);
        assert!(gallery_candidate_order(&[(1, key("o2"), 8)], &visible, held, 6, 12).is_empty());
        assert_eq!(12usize.saturating_sub(held), 6);
        // Budget spent off screen: the visible older tiles are
        // still admitted (the sweep releases the newest to pay
        // for them), and nothing off screen is.
        assert_eq!(
            gallery_candidate_order(&candidates, &visible, 0, 12, 12),
            [key("o2"), key("o1")]
        );
        // The viewport already holds 8: only one more visible
        // tile fits, in display order.
        assert_eq!(
            gallery_candidate_order(&candidates, &visible, 8, 8, 12),
            [key("o2")]
        );
        // Room in the budget: visible first, then newest rest
        // while the total fits.
        assert_eq!(
            gallery_candidate_order(&candidates, &visible, 0, 0, 12),
            [key("o2"), key("o1"), key("n3")]
        );
        // Nothing reported visible yet: newest first within the
        // budget, and a full budget asks for nothing off screen.
        assert_eq!(
            gallery_candidate_order(&candidates, &[], 0, 0, 12),
            [key("n3"), key("n2"), key("n1")]
        );
        assert!(gallery_candidate_order(&candidates, &[], 0, 12, 12).is_empty());
        // The same id in another chat is not the visible tile.
        let other = vec![MediaKey::new("other", "o2")];
        assert_eq!(
            gallery_candidate_order(&candidates, &other, 0, 12, 12),
            Vec::<MediaKey>::new()
        );
    }

    #[test]
    fn a_cache_miss_frees_its_demand_slot_and_a_success_is_not_a_miss() {
        let mut materialization = Materialization::default();
        materialization.surface(Some(Owner::Gallery(Some("chat".into()))));
        materialization.set_desired(vec![target("a"), target("b")]);
        let (ticket, asked, _) = materialization.start().expect("first demand");
        assert_eq!(asked.id, "a");
        materialization.finish(ticket, false);
        // The miss no longer occupies demand: b is asked next, and
        // re-asking the same surface does not resurrect a.
        materialization.set_desired(vec![target("a"), target("b")]);
        let (ticket, asked, _) = materialization.start().expect("next demand");
        assert_eq!(asked.id, "b");
        materialization.finish(ticket, true);
        // A success released later can be asked again.
        materialization.set_desired(vec![target("b")]);
        let (ticket, asked, _) = materialization.start().expect("re-asked after release");
        assert_eq!(asked.id, "b");
        materialization.finish(ticket, true);
        // Leaving the surface ends the miss epoch.
        materialization.surface(Some(Owner::Conversation("chat".into())));
        materialization.set_desired(vec![target("a")]);
        assert!(materialization.start().is_some());
    }

    /// A preview miss is not a photo miss: the full reference
    /// behind it is asked next, and only exhausting every
    /// reference records the failure.
    #[test]
    fn a_preview_miss_falls_back_to_the_full_file() {
        let mut materialization = Materialization::default();
        materialization.surface(Some(Owner::Gallery(Some("chat".into()))));
        let photo = target_with("a", vec![("thumb", true), ("full", false)]);
        materialization.set_desired(vec![photo.clone(), target("b")]);
        let (ticket, asked, _) = materialization.start().expect("preview asked");
        assert_eq!(asked.key(), "thumb-a");
        assert!(materialization.finish(ticket, false).is_none());
        // Regenerating demand mid-fallback does not cancel it.
        materialization.set_desired(vec![photo, target("b")]);
        let (ticket, asked, cancelled) = materialization.start().expect("full asked");
        assert_eq!(asked.key(), "full-a");
        assert!(!cancelled.load(super::Ordering::Acquire));
        let landed = materialization.finish(ticket, true).expect("full landed");
        assert_eq!(landed.key(), "full-a");
        assert!(!landed.preview());
    }

    /// Admission reserves the largest reference a target may
    /// land, and a reference that cannot fit falls back to
    /// the next one instead of skipping the photo: two
    /// gallery tiles admitted as previews used to load two
    /// 7 MiB originals under a 12 MiB budget, the second
    /// evicting the first; a 20 MiB conversation photo used
    /// to skip its cached thumbnail whole.
    #[test]
    fn admission_reserves_the_fallback_and_falls_back_to_the_thumbnail() {
        const MIB: usize = 1024 * 1024;
        let sized = |id: &str, references: Vec<(&str, bool, usize)>| {
            let mut target = target_with(
                id,
                references
                    .iter()
                    .map(|(key, preview, _)| (*key, *preview))
                    .collect(),
            );
            for (reference, (_, _, estimate)) in target.references.iter_mut().zip(references.iter())
            {
                reference.estimate = *estimate;
            }
            target
        };

        // Gallery tile: preview first, original behind it.
        // The reserve is the original, so only one of two
        // such visible tiles is admitted under the budget.
        let tile = sized(
            "a",
            vec![("thumb", true, 128 * 1024), ("full", false, 7 * MIB)],
        );
        assert_eq!(tile.reserve(0), 7 * MIB);
        let key = |id: &str| MediaKey::new("chat", id);
        let candidates = vec![
            (20, key("a"), tile.reserve(0)),
            (10, key("b"), tile.reserve(0)),
        ];
        assert_eq!(
            gallery_candidate_order(&candidates, &[key("a"), key("b")], 0, 0, 12 * MIB),
            [key("a")]
        );

        // Conversation photo: full first, thumbnail behind
        // it. What fits decides where asking starts.
        let photo = sized(
            "c",
            vec![("full", false, 20 * MIB), ("thumb", true, 128 * 1024)],
        );
        assert_eq!(photo.fit(24 * MIB), Some((0, 20 * MIB)));
        assert_eq!(photo.fit(12 * MIB), Some((1, 128 * 1024)));
        assert_eq!(photo.fit(64 * 1024), None);
        // Nothing fits even an empty budget: the caller
        // records the miss rather than awaiting forever.
        let huge = sized("d", vec![("full", false, 20 * MIB)]);
        assert_eq!(huge.fit(12 * MIB), None);
    }
}
