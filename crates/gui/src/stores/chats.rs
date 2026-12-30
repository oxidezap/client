//! Headless conversation list, LID-free identity resolution, filters, custom lists,
//! recent searches, multi-selection, and sub-page navigation store.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::Context;
use oxidezap_core::{
    AvatarDemand, Chat, ChatLabel, ChatMessage, ComposingKind, GroupHierarchy, GroupRoster,
    PinnedMessage, SubgroupKind,
};
use oxidezap_ipc::{PageCursor, StarredMessage};
use wacore::time::Instant;

const MAX_RECENT_SEARCHES: usize = 8;
const MAX_AUTO_CHAT_PAGES: usize = 25;

/// Primary workspace destination selected in the navigation rail (kept for compatibility).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum WorkspaceDestination {
    #[default]
    Chats,
    Archived,
}

/// Filter segment or overflow list filter for the Chats column.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ChatListFilter {
    #[default]
    All,
    Unread,
    Favourites,
    Groups,
    Communities,
    CustomList(String),
}

/// Sub-page rendered inside the Chats list column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChatListSubPage {
    #[default]
    Main,
    Search,
    NewChat,
    PhoneNumber,
    DialNumber,
    NewGroupMembers,
    NewGroupDetails,
    NewGroupPermissions,
    NewContact,
    NewCommunityIntro,
    NewCommunityForm,
    StarredMessages,
    NewList,
    AppLock,
}

/// Parent community grouped with its linked subgroups for the Communities page.
#[derive(Debug, Clone)]
pub struct CommunityGroup {
    pub parent: Arc<Chat>,
    pub subgroups: Vec<Arc<Chat>>,
}

/// Disappearing-messages timer choice for a new group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisappearingOption {
    #[default]
    Off,
    AfterReading,
    Hours24,
    Days7,
    Days90,
}

impl DisappearingOption {
    pub const ALL: [Self; 5] = [
        Self::Off,
        Self::AfterReading,
        Self::Hours24,
        Self::Days7,
        Self::Days90,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => crate::tr!(DisappearingOff),
            Self::AfterReading => crate::tr!(DisappearingAfterReading),
            Self::Hours24 => crate::tr!(Disappearing24h),
            Self::Days7 => crate::tr!(Disappearing7d),
            Self::Days90 => crate::tr!(Disappearing90d),
        }
    }
}

/// Permissions draft for creating a new group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupPermissions {
    pub edit_settings: bool,
    pub send_messages: bool,
    pub add_members: bool,
    pub invite_link: bool,
    pub approve_new_members: bool,
}

impl Default for GroupPermissions {
    fn default() -> Self {
        Self {
            edit_settings: true,
            send_messages: true,
            add_members: true,
            invite_link: true,
            approve_new_members: false,
        }
    }
}

/// Field identifier for toggling a [`GroupPermissions`] switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupPermissionField {
    EditSettings,
    SendMessages,
    AddMembers,
    InviteLink,
    ApproveNewMembers,
}

/// Strictly include only normal 1:1 chats and group chats (no status, channels, or broadcasts).
pub fn is_standard_chat(chat: &Chat) -> bool {
    !chat.is_status && !chat.jid.ends_with("@newsletter") && !chat.jid.ends_with("@broadcast")
}

/// Whether `chat` actually has any messages or activity worth showing on the main chat list.
pub fn has_messages(chat: &Chat) -> bool {
    chat.last_message_time.is_some()
        || chat
            .last_message
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || !chat.messages.is_empty()
}

/// Return `true` only for user-created custom lists, excluding built-in WhatsApp
/// segments (`All`, `Unread`, `Favorites`, `Groups`, `Communities`).
pub fn is_custom_user_label(label: &ChatLabel) -> bool {
    if label.predefined_id.is_some() {
        return false;
    }
    !matches!(
        label.name.trim().to_lowercase().as_str(),
        "all" | "unread" | "favorites" | "favourites" | "groups" | "communities"
    )
}

/// Strip `:device` suffix before `@` while preserving the server domain.
pub fn bare_jid(raw: &str) -> String {
    match raw.split_once('@') {
        Some((user, server)) => {
            let base_user = user.split(':').next().unwrap_or(user);
            format!("{base_user}@{server}")
        }
        None => raw.to_string(),
    }
}

/// Whether `jid` belongs to the `@lid` identity family (never shown verbatim to users).
pub fn is_lid_jid(jid: &str) -> bool {
    jid.ends_with("@lid")
}

/// Whether `jid` is Meta AI (`13135550002@s.whatsapp.net` or its known `@bot` aliases).
pub fn is_meta_ai_jid(jid: &str) -> bool {
    let bare = bare_jid(jid);
    bare == oxidezap_core::META_AI_CHAT || oxidezap_core::META_AI_ALIASES.contains(&bare.as_str())
}

/// Whether `jid` represents Meta AI or any WhatsApp `@bot` assistant.
pub fn is_bot_jid(jid: &str) -> bool {
    is_meta_ai_jid(jid) || jid.ends_with("@bot")
}

pub(crate) fn format_pn_jid(pn: &str) -> String {
    let bare = bare_jid(pn);
    let user = bare.split('@').next().unwrap_or(&bare);
    if !user.is_empty() && user.chars().all(|c| c.is_ascii_digit()) {
        crate::data::countries::format_phone_number(&format!("+{user}"), "+1")
            .map(|(_, formatted)| formatted)
            .unwrap_or_else(|| format!("+{user}"))
    } else {
        user.to_string()
    }
}

fn looks_like_lid_or_placeholder(name: &str, chat_jid: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains("@lid") {
        return true;
    }
    if matches!(trimmed, "Unknown contact" | "Unknown chat") {
        return true;
    }
    if is_lid_jid(chat_jid) {
        let lid_user = bare_jid(chat_jid);
        let lid_digits = lid_user.split('@').next().unwrap_or(&lid_user);
        let stripped = trimmed.trim_start_matches('+');
        if stripped == lid_digits {
            return true;
        }
    }
    false
}

/// Headless GPUI entity holding synced chats, LID-to-PN phone resolutions,
/// custom lists, filter state, sub-page routing, and composing presence.
/// Merge incoming channel metadata without clobbering known follower counts,
/// verification badges, descriptions, invite codes, picture URLs, or categories.
fn merge_channel_info(
    existing: Option<oxidezap_core::ChannelInfo>,
    incoming: oxidezap_core::ChannelInfo,
) -> oxidezap_core::ChannelInfo {
    let Some(prev) = existing else {
        return incoming;
    };
    oxidezap_core::ChannelInfo {
        role: incoming.role,
        verified: prev.verified || incoming.verified,
        subscriber_count: prev.subscriber_count.max(incoming.subscriber_count),
        description: incoming.description.or(prev.description),
        invite_code: incoming.invite_code.or(prev.invite_code),
        picture_url: incoming.picture_url.or(prev.picture_url),
        following: incoming.following,
        category: incoming.category.or(prev.category),
    }
}

pub struct ChatsStore {
    chats: Vec<Arc<Chat>>,
    local_chats: HashSet<String>,
    selected_jid: Option<String>,
    destination: WorkspaceDestination,
    filter: ChatListFilter,
    sub_page: ChatListSubPage,
    sub_page_stack: Vec<ChatListSubPage>,
    sub_page_seq: u64,
    sub_page_forward: bool,
    sub_page_changed_at: Option<Instant>,
    group_members: Vec<String>,
    group_disappearing: DisappearingOption,
    group_permissions: GroupPermissions,
    disappearing_modal_open: bool,
    set_password_modal_open: bool,
    contact_show_phone: bool,
    contact_show_username: bool,
    search_query: String,
    labels: Vec<ChatLabel>,
    resolved_phones: HashMap<String, String>,
    rosters: HashMap<String, GroupRoster>,
    requested_rosters: HashSet<String>,
    pending_roster_refresh: HashSet<String>,
    live_avatars: HashMap<String, Option<String>>,
    requested_lids: HashSet<String>,
    requested_avatars: HashSet<String>,
    recent_searches: Vec<String>,
    multi_select: bool,
    selected_jids: HashSet<String>,
    phone_check_status: Option<String>,
    starred_messages: Vec<StarredMessage>,
    starred_loading: bool,
    next_page: Option<PageCursor>,
    loading_more: bool,
    auto_pages_loaded: usize,
    last_requested_cursor: Option<String>,
    archived_next_page: Option<PageCursor>,
    archived_loading: bool,
    archived_loaded: bool,
    archived_pages_loaded: usize,
    archived_last_cursor: Option<String>,
    hydrated: bool,
    presence: HashMap<String, Option<ComposingKind>>,
    availability: HashMap<String, oxidezap_core::Availability>,
    chat_info: HashMap<String, oxidezap_core::ChatInfo>,
    requested_chat_info: HashSet<String>,
    pub(crate) pending_group_refresh: Option<String>,
    requested_pins: HashSet<String>,
    shared_media: HashMap<String, Vec<oxidezap_core::SharedMediaItem>>,
    requested_shared_media: HashMap<String, u64>,
    media_seq: u64,
    pending_open_info_jid: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ChatsMemoryStats {
    pub chats: usize,
    pub rosters: usize,
    pub shared_media_items: usize,
    pub chat_info: usize,
}

impl ChatsStore {
    pub fn memory_stats(&self) -> ChatsMemoryStats {
        ChatsMemoryStats {
            chats: self.chats.len(),
            rosters: self.rosters.len(),
            shared_media_items: self.shared_media.values().map(Vec::len).sum(),
            chat_info: self.chat_info.len(),
        }
    }

    pub fn new() -> Self {
        Self {
            chats: Vec::new(),
            local_chats: HashSet::new(),
            selected_jid: None,
            destination: WorkspaceDestination::Chats,
            filter: ChatListFilter::All,
            sub_page: ChatListSubPage::Main,
            sub_page_stack: Vec::new(),
            sub_page_seq: 0,
            sub_page_forward: true,
            sub_page_changed_at: None,
            group_members: Vec::new(),
            group_disappearing: DisappearingOption::Off,
            group_permissions: GroupPermissions::default(),
            disappearing_modal_open: false,
            set_password_modal_open: false,
            contact_show_phone: false,
            contact_show_username: false,
            search_query: String::new(),
            labels: Vec::new(),
            resolved_phones: HashMap::new(),
            rosters: HashMap::new(),
            requested_rosters: HashSet::new(),
            pending_roster_refresh: HashSet::new(),
            live_avatars: HashMap::new(),
            requested_lids: HashSet::new(),
            requested_avatars: HashSet::new(),
            recent_searches: Vec::new(),
            multi_select: false,
            selected_jids: HashSet::new(),
            phone_check_status: None,
            starred_messages: Vec::new(),
            starred_loading: false,
            next_page: None,
            loading_more: false,
            auto_pages_loaded: 0,
            last_requested_cursor: None,
            archived_next_page: None,
            archived_loading: false,
            archived_loaded: false,
            archived_pages_loaded: 0,
            archived_last_cursor: None,
            hydrated: false,
            presence: HashMap::new(),
            availability: HashMap::new(),
            chat_info: HashMap::new(),
            requested_chat_info: HashSet::new(),
            pending_group_refresh: None,
            requested_pins: HashSet::new(),
            shared_media: HashMap::new(),
            requested_shared_media: HashMap::new(),
            media_seq: 0,
            pending_open_info_jid: None,
        }
    }

