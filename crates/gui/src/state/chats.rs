//! Chat list state: filtering, and the per-frame row snapshot.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, Context};
use oxidezap_core::Chat;

use super::chat_row::ChatRow;
use super::{WhatsAppApp, newest_shared_message};
use crate::utils::contains_ignore_case;
use log::info;
use wacore_binary::jid::observe_str;

/// Which conversations the sidebar is showing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChatFilter {
    #[default]
    All,
    Unread,
    Favorites,
    Groups,
    Communities,
    Archived,
    Label(String),
}

impl ChatFilter {
    pub fn id(&self) -> String {
        match self {
            Self::All => "all".to_string(),
            Self::Unread => "unread".to_string(),
            Self::Favorites => "favorites".to_string(),
            Self::Groups => "groups".to_string(),
            Self::Communities => "communities".to_string(),
            Self::Archived => "archived".to_string(),
            Self::Label(id) => format!("label-{id}"),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::All => crate::tr!(All),
            Self::Unread => crate::tr!(Unread),
            Self::Favorites => "Favourites",
            Self::Groups => crate::tr!(Groups),
            Self::Communities => "Communities",
            Self::Archived => crate::tr!(Archived),
            Self::Label(_) => "List",
        }
    }

    /// Whether `chat` belongs under this filter.
    pub fn matches(&self, chat: &Chat) -> bool {
        match self {
            Self::All => !chat.archived,
            Self::Unread => !chat.archived && (chat.unread_count > 0 || chat.manually_unread),
            Self::Favorites => !chat.archived && chat.is_favorite,
            Self::Groups => !chat.archived && chat.is_group,
            Self::Communities => !chat.archived && chat.group_hierarchy.is_some(),
            Self::Archived => chat.archived,
            Self::Label(id) => !chat.archived && chat.label_ids.iter().any(|l| l == id),
        }
    }
}

/// What a complete store load says about a chat already on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Survival {
    /// Still a chat this window should show.
    Keep,
    /// Gone from the store, but on screen. Kept for now and owed a removal
    /// the moment it stops being drawn.
    Defer,
    /// Gone, and nobody is looking at it.
    Drop,
}

/// Apply that rule to one chat.
pub fn survives_complete_load(
    chat: &Chat,
    loaded: &std::collections::HashSet<&str>,
    visible: Option<&str>,
) -> Survival {
    if chat.archived || !chat.is_from_store() || loaded.contains(chat.jid.as_str()) {
        Survival::Keep
    } else if visible == Some(chat.jid.as_str()) {
        Survival::Defer
    } else {
        Survival::Drop
    }
}

/// What a complete include-archived scan says about rows already held.
pub fn survives_archived_scan(
    chat: &Chat,
    loaded: &std::collections::HashSet<String>,
    visible: Option<&str>,
) -> Survival {
    if !chat.archived || !chat.is_from_store() || loaded.contains(&chat.jid) {
        Survival::Keep
    } else if visible == Some(chat.jid.as_str()) {
        Survival::Defer
    } else {
        Survival::Drop
    }
}

/// The sidebar order: pinned chats lead, most recently pinned first; the
/// rest follow by activity; ties by JID descending.
pub(super) fn chat_list_order(a: &Chat, b: &Chat) -> std::cmp::Ordering {
    b.pinned_at
        .cmp(&a.pinned_at)
        .then_with(|| b.last_message_time.cmp(&a.last_message_time))
        .then_with(|| b.jid.cmp(&a.jid))
}

/// The conversation list as one frame will draw it.
#[derive(Clone)]
pub struct ChatListCache {
    /// What [`WhatsAppApp::invalidate_chat_cache`] had been called this many
    /// times when the snapshot was taken.
    pub version: u64,
    pub language: crate::i18n::Language,
    /// How many chats there were in total, unfiltered.
    pub chats_len: usize,
    pub rows: Arc<[ChatRow]>,
}

