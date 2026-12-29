//! Window-level commands: search, settings, and dismissing overlays.

use super::*;

/// Whether arriving at a video in the viewer should toggle it:
/// every state but already playing. A loading player needs the
/// toggle to re-register its pending start; a paused one to resume.
fn viewer_video_needs_toggle(state: Option<VideoPlayerState>) -> bool {
    !state.is_some_and(|state| state.is_playing())
}

impl WhatsAppApp {
    /// Move the open conversation by one viewport and let normal paging fetch
    /// older rows when the movement reaches the loaded history's start.
    pub fn page_chat_history(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(selected_chat) = self.selected_chat.as_deref() else {
            return;
        };
        if self.visible_chat.as_deref() != Some(selected_chat)
            || self.message_list.item_count() == 0
        {
            return;
        }
        let distance = crate::platform::keyboard::page_scroll_distance(window);
        self.message_list
            .scroll_by(if forward { distance } else { -distance });
        cx.notify();
    }

    /// Move focus to the conversation search field.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            self.app_state,
            AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. }
        ) {
            return;
        }
        self.close_settings(cx);
        if !self.destination.has_conversations() {
            self.set_destination(Destination::Chats, window, cx);
        }
        if self.mobile_panel.is_chat() {
            self.mobile_panel = MobilePanel::ChatList;
        }
        self.ensure_chat_search_input(window, cx);
        self.search
            .update(cx, |search, cx| search.focus_list_input(window, cx));
        cx.notify();
    }

    pub fn media_viewer<'a>(&self, cx: &'a App) -> Option<&'a MediaViewer> {
        self.viewer.read(cx).showing()
    }

    pub fn viewer_focus<'a>(&self, cx: &'a App) -> &'a FocusHandle {
        self.viewer.read(cx).focus()
    }

    /// The message the viewer is showing, resolved against the live
    /// chat, or the shared-item fallback it was opened with.
    pub fn media_viewer_message(&self, cx: &App) -> Option<ChatMessage> {
        let viewer = self.viewer.read(cx);
        let jid = viewer.jid()?.to_string();
        let id = viewer.current_id()?.to_string();
        if let Some(message) = self
            .find_chat(&jid)
            .and_then(|chat| chat.messages.iter().find(|message| message.id == id))
        {
            return Some(message.clone());
        }
        viewer.showing()?.fallback_message(&id).cloned()
    }

    /// Open a picture full screen.
    pub fn open_media_viewer(
        &mut self,
        message_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(jid) = self.selected_chat.clone() else {
            return;
        };
        self.open_media_viewer_in_chat(jid, message_id, window, cx);
    }

    /// Open a picture full screen for an explicit chat JID (used by the Media Hub modal).
    pub fn open_media_viewer_in_chat(
        &mut self,
        jid: String,
        message_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let messages: Vec<ChatMessage> = self
            .find_chat(&jid)
            .map(|chat| chat.messages.clone())
            .unwrap_or_default();
        // Older shared items the timeline never loaded walk with the
        // loaded pictures instead of refusing to open.
        let fallback: Vec<ChatMessage> = self
            .shared_media_page(&jid, MediaHubTab::Media)
            .map(|page| {
                page.items
                    .iter()
                    .filter_map(|item| self.shared_message(&jid, &item.message_id))
                    .collect()
            })
            .unwrap_or_default();
        let Some(viewer) =
            MediaViewer::open_with_fallback(jid.clone(), message_id, &messages, fallback)
        else {
            return;
        };
        self.stop_user_media();
        self.viewer.update(cx, |state, cx| state.open(viewer, cx));
        self.fetch_viewer_media(&jid, message_id, cx);
        let _ = window;
        cx.notify();
    }

    /// Start getting what the viewer is showing: the full photo
    /// behind a preview, or the video itself. Already-in-hand media
    /// and an already-playing video are left alone.
    fn fetch_viewer_media(&mut self, jid: &str, message_id: &str, cx: &mut Context<Self>) {
        let Some(media) = self
            .find_chat(jid)
            .and_then(|chat| chat.messages.iter().find(|m| m.id == message_id))
            .and_then(|message| message.media.clone())
            .or_else(|| {
                self.shared_message(jid, message_id)
                    .and_then(|message| message.media)
            })
        else {
            return;
        };
        let Some(downloadable) = media.downloadable.clone() else {
            return;
        };
        match media.media_type {
            oxidezap_core::MediaType::Image => {
                if (media.data.is_empty() || media.data_is_preview)
                    && !self.is_downloading(message_id)
                {
                    self.download_image(jid.to_string(), message_id.to_string(), downloadable, cx);
                }
            }
            oxidezap_core::MediaType::Video => {
                // Returning to a video re-arms it whatever state
                // leaving left it in: toggle resumes a paused
                // player and re-registers the pending start of a
                // loading one, whose completion otherwise finds
                // nobody waiting and stays paused.
                if viewer_video_needs_toggle(self.video_player_state(jid, message_id)) {
                    self.toggle_video(jid.to_string(), message_id.to_string(), downloadable, cx);
                }
            }
            _ => {}
        }
    }

    pub fn close_media_viewer(&mut self, cx: &mut Context<Self>) -> bool {
        self.stop_viewer_playback(cx);
        let closed = self.viewer.update(cx, |state, cx| state.close(cx));
        if closed {
            cx.notify();
        }
        closed
    }

    /// The viewer's video stops when the viewer leaves it, however
    /// it leaves: close, step, clear, or the chat going away.
    pub(super) fn stop_viewer_playback(&mut self, cx: &App) {
        let viewer = self.viewer.read(cx);
        if let (Some(jid), Some(id)) = (
            viewer.jid().map(str::to_string),
            viewer.current_id().map(str::to_string),
        ) {
            self.stop_playback_of(&jid, &id);
        }
    }

    /// Walk to the next picture in the conversation.
    pub fn step_media_viewer(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(jid) = self.viewer.read(cx).jid().map(str::to_string) else {
            return;
        };
        let leaving = self.viewer.read(cx).current_id().map(str::to_string);
        let messages = self.find_chat(&jid).map(|chat| chat.messages.as_slice());
        self.viewer
            .update(cx, |state, cx| state.step(forward, messages, cx));
        if let Some(id) = self.viewer.read(cx).current_id().map(str::to_string) {
            if leaving.as_deref() != Some(id.as_str())
                && let Some(leaving) = &leaving
            {
                self.stop_playback_of(&jid, leaving);
            }
            self.fetch_viewer_media(&jid, &id, cx);
        }
        cx.notify();
    }

    pub fn conversation_search<'a>(&self, cx: &'a App) -> Option<&'a ConversationSearch> {
        self.search.read(cx).conversation()
    }

    pub fn conversation_search_input<'a>(&self, cx: &'a App) -> Option<&'a Entity<InputState>> {
        self.search.read(cx).conversation_input()
    }

    /// Open — or close — the search over the conversation on screen.
    pub fn toggle_conversation_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_chat.is_none() {
            return;
        }
        // No `visible_chat` check: opening a chat from contact info sets
        // `selected_chat` before the direct chat has rendered, and the
        // search must still open over the conversation being opened.
        if self.search.read(cx).conversation().is_some() {
            self.close_conversation_search(cx);
            return;
        }
        let Some(jid) = self.selected_chat.clone() else {
            self.focus_search(window, cx);
            return;
        };
        let input = self
            .search
            .read(cx)
            .conversation_input()
            .is_none()
            .then(|| {
                use gpui_component::input::InputEvent;

                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(crate::tr!(SearchInThisConversation))
                });
                cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        let query = input.read(cx).value().to_string();
                        this.set_conversation_search(query, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_conversation_search(!shift, cx);
                    }
                    _ => {}
                })
                .detach();
                input
            });
        self.ensure_timeline_page(&jid, cx);
        self.search.update(cx, |search, cx| {
            search.open_conversation(jid, input, window, cx);
        });
        cx.notify();
    }

    pub fn close_conversation_search(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self
            .search
            .update(cx, |search, cx| search.close_conversation(cx));
        if closed {
            self.keyboard_owner = None;
            cx.notify();
        }
        closed
    }

    /// Re-run the query, and follow it to its match.
    pub fn set_conversation_search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(jid) = self.search.read(cx).conversation_jid().map(str::to_string) else {
            return;
        };
        let target = match self.find_chat(&jid) {
            Some(chat) => self.search.update(cx, |search, cx| {
                search.refresh_conversation(&query, &chat.messages, cx)
            }),
            None => None,
        };
        if let Some(target) = target {
            self.jump_to_message(&target, cx);
        }
        cx.notify();
    }

    /// Walk the matches. `forward` is down the timeline, the way reading goes.
    pub fn step_conversation_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(target) = self
            .search
            .update(cx, |search, cx| search.step_conversation(forward, cx))
        else {
            return;
        };
        self.jump_to_message(&target, cx);
        cx.notify();
    }

    pub fn toggle_search_calendar(&mut self, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.toggle_calendar(cx));
        cx.notify();
    }

    pub fn step_search_calendar_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.step_calendar_month(delta, cx));
        cx.notify();
    }

    pub fn select_search_date(&mut self, year: i32, month: u32, day: u32, cx: &mut Context<Self>) {
        let Some(jid) = self.search.read(cx).conversation_jid().map(str::to_string) else {
            return;
        };
        let messages = self
            .find_chat(&jid)
            .map(|c| c.messages.clone())
            .unwrap_or_default();
        self.search.update(cx, |search, cx| {
            search.select_date(year, month, day, &messages, cx)
        });
        cx.notify();
    }

    pub fn clear_search_date(&mut self, cx: &mut Context<Self>) {
        let Some(jid) = self.search.read(cx).conversation_jid().map(str::to_string) else {
            return;
        };
        let messages = self
            .find_chat(&jid)
            .map(|c| c.messages.clone())
            .unwrap_or_default();
        self.search
            .update(cx, |search, cx| search.clear_date(&messages, cx));
        cx.notify();
    }

    pub fn select_search_result(&mut self, message_id: String, cx: &mut Context<Self>) {
        self.close_conversation_search(cx);
        self.jump_to_message(&message_id, cx);
        cx.notify();
    }

    /// Empty the search field and restore the full list.
    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.clear_list_query(window, cx));
        self.invalidate_chat_cache();
        cx.notify();
    }

    /// Open Settings over the conversation view.
    pub fn open_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            self.app_state,
            AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. }
        ) {
            return;
        }
        self.cancel_hidden_media_autoplay();
        if self.showing_settings(cx) {
            return;
        }
        self.close_media_viewer(cx);
        let state = SettingsState::new(cx.product().settings());
        self.settings
            .update(cx, |settings, cx| settings.show(state, cx));
        self.refresh_storage_usage(cx);
        self.refresh_installed_plugins(cx);
        cx.notify();
    }

    /// Move to another pane, re-measuring what that pane is about.
    pub fn set_settings_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        let Some(section) = self
            .settings
            .update(cx, |settings, cx| settings.set_section(section, cx))
        else {
            return;
        };
        self.cancel_camera_preview(cx);
        self.settings
            .update(cx, |settings, _| settings.devices.cancel_prepared_call());
        if section == SettingsSection::AudioVideo {
            self.refresh_call_devices(cx);
        }
        if section == SettingsSection::Storage {
            self.refresh_storage_usage(cx);
        }
        if section == SettingsSection::Plugins {
            self.refresh_installed_plugins(cx);
        }
        cx.notify();
    }

    /// Close Settings, keeping whatever theme is currently installed.
    pub fn close_settings(&mut self, cx: &mut Context<Self>) -> bool {
        self.cancel_camera_preview(cx);
        let closed = self.settings.update(cx, |settings, cx| settings.close(cx));
        if closed {
            cx.notify();
        }
        closed
    }

    /// Escape: dismiss the topmost surface, one layer per press.
    pub fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.call_state(cx).waiting().is_some() {
            self.decline_waiting_call(cx);
            return;
        }
        if self.cancel_message_delete(cx) {
            return;
        }
        if self.cancel_paste_preview(cx) {
            return;
        }
        if self.close_media_viewer(cx) {
            return;
        }
        if self.showing_settings(cx) {
            self.close_settings(cx);
            return;
        }
        if self.forward_pick.is_some() {
            self.cancel_forward(cx);
            return;
        }
        if self.sticker_pack_info().is_some() {
            self.close_sticker_pack_info(cx);
            return;
        }
        if self.cancel_leave_group(cx) {
            return;
        }
        if self.close_starred_messages(cx) {
            return;
        }
        if self
            .group_info
            .as_ref()
            .is_some_and(|info| info.members_modal_open)
        {
            self.close_group_members_modal(cx);
            return;
        }
        if self.is_new_list_modal_open() {
            self.close_new_list_modal(cx);
            return;
        }
        if self.is_media_hub_open() {
            self.close_media_hub(cx);
            return;
        }
        if self.forward_selection.is_some() {
            self.cancel_selection(cx);
            return;
        }
        if self.close_conversation_search(cx) {
            return;
        }
        if self.is_searching(cx) {
            self.clear_search(window, cx);
            return;
        }
        if self.cancel_message_edit(window, cx) {
            return;
        }
        let composer_focused = self
            .input_area
            .as_ref()
            .is_some_and(|input| input.focus_handle(cx).is_focused(window));
        if self.keyboard_owner == Some(KeyboardOwner::Composer) || composer_focused {
            self.keyboard_intent = ChatOpen::ToPreview;
            self.keyboard_owner = Some(KeyboardOwner::Root);
            window.focus(&self.root_focus, cx);
            cx.notify();
            return;
        }
        // Info drawers are a layer of their own: Escape closes the drawer
        // before it navigates the mobile panel back to the list.
        if self.contact_info.is_some() {
            self.close_contact_info(cx);
            return;
        }
        if self.group_info.is_some() {
            self.close_group_info(cx);
            return;
        }
        if self.channel_info_open {
            self.close_channel_info(cx);
            return;
        }
        if self.mobile_panel.is_chat() {
            self.navigate_back(cx);
        }
    }

    /// Switch preset, taking its palette wholesale.
    pub fn set_theme_preset(
        &mut self,
        preset: crate::theme::Preset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings
            .update(cx, |settings, cx| settings.set_preset(preset, window, cx));
    }

    /// Switch brightness mode (`System`, `Light`, or `Dark`).
    #[allow(
        dead_code,
        reason = "called by M3b Appearance brightness mode selector"
    )]
    pub fn set_theme_mode(
        &mut self,
        mode: crate::theme::ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings
            .update(cx, |settings, cx| settings.set_mode(mode, window, cx));
    }

    pub fn set_language(
        &mut self,
        language: crate::i18n::Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.update(cx, |settings, cx| {
            settings.set_language(language, window, cx)
        });
        cx.notify();
    }

    pub fn set_theme_density(
        &mut self,
        density: crate::theme::metrics::Density,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings
            .update(cx, |settings, cx| settings.set_density(density, window, cx));
    }

    /// Nudge the base font, which scales the whole interface.
    pub fn step_font_size(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, cx| {
            settings.step_font_size(delta, window, cx)
        });
    }

    /// Put back the theme that was in force when Settings opened.
    pub fn revert_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings
            .update(cx, |settings, cx| settings.revert(window, cx));
    }

    /// Write the draft to `theme.json`.
    pub fn save_theme(&mut self, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, cx| settings.save(cx));
    }

    /// Re-read `theme.json` from disk, discarding the draft.
    pub fn reload_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings
            .update(cx, |settings, cx| settings.reload(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::viewer_video_needs_toggle;
    use crate::video::VideoPlayerState;

    #[test]
    fn returning_to_a_loading_or_paused_video_rearms_it() {
        for state in [
            None,
            Some(VideoPlayerState::Idle),
            Some(VideoPlayerState::Downloading),
            Some(VideoPlayerState::Decoding),
            Some(VideoPlayerState::Paused),
            Some(VideoPlayerState::Error),
        ] {
            assert!(viewer_video_needs_toggle(state), "{state:?}");
        }
        assert!(!viewer_video_needs_toggle(Some(VideoPlayerState::Playing)));
    }
}