    pub fn filter(&self) -> &ChatListFilter {
        &self.filter
    }

    pub fn sub_page(&self) -> ChatListSubPage {
        self.sub_page
    }

    pub fn group_members(&self) -> &[String] {
        &self.group_members
    }

    pub fn group_disappearing(&self) -> DisappearingOption {
        self.group_disappearing
    }

    pub fn group_permissions(&self) -> GroupPermissions {
        self.group_permissions
    }

    pub fn is_disappearing_modal_open(&self) -> bool {
        self.disappearing_modal_open
    }

    pub fn is_set_password_modal_open(&self) -> bool {
        self.set_password_modal_open
    }

    pub fn set_password_modal_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.set_password_modal_open != open {
            self.set_password_modal_open = open;
            cx.notify();
        }
    }

    pub fn contact_show_phone(&self) -> bool {
        self.contact_show_phone
    }

    pub fn contact_show_username(&self) -> bool {
        self.contact_show_username
    }

    pub fn selected_count(&self) -> usize {
        self.selected_jids.len()
    }

    pub fn sub_page_seq(&self) -> u64 {
        self.sub_page_seq
    }

    pub fn sub_page_forward(&self) -> bool {
        self.sub_page_forward
    }

    pub fn sub_page_changed_at(&self) -> Option<Instant> {
        self.sub_page_changed_at
    }

    pub fn selected_jid(&self) -> Option<&str> {
        self.selected_jid.as_deref()
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    pub fn labels(&self) -> &[ChatLabel] {
        &self.labels
    }

    pub fn recent_searches(&self) -> &[String] {
        &self.recent_searches
    }

    pub fn is_multi_select(&self) -> bool {
        self.multi_select
    }

    pub fn is_jid_selected(&self, jid: &str) -> bool {
        self.selected_jids.contains(jid)
    }

    pub fn phone_check_status(&self) -> Option<&str> {
        self.phone_check_status.as_deref()
    }

    pub fn starred_messages(&self) -> &[StarredMessage] {
        &self.starred_messages
    }

    pub fn starred_loading(&self) -> bool {
        self.starred_loading
    }

    pub fn next_page(&self) -> Option<&PageCursor> {
        self.next_page.as_ref()
    }

    pub fn loading_more(&self) -> bool {
        self.loading_more
    }

    pub fn link_choice(
        &self,
        phone: &str,
        checked: Option<&oxidezap_core::CheckedNumber>,
    ) -> oxidezap_core::OpenChatChoice {
        oxidezap_core::open_chat_choice(&self.chats, phone, checked)
    }

    pub fn ensure_chat(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self.chat_by_jid(jid).is_none() {
            self.local_chats.insert(jid.into());
            let mut chat = Chat::new(jid.into());
            self.hydrate_avatar(&mut chat, None);
            self.chats.push(Arc::new(chat));
            cx.notify();
        }
    }

    pub fn apply_alert_policy(&mut self, jid: &str, archived: bool, muted_until: Option<i64>) {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let chat = Arc::make_mut(chat);
            chat.archived = archived;
            chat.muted_until = muted_until.and_then(|ms| {
                if ms == i64::MAX {
                    Some(chrono::DateTime::<chrono::Utc>::MAX_UTC)
                } else {
                    chrono::DateTime::from_timestamp_millis(ms)
                }
            });
        }
    }

    pub fn hydrated(&self) -> bool {
        self.hydrated
    }

    pub fn total_count(&self) -> usize {
        self.chats
            .iter()
            .filter(|c| is_standard_chat(c) && has_messages(c))
            .count()
    }

    pub fn unread_total(&self) -> u32 {
        self.chats
            .iter()
            .filter(|c| is_standard_chat(c) && !c.archived)
            .map(|c| c.unread_count)
            .sum()
    }

    pub fn unread_chats_count(&self) -> u32 {
        self.chats
            .iter()
            .filter(|c| {
                is_standard_chat(c)
                    && has_messages(c)
                    && !c.archived
                    && (c.unread_count > 0 || c.manually_unread)
            })
            .count() as u32
    }

    pub fn archived_unread_total(&self) -> u32 {
        self.chats
            .iter()
            .filter(|c| is_standard_chat(c) && c.archived)
            .map(|c| c.unread_count)
            .sum()
    }

    pub fn archived_unread_chats_count(&self) -> u32 {
        self.chats
            .iter()
            .filter(|c| {
                is_standard_chat(c)
                    && has_messages(c)
                    && c.archived
                    && (c.unread_count > 0 || c.manually_unread)
            })
            .count() as u32
    }

    pub fn has_unseen_status_chats(&self) -> bool {
        self.chats
            .iter()
            .any(|c| c.status_count > 0 || (c.is_status && c.unread_count > 0))
    }

    pub fn has_unseen_channels(&self) -> bool {
        self.chats
            .iter()
            .any(|c| c.jid.ends_with("@newsletter") && (c.unread_count > 0 || c.manually_unread))
    }

    pub fn self_chat_avatar_key(
        &self,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
    ) -> Option<String> {
        self.self_chat(own_jid, own_lid)
            .and_then(|c| c.avatar_cache_key.clone())
    }

    pub fn presence_for(&self, jid: &str) -> Option<ComposingKind> {
        self.presence.get(jid).copied().flatten()
    }

    pub fn apply_availability(
        &mut self,
        jid: String,
        availability: oxidezap_core::Availability,
        cx: &mut Context<Self>,
    ) {
        let key = bare_jid(&jid);
        if self.availability.get(&key) != Some(&availability) {
            self.availability.insert(key, availability);
            cx.notify();
        }
    }

    pub fn availability_for(&self, jid: &str) -> Option<&oxidezap_core::Availability> {
        self.availability.get(&bare_jid(jid))
    }

    pub fn apply_chat_info(&mut self, mut info: oxidezap_core::ChatInfo, cx: &mut Context<Self>) {
        let key = bare_jid(&info.jid);
        self.requested_chat_info.remove(&key);
        // A routing-only reply during reconnect cannot lift a known restriction.
        if info.group.is_none()
            && key.ends_with("@g.us")
            && let Some(previous) = self.chat_info.remove(&key)
        {
            info.group = previous.group;
            info.description = info.description.or(previous.description);
            info.participant_count = info.participant_count.or(previous.participant_count);
        }
        self.chat_info.insert(key, info);
        cx.notify();
    }

    pub fn chat_info_for(&self, jid: &str) -> Option<&oxidezap_core::ChatInfo> {
        self.chat_info.get(&bare_jid(jid))
    }

    pub fn needs_chat_info(&self, jid: &str) -> bool {
        let key = bare_jid(jid);
        (key.ends_with("@g.us") || !self.chat_info.contains_key(&key))
            && !self.requested_chat_info.contains(&key)
    }

    pub fn mark_chat_info_requested(&mut self, jid: &str) {
        self.requested_chat_info.insert(bare_jid(jid));
    }

    pub(crate) fn abandon_group_requests(&mut self) {
        self.requested_rosters.clear();
        self.pending_roster_refresh.clear();
        self.requested_chat_info.clear();
        self.pending_group_refresh = None;
    }

    pub(crate) fn finish_chat_info(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self.requested_chat_info.remove(&bare_jid(jid)) {
            cx.notify();
        }
    }

    pub(crate) fn group_roster(&self, jid: &str) -> Option<&GroupRoster> {
        self.rosters.get(jid)
    }

    pub(crate) fn can_post(&self, jid: &str) -> bool {
        if jid.ends_with("@newsletter") {
            return self.chat_by_jid(jid).is_some_and(|c| {
                c.channel_info.as_ref().is_some_and(|i| {
                    matches!(
                        i.role,
                        oxidezap_core::ChannelRole::Owner | oxidezap_core::ChannelRole::Admin
                    )
                })
            });
        }
        if !jid.ends_with("@g.us") {
            return true;
        }
        if let Some(group) = self
            .chat_info
            .get(jid)
            .and_then(|info| info.group.as_deref())
        {
            return !group.announcement || group.own_admin;
        }
        !self.requested_chat_info.contains(jid)
            && !self.chat_by_jid(jid).is_some_and(|chat| {
                matches!(
                    chat.group_hierarchy,
                    Some(GroupHierarchy::Subgroup {
                        kind: oxidezap_core::SubgroupKind::Announcement,
                        ..
                    })
                )
            })
    }

    pub fn needs_pins(&self, jid: &str) -> bool {
        !self.requested_pins.contains(&bare_jid(jid))
    }

    pub fn mark_pins_requested(&mut self, jid: &str) {
        self.requested_pins.insert(bare_jid(jid));
    }

    pub fn begin_shared_media(&mut self, jid: &str) -> Option<u64> {
        let key = bare_jid(jid);
        if self.shared_media.contains_key(&key) || self.requested_shared_media.contains_key(&key) {
            return None;
        }
        self.media_seq = self
            .media_seq
            .checked_add(1)
            .expect("media sequence exhausted");
        self.requested_shared_media.insert(key, self.media_seq);
        Some(self.media_seq)
    }

    pub fn finish_shared_media(
        &mut self,
        jid: &str,
        generation: u64,
        items: Option<Vec<oxidezap_core::SharedMediaItem>>,
        cx: &mut Context<Self>,
    ) {
        let key = bare_jid(jid);
        if self.requested_shared_media.get(&key) != Some(&generation) {
            return;
        }
        self.requested_shared_media.remove(&key);
        if let Some(items) = items {
            self.shared_media.insert(key, items);
            cx.notify();
        }
    }

