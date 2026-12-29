//! The timeline as one frame will draw it.
//!
//! Structure only: which rows exist and in what order. Nothing here knows how
//! tall anything is, and that is the point — the rows are measured as they
//! are laid out (see `features/timeline`), so a padding changed in a bubble
//! cannot disagree with a number kept over here.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui::{ListAlignment, ListState, SharedString};

use crate::theme::Metrics;
use crate::ui::BubbleText;
use crate::utils::crosses_day;
use oxidezap_core::{ChatMessage, TypingSummary};

/// A list state for a conversation, anchored at its newest row.
pub fn new_timeline_state(item_count: usize, metrics: Metrics) -> ListState {
    ListState::new(
        item_count,
        ListAlignment::Bottom,
        metrics.timeline_overdraw(),
    )
}

/// One row of the timeline.
///
/// Date dividers and the typing indicator are list items rather than
/// decorations pinned around it: the list is virtual, so anything that takes
/// vertical space has to be something it can measure and scroll.
#[derive(Clone)]
pub enum TimelineItem {
    /// A heading over the messages of one day.
    DateDivider(DateTime<Utc>),
    Message {
        /// Index into [`MessageListCache::messages`].
        ix: usize,
        /// Whether this message starts a new run by the same author, which
        /// decides the sender name and the gap above it.
        starts_run: bool,
    },
    /// Always last, when someone is typing.
    Typing(TypingSummary),
    /// The standing notice at the head of a conversation. Not a stored
    /// message: it describes the chat rather than something that happened in
    /// it, so it is a row rather than a fabricated history entry.
    Encryption,
}

/// The timeline's rows, as one frame will draw them.
///
/// Cheap to rebuild — it walks the messages once — but rebuilt only when
/// something structural changed, because the identity of this value is what
/// tells the list whether its measurements still apply.
#[derive(Clone)]
pub struct MessageListCache {
    /// Which build of the rows this is.
    pub build: usize,
    pub language: crate::i18n::Language,
    /// Message count when the rows were built (invalidation check).
    pub message_count: usize,
    /// Group flag, which decides sender names and therefore run breaks.
    pub is_group: bool,
    /// The typing row that was included, so its arrival — or a change of who
    /// is typing — rebuilds the rows.
    pub typing: Option<TypingSummary>,
    /// The rows, dividers and typing indicator included.
    pub items: Arc<[TimelineItem]>,
    /// The messages the rows index into.
    pub messages: Arc<[Arc<ChatMessage>]>,
    /// The element ids each message's row is drawn under.
    pub ids: Arc<[BubbleIds]>,
    /// Each message's text with its markup already resolved.
    pub text: Arc<[BubbleText]>,
    /// Child row indices keyed by the parent row index, since authors can share an ID.
    pub album_children: Arc<std::collections::HashMap<usize, Vec<usize>>>,
}

/// The element ids for one message's row, formatted once.
#[derive(Clone)]
pub struct BubbleIds {
    /// The row that holds the bubble and its action bar.
    pub row: SharedString,
    /// The hover group the action bar reveals itself from.
    pub group: SharedString,
    /// The bubble itself.
    pub bubble: SharedString,
    /// Shared selection identity, built with the row cache rather than on each
    /// bubble repaint.
    pub selection_key: Arc<str>,
    /// The controls in the action bar beside it.
    pub react: SharedString,
    pub reply: SharedString,
    pub copy: SharedString,
    pub forward: SharedString,
    /// The selection checkbox shown while picking multiple messages to forward.
    pub select: SharedString,
    /// The optional edited indicator beside the time.
    pub edited: SharedString,
    /// The button a failed send grows.
    pub retry: SharedString,
}

