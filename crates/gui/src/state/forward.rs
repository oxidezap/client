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

    /// Whether any target has received anything yet: progress
    /// worth keeping when the picker closes without sending.
    fn any_sent(&self) -> bool {
        self.sent.values().any(|sent| *sent > 0)
    }

    fn target_done(&self, target: &str, groups: &[ForwardGroup]) -> bool {
        groups
            .iter()
            .enumerate()
            .all(|(group, held)| self.sent_to(target, group) >= held.ids.len())
    }
}

/// Delivery progress kept outside the picker, so closing it
/// after a partial failure and forwarding the same selection
/// again resumes per target instead of resending what already
/// landed. It belongs to exactly one set of groups: a
/// different selection neither uses nor drops it, and a
/// forward that fully succeeds clears it, so deliberately
/// forwarding the same messages again afterwards still
/// sends them.
pub struct ForwardResume {
    groups: Vec<ForwardGroup>,
    progress: ForwardProgress,
}

impl ForwardResume {
    fn progress_for(&self, groups: &[ForwardGroup]) -> Option<ForwardProgress> {
        (self.groups == groups).then(|| self.progress.clone())
    }
}

/// An album bubble names its parent, but the media lives in
/// child messages with no row of their own: forwarding the
/// parent alone would send the empty album header and none
/// of its photos or videos. Expand each parent into its
/// loaded children, in timeline order; a parent whose
/// children are not loaded contributes nothing rather than
/// an empty album. Ids the timeline does not hold (a gallery
/// item) pass through for the caller's own check.
fn expand_album_ids(messages: &[oxidezap_core::ChatMessage], ids: Vec<String>) -> Vec<String> {
    let mut expanded = Vec::with_capacity(ids.len());
    let mut seen = BTreeSet::new();
    for id in ids {
        let is_album_parent = messages.iter().any(|message| {
            message.id == id
                && message
                    .album
                    .as_ref()
                    .is_some_and(|album| album.parent_album_id.is_none())
        });
        if is_album_parent {
            for child in messages.iter().filter(|message| {
                !message.revoked
                    && message
                        .album
                        .as_ref()
                        .and_then(|album| album.parent_album_id.as_deref())
                        == Some(id.as_str())
            }) {
                if seen.insert(child.id.clone()) {
                    expanded.push(child.id.clone());
                }
            }
        } else if seen.insert(id.clone()) {
            expanded.push(id);
        }
    }
    expanded
}

