//! Status updates, grouped by who posted them.
//!
//! The feed combines broadcast updates with posts delivered in a group's or
//! contact's status envelope. The latter retain both the origin and the
//! participant who posted. The broadcast is kept out of the conversation list.
//!
//! The grouping holds indices into the message slice rather than copies of it:
//! a feed is rebuilt whenever the conversation grows, and one rebuild should
//! not clone every image caption on the account.

use std::sync::Arc;

use chrono::{DateTime, Utc};

use wacore_binary::jid::Jid;

use crate::chat::{Chat, ChatMessage, fallback_chat_name};

/// One contact's run of updates, newest run first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusAuthor {
    /// Who posted. Empty for our own updates, which have no sender to name.
    pub jid: String,
    pub name: String,
    /// Indices into [`StatusFeed::messages`], oldest first — the order they
    /// are played back in.
    pub updates: Vec<usize>,
    /// When the most recent of them arrived, which is what the row shows and
    /// what the list is ordered by.
    pub latest: DateTime<Utc>,
    /// How many of them have not been looked at yet.
    pub unseen: usize,
}

impl StatusAuthor {
    pub fn count(&self) -> usize {
        self.updates.len()
    }

    pub fn has_unseen(&self) -> bool {
        self.unseen > 0
    }
}

/// The status broadcast, as a feed rather than a conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusFeed {
    messages: Arc<[ChatMessage]>,
    /// Our own updates, gathered separately: they head the screen rather than
    /// taking a place in the list of contacts.
    mine: Option<StatusAuthor>,
    authors: Vec<StatusAuthor>,
}

/// How long an update is watchable for.
///
/// WhatsApp's own rule, and the reason a status is not a message: it is not
/// kept, it lapses. The rows are stored like any other history, so without
/// this a feed reloaded the next morning showed yesterday's updates as if they
/// were still there to watch.
pub const STATUS_LIFETIME: chrono::Duration = chrono::Duration::hours(24);

impl StatusFeed {
    /// Group `chat`'s live messages by author. Cheap enough to run per
    /// rebuild: one pass, one small vector per author, and no message is
    /// copied.
    pub fn from_chat(chat: &Chat) -> Self {
        Self::from_chat_at(chat, crate::time::now_utc())
    }

    /// The feed as it stood at `now`.
    ///
    /// The clock is a parameter so expiry is something a test can state rather
    /// than something it has to wait for.
    pub fn from_chat_at(chat: &Chat, now: DateTime<Utc>) -> Self {
        Self::from_chat_with_names(chat, now, |_| None)
    }

    /// Drop the authors `keep` says no to. Our own updates are never dropped.
    pub fn retain_authors(&mut self, keep: impl Fn(&StatusAuthor) -> bool) {
        self.authors.retain(keep);
    }

    /// When the next update on screen lapses, so a caller can arrange to
    /// redraw then rather than leaving a ring standing over nothing.
    ///
    /// `None` when the feed is empty — there is nothing to wait for.
    pub fn next_expiry(&self) -> Option<DateTime<Utc>> {
        self.mine
            .iter()
            .chain(&self.authors)
            .flat_map(|author| author.updates.iter())
            .filter_map(|&at| self.messages.get(at))
            .map(|message| message.timestamp + STATUS_LIFETIME)
            .min()
    }

