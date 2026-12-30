use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use portable_atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Notify;
use wacore::time::Instant;

use oxidezap_core::UiEvent;

const MAX_ITEMS: usize = 256;
const MAX_DATA_ITEMS: usize = 192;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_DATA_AGE: std::time::Duration = std::time::Duration::from_secs(5);
const MIN_HISTORY_CHAT_LIMIT: usize = 1;
const MIN_HISTORY_MESSAGE_LIMIT: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Control,
    Recoverable,
    Ephemeral,
}

struct Entry {
    event: UiEvent,
    bytes: usize,
    queued_at: Instant,
}

struct State {
    control: VecDeque<Entry>,
    data: VecDeque<Entry>,
    bytes: usize,
    closed: bool,
    control_overflow: bool,
    dropped_recoverable: u64,
    dropped_ephemeral: u64,
    dropped_control: u64,
    control_faults: u64,
}

struct Inner {
    state: Mutex<State>,
    wake: Notify,
    recovery: Arc<Notify>,
    max_items: usize,
    max_data_items: usize,
    max_bytes: usize,
    max_data_age: std::time::Duration,
    history_budget: Arc<HistoryBudget>,
}

pub(super) struct HistoryBudget {
    chat_limit: AtomicUsize,
    message_limit: AtomicUsize,
    exhausted: AtomicBool,
}

impl HistoryBudget {
    pub(super) fn new() -> Self {
        Self {
            chat_limit: AtomicUsize::new(100),
            message_limit: AtomicUsize::new(50),
            exhausted: AtomicBool::new(false),
        }
    }

    pub(super) fn limits(&self) -> (usize, usize) {
        (
            self.chat_limit.load(Ordering::Relaxed),
            self.message_limit.load(Ordering::Relaxed),
        )
    }

