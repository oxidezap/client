//! Cache-only hydration owned by the surface that is actually drawn.

use super::*;
use oxidezap_core::STATUS_BROADCAST_JID;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_DEMAND: usize = 64;
const MAX_READ_BYTES: usize = oxidezap_core::WEB_MEDIA_BUDGET_BYTES as usize;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Owner {
    Conversation(String),
    Status(String),
    Viewer(String, String),
    /// A scoped media hub or an info drawer, by chat: its tiles
    /// are shared items the timeline may never have loaded, and
    /// nothing else hydrates those.
    Gallery(String),
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    owner: Owner,
    generation: u64,
    account: (Option<String>, Option<String>),
    jid: String,
    id: String,
    expected: MediaContent,
    key: String,
    preview: bool,
}

impl Target {
    fn reference(message: &ChatMessage) -> Option<(&String, bool)> {
        let media = message.media.as_ref()?;
        if message.revoked || (!media.data.is_empty() && !media.data_is_preview) {
            return None;
        }
        media
            .cache_key
            .as_ref()
            .map(|key| (key, false))
            .or_else(|| {
                media.data.is_empty().then_some(())?;
                media.preview_cache_key.as_ref().map(|key| (key, true))
            })
    }

    /// What a gallery tile can show from cache: a photo's full
    /// bytes, or a video's poster. A video's full-file key is
    /// never a poster, and reading it for a tile would put the
    /// whole film in `data` where a still is expected.
    fn gallery_reference(message: &ChatMessage) -> Option<(&String, bool)> {
        let media = message.media.as_ref()?;
        if message.revoked || (!media.data.is_empty() && !media.data_is_preview) {
            return None;
        }
        match media.media_type {
            oxidezap_core::MediaType::Image => media
                .cache_key
                .as_ref()
                .map(|key| (key, false))
                .or_else(|| {
                    media.data.is_empty().then_some(())?;
                    media.preview_cache_key.as_ref().map(|key| (key, true))
                }),
            oxidezap_core::MediaType::Video => {
                media.data.is_empty().then_some(())?;
                media.preview_cache_key.as_ref().map(|key| (key, true))
            }
            _ => None,
        }
    }

    fn new(app: &WhatsAppApp, owner: Owner, jid: &str, message: &ChatMessage) -> Option<Self> {
        Self::with_reference(app, owner, jid, message, Self::reference(message)?)
    }

    /// What a gallery tile can show: a preview already in hand is
    /// enough for a tile, so it never upgrades itself to the full
    /// photo; with nothing in hand the preview key wins over the
    /// full key. The viewer keeps `gallery_reference`, which asks
    /// for the full photo.
    fn tile_reference(message: &ChatMessage) -> Option<(&String, bool)> {
        let media = message.media.as_ref()?;
        if message.revoked || !media.data.is_empty() {
            return None;
        }
        match media.media_type {
            oxidezap_core::MediaType::Image => media
                .preview_cache_key
                .as_ref()
                .map(|key| (key, true))
                .or_else(|| media.cache_key.as_ref().map(|key| (key, false))),
            oxidezap_core::MediaType::Video => {
                media.preview_cache_key.as_ref().map(|key| (key, true))
            }
            _ => None,
        }
    }

    fn new_gallery_tile(
        app: &WhatsAppApp,
        owner: Owner,
        jid: &str,
        message: &ChatMessage,
    ) -> Option<Self> {
        Self::with_reference(app, owner, jid, message, Self::tile_reference(message)?)
    }

    fn new_gallery(
        app: &WhatsAppApp,
        owner: Owner,
        jid: &str,
        message: &ChatMessage,
    ) -> Option<Self> {
        Self::with_reference(app, owner, jid, message, Self::gallery_reference(message)?)
    }

