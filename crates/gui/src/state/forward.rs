//! Forwarding messages: pick one or several, then pick where they go.

use std::collections::{BTreeMap, BTreeSet};

use gpui::{AppContext as _, Context, Entity, UniformListScrollHandle, Window};
use gpui_component::input::{InputEvent, InputState};

use super::WhatsAppApp;
use super::notices::Tone;

/// Messages being forwarded out of one chat, in the order they
/// were written. A gallery selection can span chats, and the
/// daemon forwards out of one chat per request, so the pick
/// carries one group per source instead of silently keeping
/// only the first source's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardGroup {
    pub source: String,
    pub ids: Vec<String>,
}

/// How much of each group each target has already received.
/// A retry after a partial failure resumes from here per
/// (target, group): targets that finished are not sent to
/// again, and a target that received a prefix gets only the
/// rest, never a duplicate of what already landed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForwardProgress {
    sent: BTreeMap<(String, usize), usize>,
}

impl ForwardProgress {
    fn sent_to(&self, target: &str, group: usize) -> usize {
        self.sent
            .get(&(target.to_string(), group))
            .copied()
            .unwrap_or(0)
    }

    /// The ids of `group` this target has not received yet.
    fn remaining<'a>(&self, target: &str, group: usize, ids: &'a [String]) -> &'a [String] {
        &ids[self.sent_to(target, group).min(ids.len())..]
    }

    /// Record that `target` now holds the first `sent` ids of
    /// `group`. Monotonic and clamped: a stale or overstated
    /// partial count can neither rewind nor overrun the group.
    fn record(&mut self, target: &str, group: usize, sent: usize, total: usize) {
        let entry = self.sent.entry((target.to_string(), group)).or_default();
        *entry = (*entry).max(sent.min(total));
    }

    fn target_done(&self, target: &str, groups: &[ForwardGroup]) -> bool {
        groups
            .iter()
            .enumerate()
            .all(|(group, held)| self.sent_to(target, group) >= held.ids.len())
    }
}

/// The picker for where a forward goes, open over the conversation.
pub struct ForwardPick {
    pub groups: Vec<ForwardGroup>,
    pub search: Entity<InputState>,
    #[allow(dead_code)]
    pub scroll: UniformListScrollHandle,
    pub selected_targets: BTreeSet<String>,
    pub progress: ForwardProgress,
    pub pending: bool,
}

/// One candidate destination row in the universal forward modal.
#[derive(Clone, Debug)]
pub struct ForwardTarget {
    pub jid: String,
    pub name: String,
    pub subtitle: String,
    pub is_group: bool,
    pub avatar_key: Option<String>,
}

impl WhatsAppApp {
    pub fn forward_selection_focus(&self) -> &gpui::FocusHandle {
        &self.forward_selection_focus
    }

    pub fn selection_in(&self, chat: &str) -> Option<&BTreeSet<String>> {
        (self.forward_selection_source.as_deref() == Some(chat))
            .then_some(self.forward_selection.as_ref())
            .flatten()
    }

    pub fn sync_selection_chat(&mut self, chat: Option<&str>, cx: &mut Context<Self>) {
        if self.forward_selection.is_some() && self.forward_selection_source.as_deref() != chat {
            self.forward_selection = Some(BTreeSet::new());
            self.forward_selection_source = chat.map(str::to_owned);
            self.invalidate_selected_chat(cx);
        }
    }

    pub fn forward_pick(&self) -> Option<&ForwardPick> {
        self.forward_pick.as_ref()
    }

    /// Whether a message may be forwarded: it exists, is not deleted, and has
    /// something in it.
    pub fn can_forward(message: &oxidezap_core::ChatMessage) -> bool {
        !message.revoked
            && message.system.is_none()
            && (message.media.is_some() || !message.content.is_empty())
    }

    /// Start selecting, with `id` already ticked.
    pub fn select_message(&mut self, id: &str, cx: &mut Context<Self>) {
        self.forward_selection_source = self.selected_chat_jid();
        self.forward_selection = Some(BTreeSet::from([id.to_owned()]));
        self.invalidate_selected_chat(cx);
    }

    pub fn toggle_selected(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.forward_selection_source != self.selected_chat_jid() {
            self.forward_selection = None;
            self.forward_selection_source = None;
            self.invalidate_selected_chat(cx);
            return;
        }
        let Some(current) = self.forward_selection.as_ref() else {
            return;
        };
        if !current.contains(id) && current.len() >= oxidezap_ipc::MAX_FORWARD_MESSAGES {
            self.notify_user(
                crate::tr!(forward_limit_reached, oxidezap_ipc::MAX_FORWARD_MESSAGES),
                Tone::Problem,
                cx,
            );
            return;
        }
        if let Some(selection) = &mut self.forward_selection
            && !selection.remove(id)
        {
            selection.insert(id.to_owned());
        }
        self.invalidate_selected_chat(cx);
    }

    pub fn cancel_selection(&mut self, cx: &mut Context<Self>) {
        if self.forward_selection.take().is_some() {
            self.forward_selection_source = None;
            self.invalidate_selected_chat(cx);
        }
    }