    pub fn shared_media_for(&self, jid: &str) -> &[oxidezap_core::SharedMediaItem] {
        self.shared_media
            .get(&bare_jid(jid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn invalidate_shared_media(&mut self, jid: &str) {
        let key = bare_jid(jid);
        self.shared_media.remove(&key);
        self.requested_shared_media.remove(&key);
    }

    pub fn is_business_chat(&self, jid: &str) -> bool {
        if is_bot_jid(jid) {
            return false;
        }
        self.chat_info_for(jid).is_some_and(|i| i.is_business)
    }

    pub fn chat_by_jid(&self, jid: &str) -> Option<Arc<Chat>> {
        self.chats.iter().find(|c| c.jid == jid).cloned()
    }

    pub fn label_name(&self, label_id: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|l| l.id == label_id)
            .map(|l| l.name.as_str())
    }

    /// Check whether `chat.jid` represents the logged-in account's own self chat.
    pub fn is_self_chat(chat: &Chat, own_jid: Option<&str>, own_lid: Option<&str>) -> bool {
        let chat_bare = bare_jid(&chat.jid);
        own_jid.is_some_and(|j| bare_jid(j) == chat_bare)
            || own_lid.is_some_and(|l| bare_jid(l) == chat_bare)
    }

    /// Resolve a user-facing display name without ever exposing a `@lid` or raw LID digits.
    pub fn display_name_for(
        &self,
        chat: &Chat,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
    ) -> String {
        if is_meta_ai_jid(&chat.jid) {
            return "Meta AI".to_string();
        }
        let is_self = Self::is_self_chat(chat, own_jid, own_lid);
        let base = if !looks_like_lid_or_placeholder(&chat.name, &chat.jid) {
            chat.name.trim().to_string()
        } else if is_lid_jid(&chat.jid) {
            let bare = bare_jid(&chat.jid);
            if let Some(pn) = self.resolved_phones.get(&bare) {
                format_pn_jid(pn)
            } else if is_self && let Some(own) = own_jid {
                format_pn_jid(own)
            } else if chat.is_group {
                "Group".to_string()
            } else {
                "Contact".to_string()
            }
        } else if chat.jid.ends_with("@s.whatsapp.net") {
            format_pn_jid(&chat.jid)
        } else if chat.is_group {
            "Group".to_string()
        } else {
            "Contact".to_string()
        };

        if is_self && !base.ends_with("(You)") {
            format!("{base} (You)")
        } else {
            base
        }
    }

    pub(crate) fn status_alias_matches(&self, chat: &str, author: &str) -> bool {
        let (lid, pn) = if is_lid_jid(chat) {
            (chat, author)
        } else {
            (author, chat)
        };
        let Some(number) = pn.strip_suffix("@s.whatsapp.net") else {
            return false;
        };
        is_lid_jid(lid)
            && self
                .resolved_phones
                .get(lid)
                .is_some_and(|mapped| mapped == pn || mapped == number)
    }

    /// Return the resolved phone number string for `chat` when known (never a raw LID).
    #[allow(dead_code)]
    pub fn resolved_phone_for(&self, chat: &Chat) -> Option<String> {
        if is_lid_jid(&chat.jid) {
            self.resolved_phones
                .get(&bare_jid(&chat.jid))
                .map(|pn| format_pn_jid(pn))
        } else if chat.jid.ends_with("@s.whatsapp.net") {
            Some(format_pn_jid(&chat.jid))
        } else {
            None
        }
    }

    /// Return JIDs of standard chats with messages, ordered newest-first,
    /// independent of the sidebar's active filter or search query.
    pub fn media_chat_jids(&self) -> Vec<String> {
        let mut chats: Vec<&Arc<Chat>> = self
            .chats
            .iter()
            .filter(|chat| is_standard_chat(chat) && has_messages(chat))
            .collect();
        chats.sort_by_key(|a| std::cmp::Reverse(a.last_message_time));
        chats.into_iter().map(|c| c.jid.clone()).collect()
    }

    /// Return visible normal & group chats that are currently archived (with messages),
    /// sorted identically to the main chat list (pinned first, then newest message).
    pub fn archived_chats(&self) -> Vec<Arc<Chat>> {
        let mut out: Vec<Arc<Chat>> = self
            .chats
            .iter()
            .filter(|chat| is_standard_chat(chat) && chat.archived && has_messages(chat))
            .cloned()
            .collect();
        out.sort_by(
            |a, b| match (a.pinned_at.is_some(), b.pinned_at.is_some()) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                (true, true) => b.pinned_at.cmp(&a.pinned_at),
                (false, false) => b.last_message_time.cmp(&a.last_message_time),
            },
        );
        out
    }

    /// Return visible normal & group chats matching the active filter and search query.
    pub fn visible_chats(&self, own_jid: Option<&str>, own_lid: Option<&str>) -> Vec<Arc<Chat>> {
        let query = self.search_query.trim().to_lowercase();
        self.chats
            .iter()
            .filter(|chat| is_standard_chat(chat) && !chat.archived && has_messages(chat))
            .filter(|chat| match &self.filter {
                ChatListFilter::All => true,
                ChatListFilter::Unread => chat.unread_count > 0 || chat.manually_unread,
                ChatListFilter::Favourites => chat.is_favorite,
                ChatListFilter::Groups => chat.is_group,
                ChatListFilter::Communities => chat.group_hierarchy.is_some(),
                ChatListFilter::CustomList(label_id) => chat.label_ids.contains(label_id),
            })
            .filter(|chat| {
                if query.is_empty() {
                    return true;
                }
                let name = self.display_name_for(chat, own_jid, own_lid).to_lowercase();
                if name.contains(&query) {
                    return true;
                }
                if let Some(phone) = self.resolved_phone_for(chat)
                    && phone.to_lowercase().contains(&query)
                {
                    return true;
                }
                chat.last_message
                    .as_deref()
                    .is_some_and(|m| m.to_lowercase().contains(&query))
            })
            .cloned()
            .collect()
    }

    pub fn call_contacts(
        &self,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
        query: &str,
        picking: bool,
    ) -> Vec<Arc<Chat>> {
        if picking || !query.trim().is_empty() {
            self.contacts_for_new_chat(own_jid, own_lid, query)
        } else {
            self.favourite_chats()
        }
    }

    /// Return saved 1:1 non-self contacts sorted alphabetically for `NewChat` / `NewGroup`.
    pub fn contacts_for_new_chat(
        &self,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
        query: &str,
    ) -> Vec<Arc<Chat>> {
        let q = query.trim().to_lowercase();
        let digits: String = if q
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')' | '.'))
        {
            q.chars().filter(char::is_ascii_digit).collect()
        } else {
            String::new()
        };
        let mut contacts: Vec<Arc<Chat>> = self
            .chats
            .iter()
            .filter(|chat| {
                is_standard_chat(chat)
                    && !chat.is_group
                    && chat.is_saved_contact
                    && !Self::is_self_chat(chat, own_jid, own_lid)
            })
            .filter(|chat| {
                if q.is_empty() {
                    return true;
                }
                let name = self.display_name_for(chat, own_jid, own_lid).to_lowercase();
                name.contains(&q)
                    || (!digits.is_empty()
                        && self.resolved_phone_for(chat).is_some_and(|mut p| {
                            p.retain(|c| c.is_ascii_digit());
                            p.contains(&digits)
                        }))
            })
            .cloned()
            .collect();
        contacts.sort_by(|a, b| {
            self.display_name_for(a, own_jid, own_lid)
                .to_lowercase()
                .cmp(&self.display_name_for(b, own_jid, own_lid).to_lowercase())
        });
        contacts
    }

    /// Return `@newsletter` channels where the signed-in account is Owner or Admin.
    pub fn owned_or_admin_channels(&self) -> Vec<Arc<Chat>> {
        self.chats
            .iter()
            .filter(|c| {
                c.jid.ends_with("@newsletter")
                    && matches!(
                        c.channel_info.as_ref().map(|i| i.role),
                        Some(oxidezap_core::ChannelRole::Owner | oxidezap_core::ChannelRole::Admin)
                    )
            })
            .cloned()
            .collect()
    }

    /// Locate the account's own self-chat if present in the hydrated list.
    pub fn self_chat(&self, own_jid: Option<&str>, own_lid: Option<&str>) -> Option<Arc<Chat>> {
        self.chats
            .iter()
            .find(|c| is_standard_chat(c) && Self::is_self_chat(c, own_jid, own_lid))
            .cloned()
    }

    /// Return standard favourite chats (used by Calls Favourites).
    pub fn favourite_chats(&self) -> Vec<Arc<Chat>> {
        self.chats
            .iter()
            .filter(|c| is_standard_chat(c) && c.is_favorite)
            .cloned()
            .collect()
    }

    /// Return followed `@newsletter` channels matching `query`, newest activity first.
    pub fn channels(&self, query: &str) -> Vec<Arc<Chat>> {
        let q = query.trim().to_lowercase();
        let mut list: Vec<Arc<Chat>> = self
            .chats
            .iter()
            .filter(|c| c.jid.ends_with("@newsletter"))
            .filter(|c| {
                c.channel_info.as_ref().is_none_or(|i| {
                    i.following
                        || matches!(
                            i.role,
                            oxidezap_core::ChannelRole::Owner | oxidezap_core::ChannelRole::Admin
                        )
                })
            })
            .filter(|c| {
                if q.is_empty() {
                    return true;
                }
                c.name.to_lowercase().contains(&q)
                    || c.last_message
                        .as_deref()
                        .is_some_and(|m| m.to_lowercase().contains(&q))
            })
            .cloned()
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.last_message_time));
        list
    }

    /// Group community parents with their linked subgroups (`Announcements` first).
    pub fn communities(&self) -> Vec<CommunityGroup> {
        let mut by_parent: HashMap<String, Vec<Arc<Chat>>> = HashMap::new();
        let mut parents: Vec<Arc<Chat>> = Vec::new();
        let mut parent_ids: HashSet<String> = HashSet::new();

        for chat in &self.chats {
            match &chat.group_hierarchy {
                Some(GroupHierarchy::Community) => {
                    parent_ids.insert(chat.jid.clone());
                    parents.push(chat.clone());
                }
                Some(GroupHierarchy::Subgroup { parent_jid, .. }) => {
                    by_parent
                        .entry(parent_jid.clone())
                        .or_default()
                        .push(chat.clone());
                }
                _ => {}
            }
        }

        let sort_subgroups = |subs: &mut Vec<Arc<Chat>>| {
            subs.sort_by(|a, b| {
                let a_ann = matches!(
                    a.group_hierarchy,
                    Some(GroupHierarchy::Subgroup {
                        kind: SubgroupKind::Announcement,
                        ..
                    })
                );
                let b_ann = matches!(
                    b.group_hierarchy,
                    Some(GroupHierarchy::Subgroup {
                        kind: SubgroupKind::Announcement,
                        ..
                    })
                );
                b_ann
                    .cmp(&a_ann)
                    .then_with(|| b.last_message_time.cmp(&a.last_message_time))
            });
        };

        let mut groups: Vec<CommunityGroup> = parents
            .into_iter()
            .map(|parent| {
                let mut subgroups = by_parent.remove(&parent.jid).unwrap_or_default();
                sort_subgroups(&mut subgroups);
                CommunityGroup { parent, subgroups }
            })
            .collect();

        // Surface orphaned subgroups cleanly under their first subgroup if parent isn't hydrated.
        for (_pid, mut subs) in by_parent {
            if subs.is_empty() {
                continue;
            }
            sort_subgroups(&mut subs);
            if !parent_ids.contains(&_pid) {
                let parent = subs[0].clone();
                groups.push(CommunityGroup {
                    parent,
                    subgroups: subs,
                });
            }
        }

        groups.sort_by(|a, b| {
            b.parent
                .last_message_time
                .cmp(&a.parent.last_message_time)
                .then_with(|| a.parent.name.cmp(&b.parent.name))
        });
        groups
    }

    /// Split status-bearing chats into `(recent_unseen, viewed)`.
    pub fn status_chats(&self) -> (Vec<Arc<Chat>>, Vec<Arc<Chat>>) {
        let mut recent = Vec::new();
        let mut viewed = Vec::new();
        for chat in &self.chats {
            if chat.jid == oxidezap_core::STATUS_BROADCAST_JID {
                continue;
            }
            if chat.is_status || chat.status_count > 0 {
                if chat.unread_count > 0 {
                    recent.push(chat.clone());
                } else {
                    viewed.push(chat.clone());
                }
            }
        }
        recent.sort_by_key(|a| std::cmp::Reverse(a.last_message_time));
        viewed.sort_by_key(|a| std::cmp::Reverse(a.last_message_time));
        (recent, viewed)
    }

    /// Collect bare `@lid` chat JIDs that still lack a resolved PN mapping and have not been requested.
    pub fn unresolved_lid_jids(&self) -> Vec<String> {
        self.chats
            .iter()
            .filter(|c| is_standard_chat(c) && is_lid_jid(&c.jid))
            .map(|c| bare_jid(&c.jid))
            .filter(|bare| {
                !self.resolved_phones.contains_key(bare) && !self.requested_lids.contains(bare)
            })
            .collect()
    }

    pub fn mark_lids_requested(&mut self, jids: &[String]) {
        for jid in jids {
            self.requested_lids.insert(bare_jid(jid));
        }
    }

    /// Collect avatar demands for all chats (standard, contacts, status, channels,
    /// communities) whose picture is not yet cached in RAM.
    pub fn avatar_demands_needed(&self, limit: usize) -> Vec<AvatarDemand> {
        self.chats
            .iter()
            .filter(|c| c.jid != oxidezap_core::STATUS_BROADCAST_JID)
            .filter(|c| !self.requested_avatars.contains(&c.jid))
            .filter(|c| match c.avatar_cache_key.as_deref() {
                Some(key) => !crate::session::has_avatar_image(key),
                None => true,
            })
            .take(limit)
            .map(|c| AvatarDemand {
                jid: c.jid.clone(),
                known_picture_id: c.avatar_picture_id.clone(),
                cache_key: c.avatar_cache_key.clone(),
                need_bytes: true,
                cache_miss: c.avatar_cache_key.is_none(),
            })
            .collect()
    }

    /// Collect avatar demands for saved contacts not yet cached or requested.
    pub fn contact_jids_needing_avatars(&self) -> Vec<AvatarDemand> {
        self.chats
            .iter()
            .filter(|c| is_standard_chat(c) && !c.is_group && c.is_saved_contact)
            .filter(|c| !self.requested_avatars.contains(&c.jid))
            .filter(|c| match c.avatar_cache_key.as_deref() {
                Some(key) => !crate::session::has_avatar_image(key),
                None => true,
            })
            .map(|c| AvatarDemand {
                jid: c.jid.clone(),
                known_picture_id: c.avatar_picture_id.clone(),
                cache_key: c.avatar_cache_key.clone(),
                need_bytes: true,
                cache_miss: c.avatar_cache_key.is_none(),
            })
            .collect()
    }

    pub fn begin_avatar_session(&mut self) {
        self.live_avatars.clear();
        self.requested_avatars.clear();
    }

    pub fn clear_avatar_request(&mut self, jid: &str) {
        self.requested_avatars.remove(jid);
        self.requested_avatars.remove(&bare_jid(jid));
    }

    /// Apply a live `DaemonEvent::ChatUpdated` summary (disappearing timer, pin, mute,
    /// labels, favorites, archive, hierarchy, unread state, and latest preview).
    pub fn apply_chat_summary_updated(
        &mut self,
        summary: &oxidezap_ipc::ChatSummary,
        cx: &mut Context<Self>,
    ) {
        self.local_chats.remove(&summary.jid);
        let Some(slot) = self.chats.iter_mut().find(|c| c.jid == summary.jid) else {
            return;
        };
        let mut updated = (**slot).clone();
        updated.ephemeral_expiration = summary.ephemeral_expiration;
        updated.pinned_at = summary
            .pinned_at_ms
            .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis);
        updated.muted_until = summary.muted_until_ms.and_then(|ms| {
            if ms == i64::MAX {
                Some(chrono::DateTime::<chrono::Utc>::MAX_UTC)
            } else {
                chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
            }
        });
        updated.archived = summary.archived;
        updated.is_saved_contact = summary.is_saved_contact;
        updated.is_favorite = summary.is_favorite;
        updated.label_ids = summary.label_ids.clone();
        if summary.group_hierarchy.is_some() {
            updated.group_hierarchy = summary.group_hierarchy.clone();
        }
        if let Some(ref incoming) = summary.channel_info {
            updated.channel_info = Some(merge_channel_info(
                updated.channel_info.take(),
                incoming.clone(),
            ));
        }
        updated.unread_count = summary.unread;
        updated.manually_unread = summary.manually_unread;
        if let Some(ref preview) = summary.last_message {
            if let Some(ts) =
                chrono::DateTime::<chrono::Utc>::from_timestamp_millis(preview.timestamp_ms)
            {
                updated.last_message_time = Some(ts);
            }
            updated.preview_kind = preview.kind;
            updated.last_message = Some(preview.text.clone());
        }
        if !summary.name.trim().is_empty()
            && !looks_like_lid_or_placeholder(&summary.name, &summary.jid)
        {
            updated.name = summary.name.clone();
        }
        *slot = Arc::new(updated);
        self.sort_chats();
        cx.notify();
    }

    pub fn mark_avatars_requested(&mut self, demands: &[AvatarDemand]) {
        for d in demands {
            self.requested_avatars.insert(d.jid.clone());
        }
    }

    /// Look up the parent community display name for a subgroup chat, when known.
    pub fn community_parent_name(
        &self,
        chat: &Chat,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
    ) -> Option<String> {
        let parent_jid = chat.group_hierarchy.as_ref()?.parent_jid()?;
        let parent = self.chat_by_jid(parent_jid)?;
        Some(self.display_name_for(&parent, own_jid, own_lid))
    }

    /// Look up the parent community avatar cache key for profile stacking.
    pub fn parent_avatar_key_for(&self, chat: &Chat) -> Option<String> {
        let parent_jid = chat.group_hierarchy.as_ref()?.parent_jid()?;
        self.chat_by_jid(parent_jid)?.avatar_cache_key.clone()
    }

    /// Store a resolved group member roster.
    pub fn apply_group_roster(&mut self, roster: GroupRoster, cx: &mut Context<Self>) {
        self.requested_rosters.remove(&roster.jid);
        self.rosters.insert(roster.jid.clone(), roster);
        cx.notify();
    }

    pub fn clear_roster_request(&mut self, jid: &str) {
        self.requested_rosters.remove(jid);
    }

    pub fn needs_roster(&self, jid: &str) -> bool {
        self.chat_by_jid(jid).is_some_and(|c| c.is_group) && !self.requested_rosters.contains(jid)
    }

    pub fn mark_roster_requested(&mut self, jid: &str) {
        self.requested_rosters.insert(jid.to_string());
    }

    pub(crate) fn begin_roster_refresh(&mut self, jid: &str) -> bool {
        if self.requested_rosters.insert(jid.to_owned()) {
            true
        } else {
            self.pending_roster_refresh.insert(jid.to_owned());
            false
        }
    }

    pub(crate) fn take_roster_refresh(&mut self, jid: &str) -> bool {
        self.pending_roster_refresh.remove(jid)
    }

    /// Short comma-separated member roster summary for the group header subtitle.
    pub fn member_summary_for(
        &self,
        jid: &str,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
    ) -> Option<String> {
        let roster = self.rosters.get(jid)?;
        if roster.members.is_empty() {
            return None;
        }
        let mut names: Vec<String> = Vec::new();
        for member in &roster.members {
            let is_self = member.is_self
                || own_jid.is_some_and(|j| bare_jid(j) == bare_jid(&member.jid))
                || own_lid.is_some_and(|l| bare_jid(l) == bare_jid(&member.jid));
            if is_self {
                names.push("You".to_string());
                continue;
            }
            let (name, _) = self.sender_display_name(
                &member.jid,
                member.name.as_deref(),
                false,
                own_jid,
                own_lid,
            );
            if !name.is_empty() && name != "Contact" {
                names.push(name);
            }
        }
        if names.is_empty() {
            return Some(format!("{} members", roster.members.len()));
        }
        names.sort_by_key(|n| (n == "You", n.to_lowercase()));
        let total = names.len();
        let shown: Vec<String> = names.into_iter().take(8).collect();
        if total > shown.len() {
            Some(format!("{}, …", shown.join(", ")))
        } else {
            Some(shown.join(", "))
        }
    }

    /// Resolve a sender's display name and optional phone label without ever leaking `@lid`.
    pub fn sender_display_name(
        &self,
        sender_jid: &str,
        push_name: Option<&str>,
        is_from_me: bool,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
    ) -> (String, Option<String>) {
        if is_from_me {
            return ("You".to_string(), None);
        }
        if is_meta_ai_jid(sender_jid) {
            return ("Meta AI".to_string(), None);
        }
        let bare = bare_jid(sender_jid);
        if own_jid.is_some_and(|j| bare_jid(j) == bare)
            || own_lid.is_some_and(|l| bare_jid(l) == bare)
        {
            return ("You".to_string(), None);
        }
        let phone = if is_lid_jid(sender_jid) {
            self.resolved_phones.get(&bare).map(|pn| format_pn_jid(pn))
        } else if sender_jid.ends_with("@s.whatsapp.net") {
            Some(format_pn_jid(sender_jid))
        } else {
            None
        };
        if let Some(chat) = self.chat_by_jid(sender_jid)
            && !looks_like_lid_or_placeholder(&chat.name, &chat.jid)
        {
            let name = chat.name.trim().to_string();
            if chat.is_saved_contact {
                return (name, None);
            }
            if phone.as_deref() == Some(name.as_str()) {
                return (name, None);
            }
            let clean = name
                .strip_prefix("~ ")
                .or_else(|| name.strip_prefix('~'))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&name);
            let display = format!("~ {clean}");
            let extra_phone = phone.filter(|p| p != clean);
            return (display, extra_phone);
        }
        if let Some(push) = push_name.map(str::trim).filter(|p| !p.is_empty())
            && !looks_like_lid_or_placeholder(push, sender_jid)
        {
            let clean = push
                .strip_prefix("~ ")
                .or_else(|| push.strip_prefix('~'))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(push);
            let display = format!("~ {clean}");
            let extra_phone = phone.filter(|p| p != clean);
            return (display, extra_phone);
        }
        if let Some(p) = phone {
            return (p, None);
        }
        ("Contact".to_string(), None)
    }

    pub fn apply_message_revoked(
        &mut self,
        jid: &str,
        id: &str,
        author: &oxidezap_core::RevokeAuthor,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid)
            && let Some(index) = slot
                .messages
                .iter()
                .position(|m| m.id == id && author.matches(m.is_from_me, &m.sender))
        {
            // A live arrival can already be newer than this cached page.
            // ChatUpdated carries the daemon's author-checked preview.
            Arc::make_mut(slot).messages[index].mark_revoked();
            cx.notify();
        }
    }

    /// Apply a live edit to the cached message.
    pub fn apply_message_edited(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        new_content: &str,
        cx: &mut Context<Self>,
    ) {
        let target_bare = bare_jid(chat_jid);
        let Some(slot) = self
            .chats
            .iter_mut()
            .find(|c| c.jid == chat_jid || bare_jid(&c.jid) == target_bare)
        else {
            return;
        };
        let mut updated = (**slot).clone();
        let mut changed = false;
        // The daemon owns the preview ID. A cached page can end before it.
        for msg in &mut updated.messages {
            if msg.id == message_id {
                if msg.view_once.is_some() || msg.revoked {
                    return;
                }
                if msg.content != new_content {
                    msg.content = new_content.to_string();
                    msg.edited = true;
                    if let Some(media) = msg.media.as_mut()
                        && media.caption.is_some()
                    {
                        media.caption = Some(new_content.to_string());
                    }
                    changed = true;
                }
                break;
            }
        }
        if changed {
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    /// Update active pinned messages for `chat_jid`.
    pub fn apply_pinned_messages(
        &mut self,
        chat_jid: &str,
        pins: Vec<PinnedMessage>,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
            let mut updated = (**slot).clone();
            updated.pinned_messages = pins;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn set_filter(&mut self, filter: ChatListFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    /// Push a sub-page onto the navigation stack so Back returns to the caller.
    pub fn push_sub_page(&mut self, page: ChatListSubPage, cx: &mut Context<Self>) {
        if self.sub_page == page {
            return;
        }
        self.sub_page_stack.push(self.sub_page);
        self.sub_page = page;
        self.sub_page_forward = true;
        self.sub_page_seq = self.sub_page_seq.wrapping_add(1);
        self.sub_page_changed_at = Some(Instant::now());
        if page != ChatListSubPage::PhoneNumber {
            self.phone_check_status = None;
        }
        cx.notify();
    }

    /// Pop the previous sub-page from the navigation stack; returns `false` at `Main`.
    pub fn pop_sub_page(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sub_page == ChatListSubPage::Main {
            return false;
        }
        let prev = self.sub_page_stack.pop().unwrap_or(ChatListSubPage::Main);
        self.sub_page = prev;
        self.sub_page_forward = false;
        self.sub_page_seq = self.sub_page_seq.wrapping_add(1);
        self.sub_page_changed_at = Some(Instant::now());
        if prev != ChatListSubPage::PhoneNumber {
            self.phone_check_status = None;
        }
        cx.notify();
        true
    }

    /// Clear the navigation stack and return straight to `Main`.
    pub fn reset_sub_pages(&mut self, cx: &mut Context<Self>) {
        if self.sub_page == ChatListSubPage::Main && self.sub_page_stack.is_empty() {
            return;
        }
        self.sub_page_stack.clear();
        self.sub_page = ChatListSubPage::Main;
        self.sub_page_forward = false;
        self.sub_page_seq = self.sub_page_seq.wrapping_add(1);
        self.sub_page_changed_at = Some(Instant::now());
        self.phone_check_status = None;
        self.disappearing_modal_open = false;
        self.set_password_modal_open = false;
        cx.notify();
    }

    pub fn set_sub_page(&mut self, page: ChatListSubPage, forward: bool, cx: &mut Context<Self>) {
        if forward {
            self.push_sub_page(page, cx);
        } else if page == ChatListSubPage::Main {
            self.reset_sub_pages(cx);
        } else {
            self.pop_sub_page(cx);
        }
    }

    pub fn toggle_group_member(&mut self, jid: String, cx: &mut Context<Self>) {
        if let Some(pos) = self.group_members.iter().position(|m| m == &jid) {
            self.group_members.remove(pos);
        } else {
            self.group_members.push(jid);
        }
        cx.notify();
    }

    pub fn remove_group_member(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.group_members.retain(|m| m != jid);
        cx.notify();
    }

    pub fn clear_group_draft(&mut self, cx: &mut Context<Self>) {
        self.group_members.clear();
        self.group_disappearing = DisappearingOption::Off;
        self.group_permissions = GroupPermissions::default();
        self.disappearing_modal_open = false;
        cx.notify();
    }

    pub fn set_group_disappearing(&mut self, opt: DisappearingOption, cx: &mut Context<Self>) {
        self.group_disappearing = opt;
        cx.notify();
    }

    pub fn set_disappearing_modal_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.disappearing_modal_open != open {
            self.disappearing_modal_open = open;
            cx.notify();
        }
    }

    pub fn toggle_group_permission(&mut self, field: GroupPermissionField, cx: &mut Context<Self>) {
        match field {
            GroupPermissionField::EditSettings => {
                self.group_permissions.edit_settings = !self.group_permissions.edit_settings;
            }
            GroupPermissionField::SendMessages => {
                self.group_permissions.send_messages = !self.group_permissions.send_messages;
            }
            GroupPermissionField::AddMembers => {
                self.group_permissions.add_members = !self.group_permissions.add_members;
            }
            GroupPermissionField::InviteLink => {
                self.group_permissions.invite_link = !self.group_permissions.invite_link;
            }
            GroupPermissionField::ApproveNewMembers => {
                self.group_permissions.approve_new_members =
                    !self.group_permissions.approve_new_members;
            }
        }
        cx.notify();
    }

    pub fn toggle_contact_phone(&mut self, cx: &mut Context<Self>) {
        self.contact_show_phone = !self.contact_show_phone;
        cx.notify();
    }

    pub fn toggle_contact_username(&mut self, cx: &mut Context<Self>) {
        self.contact_show_username = !self.contact_show_username;
        cx.notify();
    }

    pub fn exit_multi_select(&mut self, cx: &mut Context<Self>) -> bool {
        if self.multi_select {
            self.multi_select = false;
            self.selected_jids.clear();
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn set_search(&mut self, query: String, cx: &mut Context<Self>) {
        if self.search_query != query {
            self.search_query = query;
            cx.notify();
        }
    }

    pub fn select_chat(&mut self, jid: Option<String>, cx: &mut Context<Self>) {
        if self.selected_jid != jid {
            self.selected_jid = jid;
            cx.notify();
        }
    }

    pub fn push_recent_search(&mut self, jid: String, cx: &mut Context<Self>) {
        self.recent_searches.retain(|item| item != &jid);
        self.recent_searches.insert(0, jid);
        self.recent_searches.truncate(MAX_RECENT_SEARCHES);
        cx.notify();
    }

    pub fn clear_recent_searches(&mut self, cx: &mut Context<Self>) {
        if !self.recent_searches.is_empty() {
            self.recent_searches.clear();
            cx.notify();
        }
    }

    pub fn toggle_multi_select(&mut self, cx: &mut Context<Self>) {
        self.multi_select = !self.multi_select;
        if !self.multi_select {
            self.selected_jids.clear();
        }
        cx.notify();
    }

    pub fn toggle_selected_jid(&mut self, jid: String, cx: &mut Context<Self>) {
        if !self.selected_jids.insert(jid.clone()) {
            self.selected_jids.remove(&jid);
        }
        cx.notify();
    }

    pub fn set_phone_check_status(&mut self, status: Option<String>, cx: &mut Context<Self>) {
        if self.phone_check_status != status {
            self.phone_check_status = status;
            cx.notify();
        }
    }

    pub fn set_starred_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.starred_loading != loading {
            self.starred_loading = loading;
            cx.notify();
        }
    }

    pub fn set_starred_messages(&mut self, items: Vec<StarredMessage>, cx: &mut Context<Self>) {
        self.starred_messages = items;
        self.starred_loading = false;
        cx.notify();
    }

    pub fn clear_unread(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.apply_chat_unread(jid, false, cx);
    }

    pub fn apply_chat_unread(&mut self, jid: &str, unread: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            if unread {
                updated.manually_unread = true;
            } else {
                updated.unread_count = 0;
                updated.manually_unread = false;
            }
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_chat_archived(&mut self, jid: &str, archived: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            updated.archived = archived;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_chat_pinned(&mut self, jid: &str, pinned: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            updated.pinned_at = pinned.then(oxidezap_core::time::now_utc);
            *slot = Arc::new(updated);
            self.sort_chats();
            cx.notify();
        }
    }

    pub fn apply_chat_muted(
        &mut self,
        jid: &str,
        until: Option<chrono::DateTime<chrono::Utc>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            updated.muted_until = until;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_chat_favorite(&mut self, jid: &str, is_favorite: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            updated.is_favorite = is_favorite;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_chat_label_member(
        &mut self,
        jid: &str,
        label_id: &str,
        member: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            if member {
                if !updated.label_ids.iter().any(|id| id == label_id) {
                    updated.label_ids.push(label_id.to_string());
                }
            } else {
                updated.label_ids.retain(|id| id != label_id);
            }
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_history_cleared(
        &mut self,
        jid: &str,
        kept: &[Arc<ChatMessage>],
        cx: &mut Context<Self>,
    ) {
        self.invalidate_shared_media(jid);
        let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) else {
            return;
        };
        let chat = Arc::make_mut(slot);
        chat.preview_kind = kept.last().and_then(|m| m.preview_kind());
        chat.last_message = kept.last().map(|m| m.preview_text());
        chat.last_message_time = kept.last().map(|m| m.timestamp);
        chat.unread_count = kept
            .iter()
            .filter(|m| !m.starred && m.is_unread_incoming())
            .count() as u32;
        chat.manually_unread = false;
        let ids: std::collections::HashSet<_> = kept.iter().map(|m| m.id.as_str()).collect();
        chat.messages.retain(|m| ids.contains(m.id.as_str()));
        chat.pinned_messages
            .retain(|pin| ids.contains(pin.message_id.as_str()));
        self.sort_chats();
        cx.notify();
    }

    pub fn apply_chat_removed(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.invalidate_shared_media(jid);
        self.local_chats.remove(jid);
        self.chats.retain(|c| c.jid != jid);
        if self.selected_jid.as_deref() == Some(jid) {
            self.selected_jid = None;
        }
        self.selected_jids.remove(jid);
        self.recent_searches.retain(|item| item != jid);
        cx.notify();
    }

    pub fn apply_channel_updated(&mut self, mut updated: Chat, cx: &mut Context<Self>) {
        self.hydrate_avatar(&mut updated, None);
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == updated.jid) {
            let mut merged = (**slot).clone();
            if !updated.name.trim().is_empty() {
                merged.name = updated.name;
            }
            if let Some(incoming) = updated.channel_info {
                merged.channel_info =
                    Some(merge_channel_info(merged.channel_info.take(), incoming));
            }
            if updated.avatar_cache_key.is_some() {
                merged.avatar_cache_key = updated.avatar_cache_key;
            }
            *slot = Arc::new(merged);
            cx.notify();
        } else {
            self.chats.push(Arc::new(updated));
            cx.notify();
        }
    }

    pub fn request_open_channel_info(&mut self, jid: String, cx: &mut Context<Self>) {
        self.selected_jid = Some(jid.clone());
        self.pending_open_info_jid = Some(jid);
        cx.notify();
    }

    pub fn take_pending_open_info(&mut self) -> Option<String> {
        self.pending_open_info_jid.take()
    }

    pub fn apply_channel_following(&mut self, jid: &str, following: bool, cx: &mut Context<Self>) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == jid) {
            let mut updated = (**slot).clone();
            if let Some(ref mut info) = updated.channel_info {
                info.following = following;
            }
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn upsert_preview_channel(&mut self, mut chat: Chat, cx: &mut Context<Self>) {
        self.hydrate_avatar(&mut chat, None);
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == chat.jid) {
            let mut merged = (**slot).clone();
            if !chat.name.trim().is_empty() {
                merged.name = chat.name;
            }
            if merged.channel_info.is_none() {
                merged.channel_info = chat.channel_info;
            } else if let (Some(dst), Some(src)) =
                (merged.channel_info.as_mut(), chat.channel_info.as_ref())
            {
                dst.verified |= src.verified;
                dst.subscriber_count = dst.subscriber_count.max(src.subscriber_count);
                if dst.description.is_none() {
                    dst.description = src.description.clone();
                }
                if dst.invite_code.is_none() {
                    dst.invite_code = src.invite_code.clone();
                }
                if dst.picture_url.is_none() {
                    dst.picture_url = src.picture_url.clone();
                }
                if dst.category.is_none() {
                    dst.category = src.category.clone();
                }
            }
            if merged.avatar_cache_key.is_none() {
                merged.avatar_cache_key = chat.avatar_cache_key;
            }
            *slot = Arc::new(merged);
        } else {
            self.chats.push(Arc::new(chat));
        }
        cx.notify();
    }

    pub fn apply_phones_resolved(
        &mut self,
        mappings: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for (raw_jid, phone) in mappings {
            let bare = bare_jid(&raw_jid);
            self.requested_lids.remove(&bare);
            if self.resolved_phones.get(&bare).map(String::as_str) != Some(phone.as_str()) {
                self.resolved_phones.insert(bare, phone);
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub fn apply_avatar_ready(&mut self, jid: &str, key: &str, cx: &mut Context<Self>) {
        let target = bare_jid(jid);
        let selected = (!key.is_empty()).then(|| key.to_owned());
        if self.live_avatars.get(&target) == Some(&selected) {
            return;
        }
        for slot in &mut self.chats {
            if slot.jid == target || (slot.jid.contains(':') && bare_jid(&slot.jid) == target) {
                let chat = Arc::make_mut(slot);
                if chat.avatar_cache_key != selected {
                    chat.avatar_picture_id = None;
                }
                chat.ready_avatar(key.to_owned());
            }
        }
        // An explicit removal must also outrank a pending history page.
        self.live_avatars.insert(target, selected);
        cx.notify();
    }

    fn hydrate_avatar(&self, chat: &mut Chat, previous: Option<&Chat>) {
        let bare = chat.jid.contains(':').then(|| bare_jid(&chat.jid));
        if let Some(selected) = self.live_avatars.get(bare.as_deref().unwrap_or(&chat.jid)) {
            if chat.avatar_cache_key != *selected {
                chat.avatar_picture_id = None;
            }
            chat.ready_avatar(selected.clone().unwrap_or_default());
        } else if !chat.avatar_loaded
            && chat.avatar_cache_key.is_none()
            && let Some(previous) = previous
        {
            chat.avatar_cache_key.clone_from(&previous.avatar_cache_key);
            chat.avatar_picture_id
                .clone_from(&previous.avatar_picture_id);
            chat.avatar_loaded = previous.avatar_loaded;
        }
    }

    /// Look up the cached avatar key for any sender JID (group member or 1:1 chat).
    pub fn avatar_key_for_sender(&self, sender_jid: &str) -> Option<String> {
        let target = bare_jid(sender_jid);
        if let Some(key) = self.live_avatars.get(&target) {
            return key.clone();
        }
        self.chats
            .iter()
            .find(|c| bare_jid(&c.jid) == target)
            .and_then(|c| c.avatar_cache_key.clone())
    }

    /// Collect avatar demands for unique sender JIDs not yet cached or requested.
    pub fn missing_avatar_demands_for_jids(&self, jids: &[String]) -> Vec<AvatarDemand> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in jids {
            let bare = bare_jid(raw);
            if bare.is_empty()
                || bare == "s.whatsapp.net"
                || bare == "me"
                || !seen.insert(bare.clone())
            {
                continue;
            }
            if self.requested_avatars.contains(&bare) || self.live_avatars.contains_key(&bare) {
                continue;
            }
            out.push(AvatarDemand {
                jid: bare,
                known_picture_id: None,
                cache_key: None,
                need_bytes: true,
                cache_miss: true,
            });
        }
        out
    }

    pub fn apply_favorites_updated(&mut self, jids: Vec<String>, cx: &mut Context<Self>) {
        let fav_set: HashSet<String> = jids.into_iter().map(|j| bare_jid(&j)).collect();
        for slot in &mut self.chats {
            let should_be_fav = fav_set.contains(&bare_jid(&slot.jid));
            if slot.is_favorite != should_be_fav {
                let mut updated = (**slot).clone();
                updated.is_favorite = should_be_fav;
                *slot = Arc::new(updated);
            }
        }
        cx.notify();
    }

    pub fn apply_labels_updated(&mut self, labels: Vec<ChatLabel>, cx: &mut Context<Self>) {
        self.labels = labels;
        cx.notify();
    }

    pub fn apply_chat_labels_changed(
        &mut self,
        chat_jid: &str,
        label_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let target = bare_jid(chat_jid);
        if let Some(slot) = self.chats.iter_mut().find(|c| bare_jid(&c.jid) == target) {
            let mut updated = (**slot).clone();
            updated.label_ids = label_ids;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn begin_load_more(&mut self, cx: &mut Context<Self>) -> Option<(PageCursor, bool)> {
        if self.loading_more || self.auto_pages_loaded >= MAX_AUTO_CHAT_PAGES {
            return None;
        }
        let cursor = self.next_page.clone()?;
        let cursor_str = cursor.as_str().to_string();
        if self.last_requested_cursor.as_deref() == Some(cursor_str.as_str()) {
            self.next_page = None;
            return None;
        }
        self.last_requested_cursor = Some(cursor_str);
        self.auto_pages_loaded += 1;
        self.loading_more = true;
        cx.notify();
        Some((cursor, self.destination == WorkspaceDestination::Archived))
    }

    pub fn finish_load_more_lost(&mut self, cx: &mut Context<Self>) {
        if self.loading_more {
            self.loading_more = false;
            cx.notify();
        }
    }

    pub fn is_archived_loading(&self) -> bool {
        self.archived_loading
    }

    pub fn begin_load_archived(
        &mut self,
        force: bool,
        cx: &mut Context<Self>,
    ) -> Option<Option<PageCursor>> {
        if self.archived_loading {
            return None;
        }
        if force || !self.archived_loaded {
            self.archived_next_page = None;
            self.archived_pages_loaded = 1;
            self.archived_last_cursor = None;
            self.archived_loading = true;
            cx.notify();
            return Some(None);
        }
        if self.archived_pages_loaded >= MAX_AUTO_CHAT_PAGES {
            return None;
        }
        let cursor = self.archived_next_page.clone()?;
        let cursor_str = cursor.as_str().to_string();
        if self.archived_last_cursor.as_deref() == Some(cursor_str.as_str()) {
            self.archived_next_page = None;
            return None;
        }
        self.archived_last_cursor = Some(cursor_str);
        self.archived_pages_loaded += 1;
        self.archived_loading = true;
        cx.notify();
        Some(Some(cursor))
    }

    pub fn apply_archived_chats_page(
        &mut self,
        incoming: Vec<Chat>,
        next: Option<PageCursor>,
        cx: &mut Context<Self>,
    ) {
        let empty = incoming.is_empty();
        self.merge_chats(incoming);
        self.sort_chats();
        self.archived_next_page = if empty { None } else { next };
        self.archived_loading = false;
        self.archived_loaded = true;
        cx.notify();
    }

    pub fn finish_archived_load_lost(&mut self, cx: &mut Context<Self>) {
        if self.archived_loading {
            self.archived_loading = false;
            cx.notify();
        }
    }

    pub fn apply_history_loaded(
        &mut self,
        incoming: Vec<Chat>,
        complete: bool,
        next: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if complete {
            let previous: HashMap<_, _> = self
                .chats
                .iter()
                .filter(|chat| chat.avatar_cache_key.is_some())
                .map(|chat| (chat.jid.as_str(), chat.as_ref()))
                .collect();
            let mut refreshed = Vec::with_capacity(incoming.len());
            for mut chat in incoming {
                let prior = previous.get(chat.jid.as_str()).copied();
                self.hydrate_avatar(&mut chat, prior);
                self.local_chats.remove(&chat.jid);
                refreshed.push(Arc::new(chat));
            }
            if !self.local_chats.is_empty() {
                refreshed.extend(
                    self.chats
                        .iter()
                        .filter(|c| self.local_chats.contains(&c.jid))
                        .cloned(),
                );
            }
            self.chats = refreshed;
            self.next_page = None;
            self.auto_pages_loaded = 0;
            self.last_requested_cursor = None;
            self.archived_next_page = None;
            self.archived_loading = false;
            self.archived_loaded = false;
            self.archived_pages_loaded = 0;
            self.archived_last_cursor = None;
        } else {
            self.merge_chats(incoming);
            self.next_page = next.map(PageCursor::new);
        }
        self.sort_chats();
        self.hydrated = true;
        self.loading_more = false;
        cx.notify();
    }

    pub fn apply_chats_page(
        &mut self,
        incoming: Vec<Chat>,
        next: Option<PageCursor>,
        cx: &mut Context<Self>,
    ) {
        let empty = incoming.is_empty();
        self.merge_chats(incoming);
        self.sort_chats();
        self.next_page = if empty { None } else { next };
        self.loading_more = false;
        self.hydrated = true;
        cx.notify();
    }

    pub fn apply_message_received(
        &mut self,
        chat_jid: &str,
        message: &ChatMessage,
        chat_name: Option<&str>,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) {
        self.local_chats.remove(chat_jid);
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
            let mut updated = (**slot).clone();
            if updated
                .last_message_time
                .is_none_or(|t| message.timestamp >= t)
            {
                let text = message.preview_text();
                let prior = updated.preview_kind.filter(|_| {
                    updated.last_message_time == Some(message.timestamp)
                        && updated.last_message.as_ref() == Some(&text)
                });
                updated.preview_kind = message.delivered_preview_kind(prior);
                updated.last_message = Some(text);
                updated.last_message_time = Some(message.timestamp);
            }
            if let Some(name) = chat_name
                && !looks_like_lid_or_placeholder(name, chat_jid)
                && looks_like_lid_or_placeholder(&updated.name, chat_jid)
            {
                updated.name = name.to_string();
            }
            if message.is_unread_incoming() && !is_selected {
                updated.unread_count = updated.unread_count.saturating_add(1);
            }
            *slot = Arc::new(updated);
        } else {
            let mut chat = Chat::new(chat_jid.to_string());
            self.hydrate_avatar(&mut chat, None);
            if let Some(name) = chat_name
                && !looks_like_lid_or_placeholder(name, chat_jid)
            {
                chat.name = name.to_string();
            }
            chat.preview_kind = message.preview_kind();
            chat.last_message = Some(message.preview_text());
            chat.last_message_time = Some(message.timestamp);
            if message.is_unread_incoming() && !is_selected {
                chat.unread_count = 1;
            }
            self.chats.push(Arc::new(chat));
        }
        self.sort_chats();
        cx.notify();
    }

    pub fn apply_outgoing_preview(
        &mut self,
        chat_jid: &str,
        text: &str,
        timestamp: chrono::DateTime<chrono::Utc>,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
            let mut updated = (**slot).clone();
            updated.preview_kind = None;
            updated.last_message = Some(text.to_string());
            updated.last_message_time = Some(timestamp);
            *slot = Arc::new(updated);
            self.sort_chats();
            cx.notify();
        }
    }

    pub fn apply_presence(
        &mut self,
        chat_jid: String,
        composing: Option<ComposingKind>,
        cx: &mut Context<Self>,
    ) {
        self.presence.insert(chat_jid, composing);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.chats.clear();
        self.local_chats.clear();
        self.sub_page_seq = self.sub_page_seq.wrapping_add(1);
        self.sub_page_stack.clear();
        self.phone_check_status = None;
        self.selected_jid = None;
        self.next_page = None;
        self.loading_more = false;
        self.auto_pages_loaded = 0;
        self.last_requested_cursor = None;
        self.archived_next_page = None;
        self.archived_loading = false;
        self.archived_loaded = false;
        self.archived_pages_loaded = 0;
        self.archived_last_cursor = None;
        self.hydrated = false;
        self.presence.clear();
        self.availability.clear();
        self.chat_info.clear();
        self.pending_group_refresh = None;
        self.requested_chat_info.clear();
        self.requested_pins.clear();
        self.shared_media.clear();
        self.requested_shared_media.clear();
        self.labels.clear();
        self.resolved_phones.clear();
        self.rosters.clear();
        self.requested_rosters.clear();
        self.pending_roster_refresh.clear();
        self.begin_avatar_session();
        self.requested_lids.clear();
        self.recent_searches.clear();
        self.selected_jids.clear();
        self.multi_select = false;
        self.sub_page = ChatListSubPage::Main;
        self.filter = ChatListFilter::All;
        self.starred_messages.clear();
        cx.notify();
    }

    fn merge_chats(&mut self, incoming: Vec<Chat>) {
        let mut by_jid: HashMap<String, usize> = self
            .chats
            .iter()
            .enumerate()
            .map(|(i, c)| (c.jid.clone(), i))
            .collect();
        for mut chat in incoming {
            self.local_chats.remove(&chat.jid);
            let prior = by_jid.get(&chat.jid).map(|&idx| self.chats[idx].as_ref());
            self.hydrate_avatar(&mut chat, prior);
            if let Some(&idx) = by_jid.get(&chat.jid) {
                self.chats[idx] = Arc::new(chat);
            } else {
                by_jid.insert(chat.jid.clone(), self.chats.len());
                self.chats.push(Arc::new(chat));
            }
        }
    }

    fn sort_chats(&mut self) {
        self.chats.sort_by(|a, b| {
            let pin_cmp = b.pinned_at.is_some().cmp(&a.pinned_at.is_some());
            if pin_cmp != std::cmp::Ordering::Equal {
                return pin_cmp;
            }
            if let (Some(pa), Some(pb)) = (a.pinned_at, b.pinned_at) {
                let cmp = pb.cmp(&pa);
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }
            b.last_message_time
                .cmp(&a.last_message_time)
                .then_with(|| a.jid.cmp(&b.jid))
        });
    }

    #[cfg(test)]
    pub(crate) fn set_test_chats(&mut self, chats: Vec<Chat>, cx: &mut Context<Self>) {
        self.chats = chats.into_iter().map(Arc::new).collect();
        self.sort_chats();
        self.hydrated = true;
        cx.notify();
    }
}

impl Default for ChatsStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use oxidezap_core::fixtures;

    #[test]
    fn roster_refresh_is_retained_until_the_inflight_request_finishes() {
        let mut chats = ChatsStore::new();
        let jid = "42@g.us";
        assert!(chats.begin_roster_refresh(jid));
        assert!(!chats.begin_roster_refresh(jid));
        assert!(!chats.begin_roster_refresh(jid));
        chats.clear_roster_request(jid);
        assert!(chats.take_roster_refresh(jid));
        assert!(chats.begin_roster_refresh(jid));
        assert!(!chats.take_roster_refresh(jid));
        chats.begin_roster_refresh(jid);
        chats.abandon_group_requests();
        assert!(!chats.take_roster_refresh(jid));
    }

    #[gpui::test]
    fn avatar_updates_survive_late_history_and_paging(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            for jid in [fixtures::PEER, fixtures::GROUP] {
                let row = fixtures::chat(jid, 1);
                s.apply_chats_page(vec![row.clone()], None, cx);
                s.apply_avatar_ready(jid, "current", cx);
                s.apply_history_loaded(vec![row.clone()], true, None, cx);
                assert_eq!(
                    s.chat_by_jid(jid).unwrap().avatar_cache_key.as_deref(),
                    Some("current")
                );
                let mut stale = row.clone();
                stale.avatar_cache_key = Some("old".into());
                stale.avatar_loaded = true;
                s.apply_chats_page(vec![stale.clone()], None, cx);
                assert_eq!(
                    s.chat_by_jid(jid).unwrap().avatar_cache_key.as_deref(),
                    Some("current")
                );
                s.apply_avatar_ready(jid, "", cx);
                s.apply_archived_chats_page(vec![stale], None, cx);
                assert!(s.chat_by_jid(jid).unwrap().avatar_cache_key.is_none());
                assert!(s.avatar_key_for_sender(jid).is_none());
            }
        });
    }

    #[gpui::test]
    fn avatar_delivery_before_a_row_and_across_reconnects(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            let jid = fixtures::PEER;
            let mut chat = fixtures::chat(jid, 0);
            s.apply_avatar_ready(jid, "latest", cx);
            s.apply_chats_page(vec![chat.clone()], None, cx);
            assert_eq!(
                s.chat_by_jid(jid).unwrap().avatar_cache_key.as_deref(),
                Some("latest")
            );
            s.begin_avatar_session();
            chat.avatar_cache_key = Some("refreshed".into());
            chat.avatar_loaded = true;
            s.apply_history_loaded(vec![chat], true, None, cx);
            s.apply_history_loaded(vec![fixtures::chat(jid, 0)], false, None, cx);
            assert_eq!(s.avatar_key_for_sender(jid).as_deref(), Some("refreshed"));
            s.apply_avatar_ready(jid, "another", cx);
            s.clear(cx);
            s.ensure_chat(jid, cx);
            assert!(s.avatar_key_for_sender(jid).is_none());
            assert!(s.chat_by_jid(jid).unwrap().avatar_cache_key.is_none());
        });
    }

    #[gpui::test]
    fn a_live_message_retires_the_temporary_chat(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            let jid = fixtures::PEER;
            s.ensure_chat(jid, cx);
            s.apply_message_received(jid, &fixtures::message("x", jid, "live"), None, false, cx);
            s.apply_history_loaded(Vec::new(), true, None, cx);
            assert!(s.chat_by_jid(jid).is_none());
        });
    }

    #[gpui::test]
    fn local_recipient_yields_to_real_history_and_explicit_removal(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            let jid = fixtures::PEER;
            s.ensure_chat(jid, cx);
            s.apply_history_loaded(vec![], true, None, cx);
            assert!(s.chat_by_jid(jid).is_some());
            let mut row = fixtures::chat(jid, 0);
            row.name = "Alice".into();
            s.apply_chats_page(vec![row], None, cx);
            assert_eq!(s.chat_by_jid(jid).unwrap().name, "Alice");
            s.apply_history_loaded(vec![], true, None, cx);
            assert!(s.chat_by_jid(jid).is_none());
            s.ensure_chat(jid, cx);
            s.apply_chat_removed(jid, cx);
            s.apply_history_loaded(vec![], true, None, cx);
            assert!(s.chat_by_jid(jid).is_none());
        });
    }

    #[gpui::test]
    fn call_picker_accepts_a_number_only_match(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            let mut chat = fixtures::chat(fixtures::PEER, 0);
            chat.name = "Example".into();
            chat.is_saved_contact = true;
            s.set_test_chats(vec![chat], cx);
            assert_eq!(s.call_contacts(None, None, "0001", false).len(), 1);
            assert!(s.call_contacts(None, None, "unrelated", true).is_empty());
            assert!(s.call_contacts(None, None, "unrelated1", true).is_empty());
            assert_eq!(s.call_contacts(None, None, "+55 9900000001", true).len(), 1);
            assert!(s.call_contacts(None, None, "", false).is_empty());
        });
    }

    #[gpui::test]
    fn clearing_history_rejects_old_media_and_resets_the_preview(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |c, cx| {
            let jid = fixtures::PEER;
            c.set_test_chats(vec![fixtures::chat(jid, 2)], cx);
            let old = c.begin_shared_media(jid).unwrap();
            c.apply_history_cleared(jid, &[], cx);
            let chat = c.chat_by_jid(jid).unwrap();
            assert_eq!(chat.unread_count, 0);
            assert!(chat.last_message.is_none());
            let new = c.begin_shared_media(jid).unwrap();
            c.finish_shared_media(jid, old, Some(vec![]), cx);
            c.finish_shared_media(jid, new, None, cx);
            assert!(c.begin_shared_media(jid).is_some());
        });
    }

    #[gpui::test]
    fn filters_only_normal_and_group_chats_excluding_channels_and_status(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| ChatsStore::new());
        let mut peer = fixtures::chat(fixtures::PEER, 2);
        peer.name = "Alice".into();
        peer.last_message = Some("hello".into());
        let mut empty_peer = fixtures::chat("559900000077@s.whatsapp.net", 0);
        empty_peer.name = "Saved No Msg".into();
        empty_peer.is_saved_contact = true;
        empty_peer.last_message = None;
        empty_peer.last_message_time = None;
        let mut group = fixtures::chat(fixtures::GROUP, 0);
        group.name = "Team".into();
        group.last_message = Some("hi team".into());
        let mut newsletter = fixtures::chat("120363000000000001@newsletter", 5);
        newsletter.name = "News".into();
        let mut status = fixtures::chat(oxidezap_core::STATUS_BROADCAST_JID, 3);
        status.is_status = true;

        store.update(cx, |s, cx| {
            s.apply_history_loaded(
                vec![peer, empty_peer, group, newsletter, status],
                true,
                None,
                cx,
            );
        });

        store.read_with(cx, |s, _| {
            let visible = s.visible_chats(None, None);
            assert_eq!(visible.len(), 2);
            assert_eq!(s.total_count(), 2);
            assert_eq!(s.unread_total(), 2);

            let contacts = s.contacts_for_new_chat(None, None, "");
            assert_eq!(contacts.len(), 1);
            assert_eq!(contacts[0].name, "Saved No Msg");
        });
    }

    #[gpui::test]
    fn owned_or_admin_channels_returns_only_owner_and_admin_newsletters(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| ChatsStore::new());
        let mut owner = fixtures::chat("120363000000000010@newsletter", 0);
        owner.name = "My Channel".into();
        owner.channel_info = Some(oxidezap_core::ChannelInfo {
            role: oxidezap_core::ChannelRole::Owner,
            ..Default::default()
        });
        let mut admin = fixtures::chat("120363000000000011@newsletter", 0);
        admin.name = "Admin Channel".into();
        admin.channel_info = Some(oxidezap_core::ChannelInfo {
            role: oxidezap_core::ChannelRole::Admin,
            ..Default::default()
        });
        let mut sub = fixtures::chat("120363000000000012@newsletter", 0);
        sub.name = "Sub Channel".into();
        sub.channel_info = Some(oxidezap_core::ChannelInfo {
            role: oxidezap_core::ChannelRole::Subscriber,
            ..Default::default()
        });
        let mut plain_group = fixtures::chat(fixtures::GROUP, 0);
        plain_group.name = "Group".into();

        store.update(cx, |s, cx| {
            s.set_test_chats(vec![owner, admin, sub, plain_group], cx);
        });

        store.read_with(cx, |s, _| {
            let allowed = s.owned_or_admin_channels();
            assert_eq!(allowed.len(), 2);
            let names: Vec<&str> = allowed.iter().map(|c| c.name.as_str()).collect();
            assert!(names.contains(&"My Channel"));
            assert!(names.contains(&"Admin Channel"));
        });
    }

    #[gpui::test]
    fn never_outputs_raw_lid_for_unresolved_or_named_chats(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        let mut lid_chat = fixtures::chat(fixtures::PEER_LID, 0);
        lid_chat.name = fixtures::PEER_LID.into();

        store.update(cx, |s, cx| {
            s.apply_history_loaded(vec![lid_chat.clone()], true, None, cx);
        });

        store.read_with(cx, |s, _| {
            let chat = s.chat_by_jid(fixtures::PEER_LID).unwrap();
            let name = s.display_name_for(&chat, None, None);
            assert!(!name.contains("@lid"));
            assert!(!name.contains("111000011112222"));
            assert_eq!(name, "Contact");
            assert_eq!(s.unresolved_lid_jids().len(), 1);
        });

        store.update(cx, |s, cx| {
            s.apply_phones_resolved(vec![(fixtures::PEER_LID.into(), fixtures::PEER.into())], cx);
        });

        store.read_with(cx, |s, _| {
            let chat = s.chat_by_jid(fixtures::PEER_LID).unwrap();
            let name = s.display_name_for(&chat, None, None);
            assert!(name.starts_with("+55 "));
            assert!(!name.contains("@lid"));
            assert!(s.unresolved_lid_jids().is_empty());
        });
    }

    #[gpui::test]
    fn sub_page_stack_returns_to_origin_page(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            s.push_sub_page(ChatListSubPage::NewGroupMembers, cx);
            assert_eq!(s.sub_page(), ChatListSubPage::NewGroupMembers);
            assert!(s.pop_sub_page(cx));
            assert_eq!(s.sub_page(), ChatListSubPage::Main);

            s.push_sub_page(ChatListSubPage::NewChat, cx);
            s.push_sub_page(ChatListSubPage::NewGroupMembers, cx);
            s.push_sub_page(ChatListSubPage::NewGroupDetails, cx);
            assert!(s.pop_sub_page(cx));
            assert_eq!(s.sub_page(), ChatListSubPage::NewGroupMembers);
            assert!(s.pop_sub_page(cx));
            assert_eq!(s.sub_page(), ChatListSubPage::NewChat);
            assert!(s.pop_sub_page(cx));
            assert_eq!(s.sub_page(), ChatListSubPage::Main);
            assert!(!s.pop_sub_page(cx));
        });
    }

    #[gpui::test]
    fn custom_lists_favorites_and_recent_searches_work(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        let mut peer = fixtures::chat(fixtures::PEER, 0);
        peer.name = "Alice".into();
        peer.last_message = Some("hi".into());
        peer.is_favorite = true;
        peer.label_ids = vec!["lbl-personal".into()];

        let mut group = fixtures::chat(fixtures::GROUP, 1);
        group.name = "Rust Team".into();
        group.last_message = Some("hey".into());

        store.update(cx, |s, cx| {
            s.apply_history_loaded(vec![peer, group], true, None, cx);
            s.apply_labels_updated(
                vec![ChatLabel {
                    id: "lbl-personal".into(),
                    name: "personal".into(),
                    color: 1,
                    predefined_id: None,
                }],
                cx,
            );
            s.push_recent_search(fixtures::PEER.into(), cx);
            s.push_recent_search(fixtures::GROUP.into(), cx);
            s.push_recent_search(fixtures::PEER.into(), cx);
        });

        store.read_with(cx, |s, _| {
            assert_eq!(s.recent_searches().len(), 2);
            assert_eq!(s.recent_searches()[0], fixtures::PEER);
        });

        store.update(cx, |s, cx| s.set_filter(ChatListFilter::Favourites, cx));
        store.read_with(cx, |s, _| {
            assert_eq!(s.visible_chats(None, None).len(), 1);
        });

        store.update(cx, |s, cx| {
            s.set_filter(ChatListFilter::CustomList("lbl-personal".into()), cx);
        });
        store.read_with(cx, |s, _| {
            assert_eq!(s.visible_chats(None, None).len(), 1);
        });
        assert!(!is_custom_user_label(&ChatLabel {
            id: "1".into(),
            name: "Groups".into(),
            color: 0,
            predefined_id: None,
        }));
        assert!(!is_custom_user_label(&ChatLabel {
            id: "2".into(),
            name: "Custom".into(),
            color: 0,
            predefined_id: Some(1),
        }));
        assert!(is_custom_user_label(&ChatLabel {
            id: "3".into(),
            name: "personal".into(),
            color: 1,
            predefined_id: None,
        }));
    }

    #[gpui::test]
    fn chat_summary_updated_updates_disappearing_timer_live(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            s.ensure_chat(fixtures::PEER, cx);
            s.apply_chat_summary_updated(
                &oxidezap_ipc::ChatSummary {
                    jid: fixtures::PEER.into(),
                    name: "Alice".into(),
                    unread: 0,
                    manually_unread: false,
                    last_message: None,
                    pinned_at_ms: None,
                    group_hierarchy: None,
                    muted_until_ms: None,
                    archived: false,
                    is_saved_contact: true,
                    is_favorite: false,
                    label_ids: Vec::new(),
                    ephemeral_expiration: Some(86_400),
                    channel_info: None,
                },
                cx,
            );
        });
        store.read_with(cx, |s, _| {
            assert_eq!(
                s.chat_by_jid(fixtures::PEER).unwrap().ephemeral_expiration,
                Some(86_400)
            );
        });
        store.update(cx, |s, cx| {
            s.apply_history_loaded(vec![], true, None, cx);
            assert!(s.chat_by_jid(fixtures::PEER).is_none());
        });
    }

    #[gpui::test]
    fn unread_chats_count_and_auto_paging_guards(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        let mut c1 = fixtures::chat(fixtures::PEER, 4);
        c1.last_message = Some("hello".into());
        let mut c2 = fixtures::chat("2222@s.whatsapp.net", 0);
        c2.last_message = Some("yo".into());
        c2.manually_unread = true;
        let mut c3 = fixtures::chat("3333@s.whatsapp.net", 2);
        c3.last_message = Some("arch".into());
        c3.archived = true;
        let mut empty_unread = fixtures::chat("4444@s.whatsapp.net", 5);
        empty_unread.last_message = None;
        empty_unread.last_message_time = None;
        empty_unread.messages.clear();

        store.update(cx, |s, cx| {
            s.apply_chats_page(
                vec![c1, c2, c3, empty_unread],
                Some(PageCursor::new("cursor-1")),
                cx,
            );
        });

        store.read_with(cx, |s, _| {
            assert_eq!(s.unread_chats_count(), 2);
            assert_eq!(s.archived_unread_chats_count(), 1);
            assert_eq!(s.unread_total(), 9);
        });

        // First request succeeds with cursor-1.
        let first = store.update(cx, |s, cx| s.begin_load_more(cx));
        assert!(first.is_some());

        // Repeating the same cursor after losing/finishing stops cleanly instead of looping.
        store.update(cx, |s, cx| s.finish_load_more_lost(cx));
        let repeated = store.update(cx, |s, cx| s.begin_load_more(cx));
        assert!(repeated.is_none());
        store.read_with(cx, |s, _| assert!(s.next_page().is_none()));

        // An empty trailing page clears next_page.
        store.update(cx, |s, cx| {
            s.apply_chats_page(Vec::new(), Some(PageCursor::new("cursor-2")), cx);
        });
        store.read_with(cx, |s, _| assert!(s.next_page().is_none()));

        // Auto-paging cap stops after MAX_AUTO_CHAT_PAGES pages.
        store.update(cx, |s, cx| s.clear(cx));
        for i in 0..MAX_AUTO_CHAT_PAGES {
            let mut ch = fixtures::chat(fixtures::PEER, 0);
            ch.last_message = Some("msg".into());
            let cursor = format!("page-{i}");
            store.update(cx, |s, cx| {
                s.apply_chats_page(vec![ch], Some(PageCursor::new(cursor)), cx);
            });
            assert!(store.update(cx, |s, cx| s.begin_load_more(cx)).is_some());
        }
        let mut ch = fixtures::chat(fixtures::PEER, 0);
        ch.last_message = Some("msg".into());
        store.update(cx, |s, cx| {
            s.apply_chats_page(vec![ch], Some(PageCursor::new("page-over-cap")), cx);
        });
        assert!(store.update(cx, |s, cx| s.begin_load_more(cx)).is_none());
    }

    #[gpui::test]
    fn availability_and_chat_info_stored_by_bare_jid(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        store.update(cx, |s, cx| {
            s.apply_availability(
                "2348000000000:9@s.whatsapp.net".into(),
                oxidezap_core::Availability::Online,
                cx,
            );
            s.apply_chat_info(
                oxidezap_core::ChatInfo {
                    jid: "2348000000000:2@s.whatsapp.net".into(),
                    is_business: true,
                    ..Default::default()
                },
                cx,
            );
        });
        store.read_with(cx, |s, _| {
            assert_eq!(
                s.availability_for("2348000000000@s.whatsapp.net"),
                Some(&oxidezap_core::Availability::Online)
            );
            assert!(s.is_business_chat("2348000000000@s.whatsapp.net"));
        });
    }

    #[gpui::test]
    fn sender_display_name_prefixes_tilde_for_unsaved_contacts(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        let mut saved = fixtures::chat("559900000011@s.whatsapp.net", 0);
        saved.name = "Alice".into();
        saved.is_saved_contact = true;

        let mut unsaved = fixtures::chat("559900000022@s.whatsapp.net", 0);
        unsaved.name = "Bob".into();
        unsaved.is_saved_contact = false;

        let mut unsaved_prefixed = fixtures::chat("559900000033@s.whatsapp.net", 0);
        unsaved_prefixed.name = "~ Carol".into();
        unsaved_prefixed.is_saved_contact = false;

        store.update(cx, |s, cx| {
            s.apply_history_loaded(vec![saved, unsaved, unsaved_prefixed], true, None, cx);
        });
        store.read_with(cx, |s, _| {
            let (name, phone) =
                s.sender_display_name("559900000011@s.whatsapp.net", None, false, None, None);
            assert_eq!(name, "Alice");
            assert!(phone.is_none());

            let (name, phone) =
                s.sender_display_name("559900000022@s.whatsapp.net", None, false, None, None);
            assert_eq!(name, "~ Bob");
            assert!(phone.is_some());

            let (name, phone) =
                s.sender_display_name("559900000033@s.whatsapp.net", None, false, None, None);
            assert_eq!(name, "~ Carol");
            assert!(phone.is_some());

            let (name, phone) = s.sender_display_name(
                "559900000044@s.whatsapp.net",
                Some("Dave"),
                false,
                None,
                None,
            );
            assert_eq!(name, "~ Dave");
            assert!(phone.is_some());
        });
    }

    #[gpui::test]
    fn archived_paging_merges_without_clobbering_unarchived_cursor(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| ChatsStore::new());
        let mut active = fixtures::chat("559900000001@s.whatsapp.net", 0);
        active.last_message = Some("hi".into());
        let mut arch = fixtures::chat("559900000002@s.whatsapp.net", 0);
        arch.archived = true;
        arch.unread_count = 3;
        arch.last_message = Some("old".into());

        store.update(cx, |s, cx| {
            s.apply_chats_page(vec![active], Some(PageCursor::new("active-cur")), cx);
        });
        let req = store.update(cx, |s, cx| s.begin_load_archived(false, cx));
        assert_eq!(req, Some(None));
        assert!(store.read_with(cx, |s, _| s.is_archived_loading()));

        store.update(cx, |s, cx| {
            s.apply_archived_chats_page(vec![arch], None, cx);
        });
        store.read_with(cx, |s, _| {
            assert!(!s.is_archived_loading());
            assert_eq!(s.next_page().map(PageCursor::as_str), Some("active-cur"));
            assert_eq!(s.archived_chats().len(), 1);
            assert_eq!(s.archived_unread_chats_count(), 1);
        });
    }
}