    /// Resolve an origin's label from the caller's chat list when available.
    pub fn from_chat_with_names(
        chat: &Chat,
        now: DateTime<Utc>,
        origin_name: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let messages = &chat.messages;
        let mut mine: Option<StatusAuthor> = None;
        // A handful of contacts post on a given day, so a linear scan over the
        // authors found so far beats a map: no hashing, no allocation per
        // lookup, and the vector is the answer the caller wants anyway.
        let mut authors: Vec<StatusAuthor> = Vec::new();

        for (index, message) in messages.iter().enumerate() {
            // A call record or a group notice cannot be a status update, and
            // neither can an empty row.
            if message.system.is_some() {
                continue;
            }
            // Nor can one the author took back. The row survives — the store
            // keeps what it was told, and the tombstone is what a conversation
            // draws — but there is nothing left to watch, so counting it kept
            // a ring and a badge up for the rest of its 24 hours, over a
            // reader that opened on "[Message deleted]".
            if message.revoked {
                continue;
            }
            // An update older than its lifetime is not there any more. The row
            // is, because the store keeps what it was told; the feed is what
            // says whether it can still be watched.
            if now - message.timestamp >= STATUS_LIFETIME {
                continue;
            }

            let post_key = crate::StatusPostKey::from_feed_id(&message.id).or_else(|| {
                crate::StatusPostKey::from_feed_id(crate::StatusPostKey::broadcast_wire_id(
                    &message.id,
                ))
                .filter(|key| key.origin.ends_with("@newsletter"))
            });
            let is_channel_status = post_key
                .as_ref()
                .is_some_and(|key| key.origin.ends_with("@newsletter"));
            let slot = if message.is_from_me && !is_channel_status {
                mine.get_or_insert_with(|| StatusAuthor {
                    jid: String::new(),
                    name: "My status".to_string(),
                    updates: Vec::new(),
                    latest: message.timestamp,
                    unseen: 0,
                })
            } else {
                // Hydration resolves a contact's PN/LID aliases. A group or
                // channel remains its own source even when the same contact posted.
                let jid = post_key
                    .as_ref()
                    .filter(|key| is_channel_status || key.origin != key.sender)
                    .map_or(message.sender.as_str(), |key| key.origin.as_str());
                match authors.iter().position(|author| author.jid == jid) {
                    Some(at) => &mut authors[at],
                    None => {
                        authors.push(StatusAuthor {
                            jid: jid.to_string(),
                            name: if jid == message.sender {
                                author_name(message, chat)
                            } else {
                                origin_name(jid).unwrap_or_else(|| jid.to_owned())
                            },
                            updates: Vec::new(),
                            latest: message.timestamp,
                            unseen: 0,
                        });
                        authors.last_mut().expect("just pushed")
                    }
                }
            };

            slot.updates.push(index);
            slot.latest = slot.latest.max(message.timestamp);
            if !message.is_from_me && !message.is_read {
                slot.unseen += 1;
            }
        }

        // Newest first, and unseen ahead of seen — the same order WhatsApp
        // itself uses, and the one that puts what you have not watched where
        // you will find it.
        authors.sort_by(|a, b| {
            b.has_unseen()
                .cmp(&a.has_unseen())
                .then(b.latest.cmp(&a.latest))
        });

        Self {
            messages: Arc::from(messages.to_vec()),
            mine,
            authors,
        }
    }

    pub fn messages(&self) -> &Arc<[ChatMessage]> {
        &self.messages
    }

    pub fn mine(&self) -> Option<&StatusAuthor> {
        self.mine.as_ref()
    }

    pub fn authors(&self) -> &[StatusAuthor] {
        &self.authors
    }

    pub fn is_empty(&self) -> bool {
        self.mine.is_none() && self.authors.is_empty()
    }

    /// How many contacts have something unwatched, which is what the
    /// navigation badge counts.
    pub fn unseen_authors(&self) -> usize {
        self.authors
            .iter()
            .filter(|author| author.has_unseen())
            .count()
    }

    /// The author a selection names. An empty JID is our own updates, which is
    /// why it is not simply a lookup by JID.
    pub fn author(&self, jid: &str) -> Option<&StatusAuthor> {
        if jid.is_empty() {
            return self.mine.as_ref();
        }
        self.authors.iter().find(|author| author.jid == jid)
    }

    /// The messages of one author, in playback order.
    pub fn updates_of<'a>(
        &'a self,
        author: &'a StatusAuthor,
    ) -> impl Iterator<Item = &'a ChatMessage> + 'a {
        author
            .updates
            .iter()
            .filter_map(|ix| self.messages.get(*ix))
    }
}