    /// Rows draw their tick box from the app, so they are rebuilt.
    fn invalidate_selected_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(jid) = self.selected_chat_jid() {
            self.invalidate_message_cache(&jid, cx);
        }
        cx.notify();
    }

    /// Forward what is ticked, once at least one is.
    pub fn forward_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selection) = self
            .selected_chat_jid()
            .as_deref()
            .and_then(|jid| self.selection_in(jid))
            .cloned()
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        self.begin_forward(selection, window, cx);
    }

    /// Open the picker for these messages of the open chat.
    pub fn begin_forward(
        &mut self,
        wanted: BTreeSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_send() || self.forward_pick.is_some() {
            return;
        }
        let Some(chat) = self.selected_chat_data() else {
            return;
        };
        let ids: Vec<String> = chat
            .messages
            .iter()
            .filter(|m| wanted.contains(&m.id) && Self::can_forward(m))
            .map(|m| m.id.clone())
            .collect();
        let source = chat.jid.clone();
        self.begin_forward_from(source, ids, window, cx);
    }

    /// Open the forward modal for messages from an explicit chat JID.
    pub fn begin_forward_from(
        &mut self,
        source: String,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.begin_forward_groups(vec![ForwardGroup { source, ids }], window, cx)
    }

    /// Open the forward modal for messages grouped by source
    /// chat. Returns whether the picker opened, so a caller
    /// holding a selection only drops it once the pick exists.
    pub fn begin_forward_groups(
        &mut self,
        groups: Vec<ForwardGroup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_send() || self.forward_pick.is_some() {
            return false;
        }
        let groups: Vec<ForwardGroup> = groups
            .into_iter()
            .map(|group| ForwardGroup {
                ids: group
                    .ids
                    .into_iter()
                    .filter(|id| {
                        self.find_chat(&group.source)
                            .and_then(|chat| chat.messages.iter().find(|m| &m.id == id))
                            .is_some_and(Self::can_forward)
                            || self
                                .shared_message(&group.source, id)
                                .is_some_and(|message| Self::can_forward(&message))
                    })
                    .collect(),
                source: group.source,
            })
            .filter(|group| !group.ids.is_empty())
            .collect();
        if groups.is_empty() {
            return false;
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search name or number"));
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        search.update(cx, |input, cx| input.focus(window, cx));
        let top_chats: Vec<oxidezap_core::Chat> = self
            .chats
            .iter()
            .filter(|c| {
                c.jid.ends_with("@s.whatsapp.net")
                    || c.jid.ends_with("@lid")
                    || c.jid.ends_with("@g.us")
            })
            .take(25)
            .map(|c| c.as_ref().clone())
            .collect();
        for c in &top_chats {
            self.demand_avatar_for_chat(c);
        }
        self.forward_pick = Some(ForwardPick {
            groups,
            search,
            scroll: UniformListScrollHandle::new(),
            selected_targets: BTreeSet::new(),
            progress: ForwardProgress::default(),
            pending: false,
        });
        self.navigate_to_chat();
        self.want_every_chat_for_search(cx);
        cx.notify();
        true
    }

    pub fn cancel_forward(&mut self, cx: &mut Context<Self>) {
        if self.forward_pick.as_ref().is_some_and(|pick| !pick.pending) {
            self.forward_pick = None;
            cx.notify();
        }
    }

    /// Chats a forward can go to, filtered by what was typed.
    pub fn forward_targets(&self, query: &str) -> Vec<ForwardTarget> {
        let query = query.trim().to_lowercase();
        let mut targets: Vec<(bool, ForwardTarget)> = self
            .chats
            .iter()
            .filter(|chat| {
                chat.jid.ends_with("@s.whatsapp.net")
                    || chat.jid.ends_with("@lid")
                    || chat.jid.ends_with("@g.us")
            })
            .map(|chat| {
                let own = self.is_own_number(&chat.jid);
                let name = super::chat_row::display_name(&chat.name, own);
                let subtitle = if own {
                    "Message yourself".to_string()
                } else if chat.is_group {
                    "Group".to_string()
                } else if chat.jid.ends_with("@s.whatsapp.net") {
                    chat.jid
                        .split('@')
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(|phone| format!("+{phone}"))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                (
                    own,
                    ForwardTarget {
                        jid: chat.jid.clone(),
                        name,
                        subtitle,
                        is_group: chat.is_group,
                        avatar_key: chat.avatar_cache_key.clone(),
                    },
                )
            })
            .filter(|(own, target)| {
                query.is_empty()
                    || target.name.to_lowercase().contains(&query)
                    || target.jid.to_lowercase().contains(&query)
                    || (*own && Self::is_own_alias(&query))
            })
            .collect();
        targets.sort_by_key(|(own, _)| !own);
        targets.into_iter().map(|(_, t)| t).collect()
    }

    pub fn toggle_forward_target(&mut self, jid: &str, cx: &mut Context<Self>) {
        if let Some(pick) = &mut self.forward_pick
            && !pick.pending
        {
            if !pick.selected_targets.remove(jid) {
                pick.selected_targets.insert(jid.to_owned());
            }
            cx.notify();
        }
    }

    pub fn confirm_forward_selected(&mut self, cx: &mut Context<Self>) {
        if !self.can_send() {
            return;
        }
        let Some(client) = self.client.as_ref() else {
            return;
        };
        let Some(pick) = &mut self.forward_pick else {
            return;
        };
        if pick.pending || pick.selected_targets.is_empty() {
            return;
        }
        // One request per (target, source group), carrying only
        // what that target has not already received from that
        // group. A retry therefore never duplicates a finished
        // target or a partially delivered prefix.
        let mut jobs = Vec::new();
        for target in &pick.selected_targets {
            for (group, held) in pick.groups.iter().enumerate() {
                let remaining = pick.progress.remaining(target, group, &held.ids);
                if remaining.is_empty() {
                    continue;
                }
                jobs.push((
                    target.clone(),
                    group,
                    held.ids.len(),
                    held.ids.len() - remaining.len(),
                    client.forward_messages(
                        held.source.clone(),
                        remaining.to_vec(),
                        target.clone(),
                    ),
                ));
            }
        }
        if jobs.is_empty() {
            return;
        }
        pick.pending = true;
        let marker = pick.search.downgrade();
        cx.spawn(async move |app, cx| {
            let mut results = Vec::new();
            for (target, group, total, sent_before, reply) in jobs {
                let result = reply
                    .await
                    .map_err(|error| crate::session::Failure::worth_retrying(error.to_string()))
                    .and_then(|inner| inner);
                results.push((target, group, total, sent_before, result));
            }
            let _ = app.update(cx, |app, cx| {
                let Some(pick) = &mut app.forward_pick else {
                    return;
                };
                if marker.upgrade().as_ref() != Some(&pick.search) {
                    return;
                }
                let mut first_err: Option<String> = None;
                for (target, group, total, sent_before, result) in results {
                    match result {
                        Ok(()) => pick.progress.record(&target, group, total, total),
                        Err(error) => {
                            if let Some(sent) = error
                                .partial_forwarded
                                .filter(|sent| *sent > 0 && sent_before + *sent <= total)
                            {
                                pick.progress
                                    .record(&target, group, sent_before + sent, total);
                            }
                            if first_err.is_none() {
                                first_err = Some(error.detail);
                            }
                        }
                    }
                }
                // Finished targets leave the selection, so the
                // picker left open after a failure names exactly
                // who still owes a retry.
                let groups = pick.groups.clone();
                pick.selected_targets
                    .retain(|target| !pick.progress.target_done(target, &groups));
                match first_err {
                    None => {
                        app.forward_pick = None;
                        app.forward_selection = None;
                        app.forward_selection_source = None;
                        app.notify_user(crate::tr!(Forwarded), Tone::Info, cx);
                        if let Some(jid) = app.selected_chat_jid() {
                            app.invalidate_message_cache(&jid, cx);
                        }
                    }
                    Some(err) => {
                        pick.pending = false;
                        app.notify_user(err, Tone::Problem, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{ForwardGroup, ForwardProgress};

    fn groups() -> Vec<ForwardGroup> {
        vec![
            ForwardGroup {
                source: "a@g.us".into(),
                ids: vec!["a1".into(), "a2".into(), "a3".into()],
            },
            ForwardGroup {
                source: "b@g.us".into(),
                ids: vec!["b1".into(), "b2".into()],
            },
        ]
    }

    #[test]
    fn a_retry_resumes_each_target_and_group_where_it_stopped() {
        let groups = groups();
        let mut progress = ForwardProgress::default();
        // Target x finished group a and got one of group b;
        // target y got two of group a and none of group b.
        progress.record("x@s.whatsapp.net", 0, 3, 3);
        progress.record("x@s.whatsapp.net", 1, 1, 2);
        progress.record("y@s.whatsapp.net", 0, 2, 3);

        assert!(
            progress
                .remaining("x@s.whatsapp.net", 0, &groups[0].ids)
                .is_empty()
        );
        assert_eq!(
            progress.remaining("x@s.whatsapp.net", 1, &groups[1].ids),
            ["b2"]
        );
        assert_eq!(
            progress.remaining("y@s.whatsapp.net", 0, &groups[0].ids),
            ["a3"]
        );
        assert_eq!(
            progress.remaining("y@s.whatsapp.net", 1, &groups[1].ids),
            ["b1", "b2"]
        );
        assert!(!progress.target_done("x@s.whatsapp.net", &groups));
        assert!(!progress.target_done("y@s.whatsapp.net", &groups));

        // A stale partial count cannot rewind, an overstated
        // one cannot overrun; finishing the rest completes
        // only that target.
        progress.record("x@s.whatsapp.net", 1, 0, 2);
        assert_eq!(
            progress.remaining("x@s.whatsapp.net", 1, &groups[1].ids),
            ["b2"]
        );
        progress.record("x@s.whatsapp.net", 1, 99, 2);
        assert!(progress.target_done("x@s.whatsapp.net", &groups));
        assert!(!progress.target_done("y@s.whatsapp.net", &groups));
    }
}