    fn with_reference(
        app: &WhatsAppApp,
        owner: Owner,
        jid: &str,
        message: &ChatMessage,
        (key, preview): (&String, bool),
    ) -> Option<Self> {
        let media = message.media.as_ref()?;
        Some(Self {
            owner,
            generation: app.document_state_generation,
            account: (app.account_jid.clone(), app.account_lid.clone()),
            jid: jid.into(),
            id: message.id.clone(),
            expected: media.clone(),
            key: key.clone(),
            preview,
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
    /// The gallery tiles the last paint actually showed, in
    /// display order. Demand and eviction follow these, not
    /// the newest tiles: a gallery scrolled to its older end
    /// hydrates what is on screen and lets the newest go,
    /// instead of every older tile staying a placeholder once
    /// the newest fill the byte budget.
    gallery_visible: Vec<String>,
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
    fn surface(&mut self, owner: Option<Owner>) {
        if self.owner == owner {
            return;
        }
        self.owner = owner;
        self.gallery_visible.clear();
        // A cache miss is remembered for this surface's epoch
        // only: leaving and returning may find the bytes cached
        // by then, and the set cannot grow across surfaces.
        self.failed.clear();
        self.set_desired(Vec::new());
    }

    fn set_desired(&mut self, desired: Vec<Target>) {
        // Misses never occupy demand slots: the next candidates
        // behind them are asked instead of the same miss forever.
        self.desired = desired
            .into_iter()
            .filter(|target| !self.failed.contains(target))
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

    fn finish(&mut self, ticket: u64, succeeded: bool) -> Option<Target> {
        if self.running.as_ref()?.ticket != ticket {
            return None;
        }
        let running = self.running.take()?;
        let wanted =
            self.desired.contains(&running.target) && !running.cancelled.load(Ordering::Acquire);
        if wanted {
            // Only a miss is remembered. A success whose bytes are
            // later released under memory pressure must be asked
            // for again when its surface returns.
            if !succeeded {
                self.failed.push(running.target.clone());
            }
            Some(running.target)
        } else {
            None
        }
    }
}

/// Which gallery tiles to hydrate, in asking order: the ones
/// on screen first, in display order, then the newest of the
/// rest. The byte budget only bounds the rest — visible tiles
/// are asked for however much the newest already hold, and
/// the sweep releases off-screen bytes to make room, so
/// scrolling to older tiles replaces what is resident instead
/// of finding the budget spent on tiles nobody is looking at.
fn gallery_candidate_order(
    candidates: &[(i64, &str)],
    visible: &[String],
    held_bytes: usize,
    budget_bytes: usize,
) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for id in visible {
        if candidates.iter().any(|(_, candidate)| candidate == id) && !order.contains(id) {
            order.push(id.clone());
        }
    }
    if held_bytes < budget_bytes {
        let mut rest: Vec<(i64, &str)> = candidates
            .iter()
            .copied()
            .filter(|(_, id)| !order.iter().any(|seen| seen == id))
            .collect();
        rest.sort_by_key(|(timestamp_ms, _)| std::cmp::Reverse(*timestamp_ms));
        for (_, id) in rest {
            if !order.iter().any(|seen| seen == id) {
                order.push(id.to_string());
            }
        }
    }
    order
}

impl WhatsAppApp {
    /// Whether this message's bytes can be read back by key:
    /// a cache reference is held and a cache is attached to
    /// answer it, on every transport.
    pub fn has_media_reference(&self, message: &ChatMessage) -> bool {
        Target::reference(message).is_some() && self.media_cache().is_some()
    }

    /// Let cache-only hydration finish before automatic network improvements.
    pub fn awaiting_cached_media(&self, jid: &str, message: &ChatMessage) -> bool {
        self.has_media_reference(message)
            && !self.media_materialization.failed.iter().any(|target| {
                target.generation == self.document_state_generation
                    && target.account.0 == self.account_jid
                    && target.account.1 == self.account_lid
                    && target.jid == jid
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
        if let Some(jid) = self.gallery_surface_jid() {
            return Some(Owner::Gallery(jid.to_string()));
        }
        self.visible_chat.clone().map(Owner::Conversation)
    }

    /// The chat whose gallery surface is up, if any: the media
    /// hub's media tab or an info drawer's strip. One decision
    /// for hydration demand and for retained-media allowance.
    pub(super) fn gallery_surface_jid(&self) -> Option<&str> {
        if self.media_hub_open && self.media_hub_tab == MediaHubTab::Media {
            return self.media_hub_chat.as_deref();
        }
        if let Some(info) = &self.contact_info {
            return Some(&info.jid);
        }
        self.group_info.as_ref().map(|info| info.jid.as_str())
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
        if previous != owner && matches!(previous, Some(Owner::Gallery(_) | Owner::Viewer(..))) {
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
            let in_timeline = self
                .chat_named(&jid)
                .is_some_and(|chat| chat.messages.iter().any(|m| m.id == id));
            let targets = self
                .held_message(&jid, &id, cx)
                .and_then(|message| {
                    let owner = owner.clone().expect("row has an owner");
                    // A shared item the timeline never loaded
                    // hydrates like a gallery tile; a timeline row
                    // keeps the timeline's own reference.
                    if in_timeline {
                        Target::new(self, owner, &jid, &message)
                    } else {
                        Target::new_gallery(self, owner, &jid, &message)
                    }
                })
                .into_iter()
                .collect();
            self.media_materialization.set_desired(targets);
        }
        if let Some(Owner::Gallery(jid)) = &owner {
            let targets = self.gallery_targets(jid, owner.clone().expect("gallery owner"));
            self.media_materialization.set_desired(targets);
        }
        if !matches!(owner, Some(Owner::Conversation(_))) {
            self.pump_materialization(cx);
        }
    }

    /// The newest gallery tiles still missing their bytes, from
    /// the shared page and the loaded timeline alike. Demand is
    /// bounded and re-asked as tiles land, so older items hydrate
    /// as the surface is scrolled and re-rendered.
    fn gallery_targets(&self, jid: &str, owner: Owner) -> Vec<Target> {
        // Demand is bounded by bytes as well as count: tiles
        // already holding the retained budget ask for no more,
        // so a long gallery cannot pile full photos into memory
        // by re-asking on every render. The same bytes held by
        // the timeline and the shared page count once.
        let mut held_by_id: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        let mut candidates: Vec<(i64, std::borrow::Cow<'_, ChatMessage>)> = Vec::new();
        if let Some(page) = self.shared_media_page(jid, MediaHubTab::Media) {
            for item in &page.items {
                if let Some(media) = &item.media
                    && matches!(
                        media.media_type,
                        oxidezap_core::MediaType::Image | oxidezap_core::MediaType::Video
                    )
                {
                    let held = held_by_id.entry(item.message_id.as_str()).or_default();
                    *held = (*held).max(media.data.len());
                }
                let message = shared_item_message(item);
                if Target::tile_reference(&message).is_some() {
                    candidates.push((item.timestamp_ms, std::borrow::Cow::Owned(message)));
                }
            }
        }
        if let Some(chat) = self.chat_named(jid) {
            for message in &chat.messages {
                if let Some(media) = &message.media
                    && matches!(
                        media.media_type,
                        oxidezap_core::MediaType::Image | oxidezap_core::MediaType::Video
                    )
                {
                    let held = held_by_id.entry(message.id.as_str()).or_default();
                    *held = (*held).max(media.data.len());
                }
                if Target::tile_reference(message).is_some() {
                    candidates.push((
                        message.timestamp.timestamp_millis(),
                        std::borrow::Cow::Borrowed(message),
                    ));
                }
            }
        }
        let held: usize = held_by_id
            .values()
            .fold(0usize, |total, bytes| total.saturating_add(*bytes));
        let order = gallery_candidate_order(
            &candidates
                .iter()
                .map(|(timestamp_ms, message)| (*timestamp_ms, message.id.as_str()))
                .collect::<Vec<_>>(),
            &self.media_materialization.gallery_visible,
            held,
            oxidezap_core::RETAINED_MEDIA_BUDGET_BYTES as usize,
        );
        let mut by_id: std::collections::HashMap<String, std::borrow::Cow<'_, ChatMessage>> =
            std::collections::HashMap::new();
        for (_, message) in candidates {
            by_id.entry(message.id.clone()).or_insert(message);
        }
        order
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .filter_map(|message| Target::new_gallery_tile(self, owner.clone(), jid, &message))
            .filter(|target| !self.media_materialization.failed.contains(target))
            .take(MAX_DEMAND)
            .collect()
    }

    /// The tiles a gallery paint showed. Scrolling reports the
    /// new viewport here, and demand plus eviction re-aim at
    /// it: off-screen bytes beyond the budget are released so
    /// the tiles now on screen can hydrate, however old they
    /// are and however full the newest end already was.
    pub fn note_visible_gallery_tiles(
        &mut self,
        jid: String,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let owner = self.materialization_owner(cx);
        if owner != Some(Owner::Gallery(jid.clone())) {
            return;
        }
        self.media_materialization.surface(owner.clone());
        if self.media_materialization.gallery_visible == ids {
            return;
        }
        self.media_materialization.gallery_visible = ids;
        self.sweep_retained_media(cx);
        let targets = self.gallery_targets(&jid, owner.expect("gallery owner checked"));
        self.media_materialization.set_desired(targets);
        self.pump_materialization(cx);
    }

    /// Visible gallery tile ids, for the retained-media sweep
    /// to keep while it releases everything off screen.
    pub(super) fn gallery_visible_ids(&self) -> &[String] {
        if matches!(self.media_materialization.owner, Some(Owner::Gallery(_))) {
            &self.media_materialization.gallery_visible
        } else {
            &[]
        }
    }

    /// The list reports only rows intersecting its viewport, excluding overdraw.
    pub fn note_visible_media(&mut self, jid: String, ids: Vec<String>, cx: &mut Context<Self>) {
        let owner = self.materialization_owner(cx);
        if owner != Some(Owner::Conversation(jid.clone())) {
            return;
        }
        self.media_materialization.surface(owner.clone());
        let targets = self
            .chat_named(&jid)
            .into_iter()
            .flat_map(|chat| {
                ids.iter()
                    .filter_map(|id| chat.messages.iter().find(|m| &m.id == id))
            })
            .filter_map(|message| {
                Target::new(
                    self,
                    owner.clone().expect("conversation owner checked"),
                    &jid,
                    message,
                )
            })
            .collect();
        self.media_materialization.set_desired(targets);
        self.pump_materialization(cx);
    }

    fn target_is_current(&self, target: &Target, cx: &App) -> bool {
        target.generation == self.document_state_generation
            && target.account == (self.account_jid.clone(), self.account_lid.clone())
            && self.materialization_owner(cx).as_ref() == Some(&target.owner)
            && self
                .held_message(&target.jid, &target.id, cx)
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
        let key = target.key.clone();
        let read = cx.background_spawn(async move {
            if cancelled.load(Ordering::Acquire) {
                return Err("materialization lost its owner".to_string());
            }
            cache
                .read_deferred(&key, MAX_READ_BYTES)
                .await
                .map_err(|_| "the media cache stopped answering".to_string())?
        });
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let result = read.await;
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
                                other.key == target.key && app.target_is_current(other, cx)
                            })
                            .cloned()
                            .collect();
                        for recipient in recipients {
                            // Every holder of this message takes the
                            // bytes: timeline row, shared page, and
                            // the viewer's fallback copy, so no
                            // surface keeps the placeholder another
                            // just filled. Only copies still matching
                            // the target are touched.
                            // The cache key stays: it is what makes
                            // releasing these bytes under memory
                            // pressure reversible, by asking the
                            // cache again when the surface returns.
                            let adopt = |media: &mut MediaContent| {
                                if recipient.preview {
                                    media.data = Arc::clone(&bytes);
                                } else {
                                    media.adopt_full_bytes(Arc::clone(&bytes));
                                }
                            };
                            if let Some(media) = app
                                .find_chat_mut(&recipient.jid)
                                .and_then(|chat| {
                                    chat.messages.iter_mut().find(|m| m.id == recipient.id)
                                })
                                .and_then(|message| message.media.as_mut())
                                .filter(|media| **media == recipient.expected)
                            {
                                adopt(media);
                            }
                            for ((chat, _), page) in app.shared_media.iter_mut() {
                                if chat != &recipient.jid
                                    && !page.items.iter().any(|item| item.chat_jid == recipient.jid)
                                {
                                    continue;
                                }
                                for item in page
                                    .items
                                    .iter_mut()
                                    .filter(|item| item.message_id == recipient.id)
                                {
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
                                    recipient.preview,
                                    cx,
                                );
                            });
                            app.decoded_images.borrow_mut().shift_remove(&recipient.id);
                            app.sticker_validation
                                .borrow_mut()
                                .shift_remove(&recipient.id);
                        }
                        app.invalidate_message_cache(&target.jid, cx);
                        app.sweep_retained_media_keeping(Some(&target.id), cx);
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
    use super::{Materialization, Owner, Target, gallery_candidate_order};
    use oxidezap_core::{MediaType, fixtures};

    fn message(media_type: MediaType) -> oxidezap_core::ChatMessage {
        let mut message = fixtures::message("m1", fixtures::PEER, "");
        message.media = Some(fixtures::media(media_type));
        message
    }

    #[test]
    fn a_gallery_tile_hydrates_a_photo_or_a_poster_never_a_film() {
        // Cached photo: the tile takes the thumbnail, the viewer
        // the full photo.
        let mut photo = message(MediaType::Image);
        photo.media.as_mut().unwrap().cache_key = Some("full".into());
        photo.media.as_mut().unwrap().preview_cache_key = Some("thumb".into());
        assert_eq!(
            Target::tile_reference(&photo).map(|(key, preview)| (key.as_str(), preview)),
            Some(("thumb", true))
        );
        assert_eq!(
            Target::gallery_reference(&photo).map(|(key, preview)| (key.as_str(), preview)),
            Some(("full", false))
        );
        // A preview in hand is enough for a tile: no upgrade.
        photo.media.as_mut().unwrap().data = std::sync::Arc::new(vec![1]);
        photo.media.as_mut().unwrap().data_is_preview = true;
        assert_eq!(Target::tile_reference(&photo), None);
        photo.media.as_mut().unwrap().data = std::sync::Arc::new(Vec::new());
        photo.media.as_mut().unwrap().data_is_preview = false;
        // Preview-only photo: the thumbnail.
        photo.media.as_mut().unwrap().cache_key = None;
        assert_eq!(
            Target::gallery_reference(&photo).map(|(key, preview)| (key.as_str(), preview)),
            Some(("thumb", true))
        );
        // Video: the poster, even when the film itself is cached.
        let mut video = message(MediaType::Video);
        video.media.as_mut().unwrap().cache_key = Some("film".into());
        video.media.as_mut().unwrap().preview_cache_key = Some("poster".into());
        assert_eq!(
            Target::gallery_reference(&video).map(|(key, preview)| (key.as_str(), preview)),
            Some(("poster", true))
        );
        // Film cached but no poster: nothing a tile can show.
        video.media.as_mut().unwrap().preview_cache_key = None;
        assert_eq!(Target::gallery_reference(&video), None);
        // Bytes already in hand need no hydration.
        photo.media.as_mut().unwrap().data = std::sync::Arc::new(vec![1]);
        photo.media.as_mut().unwrap().data_is_preview = false;
        assert_eq!(Target::gallery_reference(&photo), None);
    }
    fn target(id: &str) -> Target {
        let message = message(MediaType::Image);
        Target {
            owner: Owner::Gallery("chat".into()),
            generation: 0,
            account: (None, None),
            jid: "chat".into(),
            id: id.into(),
            expected: message.media.unwrap(),
            key: format!("key-{id}"),
            preview: false,
        }
    }

    /// Once the newest tiles fill the budget, older tiles used
    /// to stay placeholders however long they sat on screen:
    /// demand stopped at the budget and never followed the
    /// scroll. Visible tiles are asked first regardless, and
    /// the budget only bounds what is asked off screen.
    #[test]
    fn visible_gallery_tiles_hydrate_past_a_full_budget() {
        // Newest first by timestamp: n3, n2, n1, then the
        // older tiles a scroll brought into view.
        let candidates = [
            (300, "n3"),
            (200, "n2"),
            (100, "n1"),
            (20, "o2"),
            (10, "o1"),
        ];
        let visible = vec!["o2".to_string(), "o1".to_string()];
        // Budget spent by the newest: only the visible older
        // tiles are asked, in display order.
        assert_eq!(
            gallery_candidate_order(&candidates, &visible, 12, 12),
            ["o2", "o1"]
        );
        // Room in the budget: visible first, then newest rest.
        assert_eq!(
            gallery_candidate_order(&candidates, &visible, 0, 12),
            ["o2", "o1", "n3", "n2", "n1"]
        );
        // Nothing reported visible yet: newest first, and a
        // full budget asks for nothing off screen.
        assert_eq!(
            gallery_candidate_order(&candidates, &[], 0, 12),
            ["n3", "n2", "n1", "o2", "o1"]
        );
        assert!(gallery_candidate_order(&candidates, &[], 12, 12).is_empty());
    }

    #[test]
    fn a_cache_miss_frees_its_demand_slot_and_a_success_is_not_a_miss() {
        let mut materialization = Materialization::default();
        materialization.surface(Some(Owner::Gallery("chat".into())));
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
}
