use super::*;
use crate::widgets::Spinner;

impl ChatView {
    pub(super) fn sticker_sound(
        &self,
        msg: &oxidezap_core::ChatMessage,
        view: &Entity<Self>,
        cx: &App,
    ) -> Option<gpui::AnyElement> {
        if msg.revoked
            || msg.view_once.is_some()
            || self.select_mode
            || msg.media.as_ref()?.sticker_audio.is_none()
        {
            return None;
        }
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let id = msg.id.clone();
        let active = self.looping_sticker && self.voice_msg_id.as_ref() == Some(&id);
        let loading =
            active && (self.voice_downloading_id.is_some() || self.audio_player.is_loading());
        let view = view.clone();
        let icon = if active {
            IconName::Volume
        } else {
            IconName::VolumeOff
        };
        Some(
            div()
                .id(SharedString::from(format!("sticker-sound-{id}")))
                .absolute()
                .top(metrics.space_xs())
                .right(metrics.space_xs())
                .size(metrics.avatar_inline())
                .rounded_full()
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .justify_center()
                .when(loading, |el| {
                    el.child(Spinner::new(format!("sticker-wait-{id}")).size(metrics.icon_small()))
                })
                .when(!loading, |el| {
                    el.child(
                        svg()
                            .path(icon.path())
                            .size(metrics.icon_small())
                            .text_color(theme.foreground),
                    )
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |v, cx| v.toggle_sticker_sound(id.clone(), cx));
                })
                .into_any_element(),
        )
    }

    fn toggle_sticker_sound(&mut self, id: String, cx: &mut Context<Self>) {
        if self.looping_sticker && self.voice_msg_id.as_ref() == Some(&id) {
            self.stop_voice_playback();
            cx.notify();
            return;
        }
        if self.media_viewer_msg_id.as_ref() != Some(&id) {
            self.close_media_viewer(cx);
        }
        self.play_message_audio(id, true, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn muting_a_pending_sticker_cancels_it_and_the_previous_voice(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            v.toggle_voice_message("note".into(), cx);
            let note = v.voice_load_seq;
            v.toggle_sticker_sound("one".into(), cx);
            assert_ne!(v.voice_load_seq, note);
            assert!(v.looping_sticker);
            assert_eq!(v.voice_downloading_id.as_deref(), Some("one"));
            let first = v.voice_load_seq;
            v.toggle_sticker_sound("two".into(), cx);
            assert_ne!(first, v.voice_load_seq);
            assert_eq!(v.voice_msg_id.as_deref(), Some("two"));
            v.toggle_sticker_sound("two".into(), cx);
            assert!(!v.looping_sticker);
            assert!(v.voice_msg_id.is_none());
            assert!(v.voice_downloading_id.is_none());
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v.voice_error.is_none());
            assert!(!v.audio_player.is_active());
        });
    }
}
