//! Headless navigation bar state: active full page, Media modal visibility,
//! and live notification badge/dot indicators.

use gpui::Context;

/// Full-page destinations driven by the fixed left navigation bar.
///
/// `Media` is intentionally NOT in this enum because it opens as a modal
/// overlay above the active full page rather than replacing it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NavPage {
    #[default]
    Chats,
    Calls,
    Status,
    Channels,
    Communities,
    Archived,
    Settings,
    Profile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkIssue {
    Retry,
    Unregistered,
    Failed,
}

#[derive(Clone, Copy)]
pub struct StatusOpened;

impl gpui::EventEmitter<StatusOpened> for NavStore {}

/// Headless GPUI entity holding navigation state and rail indicators.
pub struct NavStore {
    active_page: NavPage,
    link_issues: std::collections::VecDeque<LinkIssue>,
    media_modal_open: bool,
    phone_more_open: bool,
    viewer_open: bool,
    missed_calls_count: u32,
    has_unseen_status: bool,
    has_unseen_channels: bool,
}

impl NavStore {
    pub fn new() -> Self {
        Self {
            active_page: NavPage::Chats,
            link_issues: Default::default(),
            media_modal_open: false,
            phone_more_open: false,
            viewer_open: false,
            missed_calls_count: 0,
            has_unseen_status: false,
            has_unseen_channels: false,
        }
    }

    pub fn link_issue(&self) -> Option<LinkIssue> {
        self.link_issues.front().copied()
    }

    pub fn report_link_issue(&mut self, issue: LinkIssue, cx: &mut Context<Self>) {
        let previous = self.link_issue();
        // Retry represents the whole deferred queue. Each permanent failure
        // consumes a distinct link and must be dismissed individually.
        if self.link_issues.back() == Some(&LinkIssue::Retry) {
            if issue == LinkIssue::Retry {
                return;
            }
            self.link_issues.insert(self.link_issues.len() - 1, issue);
        } else {
            self.link_issues.push_back(issue);
        }
        if self.link_issue() != previous {
            cx.notify();
        }
    }

    pub fn clear_link_issue(&mut self, issue: LinkIssue, cx: &mut Context<Self>) {
        let previous = self.link_issue();
        if issue == LinkIssue::Retry && self.link_issues.back() == Some(&issue) {
            self.link_issues.pop_back();
        } else if self.link_issues.front() == Some(&issue) {
            self.link_issues.pop_front();
        } else {
            return;
        }
        if self.link_issue() != previous {
            cx.notify();
        }
    }

    pub fn active_page(&self) -> NavPage {
        self.active_page
    }

    pub fn viewer_open(&self) -> bool {
        self.viewer_open
    }