impl BubbleIds {
    fn of(message: &ChatMessage) -> Self {
        let id = &message.id;
        Self {
            row: format!("row-{id}").into(),
            group: format!("bubble-{id}").into(),
            bubble: format!("msg-{id}").into(),
            selection_key: Arc::from(id.as_str()),
            react: format!("react-{id}").into(),
            reply: format!("reply-{id}").into(),
            copy: format!("copy-{id}").into(),
            forward: format!("forward-{id}").into(),
            select: format!("select-{id}").into(),
            edited: format!("edited-{id}").into(),
            retry: format!("retry-{id}").into(),
        }
    }
}

impl MessageListCache {
    /// How many rows at the front of these two are the same row, drawn the
    /// same way.
    pub fn common_prefix(&self, other: &Self) -> usize {
        (0..self.items.len().min(other.items.len()))
            .take_while(|ix| self.row_matches(*ix, other, *ix))
            .count()
    }

    /// The same from the end, over the rows neither side has already spent on
    /// [`Self::common_prefix`].
    pub fn common_suffix(&self, other: &Self, spent: usize) -> usize {
        let room = (self.items.len().min(other.items.len())).saturating_sub(spent);
        (1..=room)
            .take_while(|back| {
                self.row_matches(self.items.len() - back, other, other.items.len() - back)
            })
            .count()
    }

    /// Whether two rows are the same row *and* would be drawn the same way.
    fn row_matches(&self, ix: usize, other: &Self, other_ix: usize) -> bool {
        match (self.items.get(ix), other.items.get(other_ix)) {
            (
                Some(TimelineItem::Message { ix, starts_run }),
                Some(TimelineItem::Message {
                    ix: other_ix,
                    starts_run: other_starts_run,
                }),
            ) => {
                starts_run == other_starts_run
                    && self.messages.get(*ix).map(|m| &m.id)
                        == other.messages.get(*other_ix).map(|m| &m.id)
            }
            (Some(TimelineItem::DateDivider(day)), Some(TimelineItem::DateDivider(other_day))) => {
                day == other_day
            }
            (Some(TimelineItem::Typing(summary)), Some(TimelineItem::Typing(other_summary))) => {
                summary == other_summary
            }
            (Some(TimelineItem::Encryption), Some(TimelineItem::Encryption)) => true,
            _ => false,
        }
    }
}

impl MessageListCache {
    /// Build the timeline for `messages`.
    pub fn new(messages: &[ChatMessage], is_group: bool, typing: Option<TypingSummary>) -> Self {
        static BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let parents: std::collections::HashMap<_, _> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.album
                    .as_ref()
                    .is_some_and(|a| a.parent_album_id.is_none())
            })
            .map(|(ix, m)| ((m.id.as_str(), album_author(m)), ix))
            .collect();
        let mut album_children: std::collections::HashMap<usize, Vec<usize>> =
            std::collections::HashMap::new();
        for (ix, m) in messages.iter().enumerate() {
            if !m.revoked
                && let Some(id) = m.album.as_ref().and_then(|a| a.parent_album_id.as_deref())
                && let Some(&parent) = parents.get(&(id, album_author(m)))
            {
                album_children.entry(parent).or_default().push(ix);
            }
        }
        let text = messages
            .iter()
            .enumerate()
            .map(|(ix, message)| {
                if !message.revoked
                    && let Some(children) = album_children.get(&ix)
                {
                    return BubbleText::captions(
                        children.iter().map(|&ix| messages[ix].content.as_str()),
                    );
                }
                BubbleText::of_message(message)
            })
            .collect();
        Self {
            build: BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            message_count: messages.len(),
            language: crate::i18n::Language::current(),
            is_group,
            items: build_items(messages, typing.clone(), &parents).into(),
            typing,
            ids: messages.iter().map(BubbleIds::of).collect(),
            text,
            messages: messages.iter().cloned().map(Arc::new).collect(),
            album_children: Arc::new(album_children),
        }
    }

    /// The row that draws message `position`: its own row, or the
    /// album parent's row for a child, which has no row of its own.
    /// A jump to an album child lands on the album, not nowhere.
    pub fn item_ix_for_message(&self, position: usize) -> Option<usize> {
        let parent_id = self
            .messages
            .get(position)?
            .album
            .as_ref()
            .and_then(|album| album.parent_album_id.as_deref());
        self.items.iter().position(|item| match item {
            TimelineItem::Message { ix, .. } => {
                *ix == position
                    || parent_id.is_some_and(|parent| {
                        let row = &self.messages[*ix];
                        row.id == parent
                            && album_author(row) == album_author(&self.messages[position])
                            && row
                                .album
                                .as_ref()
                                .is_some_and(|album| album.parent_album_id.is_none())
                    })
            }
            _ => false,
        })
    }

    /// Whether this snapshot still describes the current inputs.
    pub fn is_valid_for(
        &self,
        message_count: usize,
        is_group: bool,
        typing: Option<&TypingSummary>,
    ) -> bool {
        self.language == crate::i18n::Language::current()
            && self.message_count == message_count
            && self.is_group == is_group
            && self.typing.as_ref() == typing
    }
}

