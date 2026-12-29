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
    Profile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkIssue {
    Retry,
    Unregistered,
    Failed,
}

/// Headless GPUI entity holding navigation state and rail indicators.
pub struct NavStore {
    active_page: NavPage,
    link_issues: std::collections::VecDeque<LinkIssue>,
    media_modal_open: bool,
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
        cx.notify();
    }

    pub fn clear_link_issue(&mut self, issue: LinkIssue, cx: &mut Context<Self>) {
        if issue == LinkIssue::Retry && self.link_issues.back() == Some(&issue) {
            self.link_issues.pop_back();
        } else if self.link_issues.front() == Some(&issue) {
            self.link_issues.pop_front();
        } else {
            return;
        }
        cx.notify();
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
        let changed = self.active_page != page || self.media_modal_open;
        self.active_page = page;
        self.media_modal_open = false;
        if changed {
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn open_media_modal(&mut self, cx: &mut Context<Self>) {
        if !self.media_modal_open {
            self.media_modal_open = true;
            cx.notify();
        }
    }

    pub fn toggle_media_modal(&mut self, cx: &mut Context<Self>) {
        self.media_modal_open = !self.media_modal_open;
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

        store.update(cx, |s, cx| {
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
