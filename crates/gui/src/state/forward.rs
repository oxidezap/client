//! Forwarding messages: pick one or several, then pick where they go.

use std::collections::BTreeSet;

use gpui::{AppContext as _, Context, Entity, UniformListScrollHandle, Window};
use gpui_component::input::{InputEvent, InputState};

use super::WhatsAppApp;
use super::notices::Tone;

/// The picker for where a forward goes, open over the conversation.
pub struct ForwardPick {
    /// The chat the messages come from.
    pub source: String,
    /// What is being forwarded, in the order it was written.
    pub ids: Vec<String>,
    pub search: Entity<InputState>,
    #[allow(dead_code)]
    pub scroll: UniformListScrollHandle,
    pub selected_targets: BTreeSet<String>,
    #[allow(dead_code)]
    pub retry_target: Option<String>,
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
    ) {
        if !self.can_send() || self.forward_pick.is_some() {
            return;
        }
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| {
                self.find_chat(&source)
                    .and_then(|chat| chat.messages.iter().find(|m| &m.id == id))
                    .is_some_and(Self::can_forward)
                    || self
                        .shared_message(&source, id)
                        .is_some_and(|message| Self::can_forward(&message))
            })
            .collect();
        if ids.is_empty() {
            return;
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
            source,
            ids,
            search,
            scroll: UniformListScrollHandle::new(),
            selected_targets: BTreeSet::new(),
            retry_target: None,
            pending: false,
        });
        self.navigate_to_chat();
        self.want_every_chat_for_search(cx);
        cx.notify();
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
        pick.pending = true;
        let source = pick.source.clone();
        let ids = pick.ids.clone();
        let replies: Vec<_> = pick
            .selected_targets
            .iter()
            .cloned()
            .map(|target| client.forward_messages(source.clone(), ids.clone(), target))
            .collect();
        let marker = pick.search.downgrade();
        cx.spawn(async move |app, cx| {
            let mut first_err: Option<String> = None;
            for reply in replies {
                let res = reply
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|inner| inner.map_err(|f| f.to_string()));
                if let Err(err) = res
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
            }
            let _ = app.update(cx, |app, cx| {
                let Some(pick) = &mut app.forward_pick else {
                    return;
                };
                if marker.upgrade().as_ref() != Some(&pick.search) {
                    return;
                }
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

    /// Send the picked messages to `target`.
    #[allow(dead_code)]
    pub fn forward_to(&mut self, target: &str, cx: &mut Context<Self>) {
        if !self.can_send() {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let Some(pick) = &mut self.forward_pick else {
            return;
        };
        if pick.pending {
            return;
        }
        if pick
            .retry_target
            .as_deref()
            .is_some_and(|retry_target| retry_target != target)
        {
            return;
        }
        pick.pending = true;
        let target = target.to_owned();
        let result = client.forward_messages(pick.source.clone(), pick.ids.clone(), target.clone());
        let marker = pick.search.downgrade();
        cx.spawn(async move |app, cx| {
            let result = result
                .await
                .map_err(|error| crate::session::Failure::worth_retrying(error.to_string()))
                .and_then(|result| result);
            let _ = app.update(cx, |app, cx| {
                let Some(pick) = &mut app.forward_pick else {
                    return;
                };
                if marker.upgrade().as_ref() != Some(&pick.search) {
                    return;
                }
                match result {
                    Ok(()) => {
                        app.forward_pick = None;
                        app.forward_selection = None;
                        app.forward_selection_source = None;
                        app.notify_user(crate::tr!(Forwarded), Tone::Info, cx);
                        if let Some(jid) = app.selected_chat_jid() {
                            app.invalidate_message_cache(&jid, cx);
                        }
                    }
                    Err(error) => {
                        let sent = error
                            .partial_forwarded
                            .filter(|sent| *sent > 0 && *sent <= pick.ids.len());
                        if let Some(sent) = sent {
                            if app.forward_selection_source.as_deref() == Some(&pick.source)
                                && let Some(selection) = &mut app.forward_selection
                            {
                                remove_sent_prefix(&mut pick.ids, selection, sent);
                            } else {
                                pick.ids.drain(..sent);
                            }
                            pick.retry_target = Some(target);
                        }
                        pick.pending = false;
                        let notice = match sent {
                            Some(1) => crate::tr!(forward_partial_single, error.detail),
                            Some(count) => {
                                crate::tr!(forward_partial_multiple, count, error.detail)
                            }
                            None => error.to_string(),
                        };
                        app.notify_user(notice, Tone::Problem, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[allow(dead_code)]
fn remove_sent_prefix(ids: &mut Vec<String>, selection: &mut BTreeSet<String>, sent: usize) {
    for id in ids.drain(..sent) {
        selection.remove(&id);
    }
}