    pub fn set_viewer_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.viewer_open != open {
            self.viewer_open = open;
            cx.notify();
        }
    }

    pub fn is_media_modal_open(&self) -> bool {
        self.media_modal_open
    }

    /// Whether the phone bottom bar's More sheet is up. It lives here, next
    /// to the destinations it offers, so choosing one closes it in the same
    /// update that navigates — the sheet can never outlive its destination.
    pub fn is_phone_more_open(&self) -> bool {
        self.phone_more_open
    }

    pub fn toggle_phone_more(&mut self, cx: &mut Context<Self>) {
        self.phone_more_open = !self.phone_more_open;
        cx.notify();
    }

    pub fn close_phone_more(&mut self, cx: &mut Context<Self>) {
        if self.phone_more_open {
            self.phone_more_open = false;
            cx.notify();
        }
    }

    pub fn missed_calls_count(&self) -> u32 {
        self.missed_calls_count
    }

    pub fn has_unseen_status(&self) -> bool {
        self.has_unseen_status
    }

    pub fn has_unseen_channels(&self) -> bool {
        self.has_unseen_channels
    }

    /// Navigate to a full page and close any open modal overlay.
    pub fn open_page(&mut self, page: NavPage, cx: &mut Context<Self>) {
        let entering = self.active_page != page;
        let changed = entering || self.media_modal_open || self.phone_more_open;
        self.active_page = page;
        self.media_modal_open = false;
        self.phone_more_open = false;
        if entering && page == NavPage::Status {
            cx.emit(StatusOpened);
        }
        if changed {
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn open_media_modal(&mut self, cx: &mut Context<Self>) {
        if !self.media_modal_open || self.phone_more_open {
            self.media_modal_open = true;
            self.phone_more_open = false;
            cx.notify();
        }
    }

    pub fn toggle_media_modal(&mut self, cx: &mut Context<Self>) {
        self.media_modal_open = !self.media_modal_open;
        self.phone_more_open = false;
        cx.notify();
    }

    pub fn close_media_modal(&mut self, cx: &mut Context<Self>) {
        if self.media_modal_open {
            self.media_modal_open = false;
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn set_missed_calls(&mut self, count: u32, cx: &mut Context<Self>) {
        if self.missed_calls_count != count {
            self.missed_calls_count = count;
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn set_status_activity(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.has_unseen_status != active {
            self.has_unseen_status = active;
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn set_channels_activity(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.has_unseen_channels != active {
            self.has_unseen_channels = active;
            cx.notify();
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.link_issues.clear();
        self.active_page = NavPage::Chats;
        self.viewer_open = false;
        self.media_modal_open = false;
        self.phone_more_open = false;
        self.missed_calls_count = 0;
        self.has_unseen_status = false;
        self.has_unseen_channels = false;
        cx.notify();
    }
}

impl Default for NavStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;

    #[gpui::test]
    fn status_loads_on_entry_and_not_on_other_navigation_updates(cx: &mut gpui::TestAppContext) {
        let nav = cx.new(|_| NavStore::new());
        let mut entries = cx.events::<StatusOpened, _>(&nav);
        nav.update(cx, |n, cx| n.open_page(NavPage::Status, cx));
        assert!(entries.try_recv().is_ok());
        nav.update(cx, |n, cx| {
            n.report_link_issue(LinkIssue::Failed, cx);
            n.report_link_issue(LinkIssue::Unregistered, cx);
            n.clear_link_issue(LinkIssue::Failed, cx);
            n.open_media_modal(cx);
            n.open_page(NavPage::Status, cx);
            n.set_missed_calls(1, cx);
        });
        assert!(entries.try_recv().is_err());
        nav.update(cx, |n, cx| n.open_page(NavPage::Chats, cx));
        nav.update(cx, |n, cx| n.open_page(NavPage::Status, cx));
        assert!(entries.try_recv().is_ok());
        assert!(entries.try_recv().is_err());
    }

    #[gpui::test]
    fn queued_failures_do_not_renotify_an_unchanged_banner(cx: &mut gpui::TestAppContext) {
        let nav = cx.new(|_| NavStore::new());
        nav.update(cx, |n, cx| {
            n.open_page(NavPage::Status, cx);
            n.report_link_issue(LinkIssue::Unregistered, cx);
        });
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            let count = count.clone();
            cx.observe(&nav, move |_, _| count.set(count.get() + 1))
                .detach();
        });
        nav.update(cx, |n, cx| n.report_link_issue(LinkIssue::Unregistered, cx));
        assert_eq!(count.get(), 0);
        nav.update(cx, |n, cx| n.clear_link_issue(LinkIssue::Unregistered, cx));
        assert_eq!(
            nav.read_with(cx, |n, _| n.link_issue()),
            Some(LinkIssue::Unregistered)
        );
        nav.update(cx, |n, cx| n.clear_link_issue(LinkIssue::Unregistered, cx));
        assert_eq!(count.get(), 1);
    }

    #[gpui::test]
    fn nav_store_switches_pages_and_toggles_media_modal(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| NavStore::new());

        store.read_with(cx, |s, _| {
            assert_eq!(s.active_page(), NavPage::Chats);
            assert!(!s.is_media_modal_open());
        });

        store.update(cx, |s, cx| {
            s.open_page(NavPage::Calls, cx);
            s.toggle_media_modal(cx);
        });
        store.read_with(cx, |s, _| {
            assert_eq!(s.active_page(), NavPage::Calls);
            assert!(s.is_media_modal_open());
        });

        store.update(cx, |s, cx| {
            s.close_media_modal(cx);
            assert_eq!(s.active_page(), NavPage::Calls);
            assert!(!s.is_media_modal_open());
        });

        store.update(cx, |s, cx| {
            s.open_media_modal(cx);
            s.open_page(NavPage::Archived, cx);
        });
        store.read_with(cx, |s, _| {
            assert_eq!(s.active_page(), NavPage::Archived);
            assert!(!s.is_media_modal_open());
        });

        // The More sheet never outlives the destination chosen from it.
        store.update(cx, |s, cx| s.toggle_phone_more(cx));
        store.read_with(cx, |s, _| assert!(s.is_phone_more_open()));
        store.update(cx, |s, cx| s.open_page(NavPage::Settings, cx));
        store.read_with(cx, |s, _| assert!(!s.is_phone_more_open()));
        store.update(cx, |s, cx| {
            s.toggle_phone_more(cx);
            s.toggle_media_modal(cx);
        });
        store.read_with(cx, |s, _| {
            assert!(!s.is_phone_more_open());
            assert!(s.is_media_modal_open());
        });
        store.update(cx, |s, cx| {
            s.toggle_phone_more(cx);
            s.close_phone_more(cx);
            s.set_missed_calls(120, cx);
            s.set_status_activity(true, cx);
            s.set_channels_activity(true, cx);
        });
        store.read_with(cx, |s, _| {
            assert_eq!(s.missed_calls_count(), 120);
            assert!(s.has_unseen_status());
            assert!(s.has_unseen_channels());
        });
    }
}
