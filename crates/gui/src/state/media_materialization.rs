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
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    owner: Owner,
    generation: u64,
    account: (Option<String>, Option<String>),
    jid: String,
    id: String,
    content: String,
    edited: bool,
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

    fn new(app: &WhatsAppApp, owner: Owner, jid: &str, message: &ChatMessage) -> Option<Self> {
        let (key, preview) = Self::reference(message)?;
        let media = message.media.as_ref()?;
        Some(Self {
            owner,
            generation: app.document_state_generation,
            account: (app.account_jid.clone(), app.account_lid.clone()),
            jid: jid.into(),
            id: message.id.clone(),
            content: message.content.clone(),
            edited: message.edited,
            expected: media.clone(),
            key: key.clone(),
            preview,
        })
    }

    fn matches(&self, message: &ChatMessage) -> bool {
        message.id == self.id
            && !message.revoked
            && message.content == self.content
            && message.edited == self.edited
            && message.media.as_ref() == Some(&self.expected)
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
        self.set_desired(Vec::new());
    }

    fn set_desired(&mut self, desired: Vec<Target>) {
        self.desired = desired.into_iter().take(MAX_DEMAND).collect();
        self.failed.retain(|target| self.desired.contains(target));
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

    fn finish(&mut self, ticket: u64) -> Option<Target> {
        if self.running.as_ref()?.ticket != ticket {
            return None;
        }
        let running = self.running.take()?;
        let wanted =
            self.desired.contains(&running.target) && !running.cancelled.load(Ordering::Acquire);
        if wanted {
            self.failed.push(running.target.clone());
            Some(running.target)
        } else {
            None
        }
    }
}

impl WhatsAppApp {
    pub fn has_deferred_media_reference(&self, message: &ChatMessage) -> bool {
        Target::reference(message).is_some()
            && self
                .media_cache()
                .is_some_and(|cache| cache.defers_message_media())
    }

    /// Let cache-only hydration finish before automatic network improvements.
    pub fn awaiting_cached_media(&self, jid: &str, message: &ChatMessage) -> bool {
        self.has_deferred_media_reference(message)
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
        self.visible_chat.clone().map(Owner::Conversation)
    }

    pub(super) fn reconcile_media_owner(&mut self, cx: &App) {
        let owner = self
            .media_cache()
            .filter(|cache| cache.defers_message_media())
            .and_then(|_| self.materialization_owner(cx));
        self.media_materialization.surface(owner);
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
            let targets = self
                .chat_named(&jid)
                .and_then(|chat| chat.messages.iter().find(|m| m.id == id))
                .and_then(|message| {
                    Target::new(
                        self,
                        owner.clone().expect("row has an owner"),
                        &jid,
                        message,
                    )
                })
                .into_iter()
                .collect();
            self.media_materialization.set_desired(targets);
        }
        if !matches!(owner, Some(Owner::Conversation(_))) {
            self.pump_materialization(cx);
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
                    .take(MAX_DEMAND)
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
                .chat_named(&target.jid)
                .and_then(|chat| chat.messages.iter().find(|m| m.id == target.id))
                .is_some_and(|message| target.matches(message))
    }

    fn pump_materialization(&mut self, cx: &mut Context<Self>) {
        self.reconcile_media_owner(cx);
        let Some(cache) = self
            .media_cache()
            .filter(|cache| cache.defers_message_media())
        else {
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
            cache.read_deferred(&key, MAX_READ_BYTES)
        });
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let result = read.await;
            let _ = entity.update(cx, |app, cx| {
                app.reconcile_media_owner(cx);
                if let Some(target) = app.media_materialization.finish(ticket)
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
                            let message = app
                                .find_chat_mut(&recipient.jid)
                                .and_then(|chat| {
                                    chat.messages.iter_mut().find(|m| m.id == recipient.id)
                                })
                                .expect("recipient checked immediately above");
                            let media = message
                                .media
                                .as_mut()
                                .expect("recipient checked immediately above");
                            if recipient.preview {
                                media.preview_cache_key = None;
                                media.data = Arc::clone(&bytes);
                            } else {
                                media.cache_key = None;
                                media.adopt_full_bytes(Arc::clone(&bytes));
                            }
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