impl WhatsAppApp {
    /// Fold hydrated chats into the list.
    pub(super) fn merge_chats(&mut self, chats: Vec<Chat>, cx: &mut App) {
        let mut index: HashMap<String, usize> = self
            .chats
            .iter()
            .enumerate()
            .map(|(at, chat)| (chat.jid.clone(), at))
            .collect();
        for mut chat in chats {
            if matches!(chat.jid.as_str(), "867051314767696@bot" | "13135550002@bot")
                && index.contains_key("13135550002@s.whatsapp.net")
            {
                crate::platform::diag_log(
                    "bot_alias_merge",
                    &format!(
                        "remapping incoming {} (msgs={}) -> 13135550002@s.whatsapp.net",
                        chat.jid,
                        chat.messages.len()
                    ),
                );
                chat.jid = "13135550002@s.whatsapp.net".to_string();
            }
            match index.get(&chat.jid).copied() {
                Some(at) => {
                    let jid = chat.jid.clone();
                    Arc::make_mut(&mut self.chats[at]).merge_history(chat);
                    if self.window_focused
                        && crate::platform::application_is_active()
                        && self.visible_chat.as_deref() == Some(jid.as_str())
                    {
                        Arc::make_mut(&mut self.chats[at]).mark_as_read();
                    }
                    if self.window_focused
                        && crate::platform::application_is_active()
                        && self.visible_chat.as_deref() == Some(jid.as_str())
                        && self.owed_reads.contains(&jid)
                        && let Some(newest) = newest_shared_message(&self.chats[at])
                    {
                        self.owed_reads.remove(&jid);
                        if let Some(client) = &self.client {
                            info!(
                                "Marking {} read, now that it has messages",
                                observe_str(&jid)
                            );
                            client.mark_chat_read(&jid, Some(newest));
                        }
                    }
                    self.invalidate_message_cache(&jid, cx);
                }
                None => {
                    index.insert(chat.jid.clone(), self.chats.len());
                    self.chats.push(Arc::new(chat));
                }
            }
        }
        self.chats.sort_by(|a, b| chat_list_order(a, b));
    }

    /// Put chats into the list, with everything that installing them owes.
    pub(super) fn install_chats(
        &mut self,
        chats: Vec<Chat>,
        watched: &std::collections::HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        let incoming = chats.len();
        self.pages
            .update(cx, |pages, _| pages.note_status_confirmations(watched));
        self.merge_chats(chats, cx);
        self.forget_missing_selection(cx);
        self.restore_watched_status(watched);
        self.invalidate_chat_cache();
        self.flush_pending_notices(cx);
        self.ensure_status_tick(cx);
        self.ensure_network_ping(cx);
        self.log_chat_list_snapshot(&format!("install_chats(incoming={incoming})"));
    }

