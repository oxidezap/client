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

    pub fn toggle_calendar(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = self.conversation.as_mut() {
            search.calendar_open = !search.calendar_open;
            cx.notify();
        }
    }

    pub fn step_calendar_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some(search) = self.conversation.as_mut() {
            let total = search.calendar_year * 12 + (search.calendar_month as i32 - 1) + delta;
            search.calendar_year = total.div_euclid(12);
            search.calendar_month = (total.rem_euclid(12) + 1) as u32;
            cx.notify();
        }
    }

    pub fn select_date(
        &mut self,
        year: i32,
        month: u32,
        day: u32,
        messages: &[ChatMessage],
        cx: &mut Context<Self>,
    ) {
        if let Some(search) = self.conversation.as_mut() {
            search.selected_date = Some((year, month, day));
            search.calendar_year = year;
            search.calendar_month = month;
            search.calendar_open = false;
            let q = search.query.clone();
            search.refresh(&q, messages);
            cx.notify();
        }
    }

    pub fn clear_date(&mut self, messages: &[ChatMessage], cx: &mut Context<Self>) {
        if let Some(search) = self.conversation.as_mut() {
            search.selected_date = None;
            let q = search.query.clone();
            search.refresh(&q, messages);
            cx.notify();
        }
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
            .is_some_and(|search| search.jid == jid && search.is_active())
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

/// Summary of one matching message displayed on the universal Search Messages page.
#[derive(Debug, Clone)]
pub struct SearchResultItem {
    pub id: String,
    #[allow(dead_code)]
    pub timestamp_ms: i64,
    pub time_label: String,
    pub preview: String,
}

/// One conversation's search, while it is open.
pub struct ConversationSearch {
    pub jid: String,
    pub query: String,
    pub matches: Vec<String>,
    pub results: Vec<SearchResultItem>,
    pub current: usize,
    pub calendar_open: bool,
    pub calendar_year: i32,
    pub calendar_month: u32,
    pub selected_date: Option<(i32, u32, u32)>,
}

impl ConversationSearch {
    pub fn new(jid: String) -> Self {
        use chrono::Datelike as _;
        // The calendar is read in local days, like every date
        // divider in the timeline: opening it near midnight
        // must land on the local month, not the UTC one.
        let now = oxidezap_core::time::now_utc().with_timezone(&chrono::Local);
        Self {
            jid,
            query: String::new(),
            matches: Vec::new(),
            results: Vec::new(),
            current: 0,
            calendar_open: false,
            calendar_year: now.year(),
            calendar_month: now.month(),
            selected_date: None,
        }
    }

    pub fn current_match(&self) -> Option<&str> {
        self.matches.get(self.current).map(String::as_str)
    }

    pub fn is_active(&self) -> bool {
        !self.query.is_empty() || self.selected_date.is_some()
    }

    #[allow(dead_code)]
    pub fn status(&self) -> Option<String> {
        if !self.is_active() {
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

    #[allow(dead_code)]
    pub fn has_matches(&self) -> bool {
        !self.matches.is_empty()
    }

    pub fn refresh(&mut self, query: &str, messages: &[ChatMessage]) {
        let previous = self.current_match().map(str::to_string);
        self.query = query.trim().to_lowercase();
        let selected_date = self.selected_date;
        if !self.is_active() {
            self.matches.clear();
            self.results.clear();
            self.current = 0;
            return;
        }
        let mut matches_ids = Vec::new();
        let mut results = Vec::new();
        for message in messages {
            // Timestamps are UTC; the picked day is a local
            // day. Comparing UTC fields put late-evening
            // messages on the next day's page (and hid them
            // from their own), the opposite of the timeline's
            // local date dividers.
            let local = message.timestamp.with_timezone(&chrono::Local);
            let date_ok = selected_date
                .is_none_or(|picked| calendar_day(message.timestamp, &chrono::Local) == picked);
            let text_ok = self.query.is_empty() || matches(message, &self.query);
            if date_ok && text_ok {
                let preview = if !message.content.is_empty() {
                    message.content.clone()
                } else if let Some(media) = &message.media {
                    media
                        .file_name
                        .clone()
                        .unwrap_or_else(|| format!("[{}]", media.mime_type))
                } else if let Some(poll) = &message.poll {
                    poll.question.clone()
                } else {
                    String::new()
                };
                matches_ids.push(message.id.clone());
                results.push(SearchResultItem {
                    id: message.id.clone(),
                    timestamp_ms: message.timestamp.timestamp_millis(),
                    time_label: local.format("%d/%m/%Y %H:%M").to_string(),
                    preview,
                });
            }
        }
        self.matches = matches_ids;
        self.results = results;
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

/// The local calendar day a UTC timestamp falls on, in `tz`.
/// Split out so the day-boundary rule is testable without
/// depending on the host timezone, and shared by the search
/// match and the calendar grid's "today" so the two cannot
/// disagree near midnight.
pub(crate) fn calendar_day<Tz: chrono::TimeZone>(
    timestamp: chrono::DateTime<chrono::Utc>,
    tz: &Tz,
) -> (i32, u32, u32) {
    use chrono::Datelike as _;
    let local = timestamp.with_timezone(tz);
    (local.year(), local.month(), local.day())
}

#[cfg(test)]
mod tests {
    use super::calendar_day;

    #[test]
    fn date_only_search_refreshes_for_its_own_chat() {
        let mut state = super::Search::new();
        let mut search = super::ConversationSearch::new("chat".into());
        search.selected_date = Some((2026, 12, 1));
        state.conversation = Some(search);
        assert!(state.stale_for("chat"));
        assert!(!state.stale_for("other"));
    }

    #[test]
    fn a_late_evening_message_belongs_to_its_local_day() {
        // 01:30 UTC on 2026-12-28 is still the evening of the
        // 27th at UTC-3: the calendar files it under the 27th,
        // where the timeline's local divider puts it, and the
        // morning after stays on the 28th.
        let evening = chrono::DateTime::from_timestamp(1_798_421_400, 0).expect("valid");
        let minus_three = chrono::FixedOffset::west_opt(3 * 3600).expect("valid offset");
        assert_eq!(calendar_day(evening, &minus_three), (2026, 12, 27));
        assert_eq!(calendar_day(evening, &chrono::Utc), (2026, 12, 28));
        let morning = evening + chrono::Duration::hours(12);
        assert_eq!(calendar_day(morning, &minus_three), (2026, 12, 28));
        // East of UTC the same instant is already the next
        // local day: at 01:30 UTC it is the morning of the
        // 28th at UTC+3, not the 27th the UTC date suggests
        // for the evening before.
        let plus_three = chrono::FixedOffset::east_opt(3 * 3600).expect("valid offset");
        assert_eq!(calendar_day(evening, &plus_three), (2026, 12, 28));
        let before_midnight_utc = evening - chrono::Duration::hours(2);
        assert_eq!(
            calendar_day(before_midnight_utc, &chrono::Utc),
            (2026, 12, 27)
        );
        assert_eq!(
            calendar_day(before_midnight_utc, &plus_three),
            (2026, 12, 28)
        );
    }
}