/// Split each source group into requests the daemon accepts.
/// A gallery selection has no cap of its own, so a group can
/// hold more than one request's worth; chunking here, at the
/// one entry every forward passes through, means no caller
/// can build an oversized request that fails whole and whose
/// retry fails the same way.
fn chunk_groups(groups: Vec<ForwardGroup>) -> Vec<ForwardGroup> {
    groups
        .into_iter()
        .flat_map(|group| {
            group
                .ids
                .chunks(oxidezap_ipc::MAX_FORWARD_MESSAGES)
                .map(|ids| ForwardGroup {
                    source: group.source.clone(),
                    ids: ids.to_vec(),
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// One request of a confirmed forward: what one target has
/// not yet received of one group. A job is only a plan —
/// building one sends nothing, so a later chunk cannot reach
/// the daemon before the chunk before it has been answered.
struct ForwardJob {
    target: String,
    group: usize,
    total: usize,
    sent_before: usize,
    source: String,
    ids: Vec<String>,
}

type ForwardOutcome = (
    String,
    usize,
    usize,
    usize,
    Result<(), crate::session::Failure>,
);

/// One target's sequential chain of jobs, run concurrently
/// with the other targets' chains.
type ForwardChain<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Vec<ForwardOutcome>> + 'a>>;

/// Send one target's jobs only after the previous one is
/// answered, while independent targets run concurrently.
/// Calling `forward_messages` queues the request with the
/// daemon immediately, so starting every chunk of one target
/// up front let message 101 arrive before the first hundred —
/// or arrive at all when that first chunk failed. A target
/// whose chunk fails receives no later chunk in this attempt:
/// the rest stays owed to the retry, in order, instead of
/// landing past a gap. But ordering is per destination, not
/// global: running every job one at a time let one slow or
/// silent recipient hold every other recipient's sends — and
/// the picker — hostage behind its reply.
async fn run_forward_jobs<F, Fut>(jobs: Vec<ForwardJob>, send: F) -> Vec<ForwardOutcome>
where
    F: Fn(&ForwardJob) -> Fut,
    Fut: std::future::Future<Output = Result<(), crate::session::Failure>>,
{
    // One chain per target, in first-appearance order, each
    // keeping its jobs in the order they were planned.
    let mut chains: Vec<Vec<ForwardJob>> = Vec::new();
    let mut by_target = std::collections::HashMap::new();
    for job in jobs {
        let index = *by_target.entry(job.target.clone()).or_insert_with(|| {
            chains.push(Vec::new());
            chains.len() - 1
        });
        chains[index].push(job);
    }
    const MAX_ACTIVE_TARGETS: usize = 8;
    let mut outcomes: Vec<Option<Vec<ForwardOutcome>>> = (0..chains.len()).map(|_| None).collect();
    let send = &send;
    let mut queued = chains.into_iter().enumerate().map(|(index, chain)| {
        (
            index,
            Box::pin(async move {
                let mut results = Vec::new();
                for job in chain {
                    let result = send(&job).await;
                    let failed = result.is_err();
                    results.push((job.target, job.group, job.total, job.sent_before, result));
                    if failed {
                        break;
                    }
                }
                results
            }) as ForwardChain<'_>,
        )
    });
    let mut running: Vec<_> = queued.by_ref().take(MAX_ACTIVE_TARGETS).collect();
    futures_lite::future::poll_fn(|cx| {
        let mut slot = 0;
        while slot < running.len() {
            let (index, chain) = &mut running[slot];
            if let std::task::Poll::Ready(results) = chain.as_mut().poll(cx) {
                outcomes[*index] = Some(results);
                if let Some(next) = queued.next() {
                    running[slot] = next;
                } else {
                    drop(running.swap_remove(slot));
                }
            } else {
                slot += 1;
            }
        }
        if running.is_empty() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    outcomes.into_iter().flatten().flatten().collect()
}

/// The checkpoint a picker closing without sending hands
/// back: its progress, when anything was already delivered,
/// and nothing when it sent nothing — that pick must not
/// overwrite another selection's checkpoint.
fn resume_on_cancel(groups: Vec<ForwardGroup>, progress: ForwardProgress) -> Option<ForwardResume> {
    progress
        .any_sent()
        .then_some(ForwardResume { groups, progress })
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
            .map(|group| {
                let held: &[oxidezap_core::ChatMessage] = self
                    .find_chat(&group.source)
                    .map_or(&[], |chat| &chat.messages);
                ForwardGroup {
                    ids: expand_album_ids(held, group.ids)
                        .into_iter()
                        .filter(|id| {
                            held.iter()
                                .find(|m| &m.id == id)
                                .is_some_and(Self::can_forward)
                                || self
                                    .shared_message(&group.source, id)
                                    .is_some_and(|message| Self::can_forward(&message))
                        })
                        .collect(),
                    source: group.source,
                }
            })
            .filter(|group| !group.ids.is_empty())
            .collect();
        let groups = chunk_groups(groups);
        if groups.is_empty() {
            return false;
        }
        // A partial failure of this exact selection left its
        // progress behind; any other selection starts fresh
        // without forgetting this one's.
        let progress = if self
            .forward_resume
            .as_ref()
            .is_some_and(|resume| resume.groups == groups)
        {
            self.forward_resume
                .take()
                .and_then(|resume| resume.progress_for(&groups))
                .unwrap_or_default()
        } else {
            ForwardProgress::default()
        };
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
            progress,
            pending: false,
        });
        self.navigate_to_chat();
        self.want_every_chat_for_search(cx);
        cx.notify();
        true
    }

    pub fn cancel_forward(&mut self, cx: &mut Context<Self>) {
        if self.forward_pick.as_ref().is_some_and(|pick| !pick.pending) {
            // Reopening the picker consumed the saved checkpoint
            // into this pick; closing it without sending must
            // hand the checkpoint back, or the next retry of
            // the same selection resends what already landed.
            // A pick that sent nothing leaves any checkpoint
            // for another selection untouched.
            if let Some(pick) = self.forward_pick.take()
                && let Some(resume) = resume_on_cancel(pick.groups, pick.progress)
            {
                self.forward_resume = Some(resume);
            }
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
            // A target that already received everything cannot
            // be picked again: confirming with only such
            // targets would have nothing to send.
            if !pick.selected_targets.remove(jid) && !pick.progress.target_done(jid, &pick.groups) {
                pick.selected_targets.insert(jid.to_owned());
            }
            cx.notify();
        }
    }

    pub fn confirm_forward_selected(&mut self, cx: &mut Context<Self>) {
        if !self.can_send() {
            return;
        }
        let Some(client) = self.client.as_ref().map(|client| client.handle()) else {
            return;
        };
        let Some(pick) = &mut self.forward_pick else {
            return;
        };
        if pick.pending || pick.selected_targets.is_empty() {
            return;
        }
        // One job per (target, source group), carrying only
        // what that target has not already received from that
        // group. A retry therefore never duplicates a finished
        // target or a partially delivered prefix. Jobs are
        // plans, not requests: a destination's next chunk is
        // sent only after its previous one is answered, while
        // other destinations proceed independently (see
        // `run_forward_jobs`).
        let mut jobs = Vec::new();
        for target in &pick.selected_targets {
            for (group, held) in pick.groups.iter().enumerate() {
                let remaining = pick.progress.remaining(target, group, &held.ids);
                if remaining.is_empty() {
                    continue;
                }
                jobs.push(ForwardJob {
                    target: target.clone(),
                    group,
                    total: held.ids.len(),
                    sent_before: held.ids.len() - remaining.len(),
                    source: held.source.clone(),
                    ids: remaining.to_vec(),
                });
            }
        }
        if jobs.is_empty() {
            // Every selected target already holds everything:
            // that is a finished forward, not a dead button.
            self.forward_pick = None;
            self.forward_selection = None;
            self.forward_selection_source = None;
            self.forward_resume = None;
            self.notify_user(crate::tr!(Forwarded), Tone::Info, cx);
            if let Some(jid) = self.selected_chat_jid() {
                self.invalidate_message_cache(&jid, cx);
            }
            cx.notify();
            return;
        }
        pick.pending = true;
        let marker = pick.search.downgrade();
        cx.spawn(async move |app, cx| {
            let results = run_forward_jobs(jobs, |job| {
                let client = client.clone();
                let source = job.source.clone();
                let ids = job.ids.clone();
                let target = job.target.clone();
                async move {
                    client
                        .forward_messages(source, ids, target)
                        .await
                        .map_err(|error| crate::session::Failure::worth_retrying(error.to_string()))
                        .and_then(|inner| inner)
                }
            })
            .await;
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
                        app.forward_resume = None;
                        app.notify_user(crate::tr!(Forwarded), Tone::Info, cx);
                        if let Some(jid) = app.selected_chat_jid() {
                            app.invalidate_message_cache(&jid, cx);
                        }
                    }
                    Some(err) => {
                        // The progress outlives the picker: if it
                        // is closed and the same selection is
                        // forwarded again, delivery resumes here
                        // instead of duplicating what landed.
                        let resume = ForwardResume {
                            groups: pick.groups.clone(),
                            progress: pick.progress.clone(),
                        };
                        pick.pending = false;
                        app.forward_resume = Some(resume);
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
    use super::{
        ForwardGroup, ForwardJob, ForwardProgress, ForwardResume, chunk_groups, expand_album_ids,
        resume_on_cancel, run_forward_jobs,
    };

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

    #[test]
    fn a_gallery_group_larger_than_one_request_is_chunked() {
        // 101 items from one chat used to go out as a single
        // request the daemon rejects whole; now they are a
        // full request and the remainder, in order, and a
        // second source chunks independently.
        let ids: Vec<String> = (0..101).map(|n| format!("m{n}")).collect();
        let chunked = chunk_groups(vec![
            ForwardGroup {
                source: "a@g.us".into(),
                ids,
            },
            ForwardGroup {
                source: "b@g.us".into(),
                ids: vec!["b1".into()],
            },
        ]);
        let sizes: Vec<usize> = chunked.iter().map(|group| group.ids.len()).collect();
        assert_eq!(sizes, [oxidezap_ipc::MAX_FORWARD_MESSAGES, 1, 1]);
        assert_eq!(chunked[1].ids, ["m100"]);
        assert_eq!(chunked[2].source, "b@g.us");
    }

    #[test]
    fn an_album_parent_forwards_its_children_not_itself() {
        use oxidezap_core::fixtures;
        let album = |parent: Option<&str>| {
            Some(oxidezap_core::AlbumContent {
                expected_image_count: 0,
                expected_video_count: 0,
                parent_album_id: parent.map(str::to_owned),
            })
        };
        let mut parent = fixtures::message("album", fixtures::PEER, "Album (2 items)");
        parent.album = album(None);
        let mut first = fixtures::message("c1", fixtures::PEER, "");
        first.album = album(Some("album"));
        let mut second = fixtures::message("c2", fixtures::PEER, "");
        second.album = album(Some("album"));
        let plain = fixtures::message("plain", fixtures::PEER, "hi");
        let messages = vec![parent, first, second, plain];

        // The bubble names only the parent; a child ticked
        // alongside it is not duplicated, and order holds.
        assert_eq!(
            expand_album_ids(&messages, vec!["plain".into(), "album".into(), "c1".into()]),
            ["plain", "c1", "c2"]
        );
        // A parent whose children are not loaded sends no
        // empty album header; an id the timeline does not
        // hold passes through for the gallery check.
        assert_eq!(
            expand_album_ids(&messages[..1], vec!["album".into(), "elsewhere".into()]),
            ["elsewhere"]
        );
    }

    #[test]
    fn progress_resumes_only_for_the_same_selection() {
        // Closing the picker after a partial failure and
        // forwarding the same selection again resumes where
        // each target stopped; a different selection is a new
        // forward and starts from nothing.
        let groups = groups();
        let mut progress = ForwardProgress::default();
        progress.record("x@s.whatsapp.net", 0, 3, 3);
        progress.record("x@s.whatsapp.net", 1, 1, 2);
        let resume = ForwardResume {
            groups: groups.clone(),
            progress,
        };
        let resumed = resume.progress_for(&groups).expect("same selection");
        assert_eq!(
            resumed.remaining("x@s.whatsapp.net", 1, &groups[1].ids),
            ["b2"]
        );
        assert!(!resumed.target_done("y@s.whatsapp.net", &groups));
        let other = vec![ForwardGroup {
            source: "a@g.us".into(),
            ids: vec!["a1".into()],
        }];
        assert!(resume.progress_for(&other).is_none());
    }

    /// Reopening a partially delivered selection and closing
    /// the picker without sending hands the checkpoint back,
    /// so the retry after that still resumes; a picker that
    /// sent nothing hands back nothing and cannot overwrite
    /// another selection's checkpoint.
    #[test]
    fn cancelling_a_reopened_picker_keeps_its_checkpoint() {
        let groups = groups();
        let mut progress = ForwardProgress::default();
        progress.record("x@s.whatsapp.net", 0, 3, 3);
        let resume = resume_on_cancel(groups.clone(), progress).expect("progress kept");
        let resumed = resume.progress_for(&groups).expect("same selection");
        assert!(
            resumed
                .remaining("x@s.whatsapp.net", 0, &groups[0].ids)
                .is_empty()
        );
        assert!(resume_on_cancel(groups, ForwardProgress::default()).is_none());
    }

    /// Chunks are sent one at a time, in order: a destination
    /// whose first chunk fails is not sent its second chunk
    /// past the gap, while another destination still receives
    /// everything. Starting every request up front — the old
    /// shape — sent the second chunk regardless.
    #[test]
    fn forward_chunks_send_in_order_and_stop_at_a_failure() {
        let job = |target: &str, group: usize, ids: &[&str]| ForwardJob {
            target: target.into(),
            group,
            total: ids.len(),
            sent_before: 0,
            source: "a@g.us".into(),
            ids: ids.iter().map(|id| id.to_string()).collect(),
        };
        let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorder = sent.clone();
        let results = futures_lite::future::block_on(run_forward_jobs(
            vec![
                job("x@s.whatsapp.net", 0, &["m1", "m2"]),
                job("x@s.whatsapp.net", 1, &["m3"]),
                job("y@s.whatsapp.net", 0, &["m1", "m2"]),
                job("y@s.whatsapp.net", 1, &["m3"]),
            ],
            move |job| {
                recorder
                    .borrow_mut()
                    .push((job.target.clone(), job.ids.clone()));
                let fails = job.target.starts_with('x') && job.group == 0;
                async move {
                    if fails {
                        Err(crate::session::Failure::worth_retrying("refused"))
                    } else {
                        Ok(())
                    }
                }
            },
        ));
        assert_eq!(
            sent.borrow().as_slice(),
            [
                (
                    "x@s.whatsapp.net".to_string(),
                    vec!["m1".into(), "m2".into()]
                ),
                (
                    "y@s.whatsapp.net".to_string(),
                    vec!["m1".into(), "m2".into()]
                ),
                ("y@s.whatsapp.net".to_string(), vec!["m3".into()]),
            ]
        );
        // The skipped chunk reports no outcome, so its
        // progress stays owed to the retry.
        assert_eq!(results.len(), 3);
        assert!(results[0].4.is_err());
        assert!(results[1..].iter().all(|result| result.4.is_ok()));
    }

    #[test]
    fn many_destinations_leave_room_for_other_daemon_requests() {
        use std::cell::Cell;
        let active = Cell::new(0);
        let peak = Cell::new(0);
        let jobs = (0..150)
            .map(|i| ForwardJob {
                target: format!("{i}@lid"),
                group: 0,
                total: 1,
                sent_before: 0,
                source: "a@g.us".into(),
                ids: vec!["m".into()],
            })
            .collect();
        let outcomes = futures_lite::future::block_on(run_forward_jobs(jobs, |_| async {
            active.set(active.get() + 1);
            peak.set(peak.get().max(active.get()));
            futures_lite::future::yield_now().await;
            active.set(active.get() - 1);
            Ok(())
        }));
        assert_eq!(outcomes.len(), 150);
        assert!((2..64).contains(&peak.get()));
    }

    /// Ordering is per destination, not global: a recipient
    /// whose reply is still outstanding does not hold another
    /// recipient's first chunk, while its own second chunk
    /// still waits for its first. Running every job one at a
    /// time — the old shape — submitted nothing to the second
    /// recipient until the first answered.
    #[test]
    fn a_slow_recipient_does_not_block_other_forwards() {
        let job = |target: &str, group: usize| ForwardJob {
            target: target.into(),
            group,
            total: 1,
            sent_before: 0,
            source: "a@g.us".into(),
            ids: vec![format!("m{group}")],
        };
        // Every send pends once before answering, so start and
        // finish are distinguishable events.
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorder = events.clone();
        let results = futures_lite::future::block_on(run_forward_jobs(
            vec![
                job("x@s.whatsapp.net", 0),
                job("x@s.whatsapp.net", 1),
                job("y@s.whatsapp.net", 0),
                job("y@s.whatsapp.net", 1),
            ],
            move |job| {
                let events = recorder.clone();
                let name = format!("{}:{}", &job.target[..1], job.group);
                let mut started = false;
                futures_lite::future::poll_fn(move |cx| {
                    if started {
                        events.borrow_mut().push(format!("{name} done"));
                        std::task::Poll::Ready(Ok(()))
                    } else {
                        started = true;
                        events.borrow_mut().push(format!("{name} start"));
                        cx.waker().wake_by_ref();
                        std::task::Poll::Pending
                    }
                })
            },
        ));
        assert_eq!(results.len(), 4);
        assert!(results.iter().all(|result| result.4.is_ok()));
        let events = events.borrow();
        let at = |event: &str| events.iter().position(|held| held == event).unwrap();
        // y's first chunk is submitted while x's is still
        // unanswered; each second chunk waits for its own first.
        assert!(at("y:0 start") < at("x:0 done"), "{events:?}");
        assert!(at("x:0 done") < at("x:1 start"), "{events:?}");
        assert!(at("y:0 done") < at("y:1 start"), "{events:?}");
    }
}