    /// Start a single periodic background probe measuring daemon IPC RTT in ms
    /// so the titlebar network indicator shows real latency and bar quality.
    pub(super) fn ensure_network_ping(&mut self, cx: &mut Context<Self>) {
        if self.network_ping_started {
            return;
        }
        self.network_ping_started = true;
        cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
            loop {
                let maybe_rx = entity
                    .update(cx, |app, _cx| app.client.as_ref().map(|c| c.status_mutes()))
                    .ok()
                    .flatten();
                if let Some(rx) = maybe_rx {
                    let start = wacore::time::Instant::now();
                    let ok = rx.await.is_ok_and(|r| r.is_ok());
                    let ms = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    let _ = entity.update(cx, |app, cx| {
                        let next = ok.then_some(ms);
                        if app.network_rtt_ms != next {
                            app.network_rtt_ms = next;
                            crate::platform::diag_log(
                                "network_rtt",
                                &format!("ok={ok} rtt_ms={next:?}"),
                            );
                            cx.notify();
                        }
                    });
                }
                crate::platform::sleep(std::time::Duration::from_secs(5)).await;
            }
        })
        .detach();
    }

    /// Write a structured snapshot of the current chatlist, each chat's last
    /// message, and its app-state flags to the GUI debug log file.
    pub(super) fn log_chat_list_snapshot(&self, reason: &str) {
        let pinned_count = self.chats.iter().filter(|c| c.pinned_at.is_some()).count();
        let archived_count = self.chats.iter().filter(|c| c.archived).count();
        let mut lines = String::new();
        lines.push_str(&format!(
            "reason={reason} total={} pinned={pinned_count} archived={archived_count}",
            self.chats.len()
        ));
        for chat in &self.chats {
            let last_msg = chat
                .last_message
                .as_deref()
                .map(|s| s.chars().take(60).collect::<String>().replace('\n', "\\n"))
                .unwrap_or_default();
            let last_ts = chat
                .last_message_time
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "none".to_string());
            let pinned_at = chat
                .pinned_at
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "none".to_string());
            let muted_until = chat
                .muted_until
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "none".to_string());
            lines.push_str(&format!(
                "\n  jid={} name={:?} msgs={} last_ts={} last_msg={:?} pinned_at={} archived={} muted_until={} unread={} manual_unread={} fav={} labels={:?} pinned_msgs={}",
                chat.jid,
                chat.name,
                chat.messages.len(),
                last_ts,
                last_msg,
                pinned_at,
                chat.archived,
                muted_until,
                chat.unread_count,
                chat.manually_unread,
                chat.is_favorite,
                chat.label_ids,
                chat.pinned_messages.len(),
            ));
        }
        crate::platform::diag_log("chatlist", &lines);
    }
}

