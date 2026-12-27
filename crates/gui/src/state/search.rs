//! The window's two searches.

use gpui::{Context, Entity, Task, WeakEntity, Window};
use gpui_component::input::InputState;
use oxidezap_core::ChatMessage;

use super::WhatsAppApp;

/// How long a keystroke waits before the list is filtered again.
const LIST_DEBOUNCE_MS: u64 = 150;

/// Both of this window's searches, and the fields they are typed into.
pub struct Search {
    list_input: Option<Entity<InputState>>,
    language: crate::i18n::Language,
    list_query: String,
    debounce: Option<Task<()>>,
    conversation: Option<ConversationSearch>,
    conversation_input: Option<Entity<InputState>>,
}

impl Search {
    pub fn new() -> Self {
        Self {
            list_input: None,
            language: crate::i18n::Language::current(),
            list_query: String::new(),
            debounce: None,
            conversation: None,
            conversation_input: None,
        }
    }

    pub fn refresh_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = crate::i18n::Language::current();
        if self.language == language {
            return;
        }
        self.language = language;
        if let Some(input) = &self.list_input {
            input.update(cx, |input, cx| {
                input.set_placeholder(crate::tr!(SearchChats), window, cx)
            });
        }
        if let Some(input) = &self.conversation_input {
            input.update(cx, |input, cx| {
                input.set_placeholder(crate::tr!(SearchInThisConversation), window, cx)
            });
        }
    }

    pub fn update_list_placeholder(
        &mut self,
        destination: super::Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = match destination {
            super::Destination::Channels => crate::tr!(SearchChannels),
            _ => crate::tr!(SearchChats),
        };
        if let Some(input) = &self.list_input {
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    pub fn list_input(&self) -> Option<&Entity<InputState>> {
        self.list_input.as_ref()
    }

    /// What the chat list is filtered by, lowercased and trimmed.
    pub fn list_query(&self) -> &str {
        &self.list_query
    }

    /// Whether a search is currently narrowing the list.
    pub fn narrowing_the_list(&self) -> bool {
        !self.list_query.is_empty()
    }

    pub fn conversation(&self) -> Option<&ConversationSearch> {
        self.conversation.as_ref()
    }

    pub fn conversation_input(&self) -> Option<&Entity<InputState>> {
        self.conversation_input.as_ref()
    }

    pub fn focus_list_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.list_input {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    pub fn adopt_list_input(&mut self, input: Entity<InputState>) {
        self.list_input = Some(input);
    }

    pub fn set_list_query(
        &mut self,
        query: String,
        app: WeakEntity<WhatsAppApp>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.debounce = None;
        if query.is_empty() {
            self.list_query.clear();
            cx.notify();
            return true;
        }
        let trimmed = query.trim().to_lowercase();
        self.debounce = Some(cx.spawn(async move |me: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(LIST_DEBOUNCE_MS))
                .await;
            let _ = me.update(cx, |search, cx| {
                search.list_query = trimmed;
                cx.notify();
            });
            let _ = app.update(cx, |app, cx| {
                app.invalidate_chat_cache();
                app.want_every_chat_for_search(cx);
                cx.notify();
            });
        }));
        false
    }

    pub fn clear_list_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.list_input {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.debounce = None;
        self.list_query.clear();
        cx.notify();
    }

    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.debounce = None;
        self.list_query.clear();
        self.conversation = None;
        cx.notify();
    }

    pub fn open_conversation(
        &mut self,
        jid: String,
        input: Option<Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.conversation = Some(ConversationSearch::new(jid));
        if let Some(input) = input {
            self.conversation_input = Some(input);
        }
        if let Some(input) = &self.conversation_input {
            input.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub fn close_conversation(&mut self, cx: &mut Context<Self>) -> bool {
        if self.conversation.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    pub fn refresh_conversation(
        &mut self,
        query: &str,
        messages: &[ChatMessage],
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let search = self.conversation.as_mut()?;
        search.refresh(query, messages);
        cx.notify();
        search.current_match().map(str::to_string)
    }

    pub fn step_conversation(&mut self, forward: bool, cx: &mut Context<Self>) -> Option<String> {
        let target = self
            .conversation
            .as_mut()?
            .step(forward)
            .map(str::to_string);
        if target.is_some() {
            cx.notify();
        }
        target
    }

    pub fn stale_for(&self, jid: &str) -> bool {
        self.conversation
            .as_ref()
            .is_some_and(|search| search.jid == jid && !search.query.is_empty())
    }

    pub fn refresh_open(&mut self, messages: &[ChatMessage], cx: &mut Context<Self>) {
        let Some(search) = self.conversation.as_mut() else {
            return;
        };
        let query = search.query.clone();
        search.refresh(&query, messages);
        cx.notify();
    }

    pub fn close_unless_about(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self
            .conversation
            .as_ref()
            .is_some_and(|search| search.jid != jid)
        {
            self.conversation = None;
            cx.notify();
        }
    }

    pub fn conversation_jid(&self) -> Option<&str> {
        self.conversation.as_ref().map(|search| search.jid.as_str())
    }
}

impl Default for Search {
    fn default() -> Self {
        Self::new()
    }
}

/// One conversation's search, while it is open.
pub struct ConversationSearch {
    pub jid: String,
    pub query: String,
    pub matches: Vec<String>,
    pub current: usize,
}

impl ConversationSearch {
    pub fn new(jid: String) -> Self {
        Self {
            jid,
            query: String::new(),
            matches: Vec::new(),
            current: 0,
        }
    }

    pub fn current_match(&self) -> Option<&str> {
        self.matches.get(self.current).map(String::as_str)
    }

    pub fn status(&self) -> Option<String> {
        if self.query.is_empty() {
            return None;
        }
        if self.matches.is_empty() {
            return Some(crate::tr!(NoMatchesInTheLoadedMessages).to_string());
        }
        Some(crate::tr!(
            match_count,
            self.current + 1,
            self.matches.len()
        ))
    }

    pub fn has_matches(&self) -> bool {
        !self.matches.is_empty()
    }

    pub fn refresh(&mut self, query: &str, messages: &[ChatMessage]) {
        let previous = self.current_match().map(str::to_string);
        self.query = query.trim().to_lowercase();
        self.matches = if self.query.is_empty() {
            Vec::new()
        } else {
            messages
                .iter()
                .filter(|message| matches(message, &self.query))
                .map(|message| message.id.clone())
                .collect()
        };
        self.current = previous
            .and_then(|id| self.matches.iter().position(|candidate| *candidate == id))
            .unwrap_or(self.matches.len().saturating_sub(1));
    }

    pub fn step(&mut self, forward: bool) -> Option<&str> {
        if self.matches.is_empty() {
            return None;
        }
        let last = self.matches.len() - 1;
        self.current = if forward {
            if self.current >= last {
                0
            } else {
                self.current + 1
            }
        } else if self.current == 0 {
            last
        } else {
            self.current - 1
        };
        self.current_match()
    }
}

fn matches(message: &ChatMessage, query: &str) -> bool {
    if message.content.to_lowercase().contains(query) {
        return true;
    }
    message.media.as_ref().is_some_and(|media| {
        media
            .file_name
            .as_ref()
            .is_some_and(|name| name.to_lowercase().contains(query))
    })
}