fn album_author(message: &ChatMessage) -> Option<&str> {
    (!message.is_from_me).then_some(message.sender.as_str())
}

/// Weave dividers and the typing row into the message sequence.
fn build_items(
    messages: &[ChatMessage],
    typing: Option<TypingSummary>,
    album_parents: &std::collections::HashMap<(&str, Option<&str>), usize>,
) -> Vec<TimelineItem> {
    let mut items = Vec::with_capacity(messages.len() + 5);
    if !messages.is_empty() {
        items.push(TimelineItem::Encryption);
    }

    let mut previous_ix: Option<usize> = None;
    for (ix, message) in messages.iter().enumerate() {
        if message
            .album
            .as_ref()
            .and_then(|a| a.parent_album_id.as_deref())
            .is_some_and(|pid| album_parents.contains_key(&(pid, album_author(message))))
        {
            continue;
        }
        let previous = previous_ix.map(|prev| &messages[prev]);
        let needs_divider = previous
            .map(|prev| crosses_day(&prev.timestamp, &message.timestamp))
            .unwrap_or(true);
        if needs_divider {
            items.push(TimelineItem::DateDivider(message.timestamp));
        }

        let starts_run = needs_divider
            || previous
                .map(|prev| prev.sender != message.sender || prev.is_from_me != message.is_from_me)
                .unwrap_or(true);

        items.push(TimelineItem::Message { ix, starts_run });
        previous_ix = Some(ix);
    }

    if let Some(summary) = typing {
        items.push(TimelineItem::Typing(summary));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::{ComposingKind, Typist, fixtures};

    #[test]
    fn message_list_cache_builds_dividers_runs_typing_and_diffs() {
        let mut m1 = fixtures::message("m1", fixtures::PEER, "hello");
        m1.timestamp = fixtures::at(0);
        let mut m2 = fixtures::message("m2", fixtures::PEER, "again");
        m2.timestamp = fixtures::at(60);
        let mut m3 = fixtures::outgoing("m3", "next day");
        m3.timestamp = fixtures::at(90_000);

        let mut cache = MessageListCache::new(&[m1.clone(), m2.clone(), m3.clone()], false, None);
        assert!(cache.is_valid_for(3, false, None));
        cache.language = match crate::i18n::Language::current() {
            crate::i18n::Language::English => crate::i18n::Language::Portuguese,
            crate::i18n::Language::Portuguese | crate::i18n::Language::Spanish => {
                crate::i18n::Language::English
            }
        };
        assert!(!cache.is_valid_for(3, false, None));
        cache.language = crate::i18n::Language::current();
        assert!(!cache.is_valid_for(2, false, None));
        assert!(!cache.is_valid_for(3, true, None));
        assert_eq!(cache.ids.len(), 3);
        assert_eq!(cache.ids[0].bubble.as_ref(), "msg-m1");

        // Encryption + DateDivider1 + m1(starts_run) + m2(!starts_run) + DateDivider2 + m3(starts_run)
        assert_eq!(cache.items.len(), 6);
        assert!(matches!(cache.items[0], TimelineItem::Encryption));
        assert!(matches!(cache.items[1], TimelineItem::DateDivider(_)));
        assert!(matches!(
            cache.items[2],
            TimelineItem::Message {
                ix: 0,
                starts_run: true
            }
        ));
        assert!(matches!(
            cache.items[3],
            TimelineItem::Message {
                ix: 1,
                starts_run: false
            }
        ));
        assert!(matches!(cache.items[4], TimelineItem::DateDivider(_)));
        assert!(matches!(
            cache.items[5],
            TimelineItem::Message {
                ix: 2,
                starts_run: true
            }
        ));

        let typing = TypingSummary {
            typists: vec![Typist {
                jid: fixtures::PEER.into(),
                name: "Peer".into(),
            }],
            total: 1,
            kind: ComposingKind::Text,
        };
        let with_typing = MessageListCache::new(&[m1, m2, m3], false, Some(typing.clone()));
        assert!(!cache.is_valid_for(3, false, Some(&typing)));
        assert_eq!(cache.common_prefix(&with_typing), 6);
        assert_eq!(with_typing.items.len(), 7);
        assert!(matches!(with_typing.items[6], TimelineItem::Typing(_)));
    }
    #[test]
    fn grouped_album_preserves_visible_child_captions() {
        let mut parent = fixtures::message("album", fixtures::PEER, "[Album]");
        parent.album = Some(oxidezap_core::AlbumContent {
            expected_image_count: 3,
            expected_video_count: 0,
            parent_album_id: None,
        });
        let child = |id, caption| {
            let mut msg = fixtures::message(id, fixtures::PEER, caption);
            msg.album = Some(oxidezap_core::AlbumContent {
                expected_image_count: 0,
                expected_video_count: 0,
                parent_album_id: Some("album".into()),
            });
            msg
        };
        let mut removed = child("del", "hidden");
        removed.revoked = true;
        let rows = [parent, child("img1", "one"), removed, child("img2", "two")];
        let cache = MessageListCache::new(&rows, false, None);
        assert_eq!(cache.text[0].text(), "one\ntwo");
        let mut sibling = child("other", "private");
        sibling.sender = "40004@lid".into();
        let rows = [
            rows[0].clone(),
            child("one", "```first"),
            child("two", "second```"),
            sibling,
        ];
        let cache = MessageListCache::new(&rows, true, None);
        assert_eq!(cache.text[0].text(), "```first\nsecond```");
        assert_ne!(cache.item_ix_for_message(3), cache.item_ix_for_message(0));
        assert!(cache.item_ix_for_message(3).is_some());
    }

    #[test]
    fn an_album_child_jumps_to_its_parents_row() {
        let mut parent = fixtures::message("album", fixtures::PEER, "");
        parent.timestamp = fixtures::at(0);
        parent.album = Some(oxidezap_core::AlbumContent {
            expected_image_count: 1,
            expected_video_count: 0,
            parent_album_id: None,
        });
        let mut child = fixtures::message("child", fixtures::PEER, "");
        child.timestamp = fixtures::at(1);
        child.album = Some(oxidezap_core::AlbumContent {
            expected_image_count: 0,
            expected_video_count: 0,
            parent_album_id: Some("album".into()),
        });
        let cache = MessageListCache::new(&[parent.clone(), child.clone()], false, None);
        let parent_row = cache.item_ix_for_message(0).expect("parent row");
        assert_eq!(cache.item_ix_for_message(1), Some(parent_row));
        assert_eq!(cache.item_ix_for_message(2), None);
        child.mark_revoked();
        let cache = MessageListCache::new(&[parent, child], false, None);
        assert!(cache.album_children.is_empty());
        assert_eq!(cache.item_ix_for_message(1), Some(parent_row));
    }
}