/// Flatten authoritative relationships for the Communities destination.
pub(super) fn hierarchical_group_rows(
    rows: &[ChatRow],
    query: &str,
    collapsed: &std::collections::HashSet<String>,
) -> Vec<ChatRow> {
    use oxidezap_core::GroupHierarchy;

    let query_active = !query.trim().is_empty();
    let matches = |row: &ChatRow| {
        contains_ignore_case(&row.name, query) || contains_ignore_case(&row.jid, query)
    };
    let by_jid: HashMap<&str, &ChatRow> = rows.iter().map(|row| (row.jid.as_str(), row)).collect();
    let mut children: HashMap<&str, Vec<&ChatRow>> = HashMap::new();
    let mut linked_children: HashMap<&str, Vec<&ChatRow>> = HashMap::new();
    let mut nested = std::collections::HashSet::new();
    for row in rows {
        let Some(GroupHierarchy::Subgroup { parent_jid, .. }) = &row.group_hierarchy else {
            continue;
        };
        let Some(parent) = by_jid.get(parent_jid.as_str()).filter(|parent| {
            parent_jid != &row.jid
                && parent
                    .group_hierarchy
                    .as_ref()
                    .is_some_and(|hierarchy| matches!(hierarchy, GroupHierarchy::Community))
        }) else {
            continue;
        };
        linked_children.entry(parent_jid).or_default().push(row);
        if row.pinned != parent.pinned {
            continue;
        }
        children.entry(parent_jid).or_default().push(row);
        nested.insert(row.jid.as_str());
    }

    let mut flattened = Vec::with_capacity(rows.len());
    for row in rows {
        if nested.contains(row.jid.as_str()) {
            continue;
        }
        if row
            .group_hierarchy
            .as_ref()
            .is_some_and(|hierarchy| matches!(hierarchy, GroupHierarchy::Community))
        {
            let members = children
                .get(row.jid.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let matching_child = linked_children
                .get(row.jid.as_str())
                .is_some_and(|children| children.iter().any(|child| matches(child)));
            let row_matches = matches(row);
            if !row_matches && !matching_child {
                continue;
            }
            let expanded = if query_active {
                matching_child
            } else {
                !collapsed.contains(&row.jid)
            };
            let mut parent = row.clone();
            parent.community_toggle_visible = !members.is_empty() && !query_active;
            parent.community_expanded = expanded;
            parent.hierarchy_context = !row_matches;
            flattened.push(parent);
            if expanded {
                flattened.extend(
                    members
                        .iter()
                        .filter(|child| !query_active || matches(child))
                        .map(|child| {
                            let mut child = (*child).clone();
                            child.tree_depth = 1;
                            child
                        }),
                );
            }
        } else if matches(row) {
            flattened.push(row.clone());
        }
    }
    flattened
}

/// The keyboard disclosure action applies only when the selected cached row
/// currently exposes a community toggle.
pub(super) fn selected_community_toggle(rows: &[ChatRow], selected_jid: &str) -> Option<String> {
    rows.iter()
        .find(|row| row.jid == selected_jid && row.community_toggle_visible)
        .map(|row| row.jid.clone())
}

fn visible_chat_list_selection(rows: &[ChatRow], selected: &Chat) -> Option<String> {
    if rows.iter().any(|row| row.jid == selected.jid) {
        return Some(selected.jid.clone());
    }
    let oxidezap_core::GroupHierarchy::Subgroup { parent_jid, .. } =
        selected.group_hierarchy.as_ref()?
    else {
        return None;
    };
    rows.iter()
        .find(|row| {
            row.jid == *parent_jid && row.community_toggle_visible && !row.community_expanded
        })
        .map(|row| row.jid.clone())
}

impl WhatsAppApp {
    /// The row the chat list can visibly highlight for the current
    /// conversation, including a collapsed subgroup's community parent.
    pub fn chat_list_selection_jid(&self, cache: &ChatListCache) -> Option<String> {
        let jid = self.selected_destination_jid()?;
        let selected = self.find_chat(&jid)?;
        visible_chat_list_selection(&cache.rows, selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Destination;
    use gpui::{AppContext as _, TestAppContext};
    use oxidezap_core::{GroupHierarchy, SubgroupKind, fixtures};

    #[test]
    fn chat_filter_matches_expected_predicates() {
        let mut active = fixtures::chat(fixtures::PEER, 0);
        assert!(ChatFilter::All.matches(&active));
        assert!(!ChatFilter::Unread.matches(&active));
        assert!(!ChatFilter::Groups.matches(&active));
        assert!(!ChatFilter::Archived.matches(&active));

        active.manually_unread = true;
        assert!(ChatFilter::Unread.matches(&active));

        let group = fixtures::chat(fixtures::GROUP, 2);
        assert!(ChatFilter::All.matches(&group));
        assert!(ChatFilter::Unread.matches(&group));
        assert!(ChatFilter::Groups.matches(&group));
        assert!(!ChatFilter::Archived.matches(&group));

        let mut archived_group = fixtures::chat("120363000000000002@g.us", 3);
        archived_group.archived = true;
        assert!(!ChatFilter::All.matches(&archived_group));
        assert!(!ChatFilter::Unread.matches(&archived_group));
        assert!(!ChatFilter::Groups.matches(&archived_group));
        assert!(ChatFilter::Archived.matches(&archived_group));
    }

    #[test]
    fn survival_rules_defer_only_visible_departed_store_chats() {
        let mut stored = Chat::from_store(fixtures::PEER.into(), "Peer".into(), 0);
        let loaded: std::collections::HashSet<&str> = std::collections::HashSet::new();
        assert_eq!(
            survives_complete_load(&stored, &loaded, Some(fixtures::PEER)),
            Survival::Defer
        );
        assert_eq!(
            survives_complete_load(&stored, &loaded, None),
            Survival::Drop
        );
        stored.archived = true;
        assert_eq!(
            survives_complete_load(&stored, &loaded, None),
            Survival::Keep
        );

        let seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        assert_eq!(
            survives_archived_scan(&stored, &seen, Some(fixtures::PEER)),
            Survival::Defer
        );
        assert_eq!(survives_archived_scan(&stored, &seen, None), Survival::Drop);
    }

    #[test]
    fn hierarchical_group_rows_nest_collapse_and_expand_on_search() {
        let mut community = fixtures::chat("120363000000000010@g.us", 0);
        community.name = "Dev Community".into();
        community.group_hierarchy = Some(GroupHierarchy::Community);

        let mut sub = fixtures::chat("120363000000000011@g.us", 1);
        sub.name = "Announcements".into();
        sub.group_hierarchy = Some(GroupHierarchy::Subgroup {
            parent_jid: community.jid.clone(),
            kind: SubgroupKind::Announcement,
        });

        let rows = vec![
            ChatRow::new(&community, None, None, false),
            ChatRow::new(&sub, None, None, false),
        ];

        // Expanded by default.
        let expanded = hierarchical_group_rows(&rows, "", &Default::default());
        assert_eq!(expanded.len(), 2);
        assert!(expanded[0].community_toggle_visible);
        assert!(expanded[0].community_expanded);
        assert_eq!(expanded[1].tree_depth, 1);

        // Collapsed hides subgroup but exposes toggle and resolves selection to parent.
        let collapsed_set = std::collections::HashSet::from([community.jid.clone()]);
        let collapsed = hierarchical_group_rows(&rows, "", &collapsed_set);
        assert_eq!(collapsed.len(), 1);
        assert!(!collapsed[0].community_expanded);
        assert_eq!(
            selected_community_toggle(&collapsed, &community.jid).as_deref(),
            Some(community.jid.as_str())
        );
        assert_eq!(
            visible_chat_list_selection(&collapsed, &sub).as_deref(),
            Some(community.jid.as_str())
        );

        // Search matching child expands parent with hierarchy_context = true (query is pre-lowercased by Search).
        let searched = hierarchical_group_rows(&rows, "announce", &collapsed_set);
        assert_eq!(searched.len(), 2);
        assert!(searched[0].hierarchy_context);
        assert_eq!(searched[1].jid, sub.jid);
    }

    #[gpui::test]
    fn app_chat_list_filtering_and_community_toggle_update_cache(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(|cx| {
                let mut app = WhatsAppApp::new(cx);
                let mut direct = fixtures::chat(fixtures::PEER, 2);
                direct.last_message_time = Some(fixtures::at(20));

                let mut comm = fixtures::chat("120363000000000010@g.us", 0);
                comm.name = "Hub".into();
                comm.group_hierarchy = Some(GroupHierarchy::Community);
                comm.last_message_time = Some(fixtures::at(30));

                let mut sub = fixtures::chat("120363000000000011@g.us", 1);
                sub.name = "General".into();
                sub.group_hierarchy = Some(GroupHierarchy::Subgroup {
                    parent_jid: comm.jid.clone(),
                    kind: SubgroupKind::General,
                });
                sub.last_message_time = Some(fixtures::at(10));

                let mut archived = fixtures::chat("559900000009@s.whatsapp.net", 4);
                archived.archived = true;

                app.install_chats(vec![direct, comm, sub, archived], &Default::default(), cx);
                app
            })
        });

        app.update(cx, |app, cx| {
            assert_eq!(app.unread_chat_count(), 2);
            assert_eq!(app.get_chat_list_cache(cx).rows.len(), 2);

            app.set_chat_filter(ChatFilter::Archived, cx);
            assert_eq!(app.get_chat_list_cache(cx).rows.len(), 1);

            // The Archived destination shows archived rows (it used to be
            // emptied by the non-Chats `!archived` rule) and its badge
            // counts archived unread, which no other destination claims.
            app.destination = Destination::Archived;
            app.invalidate_chat_cache();
            let rows = app.get_chat_list_cache(cx).rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].jid, "559900000009@s.whatsapp.net");
            assert_eq!(app.unread_destination_count(Destination::Archived), 1);
            assert_eq!(app.unread_destination_count(Destination::Chats), 2);
            app.destination = Destination::Chats;
            app.invalidate_chat_cache();

            app.set_chat_filter(ChatFilter::All, cx);
            assert_eq!(app.unread_destination_count(Destination::Communities), 1);

            app.destination = Destination::Communities;
            app.invalidate_chat_cache();
            assert_eq!(app.get_chat_list_cache(cx).rows.len(), 2);
            app.toggle_community("120363000000000010@g.us", cx);
            assert_eq!(app.get_chat_list_cache(cx).rows.len(), 1);
        });
    }
}