    pub(super) fn reduce(&self) -> bool {
        loop {
            let chats = self.chat_limit.load(Ordering::Relaxed);
            let messages = self.message_limit.load(Ordering::Relaxed);
            let next_chats = (chats / 2).max(MIN_HISTORY_CHAT_LIMIT);
            let next_messages = (messages / 2).max(MIN_HISTORY_MESSAGE_LIMIT);
            if next_chats == chats && next_messages == messages {
                self.exhausted.store(true, Ordering::Relaxed);
                return false;
            }
            if self
                .chat_limit
                .compare_exchange(chats, next_chats, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                self.message_limit.store(next_messages, Ordering::Relaxed);
                return true;
            }
        }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.exhausted.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Stats {
    pub(super) dropped_recoverable: u64,
    pub(super) dropped_ephemeral: u64,
    pub(super) dropped_control: u64,
    pub(super) control_faults: u64,
}

#[derive(Clone)]
pub(super) struct Sender {
    inner: Arc<Inner>,
}

pub struct Receiver {
    inner: Arc<Inner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryRecvError {
    Empty,
    Closed,
}

pub(super) fn channel(
    recovery: Arc<Notify>,
    history_budget: Arc<HistoryBudget>,
) -> (Sender, Receiver) {
    channel_with_limits(
        recovery,
        history_budget,
        MAX_ITEMS,
        MAX_DATA_ITEMS,
        MAX_BYTES,
        MAX_DATA_AGE,
    )
}

fn channel_with_limits(
    recovery: Arc<Notify>,
    history_budget: Arc<HistoryBudget>,
    max_items: usize,
    max_data_items: usize,
    max_bytes: usize,
    max_data_age: std::time::Duration,
) -> (Sender, Receiver) {
    let inner = Arc::new(Inner {
        state: Mutex::new(State {
            control: VecDeque::new(),
            data: VecDeque::new(),
            bytes: 0,
            closed: false,
            control_overflow: false,
            dropped_recoverable: 0,
            dropped_ephemeral: 0,
            dropped_control: 0,
            control_faults: 0,
        }),
        wake: Notify::new(),
        recovery,
        max_items: max_items.max(1),
        max_data_items: max_data_items.min(max_items.max(1)),
        max_bytes: max_bytes.max(1),
        max_data_age,
        history_budget,
    });
    (
        Sender {
            inner: Arc::clone(&inner),
        },
        Receiver { inner },
    )
}

impl Sender {
    pub(super) fn close(&self) {
        self.inner
            .state
            .lock()
            .expect("UI event queue poisoned")
            .closed = true;
        self.inner.wake.notify_waiters();
    }
    /// Distinguish a closed receiver from a temporary admission rejection.
    pub(super) fn is_closed(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("UI event queue poisoned")
            .closed
    }

    pub(super) fn signal_control_overflow(&self) {
        let mut state = self.inner.state.lock().expect("UI event queue poisoned");
        state.control_overflow = true;
        state.control_faults += 1;
        drop(state);
        self.inner.wake.notify_one();
    }

    pub(super) fn send(&self, event: UiEvent) -> Result<(), Box<UiEvent>> {
        let class = class_of(&event);
        let bytes = estimated_bytes(&event);
        let mut recover = false;
        if class == Class::Recoverable
            && matches!(event, UiEvent::HistoryLoaded { .. })
            && bytes > self.inner.max_bytes
        {
            let should_retry = self.inner.history_budget.reduce();
            let mut state = self.inner.state.lock().expect("UI event queue poisoned");
            state.dropped_recoverable += 1;
            drop(state);
            if should_retry {
                self.inner.recovery.notify_one();
            } else if self.inner.history_budget.exhausted() {
                log::error!(
                    "history payload still exceeds UI event budget at minimum page size; stopping recovery retries"
                );
            }
            self.inner.wake.notify_one();
            return Err(Box::new(event));
        }
        let result = {
            let mut state = self.inner.state.lock().expect("UI event queue poisoned");
            if state.closed {
                Err(Box::new(event))
            } else {
                purge_expired(&mut state, self.inner.max_data_age, &mut recover);
                if matches!(event, UiEvent::GroupMetadataChanged { .. })
                    && state.control.iter().any(|entry| entry.event == event)
                {
                    Ok(())
                } else if let Some(index) = coalesce_index(&state, &event, class) {
                    let old_bytes = state.data[index].bytes;
                    if state.bytes - old_bytes + bytes <= self.inner.max_bytes {
                        let old = state.data.remove(index).expect("coalesced entry exists");
                        state.bytes -= old.bytes;
                        state.data.push_back(Entry {
                            event,
                            bytes,
                            queued_at: Instant::now(),
                        });
                        state.bytes += bytes;
                        Ok(())
                    } else {
                        if class == Class::Recoverable {
                            state.dropped_recoverable += 1;
                            recover = needs_recovery(&event);
                        } else {
                            state.dropped_ephemeral += 1;
                        }
                        Err(Box::new(event))
                    }
                } else if class == Class::Control {
                    while state.control.len() + state.data.len() >= self.inner.max_items
                        || state.bytes + bytes > self.inner.max_bytes
                    {
                        if let Some(old) = state.data.pop_front() {
                            state.bytes -= old.bytes;
                            recover |=
                                needs_recovery(&old.event) && !snapshot_covers(&event, &old.event);
                            state.dropped_recoverable +=
                                u64::from(class_of(&old.event) == Class::Recoverable);
                            state.dropped_ephemeral +=
                                u64::from(class_of(&old.event) == Class::Ephemeral);
                        } else {
                            state.dropped_control += 1;
                            state.control_overflow = true;
                            state.control_faults += 1;
                            break;
                        }
                    }
                    if state.control.len() + state.data.len() < self.inner.max_items
                        && state.bytes + bytes <= self.inner.max_bytes
                    {
                        state.bytes += bytes;
                        state.control.push_back(Entry {
                            event,
                            bytes,
                            queued_at: Instant::now(),
                        });
                        Ok(())
                    } else {
                        log::warn!("dropping control UI event from full mailbox");
                        Err(Box::new(event))
                    }
                } else {
                    while state.data.len() >= self.inner.max_data_items
                        || state.control.len() + state.data.len() >= self.inner.max_items
                        || state.bytes + bytes > self.inner.max_bytes
                    {
                        let Some(old) = state.data.pop_front() else {
                            break;
                        };
                        state.bytes -= old.bytes;
                        let old_class = class_of(&old.event);
                        recover |=
                            needs_recovery(&old.event) && !snapshot_covers(&event, &old.event);
                        state.dropped_recoverable += u64::from(old_class == Class::Recoverable);
                        state.dropped_ephemeral += u64::from(old_class == Class::Ephemeral);
                    }
                    if state.data.len() < self.inner.max_data_items
                        && state.control.len() + state.data.len() < self.inner.max_items
                        && state.bytes + bytes <= self.inner.max_bytes
                    {
                        state.bytes += bytes;
                        state.data.push_back(Entry {
                            event,
                            bytes,
                            queued_at: Instant::now(),
                        });
                        Ok(())
                    } else {
                        let old_class = class;
                        if old_class == Class::Recoverable {
                            state.dropped_recoverable += 1;
                            recover = needs_recovery(&event);
                        } else {
                            state.dropped_ephemeral += 1;
                        }
                        if old_class == Class::Control {
                            log::warn!("dropping control UI event from full mailbox");
                        }
                        Err(Box::new(event))
                    }
                }
            }
        };
        if recover {
            self.inner.recovery.notify_one();
        }
        self.inner.wake.notify_one();
        result
    }

    pub(super) fn stats(&self) -> Stats {
        let state = self.inner.state.lock().expect("UI event queue poisoned");
        Stats {
            dropped_recoverable: state.dropped_recoverable,
            dropped_ephemeral: state.dropped_ephemeral,
            dropped_control: state.dropped_control,
            control_faults: state.control_faults,
        }
    }
}

impl Receiver {
    pub async fn recv(&mut self) -> Option<UiEvent> {
        loop {
            if let Ok(event) = self.try_recv() {
                return Some(event);
            }
            let notified = self.inner.wake.notified();
            if self
                .inner
                .state
                .lock()
                .expect("UI event queue poisoned")
                .closed
            {
                return None;
            }
            notified.await;
        }
    }

    pub fn try_recv(&mut self) -> Result<UiEvent, TryRecvError> {
        let mut recover = false;
        let mut state = self.inner.state.lock().expect("UI event queue poisoned");
        purge_expired(&mut state, self.inner.max_data_age, &mut recover);
        if state.control_overflow {
            state.control_overflow = false;
            drop(state);
            if recover {
                self.inner.recovery.notify_one();
            }
            return Ok(UiEvent::SessionResyncRequired(
                "The session event queue overflowed; reconnecting to resynchronize.".to_string(),
            ));
        }
        let entry = state.control.pop_front().or_else(|| state.data.pop_front());
        let result = match entry {
            Some(entry) => {
                state.bytes -= entry.bytes;
                Ok(entry.event)
            }
            None if state.closed => Err(TryRecvError::Closed),
            None => Err(TryRecvError::Empty),
        };
        drop(state);
        if recover {
            self.inner.recovery.notify_one();
        }
        result
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().expect("UI event queue poisoned");
        state.closed = true;
        self.inner.wake.notify_waiters();
    }
}

fn purge_expired(state: &mut State, max_age: std::time::Duration, recover: &mut bool) {
    let now = Instant::now();
    while state
        .data
        .front()
        .is_some_and(|entry| now.saturating_duration_since(entry.queued_at) > max_age)
    {
        let old = state.data.pop_front().expect("expired entry exists");
        state.bytes -= old.bytes;
        match class_of(&old.event) {
            Class::Recoverable => {
                state.dropped_recoverable += 1;
                *recover |= needs_recovery(&old.event);
            }
            Class::Ephemeral => state.dropped_ephemeral += 1,
            Class::Control => state.dropped_control += 1,
        }
    }
}

fn coalesce_index(state: &State, event: &UiEvent, class: Class) -> Option<usize> {
    if class == Class::Control {
        return None;
    }
    let key = coalesce_key(event)?;
    state
        .data
        .iter()
        .position(|entry| coalesce_key(&entry.event) == Some(key.clone()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CoalesceKey {
    ChatPresence(String, String),
    Presence(String),
    MessageEdit(String, String),
}

fn coalesce_key(event: &UiEvent) -> Option<CoalesceKey> {
    match event {
        UiEvent::ChatPresence {
            chat_jid,
            sender_jid,
            ..
        } => Some(CoalesceKey::ChatPresence(
            chat_jid.clone(),
            sender_jid.clone(),
        )),
        UiEvent::PresenceUpdated { jid, .. } => Some(CoalesceKey::Presence(jid.clone())),
        UiEvent::MessageEdited {
            chat_jid,
            message_id,
            ..
        } => Some(CoalesceKey::MessageEdit(
            chat_jid.clone(),
            message_id.clone(),
        )),
        _ => None,
    }
}

fn class_of(event: &UiEvent) -> Class {
    match event {
        UiEvent::MessageReceived { .. }
        | UiEvent::HistoryLoaded { .. }
        | UiEvent::ReceiptReceived { .. }
        | UiEvent::ReactionReceived { .. }
        | UiEvent::MessageEdited { .. }
        | UiEvent::EventResponsesUpdated { .. }
        | UiEvent::MessageRevoked { .. }
        | UiEvent::PollVotesUpdated { .. } => Class::Recoverable,
        UiEvent::ChatPresence { .. } | UiEvent::PresenceUpdated { .. } => Class::Ephemeral,
        // A batch of resolved pictures is control, not data. It is bounded by
        // the chunk the resolver publishes (a handful of small strings), and
        // losing one silently would be worse than dropping a message: the
        // resolver marks a chat resolved only after the send succeeds, so a
        // batch that never arrived is asked again, while one evicted after the
        // send would leave the daemon with no picture and no retry until the
        // next connection. Control is admitted ahead of data and never
        // reclaimed for age, which is the guarantee this event needs.
        _ => Class::Control,
    }
}

// A new snapshot covers an older snapshot of the same page. A narrowed page
// cannot replace a complete list or a page containing other chats. Live events
// can contain messages outside the hydrated tail, so they still request reload.
/// Whether a new history snapshot makes an evicted snapshot redundant.
fn snapshot_covers(replacement: &UiEvent, old: &UiEvent) -> bool {
    match (replacement, old) {
        (
            UiEvent::HistoryLoaded {
                chats, complete, ..
            },
            UiEvent::HistoryLoaded {
                chats: old_chats,
                complete: old_complete,
                ..
            },
        ) => {
            *complete
                || (!old_complete
                    && old_chats
                        .iter()
                        .all(|old| chats.iter().any(|chat| chat.jid == old.jid)))
        }
        _ => false,
    }
}

fn needs_recovery(event: &UiEvent) -> bool {
    matches!(
        event,
        UiEvent::MessageReceived { .. }
            | UiEvent::ReactionReceived { .. }
            | UiEvent::HistoryLoaded { .. }
    )
}

fn estimated_bytes(event: &UiEvent) -> usize {
    match event {
        UiEvent::HistoryLoaded { chats, .. } => {
            std::mem::size_of_val(event) + chats.iter().map(chat_bytes).sum::<usize>()
        }
        UiEvent::AvatarsResolved { resolutions } => {
            std::mem::size_of_val(event)
                + resolutions
                    .iter()
                    .map(|resolution| {
                        let picture = match &resolution.outcome {
                            oxidezap_core::AvatarOutcome::Found { picture_id, source } => {
                                string_bytes(picture_id)
                                    + source.as_deref().map(string_bytes).unwrap_or_default()
                            }
                            _ => 0,
                        };
                        string_bytes(&resolution.jid) + picture
                    })
                    .sum::<usize>()
        }
        UiEvent::MessageReceived {
            chat_jid,
            message,
            sender_name,
            chat_name,
            notification_title,
            ..
        } => {
            std::mem::size_of_val(event)
                + string_bytes(chat_jid)
                + message_bytes(message)
                + sender_name.as_deref().map(string_bytes).unwrap_or_default()
                + chat_name.as_deref().map(string_bytes).unwrap_or_default()
                + notification_title
                    .as_deref()
                    .map(string_bytes)
                    .unwrap_or_default()
        }
        _ => std::mem::size_of_val(event) + event_strings(event),
    }
}

fn string_bytes(value: &str) -> usize {
    value.len().saturating_add(16)
}

fn chat_bytes(chat: &oxidezap_core::Chat) -> usize {
    std::mem::size_of_val(chat)
        + string_bytes(&chat.jid)
        + string_bytes(&chat.name)
        + chat
            .last_message
            .as_deref()
            .map(string_bytes)
            .unwrap_or_default()
        + chat
            .participants
            .iter()
            .map(|(jid, name)| string_bytes(jid) + string_bytes(name))
            .sum::<usize>()
        + chat.messages.iter().map(message_bytes).sum::<usize>()
}

fn opt_string_bytes(value: Option<&str>) -> usize {
    value.map(string_bytes).unwrap_or_default()
}

fn business_bytes(content: &oxidezap_core::BusinessContent) -> usize {
    use oxidezap_core::{BusinessButton, BusinessFormInput};
    fn buttons(items: &Vec<BusinessButton>) -> usize {
        items.capacity() * std::mem::size_of::<BusinessButton>()
            + items
                .iter()
                .map(|button| {
                    string_bytes(&button.label)
                        + [
                            &button.id,
                            &button.url,
                            &button.phone,
                            &button.copy_code,
                            &button.flow_name,
                            &button.params_json,
                        ]
                        .iter()
                        .map(|s| opt_string_bytes(s.as_deref()))
                        .sum::<usize>()
                })
                .sum::<usize>()
    }
    string_bytes(&content.header)
        + string_bytes(&content.body)
        + string_bytes(&content.footer)
        + opt_string_bytes(content.notice.as_deref())
        + opt_string_bytes(content.question_prompt.as_deref())
        + opt_string_bytes(content.list_title.as_deref())
        + content.choice_form.as_deref().map_or(0, |mapping| {
            std::mem::size_of_val(mapping)
                + mapping
                    .option_ids
                    .iter()
                    .map(|(field, options)| {
                        string_bytes(field)
                            + options
                                .iter()
                                .map(|(label, id)| string_bytes(label) + string_bytes(id))
                                .sum::<usize>()
                    })
                    .sum::<usize>()
                + mapping
                    .defaults
                    .iter()
                    .map(|(field, answer)| {
                        string_bytes(field)
                            + match answer {
                                oxidezap_core::BusinessAnswer::Text(s) => string_bytes(s),
                                oxidezap_core::BusinessAnswer::Multiple(values) => {
                                    values.iter().map(|s| string_bytes(s)).sum::<usize>()
                                }
                                oxidezap_core::BusinessAnswer::Toggle(_) => 0,
                            }
                    })
                    .sum::<usize>()
        })
        + buttons(&content.buttons)
        + content.cards.capacity() * std::mem::size_of::<oxidezap_core::BusinessCarouselCard>()
        + content
            .cards
            .iter()
            .map(|card| {
                string_bytes(&card.header)
                    + string_bytes(&card.body)
                    + string_bytes(&card.footer)
                    + buttons(&card.buttons)
            })
            .sum::<usize>()
        + content.sections.capacity() * std::mem::size_of::<oxidezap_core::BusinessListSection>()
        + content
            .sections
            .iter()
            .map(|section| {
                string_bytes(&section.title)
                    + section.rows.capacity()
                        * std::mem::size_of::<oxidezap_core::BusinessListRow>()
                    + section
                        .rows
                        .iter()
                        .map(|r| {
                            string_bytes(&r.title)
                                + string_bytes(&r.description)
                                + string_bytes(&r.id)
                        })
                        .sum::<usize>()
            })
            .sum::<usize>()
        + content.form.as_ref().map_or(0, |form| {
            string_bytes(&form.title)
                + form.fields.capacity() * std::mem::size_of::<oxidezap_core::BusinessFormField>()
                + form
                    .fields
                    .iter()
                    .map(|f| {
                        string_bytes(&f.id)
                            + string_bytes(&f.label)
                            + match &f.input {
                                BusinessFormInput::SingleChoice(options)
                                | BusinessFormInput::MultiChoice(options) => {
                                    options.capacity() * std::mem::size_of::<String>()
                                        + options.iter().map(|s| string_bytes(s)).sum::<usize>()
                                }
                                BusinessFormInput::Text | BusinessFormInput::Toggle => 0,
                            }
                    })
                    .sum::<usize>()
        })
}

fn download_bytes(download: &oxidezap_core::DownloadableMedia) -> usize {
    string_bytes(&download.direct_path)
        + download.media_key.len()
        + download.file_enc_sha256.len()
        + download.file_sha256.len()
        + opt_string_bytes(download.static_url.as_deref())
        + string_bytes(&download.mime_type)
}

fn message_bytes(message: &oxidezap_core::ChatMessage) -> usize {
    // Every variable-sized field counts: a field left out here is a field
    // that can carry the queue past its byte budget without the oversized
    // recovery ever seeing it (a vCard's embedded photo, a pack's
    // description, a link preview's thumbnail).
    let media = message.media.as_ref().map_or(0, |media| {
        media.data.len()
            + media
                .waveform
                .as_ref()
                .map(|waveform| waveform.len())
                .unwrap_or_default()
            + opt_string_bytes(media.cache_key.as_deref())
            + opt_string_bytes(media.preview_cache_key.as_deref())
            + string_bytes(&media.mime_type)
            + opt_string_bytes(media.caption.as_deref())
            + opt_string_bytes(media.file_name.as_deref())
            + media.downloadable.as_ref().map_or(0, download_bytes)
            + media
                .preview_downloadable
                .as_ref()
                .map_or(0, download_bytes)
            + media.sticker_audio.as_deref().map_or(0, |audio| {
                std::mem::size_of_val(audio) + download_bytes(audio)
            })
    });
    std::mem::size_of_val(message)
        + string_bytes(&message.id)
        + string_bytes(&message.sender)
        + opt_string_bytes(message.sender_name.as_deref())
        + string_bytes(&message.content)
        + message.business.as_ref().map_or(0, business_bytes)
        + media
        + message
            .reaction_stickers
            .iter()
            .map(|(key, sticker)| {
                std::mem::size_of_val(sticker)
                    + string_bytes(key)
                    + download_bytes(&sticker.download)
                    + opt_string_bytes(sticker.thumbnail.as_deref())
            })
            .sum::<usize>()
        + message
            .reactions
            .iter()
            .map(|(emoji, senders)| {
                string_bytes(emoji)
                    + senders
                        .iter()
                        .map(|sender| string_bytes(sender))
                        .sum::<usize>()
            })
            .sum::<usize>()
        + message.quoted.as_ref().map_or(0, |quoted| {
            opt_string_bytes(quoted.remote_jid.as_deref())
                + string_bytes(&quoted.message_id)
                + string_bytes(&quoted.sender)
                + string_bytes(&quoted.sender_name)
                + string_bytes(&quoted.preview)
                + quoted.thumbnail.as_ref().map_or(0, Vec::len)
        })
        + message.poll.as_ref().map_or(0, |poll| {
            string_bytes(&poll.question)
                + poll.options.capacity() * std::mem::size_of::<String>()
                + poll.options.iter().map(|o| string_bytes(o)).sum::<usize>()
                + poll.my_votes.capacity() * std::mem::size_of::<u32>()
        })
        + message.contacts.capacity() * std::mem::size_of::<oxidezap_core::SharedContact>()
        + message
            .contacts
            .iter()
            .map(|contact| {
                string_bytes(&contact.display_name)
                    + contact
                        .phones
                        .iter()
                        .map(|v| string_bytes(v))
                        .sum::<usize>()
                    + contact
                        .emails
                        .iter()
                        .map(|v| string_bytes(v))
                        .sum::<usize>()
                    + opt_string_bytes(contact.organization.as_deref())
                    + string_bytes(&contact.vcard)
            })
            .sum::<usize>()
        + message.event.as_ref().map_or(0, |event| {
            string_bytes(&event.name)
                + opt_string_bytes(event.description.as_deref())
                + opt_string_bytes(event.join_link.as_deref())
                + opt_string_bytes(event.location_name.as_deref())
                + rsvp_bytes(&event.rsvps)
        })
        + message.scheduled.as_ref().map_or(0, |scheduled| {
            opt_string_bytes(scheduled.reveal_key_id.as_deref())
        })
        + message.album.as_ref().map_or(0, |album| {
            opt_string_bytes(album.parent_album_id.as_deref())
        })
        + message.sticker_pack.as_ref().map_or(0, |pack| {
            string_bytes(&pack.pack_id)
                + string_bytes(&pack.name)
                + string_bytes(&pack.publisher)
                + opt_string_bytes(pack.description.as_deref())
                + opt_string_bytes(pack.caption.as_deref())
                + opt_string_bytes(pack.tray_icon_file_name.as_deref())
                + pack.archive.as_ref().map_or(0, download_bytes)
                + pack.thumbnail.as_ref().map_or(0, download_bytes)
                + pack.stickers.capacity() * std::mem::size_of::<oxidezap_core::StickerPackEntry>()
                + pack
                    .stickers
                    .iter()
                    .map(|item| {
                        string_bytes(&item.file_name)
                            + item.emojis.capacity() * std::mem::size_of::<String>()
                            + item.emojis.iter().map(|e| string_bytes(e)).sum::<usize>()
                    })
                    .sum::<usize>()
        })
        + message.link_preview.as_ref().map_or(0, |preview| {
            string_bytes(&preview.url)
                + opt_string_bytes(preview.title.as_deref())
                + opt_string_bytes(preview.description.as_deref())
                + preview.thumbnail.as_ref().map_or(0, Vec::len)
        })
        + message.system.as_ref().map_or(0, |system| match system {
            oxidezap_core::SystemNotice::Call(_) => 0,
            oxidezap_core::SystemNotice::GroupChanged(text) => string_bytes(text),
            oxidezap_core::SystemNotice::GroupMembership(event) => event
                .actor
                .iter()
                .chain(event.participants.iter())
                .map(|participant| {
                    string_bytes(&participant.jid)
                        + opt_string_bytes(participant.phone_jid.as_deref())
                        + opt_string_bytes(participant.lid.as_deref())
                        + opt_string_bytes(participant.offered_name.as_deref())
                        + opt_string_bytes(participant.label.as_deref())
                })
                .sum::<usize>(),
        })
}

fn rsvp_bytes(rows: &[oxidezap_core::EventRsvpEntry]) -> usize {
    std::mem::size_of_val(rows)
        + rows
            .iter()
            .map(|e| string_bytes(&e.responder_jid))
            .sum::<usize>()
}
/// Estimate heap bytes held by the variable-sized fields of an event.
fn event_strings(event: &UiEvent) -> usize {
    match event {
        UiEvent::QrCode { code, .. } | UiEvent::PairCode { code, .. } => string_bytes(code),
        UiEvent::Disconnected(reason)
        | UiEvent::LoggedOut(reason)
        | UiEvent::Error(reason)
        | UiEvent::SessionResyncRequired(reason) => string_bytes(reason),
        UiEvent::MessageIdAssigned {
            chat_jid,
            local_id,
            message_id,
        } => string_bytes(chat_jid) + string_bytes(local_id) + string_bytes(message_id),
        UiEvent::MessageEdited {
            chat_jid,
            message_id,
            new_content,
            ..
        } => string_bytes(chat_jid) + string_bytes(message_id) + string_bytes(new_content),
        UiEvent::SendFailed {
            chat_jid,
            message_id,
            reason,
        } => string_bytes(chat_jid) + string_bytes(message_id) + string_bytes(reason),
        UiEvent::ChatPresence {
            chat_jid,
            sender_jid,
            sender_name,
            ..
        } => {
            string_bytes(chat_jid)
                + string_bytes(sender_jid)
                + sender_name.as_deref().map(string_bytes).unwrap_or_default()
        }
        UiEvent::ReceiptReceived {
            chat_jid,
            message_ids,
            ..
        } => {
            string_bytes(chat_jid)
                + message_ids.capacity() * std::mem::size_of::<String>()
                + message_ids.iter().map(|id| id.capacity()).sum::<usize>()
        }
        UiEvent::ReactionReceived {
            target_author,
            target_author_alt,
            chat_jid,
            message_id,
            sender,
            emoji,
        } => {
            string_bytes(chat_jid)
                + target_author.as_deref().map_or(0, string_bytes)
                + target_author_alt.as_deref().map_or(0, string_bytes)
                + string_bytes(message_id)
                + string_bytes(sender)
                + string_bytes(emoji)
        }
        UiEvent::GroupMetadataChanged { chat_jid } => string_bytes(chat_jid),
        UiEvent::PresenceUpdated { jid, .. } => string_bytes(jid),
        UiEvent::MessageRevoked {
            chat_jid,
            message_id,
            author,
        } => {
            string_bytes(chat_jid)
                + string_bytes(message_id)
                + match author {
                    oxidezap_core::RevokeAuthor::Participant { jid, alternate } => {
                        string_bytes(jid) + opt_string_bytes(alternate.as_deref())
                    }
                    _ => 0,
                }
        }
        UiEvent::EventResponsesUpdated {
            chat_jid,
            event_id,
            rsvps,
            ..
        } => string_bytes(chat_jid) + string_bytes(event_id) + rsvp_bytes(rsvps),
        UiEvent::PollVotesUpdated {
            chat_jid,
            poll_id,
            option_votes,
            my_votes,
            ..
        } => {
            string_bytes(chat_jid)
                + string_bytes(poll_id)
                + option_votes.len() * std::mem::size_of::<oxidezap_core::PollOptionVotes>()
                + my_votes.len() * std::mem::size_of::<u32>()
        }
        UiEvent::IncomingCall(call) => {
            string_bytes(&call.call_id)
                + string_bytes(&call.caller_name)
                + string_bytes(&call.caller_jid)
        }
        UiEvent::OutgoingCallStarted {
            call_id,
            recipient_jid,
            placeholder_id,
            ..
        } => string_bytes(call_id) + string_bytes(recipient_jid) + string_bytes(placeholder_id),
        UiEvent::OutgoingCallFailed {
            placeholder_id,
            recipient_jid,
            error,
        } => {
            opt_string_bytes(placeholder_id.as_deref())
                + string_bytes(recipient_jid)
                + string_bytes(error)
        }
        UiEvent::CallAccepted(call_id)
        | UiEvent::CallEnded(call_id)
        | UiEvent::CallEndedElsewhere(call_id)
        | UiEvent::CallUnrecorded(call_id) => string_bytes(call_id),
        UiEvent::CallAnswered { call_id, .. }
        | UiEvent::CallVideoRequested { call_id, .. }
        | UiEvent::CallMuteChanged { call_id, .. }
        | UiEvent::CallVideoChanged { call_id, .. } => string_bytes(call_id),
        UiEvent::CallMediaFailed { call_id, reason }
        | UiEvent::CallVideoUnavailable { call_id, reason } => {
            string_bytes(call_id) + string_bytes(reason)
        }
        UiEvent::AccountUpdated { name, jid, lid } => {
            name.as_deref().map(string_bytes).unwrap_or_default()
                + jid.as_deref().map(string_bytes).unwrap_or_default()
                + lid.as_deref().map(string_bytes).unwrap_or_default()
        }
        UiEvent::SystemNotice {
            chat_jid,
            notice_id,
            notice,
            ..
        } => {
            string_bytes(chat_jid)
                + string_bytes(notice_id)
                + match notice {
                    oxidezap_core::SystemNotice::GroupChanged(detail) => string_bytes(detail),
                    oxidezap_core::SystemNotice::GroupMembership(membership) => {
                        std::mem::size_of_val(&**membership)
                            + membership.participants.capacity()
                                * std::mem::size_of::<oxidezap_core::NoticeParticipant>()
                            + membership
                                .actor
                                .iter()
                                .chain(membership.participants.iter())
                                .map(|p| {
                                    [&p.jid]
                                        .into_iter()
                                        .chain(
                                            [
                                                &p.phone_jid,
                                                &p.lid,
                                                &p.offered_name,
                                                &p.label,
                                                &p.canonical_jid,
                                            ]
                                            .into_iter()
                                            .filter_map(Option::as_ref),
                                        )
                                        .map(|s| s.capacity())
                                        .sum::<usize>()
                                })
                                .sum::<usize>()
                    }
                    oxidezap_core::SystemNotice::Call(_) => 0,
                }
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn explicit_completion_drains_the_last_event_despite_other_sender_owners() {
        let (sender, mut receiver, _) =
            test_channel(8, 4, 4096, std::time::Duration::from_secs(60));
        let retained_owner = sender.clone();
        sender
            .send(UiEvent::Disconnected("completed".into()))
            .unwrap();
        sender.close();
        assert!(matches!(
            receiver.recv().await,
            Some(UiEvent::Disconnected(_))
        ));
        assert!(receiver.recv().await.is_none());
        assert!(retained_owner.send(UiEvent::Connected).is_err());
    }

    fn test_channel(
        max_items: usize,
        max_data_items: usize,
        max_bytes: usize,
        max_data_age: std::time::Duration,
    ) -> (Sender, Receiver, Arc<Notify>) {
        let recovery = Arc::new(Notify::new());
        let (sender, receiver) = channel_with_limits(
            recovery.clone(),
            Arc::new(HistoryBudget::new()),
            max_items,
            max_data_items,
            max_bytes,
            max_data_age,
        );
        (sender, receiver, recovery)
    }

    #[test]
    fn group_invalidations_survive_data_expiry_and_coalesce_in_control_lane() {
        let (sender, mut receiver, _) = test_channel(4, 4, 512, std::time::Duration::ZERO);
        let changed = UiEvent::GroupMetadataChanged {
            chat_jid: "42@g.us".into(),
        };
        for _ in 0..8 {
            sender.send(changed.clone()).unwrap();
        }
        sender.send(UiEvent::Connected).unwrap();
        assert_eq!(receiver.try_recv(), Ok(changed));
        assert_eq!(receiver.try_recv(), Ok(UiEvent::Connected));
        assert_eq!(sender.stats().dropped_control, 0);
    }

    #[test]
    /// Replacing a covered snapshot must not trigger an endless recovery loop.
    fn recovery_snapshot_does_not_schedule_itself_when_consumer_is_stalled() {
        use std::future::Future;
        use std::task::{Context, Poll};
        for complete in [true, false] {
            let (sender, _receiver, recovery) = test_channel(1, 1, 4096, MAX_DATA_AGE);
            for _ in 0..10 {
                sender
                    .send(UiEvent::HistoryLoaded {
                        chats: Vec::new(),
                        complete,
                        next: None,
                    })
                    .unwrap();
            }
            let mut wake = std::pin::pin!(recovery.notified());
            let mut cx = Context::from_waker(std::task::Waker::noop());
            assert!(matches!(wake.as_mut().poll(&mut cx), Poll::Pending));
            assert_eq!(sender.stats().dropped_recoverable, 9);
        }
    }

    #[test]
    /// Evicting a disjoint history page still requires recovery.
    fn disjoint_history_pages_still_request_recovery() {
        use std::future::Future;
        use std::task::{Context, Poll};
        let (sender, _receiver, recovery) = test_channel(1, 1, 4096, MAX_DATA_AGE);
        for jid in ["first@g.us", "second@g.us"] {
            sender
                .send(UiEvent::HistoryLoaded {
                    chats: vec![oxidezap_core::Chat::new(jid.into())],
                    complete: false,
                    next: None,
                })
                .unwrap();
        }
        let mut wake = std::pin::pin!(recovery.notified());
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(matches!(wake.as_mut().poll(&mut cx), Poll::Ready(())));
    }

    #[test]
    /// Heap allocations in receipts, reactions and notices count toward the budget.
    fn oversized_receipt_reaction_and_notice_cannot_bypass_byte_budget() {
        let events = [
            UiEvent::ReceiptReceived {
                chat_jid: "test@s.whatsapp.net".into(),
                message_ids: vec!["x".repeat(4096)],
                receipt_type: oxidezap_core::ReceiptType::Read,
            },
            UiEvent::ReactionReceived {
                target_author: None,
                target_author_alt: None,
                chat_jid: "test@s.whatsapp.net".into(),
                message_id: "id".into(),
                sender: "test@s.whatsapp.net".into(),
                emoji: "x".repeat(4096),
            },
            UiEvent::SystemNotice {
                chat_jid: "test@g.us".into(),
                notice_id: "id".into(),
                at: oxidezap_core::time::from_sdk(wacore::Timestamp::UNIX_EPOCH),
                notice: oxidezap_core::SystemNotice::GroupChanged("x".repeat(4096)),
            },
        ];
        for event in events {
            let (sender, _receiver, _) = test_channel(2, 2, 1024, MAX_DATA_AGE);
            assert!(estimated_bytes(&event) > 4096);
            assert!(sender.send(event).is_err());
            assert_eq!(sender.inner.state.lock().unwrap().bytes, 0);
            assert!(!sender.is_closed(), "admission rejection is not closure");
        }
    }

    #[test]
    fn control_survives_data_overflow() {
        let (sender, mut receiver, _) = test_channel(2, 1, 4096, MAX_DATA_AGE);
        sender
            .send(UiEvent::PresenceUpdated {
                jid: "1@s.whatsapp.net".into(),
                availability: oxidezap_core::Availability::Online,
            })
            .unwrap();
        sender.send(UiEvent::Connected).unwrap();
        sender.send(UiEvent::LoggedOut("done".into())).unwrap();
        assert!(matches!(receiver.try_recv(), Ok(UiEvent::Connected)));
        assert!(matches!(receiver.try_recv(), Ok(UiEvent::LoggedOut(_))));
        assert_eq!(sender.stats().dropped_ephemeral, 1);
    }

    #[test]
    fn control_overflow_emits_a_bounded_resynchronization_fault() {
        let (sender, mut receiver, _) = test_channel(2, 0, 4096, MAX_DATA_AGE);
        sender.send(UiEvent::Connected).unwrap();
        sender.send(UiEvent::PairSuccess).unwrap();
        assert!(sender.send(UiEvent::LoggedOut("done".into())).is_err());
        assert!(matches!(
            receiver.try_recv(),
            Ok(UiEvent::SessionResyncRequired(_))
        ));
        assert_eq!(sender.stats().control_faults, 1);
    }

    #[test]
    fn a_control_flood_enters_failover_instead_of_silently_staling_calls() {
        let (sender, mut receiver, _) = test_channel(64, 0, 64 * 1024, MAX_DATA_AGE);
        for index in 0..65 {
            let _ = sender.send(UiEvent::CallEnded(format!("call-{index}")));
        }
        assert!(matches!(
            receiver.try_recv(),
            Ok(UiEvent::SessionResyncRequired(_))
        ));
        assert_eq!(sender.stats().control_faults, 1);
    }

    #[test]
    fn recoverable_overflow_requests_reload_and_is_observable() {
        let (sender, _receiver, recovery) = test_channel(1, 1, 4096, MAX_DATA_AGE);
        let recovered = recovery.notified();
        sender
            .send(UiEvent::MessageReceived {
                chat_jid: "1@s.whatsapp.net".into(),
                message: Box::new(oxidezap_core::ChatMessage::new_incoming(
                    "m1".into(),
                    "1@s.whatsapp.net".into(),
                    "body".into(),
                )),
                sender_name: None,
                chat_name: None,
                notification_allowed: false,
                notification_title: None,
                notification_archived: None,
                chat_muted_until_ms: None,
            })
            .unwrap();
        sender
            .send(UiEvent::MessageReceived {
                chat_jid: "1@s.whatsapp.net".into(),
                message: Box::new(oxidezap_core::ChatMessage::new_incoming(
                    "m2".into(),
                    "1@s.whatsapp.net".into(),
                    "body".into(),
                )),
                sender_name: None,
                chat_name: None,
                notification_allowed: false,
                notification_title: None,
                notification_archived: None,
                chat_muted_until_ms: None,
            })
            .unwrap();
        assert_eq!(sender.stats().dropped_recoverable, 1);
        futures_lite::future::block_on(recovered);
    }

    /// The byte budget only bounds what it counts: a vCard photo, an
    /// event description, a pack caption and a link thumbnail are all
    /// heap the queue holds, so all of them are in the estimate.
    #[test]
    fn message_bytes_counts_every_variable_sized_field() {
        let mut message = oxidezap_core::ChatMessage::new_incoming(
            "m1".into(),
            "1@s.whatsapp.net".into(),
            "body".into(),
        );
        let plain = message_bytes(&message);
        message.contacts = vec![oxidezap_core::SharedContact {
            display_name: "Ana".into(),
            phones: vec!["+1".into()],
            emails: Vec::new(),
            organization: None,
            vcard: "x".repeat(100_000),
        }];
        message.event = Some(oxidezap_core::EventContent {
            name: "Party".into(),
            location_name: None,
            rsvps: vec![],
            my_rsvp: None,
            description: Some("y".repeat(50_000)),
            start_time: None,
            end_time: None,
            join_link: None,
            is_canceled: false,
            extra_guests_allowed: false,
        });
        message.sticker_pack = Some(oxidezap_core::StickerPackContent {
            thumbnail: None,
            archive: None,
            tray_icon_file_name: None,
            stickers: vec![oxidezap_core::StickerPackEntry {
                file_name: "a.webp".into(),
                emojis: vec!["a".repeat(20_000)],
                is_animated: true,
            }],
            pack_id: "p".into(),
            name: "Pack".into(),
            publisher: "Pub".into(),
            description: Some("z".repeat(50_000)),
            caption: None,
            sticker_count: 1,
        });
        message.link_preview = Some(oxidezap_core::LinkPreview {
            url: "https://example.invalid".into(),
            title: None,
            description: None,
            thumbnail: Some(vec![0u8; 50_000]),
        });
        assert!(
            message_bytes(&message) >= plain + 270_000,
            "every payload field is counted"
        );
    }

    #[test]
    fn age_bound_evicts_data_without_sleeping() {
        let (sender, mut receiver, _) = test_channel(2, 2, 4096, std::time::Duration::ZERO);
        sender
            .send(UiEvent::HistoryLoaded {
                chats: Vec::new(),
                complete: true,
                next: None,
            })
            .unwrap();
        sender.send(UiEvent::Connected).unwrap();
        assert!(matches!(receiver.try_recv(), Ok(UiEvent::Connected)));
        assert_eq!(sender.stats().dropped_recoverable, 1);
    }

    #[test]
    fn oversized_history_is_rejected_by_byte_budget() {
        let (sender, _receiver, _) = test_channel(4, 4, 128, MAX_DATA_AGE);
        sender
            .send(UiEvent::HistoryLoaded {
                chats: vec![oxidezap_core::Chat::from_store(
                    "1@s.whatsapp.net".into(),
                    "x".repeat(512),
                    1,
                )],
                complete: true,
                next: None,
            })
            .unwrap_err();
        assert_eq!(sender.stats().dropped_recoverable, 1);
    }

    #[test]
    fn an_oversized_coalescing_replacement_keeps_the_previous_state() {
        let (sender, mut receiver, _) = test_channel(4, 4, 512, MAX_DATA_AGE);
        sender
            .send(UiEvent::ChatPresence {
                chat_jid: "1@s.whatsapp.net".into(),
                sender_jid: "2@s.whatsapp.net".into(),
                sender_name: Some("small".into()),
                composing: Some(oxidezap_core::ComposingKind::Text),
            })
            .unwrap();
        assert!(
            sender
                .send(UiEvent::ChatPresence {
                    chat_jid: "1@s.whatsapp.net".into(),
                    sender_jid: "2@s.whatsapp.net".into(),
                    sender_name: Some("x".repeat(1024)),
                    composing: None,
                })
                .is_err()
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(UiEvent::ChatPresence {
                composing: Some(oxidezap_core::ComposingKind::Text),
                ..
            })
        ));
    }

    #[test]
    fn history_completeness_and_cursor_events_are_not_coalesced() {
        let (sender, mut receiver, _) = test_channel(4, 4, 4096, MAX_DATA_AGE);
        sender
            .send(UiEvent::HistoryLoaded {
                chats: Vec::new(),
                complete: true,
                next: None,
            })
            .unwrap();
        sender
            .send(UiEvent::HistoryLoaded {
                chats: Vec::new(),
                complete: false,
                next: Some("next-page".into()),
            })
            .unwrap();
        assert!(matches!(
            receiver.try_recv(),
            Ok(UiEvent::HistoryLoaded {
                complete: true,
                next: None,
                ..
            })
        ));
        assert!(matches!(
            receiver.try_recv(),
            Ok(UiEvent::HistoryLoaded {
                complete: false,
                next: Some(next),
                ..
            }) if next == "next-page"
        ));
    }

    #[tokio::test]
    async fn producer_and_consumer_progress_after_history_budget_reduction() {
        let recovery = Arc::new(Notify::new());
        let budget = Arc::new(HistoryBudget::new());
        let (sender, mut receiver) =
            channel_with_limits(recovery, budget.clone(), 4, 4, 512, MAX_DATA_AGE);
        let producer_sender = sender.clone();
        let producer = tokio::spawn(async move {
            for _ in 0..8 {
                let _ = producer_sender.send(UiEvent::HistoryLoaded {
                    chats: vec![oxidezap_core::Chat::from_store(
                        "1@s.whatsapp.net".into(),
                        "x".repeat(512),
                        1,
                    )],
                    complete: true,
                    next: None,
                });
            }
        });
        producer.await.unwrap();
        assert_eq!(budget.limits(), (1, 1));
        assert!(budget.exhausted());
        sender
            .send(UiEvent::HistoryLoaded {
                chats: Vec::new(),
                complete: false,
                next: None,
            })
            .unwrap();
        assert!(matches!(
            receiver.try_recv(),
            Ok(UiEvent::HistoryLoaded { .. })
        ));
    }
    #[test]
    fn business_allocations_enforce_history_budget_and_reduce_page_size() {
        use oxidezap_core::{
            BusinessAction, BusinessButton, BusinessContent, BusinessKind, Chat, ChatMessage,
        };
        for field in [
            "header", "body", "footer", "notice", "buttons", "question", "carousel", "params",
            "rows", "fields", "choices",
        ] {
            let mut chat = Chat::new("example@lid".into());
            chat.messages.push(ChatMessage::new_incoming(
                "synthetic".into(),
                "example@lid".into(),
                "OK".into(),
            ));
            let mut event = UiEvent::HistoryLoaded {
                chats: vec![chat],
                complete: true,
                next: None,
            };
            // The limit derives from the small event's own estimate:
            // struct growth must not silently turn this into a test of
            // a magic threshold instead of the field accounting.
            let limit = estimated_bytes(&event) + 2048;
            let mut business = BusinessContent {
                kind: BusinessKind::Template,
                header: String::new(),
                body: String::new(),
                footer: String::new(),
                buttons: vec![],
                notice: None,
                ..Default::default()
            };
            match field {
                "header" => business.header = "h".repeat(4096),
                "body" => business.body = "b".repeat(4096),
                "footer" => business.footer = "f".repeat(4096),
                "notice" => business.notice = Some("n".repeat(4096)),
                "question" => business.question_prompt = Some("q".repeat(4096)),
                "carousel" => business.cards.push(oxidezap_core::BusinessCarouselCard {
                    body: "b".repeat(4096),
                    ..Default::default()
                }),
                "params" => business.buttons.push(BusinessButton {
                    params_json: Some("p".repeat(4096)),
                    ..Default::default()
                }),
                "rows" => business.sections.push(oxidezap_core::BusinessListSection {
                    title: "t".repeat(4096),
                    rows: vec![],
                }),
                "fields" => {
                    business.form = Some(oxidezap_core::BusinessFormSpec {
                        title: "f".repeat(4096),
                        fields: vec![],
                    })
                }
                "choices" => {
                    business.choice_form = Some(Box::new(oxidezap_core::BusinessChoiceForm {
                        defaults: [(
                            "text".into(),
                            oxidezap_core::BusinessAnswer::Text("a".repeat(4096)),
                        )]
                        .into(),
                        ..Default::default()
                    }))
                }
                "buttons" => {
                    business.buttons = (0..8)
                        .map(|_| BusinessButton {
                            label: "c".repeat(512),
                            action: BusinessAction::Reply,
                            ..Default::default()
                        })
                        .collect()
                }
                _ => unreachable!(),
            }
            let UiEvent::HistoryLoaded { chats, .. } = &mut event else {
                unreachable!()
            };
            chats[0].messages[0].business = Some(business);
            let recovery = Arc::new(Notify::new());
            let budget = Arc::new(HistoryBudget::new());
            let (sender, mut receiver) =
                channel_with_limits(recovery, budget.clone(), 4, 4, limit, MAX_DATA_AGE);
            assert!(
                sender.send(event).is_err(),
                "{field} must count towards the queue budget"
            );
            assert_eq!(budget.limits(), (50, 25));
            assert_eq!(sender.stats().dropped_recoverable, 1);
            assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
        }
    }
}