/// The best name available for whoever posted, without inventing one: the push
/// name on the update, then whatever the broadcast learned about them, then the
/// bare address.
fn author_name(message: &ChatMessage, chat: &Chat) -> String {
    if let Some(name) = message.sender_name.as_ref().filter(|n| !n.is_empty()) {
        return name.clone();
    }
    if let Some(name) = chat
        .participants
        .get(&message.sender)
        .filter(|name| !name.is_empty())
    {
        return name.clone();
    }
    // Whatever is left, through the same fallback every other unnamed JID in
    // the app goes through. Prefixing the user part with "+" was wrong for the
    // common case here: a status arrives from a LID, which is not a phone
    // number, and printing it as one invents a number nobody can dial.
    message
        .sender
        .parse::<Jid>()
        .map(|jid| fallback_chat_name(&jid))
        .unwrap_or_else(|_| "Unknown contact".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::STATUS_BROADCAST_JID;
    use chrono::{Duration, TimeZone as _};

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 25, 12, minute, 0).unwrap()
    }

    fn update(id: &str, sender: &str, name: Option<&str>, minute: u32, read: bool) -> ChatMessage {
        let mut message = ChatMessage::new_outgoing(id.to_string(), "hi".to_string());
        message.is_from_me = false;
        message.sender = sender.to_string();
        message.sender_name = name.map(str::to_string);
        message.timestamp = at(minute);
        message.is_read = read;
        message
    }

    fn broadcast(messages: Vec<ChatMessage>) -> Chat {
        let mut chat = Chat::new(STATUS_BROADCAST_JID.to_string());
        chat.messages = messages;
        chat
    }

    /// The feed a minute after the last update these tests write, so nothing
    /// they set up has lapsed. The clock is stated rather than read: with a
    /// real one these tests would start failing a day after they were written.
    fn feed_of(messages: Vec<ChatMessage>) -> StatusFeed {
        StatusFeed::from_chat_at(&broadcast(messages), at(59))
    }

    #[test]
    fn own_channel_updates_keep_their_channel_without_an_unseen_badge() {
        let channel = "123@newsletter";
        let key = crate::StatusPostKey {
            origin: channel.into(),
            sender: channel.into(),
            id: "mine".into(),
            from_me: true,
        };
        let mut ours = update(&key.feed_id(), channel, None, 10, false);
        ours.is_from_me = true;
        let feed = feed_of(vec![ours.clone()]);
        assert_eq!(feed.author(channel).unwrap().count(), 1);
        assert_eq!(feed.unseen_authors(), 0);
        let other = update("other", channel, None, 11, false);
        let feed = feed_of(vec![ours, other]);
        assert_eq!(feed.author(channel).unwrap().unseen, 1);
    }

    #[test]
    fn a_group_and_its_author_have_separate_status_runs() {
        let sender = "10000000001@s.whatsapp.net";
        let group = "120363000000000001@g.us";
        let post = |origin: &str| {
            let id = crate::StatusPostKey {
                origin: origin.into(),
                sender: sender.into(),
                id: "same".into(),
                from_me: false,
            }
            .feed_id();
            update(&id, sender, Some("Contact"), 10, false)
        };
        let feed = feed_of(vec![
            post(group),
            post(sender),
            update("same", sender, None, 12, true),
        ]);
        assert_eq!(feed.author(group).unwrap().count(), 1);
        assert_eq!(feed.author(sender).unwrap().count(), 2);
        assert_eq!(feed.unseen_authors(), 2);
        assert_eq!(
            feed.updates_of(feed.author(group).unwrap())
                .next()
                .unwrap()
                .sender,
            sender
        );
    }

    /// A contact deleting a status they posted an hour ago leaves a row —
    /// the store keeps what it was told — but nothing to look at. Counted, it
    /// kept the ring and the badge up for the rest of the update's 24 hours
    /// and opened a reader on "[Message deleted]".
    #[test]
    fn an_update_its_author_took_back_is_not_in_the_feed() {
        let mut revoked = update("gone", "a@s.whatsapp.net", Some("Ana"), 10, false);
        revoked.revoked = true;
        let feed = feed_of(vec![
            revoked,
            update("kept", "a@s.whatsapp.net", Some("Ana"), 20, false),
        ]);

        let author = feed.author("a@s.whatsapp.net").expect("Ana still posted");
        assert_eq!(author.count(), 1, "only the update that is still there");
        assert_eq!(
            feed.updates_of(author).map(|m| m.id.as_str()).next(),
            Some("kept")
        );
        assert_eq!(feed.unseen_authors(), 1);
    }

    #[test]
    fn an_author_whose_only_update_was_revoked_leaves_the_feed() {
        let mut revoked = update("gone", "a@s.whatsapp.net", Some("Ana"), 10, false);
        revoked.revoked = true;
        let feed = feed_of(vec![revoked]);

        assert!(feed.author("a@s.whatsapp.net").is_none());
        assert_eq!(feed.unseen_authors(), 0, "no ring for a deleted update");
    }

    #[test]
    fn dropping_an_author_leaves_the_others_and_their_unseen_count() {
        let mut feed = feed_of(vec![
            update("a", "a@s.whatsapp.net", Some("Ana"), 10, false),
            update("b", "b@s.whatsapp.net", Some("Bo"), 11, false),
        ]);
        feed.retain_authors(|author| author.jid != "a@s.whatsapp.net");

        assert!(feed.author("a@s.whatsapp.net").is_none());
        assert!(feed.author("b@s.whatsapp.net").is_some());
        assert_eq!(feed.unseen_authors(), 1, "no ring for who was dropped");
    }

    #[test]
    fn the_broadcast_is_not_a_conversation() {
        let chat = Chat::new(STATUS_BROADCAST_JID.to_string());
        assert!(chat.is_status);
        assert!(!Chat::new("a@s.whatsapp.net".to_string()).is_status);
        assert!(!Chat::new("g@g.us".to_string()).is_status);
    }

    #[test]
    fn each_contact_appears_once_however_often_they_post() {
        let feed = feed_of(vec![
            update("1", "a@s.whatsapp.net", Some("Ana"), 1, true),
            update("2", "a@s.whatsapp.net", Some("Ana"), 5, true),
            update("3", "m@s.whatsapp.net", Some("Marcos"), 3, true),
        ]);

        assert_eq!(feed.authors().len(), 2);
        let ana = feed.author("a@s.whatsapp.net").unwrap();
        assert_eq!(ana.count(), 2);
        assert_eq!(ana.latest, at(5));
    }

    #[test]
    fn unwatched_contacts_come_first_then_the_most_recent() {
        let feed = feed_of(vec![
            update("1", "a@s.whatsapp.net", Some("Ana"), 9, true),
            update("2", "m@s.whatsapp.net", Some("Marcos"), 1, false),
        ]);

        let names: Vec<&str> = feed
            .authors()
            .iter()
            .map(|author| author.name.as_str())
            .collect();
        assert_eq!(names, vec!["Marcos", "Ana"]);
        assert_eq!(feed.unseen_authors(), 1);
    }

    #[test]
    fn our_own_updates_are_kept_out_of_the_contact_list() {
        let mut ours = update("1", "me", None, 2, true);
        ours.is_from_me = true;
        let feed = feed_of(vec![
            ours,
            update("2", "a@s.whatsapp.net", Some("Ana"), 4, true),
        ]);

        assert_eq!(feed.authors().len(), 1);
        assert_eq!(feed.mine().unwrap().count(), 1);
        // Ours are never "unseen": we posted them.
        assert_eq!(feed.mine().unwrap().unseen, 0);
    }

    #[test]
    fn a_contact_who_never_sent_a_push_name_is_still_addressable() {
        let feed = feed_of(vec![update(
            "1",
            "5511999999999@s.whatsapp.net",
            None,
            1,
            true,
        )]);
        assert_eq!(feed.authors()[0].name, "+5511999999999");

        // A LID is not a phone number and must not be printed as one.
        let lid = feed_of(vec![update("2", "39492358562039@lid", None, 1, true)]);
        assert_eq!(lid.authors()[0].name, "Unknown contact");
    }

    #[test]
    fn updates_play_back_oldest_first() {
        let feed = feed_of(vec![
            update("1", "a@s.whatsapp.net", Some("Ana"), 1, true),
            update("2", "a@s.whatsapp.net", Some("Ana"), 7, true),
        ]);
        let ana = feed.author("a@s.whatsapp.net").unwrap();
        let ids: Vec<&str> = feed
            .updates_of(ana)
            .map(|message| message.id.as_str())
            .collect();
        assert_eq!(ids, vec!["1", "2"]);
    }

    /// A status lapses; it is not kept. The rows are stored like any other
    /// history, so a feed reloaded the next morning was offering yesterday's
    /// updates as if they were still there to watch.
    #[test]
    fn an_update_past_its_lifetime_is_not_in_the_feed() {
        let chat = broadcast(vec![
            update("old", "a@s.whatsapp.net", Some("Ana"), 1, true),
            update("new", "m@s.whatsapp.net", Some("Marcos"), 30, true),
        ]);

        // A minute after Ana's lapses and long before Marcos's does.
        let feed = StatusFeed::from_chat_at(&chat, at(1) + STATUS_LIFETIME + Duration::minutes(1));
        assert_eq!(feed.authors().len(), 1);
        assert_eq!(feed.authors()[0].name, "Marcos");

        // On the boundary itself it is already gone: a status is watchable
        // *for* 24 hours, not through the instant it runs out.
        let feed = StatusFeed::from_chat_at(&chat, at(1) + STATUS_LIFETIME);
        assert!(feed.author("a@s.whatsapp.net").is_none());
    }

    /// Nothing repaints on its own, so the feed has to say when it will next
    /// be wrong.
    #[test]
    fn the_feed_says_when_its_next_update_lapses() {
        let feed = feed_of(vec![
            update("1", "a@s.whatsapp.net", Some("Ana"), 5, true),
            update("2", "m@s.whatsapp.net", Some("Marcos"), 30, true),
        ]);
        assert_eq!(feed.next_expiry(), Some(at(5) + STATUS_LIFETIME));

        assert_eq!(
            StatusFeed::default().next_expiry(),
            None,
            "nothing to wait for"
        );
    }

    #[test]
    fn a_call_record_is_not_an_update() {
        let mut notice = update("1", "a@s.whatsapp.net", Some("Ana"), 1, true);
        notice.system = Some(crate::SystemNotice::GroupChanged("changed".to_string()));
        let feed = feed_of(vec![notice]);
        assert!(feed.is_empty());
    }
}
