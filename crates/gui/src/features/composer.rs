//! Isolated input area component implementing `state::ComposerControl`.
//!
//! When the user types, only `InputAreaView` re-renders, NOT `WhatsAppApp` or `Body`.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyView, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _, Task,
    WeakEntity, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
    input::{Enter, InputEvent, Paste, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use wacore::time::Instant;

use super::emoji_picker::{EmojiPicked, EmojiPicker};
use crate::platform::picker::AttachmentCategory;
use crate::retained_image::RetainedImage;
use crate::state::{
    ComposerControl, ComposerFactory, InputAreaEvent, PickerItem, PickerRequest, PickerTab,
    ReplyDraft, WeakComposerControl, WhatsAppApp,
};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{ActionButton, ProductIcon, parts};

#[derive(Default)]
enum TypingState {
    #[default]
    Idle,
    Composing(Instant),
}

const TYPING_PAUSED_TIMEOUT: Duration = Duration::from_millis(2500);
const TYPING_MONITOR_INTERVAL: Duration = Duration::from_millis(500);

const COMPOSER_MIN_ROWS: usize = 1;
const COMPOSER_MAX_ROWS: usize = 5;

/// Isolated composer entity.
pub struct InputAreaView {
    input: Entity<TextareaState>,
    pub(super) emoji_picker: Entity<EmojiPicker>,
    pub(super) emoji_open: bool,
    language: crate::i18n::Language,
    pub(super) is_recording: bool,
    pub(super) editing: bool,
    pub(super) edit_pending: bool,
    pub(super) picker_tab: PickerTab,
    pub(super) picker_status: Option<String>,
    pub(super) picker_items: Vec<PickerItem>,
    recording_started_at: Option<Instant>,
    level: f32,
    reply: Option<ReplyDraft>,
    height: Option<Pixels>,
    touch_target: Option<Pixels>,
    typing_state: TypingState,
    #[allow(dead_code)]
    typing_monitor_task: Option<Task<()>>,
    can_record: bool,
}

impl EventEmitter<InputAreaEvent> for InputAreaView {}

impl ComposerControl for Entity<InputAreaView> {
    fn as_any_view(&self) -> AnyView {
        self.clone().into()
    }

    fn downgrade(&self) -> Box<dyn WeakComposerControl> {
        Box::new(Entity::downgrade(self))
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.read(cx).focus_handle(cx)
    }

    fn reset_typing(&self, cx: &mut App) {
        self.update(cx, |view, _| view.reset_typing());
    }

    fn swap_text(&self, new_text: &str, window: &mut Window, cx: &mut App) -> String {
        self.update(cx, |view, cx| view.swap_text(new_text, window, cx))
    }

    fn set_edit_state(&self, editing: bool, pending: bool, cx: &mut App) {
        self.update(cx, |view, cx| view.set_edit_state(editing, pending, cx));
    }

    fn set_reply(&self, reply: Option<ReplyDraft>, cx: &mut App) {
        self.update(cx, |view, cx| view.set_reply(reply, cx));
    }

    fn set_recording(&self, is_recording: bool, cx: &mut App) {
        self.update(cx, |view, cx| view.set_recording(is_recording, cx));
    }

    fn set_level(&self, level: f32, cx: &mut App) {
        self.update(cx, |view, cx| view.set_level(level, cx));
    }

    fn set_picker_items(&self, tab: PickerTab, items: Vec<PickerItem>, cx: &mut App) {
        self.update(cx, |view, cx| view.set_picker_items(tab, items, cx));
    }

    fn set_picker_status(&self, tab: PickerTab, status: Option<String>, cx: &mut App) {
        self.update(cx, |view, cx| view.set_picker_status(tab, status, cx));
    }

    fn has_picker_item(&self, request: &PickerRequest, cx: &App) -> bool {
        self.read(cx).has_picker_item(request)
    }

    fn drop_picker_item(&self, request: &PickerRequest, cx: &mut App) {
        self.update(cx, |view, cx| view.drop_picker_item(request, cx));
    }

    fn set_picker_preview(&self, request: &PickerRequest, preview: RetainedImage, cx: &mut App) {
        self.update(cx, |view, cx| view.set_picker_preview(request, preview, cx));
    }
}

impl WeakComposerControl for WeakEntity<InputAreaView> {
    fn upgrade(&self) -> Option<Rc<dyn ComposerControl>> {
        WeakEntity::upgrade(self).map(|entity| Rc::new(entity) as Rc<dyn ComposerControl>)
    }
}

/// Builds the factory that connects [`WhatsAppApp`] to [`InputAreaView`].
pub fn composer_factory() -> ComposerFactory {
    Rc::new(|window, cx| {
        let input_area = cx.new(|cx| InputAreaView::new(window, cx));
        let control: Rc<dyn ComposerControl> = Rc::new(input_area.clone());
        let event_control = Rc::clone(&control);
        cx.subscribe_in(
            &input_area,
            window,
            move |this, _, event: &InputAreaEvent, window, cx| {
                this.handle_composer_event(&event_control, event, window, cx);
            },
        )
        .detach();
        control
    })
}

/// Registers [`composer_factory`] globally with `state`.
pub fn register_composer_factory(cx: &mut App) {
    WhatsAppApp::register_composer_factory(cx, composer_factory());
}

impl InputAreaView {
    pub fn init_bindings(cx: &mut App) {
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-enter",
            Enter {
                secondary: false,
                shift: true,
            },
            Some("MessageComposer > Input"),
        )]);
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(COMPOSER_MIN_ROWS, COMPOSER_MAX_ROWS)
                .submit_on_enter(true)
                .placeholder(crate::tr!(TypeAMessage))
        });

        cx.subscribe_in(&input, window, Self::handle_input_event)
            .detach();
        let emoji_picker = cx.new(|cx| EmojiPicker::new(window, cx));
        cx.subscribe_in(
            &emoji_picker,
            window,
            |this, _, event: &EmojiPicked, window, cx| {
                this.insert_emoji(event.0, window, cx);
            },
        )
        .detach();

        Self {
            input,
            emoji_picker,
            emoji_open: false,
            language: crate::i18n::Language::current(),
            is_recording: false,
            editing: false,
            edit_pending: false,
            picker_tab: PickerTab::Emoji,
            picker_status: None,
            picker_items: Vec::new(),
            recording_started_at: None,
            level: 0.0,
            reply: None,
            height: None,
            touch_target: None,
            typing_state: TypingState::default(),
            typing_monitor_task: None,
            can_record: oxidezap_audio::can_record(),
        }
    }

    fn handle_input_event(
        &mut self,
        _input: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { shift: false, .. } => {
                self.submit_input(window, cx);
            }
            InputEvent::Change => {
                self.on_keystroke(cx);
            }
            _ => {}
        }
    }

    fn paste_image(&mut self, cx: &mut Context<Self>) {
        cx.emit(InputAreaEvent::PasteMedia);
    }

    fn on_keystroke(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();

        match self.typing_state {
            TypingState::Idle => {
                self.typing_state = TypingState::Composing(now);
                cx.emit(InputAreaEvent::StartedTyping);
                self.start_typing_monitor(cx);
            }
            TypingState::Composing(_) => {
                self.typing_state = TypingState::Composing(now);
            }
        }
    }

    fn start_typing_monitor(&mut self, cx: &mut Context<Self>) {
        self.typing_monitor_task = None;

        self.typing_monitor_task = Some(cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(TYPING_MONITOR_INTERVAL).await;

                let should_stop = entity
                    .update(cx, |view, cx| {
                        let TypingState::Composing(last_keystroke) = view.typing_state else {
                            return true;
                        };
                        if last_keystroke.elapsed() >= TYPING_PAUSED_TIMEOUT {
                            view.stop_typing_internal(cx);
                            return true;
                        }
                        false
                    })
                    .unwrap_or(true);

                if should_stop {
                    break;
                }
            }
        }));
    }

    fn stop_typing_internal(&mut self, cx: &mut Context<Self>) {
        if matches!(self.typing_state, TypingState::Composing(_)) {
            cx.emit(InputAreaEvent::StoppedTyping);
        }
        self.typing_state = TypingState::Idle;
        self.typing_monitor_task = None;
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    pub fn reset_typing(&mut self) {
        self.typing_state = TypingState::Idle;
        self.typing_monitor_task = None;
    }

    pub fn swap_text(
        &mut self,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        self.close_picker();
        let old = self.input.read(cx).text().to_string();
        self.input.update(cx, |state, cx| {
            state.set_value(crate::emoji::content(new_text), window, cx);
        });
        old
    }

    fn submit_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_pending {
            return;
        }
        let text = self.input.read(cx).text().to_string();
        if text.trim().is_empty() {
            return;
        }
        self.input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.stop_typing_internal(cx);
        self.close_picker();
        cx.emit(InputAreaEvent::SendMessage(text));
    }

    fn insert_emoji(&mut self, emoji: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_pending || self.is_recording {
            return;
        }
        self.input.update(cx, |state, cx| {
            state
                .replace_with_token(
                    gpui_component::input::InlineToken::new("emoji", emoji),
                    window,
                    cx,
                )
                .expect("picker choices are valid single emoji tokens");
            state.focus(window, cx);
        });
        self.close_picker();
        self.on_keystroke(cx);
        cx.notify();
    }

    fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if self.is_recording {
            cx.emit(InputAreaEvent::StopRecording);
        } else {
            cx.emit(InputAreaEvent::StartRecording);
        }
    }

    fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        self.recording_started_at = None;
        self.level = 0.0;
        cx.emit(InputAreaEvent::CancelRecording);
    }

    pub fn set_layout(&mut self, height: Pixels, touch_target: Pixels, cx: &mut Context<Self>) {
        if self.height != Some(height) || self.touch_target != Some(touch_target) {
            self.height = Some(height);
            self.touch_target = Some(touch_target);
            cx.notify();
        }
    }

    pub fn set_recording(&mut self, is_recording: bool, cx: &mut Context<Self>) {
        if self.is_recording == is_recording {
            return;
        }
        self.is_recording = is_recording;
        self.close_picker();
        self.recording_started_at = is_recording.then(Instant::now);
        if !is_recording {
            self.level = 0.0;
        }
        cx.notify();
    }

    pub fn set_level(&mut self, level: f32, cx: &mut Context<Self>) {
        self.level = level.clamp(0.0, 1.0);
        cx.notify();
    }

    pub fn set_edit_state(&mut self, editing: bool, pending: bool, cx: &mut Context<Self>) {
        self.editing = editing;
        self.edit_pending = pending;
        if pending {
            self.close_picker();
        }
        cx.notify();
    }

    pub fn set_reply(&mut self, reply: Option<ReplyDraft>, cx: &mut Context<Self>) {
        self.reply = reply;
        cx.notify();
    }

    fn clear_reply(&mut self, cx: &mut Context<Self>) {
        self.reply = None;
        cx.emit(InputAreaEvent::CancelReply);
        cx.notify();
    }

    fn recording_elapsed(&self) -> String {
        let secs = self
            .recording_started_at
            .map(|start| start.elapsed().as_secs())
            .unwrap_or(0);
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

impl gpui::Render for InputAreaView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::Language::current();
        if self.language != language {
            self.language = language;
            self.input.update(cx, |input, cx| {
                input.set_placeholder(crate::tr!(TypeAMessage), window, cx)
            });
        }
        let is_recording = self.is_recording;
        let entity = cx.entity().clone();
        let metrics = cx.product().metrics;
        let height = self.height.unwrap_or_else(|| metrics.composer_height());
        let control = self.touch_target.unwrap_or_else(|| metrics.icon_button());

        div()
            .min_h(height)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_center()
            .py(metrics.space_sm())
            .px(metrics.space_xl())
            .children(self.editing.then(|| {
                let entity = entity.clone();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .mb(metrics.space_xs())
                    .rounded(metrics.radius_md())
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child(if self.edit_pending {
                                crate::tr!(SavingEdit)
                            } else {
                                crate::tr!(EditingMessage)
                            }),
                    )
                    .child(
                        ActionButton::new("cancel-edit")
                            .ghost()
                            .small(true)
                            .label(crate::tr!(Cancel))
                            .disabled(self.edit_pending)
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |_, cx| cx.emit(InputAreaEvent::CancelEdit));
                            }),
                    )
            }))
            .children(
                self.reply
                    .clone()
                    .filter(|_| !self.editing)
                    .map(|reply| render_reply_bar(reply, entity.clone(), metrics, cx)),
            )
            .child(if is_recording {
                self.render_recording(control, metrics, cx)
                    .into_any_element()
            } else {
                self.render_composer(window, control, metrics, cx)
                    .into_any_element()
            })
    }
}

impl InputAreaView {
    fn render_composer(
        &self,
        window: &Window,
        control: Pixels,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let entity = cx.entity().clone();
        let record_entity = entity.clone();
        let attach_entity = entity.clone();
        let is_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let has_text = self
            .input
            .read(cx)
            .text()
            .chars()
            .any(|c| !c.is_whitespace());

        div()
            .key_context("MessageComposer")
            .on_action(|action: &Enter, _, cx| {
                if !action.shift {
                    cx.stop_propagation();
                }
            })
            .w_full()
            .min_h(metrics.touch_target())
            .flex()
            .items_center()
            .gap(metrics.space_xs())
            .rounded_full()
            .bg(cx.theme().sidebar)
            .shadow_md()
            .border_1()
            .border_color(if is_focused {
                cx.theme().primary
            } else {
                parts::border_subtle(cx)
            })
            .px(metrics.space_md())
            .py(metrics.space_xs())
            .child(
                parts::icon_button(
                    "attach",
                    Icon::new(ProductIcon::Paperclip),
                    crate::tr!(AttachAPhotoAVideoOrADocument),
                    control,
                )
                .rounded_full()
                .disabled(self.editing)
                .cursor_pointer()
                .debug_selector(|| "attach-trigger".into())
                .dropdown_menu(move |menu, _window, _cx| {
                    let photos_entity = attach_entity.clone();
                    let document_entity = attach_entity.clone();
                    menu.item(
                        PopupMenuItem::new(crate::tr!(Document))
                            .icon(Icon::from(ProductIcon::FileText))
                            .on_click(move |_, _window, cx| {
                                document_entity.update(cx, |_view, cx| {
                                    cx.emit(InputAreaEvent::AttachFiles(
                                        AttachmentCategory::Document,
                                    ));
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(crate::tr!(PhotosAndVideos))
                            .icon(Icon::from(ProductIcon::Image))
                            .on_click(move |_, _window, cx| {
                                photos_entity.update(cx, |_view, cx| {
                                    cx.emit(InputAreaEvent::AttachFiles(
                                        AttachmentCategory::PhotosVideos,
                                    ));
                                });
                            }),
                    )
                }),
            )
            .child(self.render_picker(control, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .px(metrics.space_xs())
                    .capture_action::<Paste>(
                        cx.listener(|view, _: &Paste, _window, cx| view.paste_image(cx)),
                    )
                    .child(
                        Textarea::new(&self.input)
                            .appearance(false)
                            .token(|token, window, cx| {
                                crate::emoji::picture(
                                    token.token().text(),
                                    token.line_height(),
                                    window,
                                    cx,
                                )
                                .when(token.is_selected(), |element| {
                                    element.bg(cx.theme().selection)
                                })
                            })
                            .readonly(self.edit_pending)
                            .w_full(),
                    ),
            )
            .child(if has_text || self.editing {
                Button::new("send")
                    .primary()
                    .rounded_full()
                    .icon(IconName::ArrowRight)
                    .tooltip(if self.editing {
                        crate::tr!(SaveEdit)
                    } else {
                        crate::tr!(Send)
                    })
                    .disabled(self.edit_pending || (self.editing && !has_text))
                    .w(control)
                    .h(control)
                    .when(!(self.edit_pending || (self.editing && !has_text)), |btn| {
                        btn.cursor_pointer()
                    })
                    .on_click(move |_, window, cx| {
                        entity.update(cx, |view, cx| view.submit_input(window, cx));
                    })
                    .into_any_element()
            } else {
                let can_record = self.can_record;
                Button::new("ptt")
                    .icon(ProductIcon::Mic)
                    .ghost()
                    .rounded_full()
                    .disabled(!can_record || self.editing)
                    .tooltip(if can_record {
                        crate::tr!(HoldToRecordAVoiceMessage)
                    } else {
                        crate::tr!(VoiceMessagesCannotBeRecordedInThisBrowser)
                    })
                    .w(control)
                    .h(control)
                    .when(can_record, |button| {
                        button.cursor_pointer().on_click(move |_, _window, cx| {
                            record_entity.update(cx, |view, cx| view.toggle_recording(cx));
                        })
                    })
                    .into_any_element()
            })
    }

    fn render_recording(
        &self,
        control: Pixels,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let entity = cx.entity().clone();
        let cancel_entity = entity.clone();

        div()
            .flex()
            .items_center()
            .gap(metrics.space_lg())
            .child(
                ActionButton::new("cancel-recording")
                    .ghost()
                    .icon(ProductIcon::Trash)
                    .tooltip(crate::tr!(DiscardRecording))
                    .size(control)
                    .on_click(move |_, _window, cx| {
                        cancel_entity.update(cx, |view, cx| view.cancel_recording(cx));
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .size(metrics.space_md())
                            .rounded_full()
                            .bg(cx.theme().danger),
                    )
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(metrics.text_meta())
                            .text_color(cx.theme().foreground)
                            .child(self.recording_elapsed()),
                    ),
            )
            .child(render_level(self.level, metrics, cx))
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(parts::subtle(cx))
                    .child(crate::tr!(Recording)),
            )
            .child(
                Button::new("send-recording")
                    .primary()
                    .rounded_full()
                    .icon(IconName::ArrowRight)
                    .tooltip(crate::tr!(SendVoiceMessage))
                    .w(control)
                    .h(control)
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        entity.update(cx, |view, cx| view.toggle_recording(cx));
                    }),
            )
    }
}

fn render_level(level: f32, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    const BARS: usize = 16;
    let full = metrics.waveform_height();
    let level = level.clamp(0.0, 1.0);

    div()
        .flex_1()
        .h(full)
        .flex()
        .items_center()
        .gap(metrics.waveform_bar_gap())
        .children((0..BARS).map(move |ix| {
            let position = (ix as f32 + 0.5) / BARS as f32;
            let envelope = 0.35 + 0.65 * (position * std::f32::consts::PI).sin();
            div()
                .w(metrics.waveform_bar_width())
                .h((full * envelope * level).max(metrics.bar_thin()))
                .rounded_full()
                .bg(cx.theme().primary)
        }))
}

fn render_reply_bar(
    reply: ReplyDraft,
    entity: Entity<InputAreaView>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let hue = cx.product().speaker(&reply.sender);
    let replying_to = crate::tr!(
        replying_to,
        reply.sender_label(crate::i18n::Language::current())
    );
    let summary = if reply.preview.is_empty() {
        reply
            .kind
            .map(|kind| crate::i18n::Language::current().quoted_kind(kind))
            .unwrap_or_default()
            .to_owned()
    } else {
        reply.preview
    };

    div()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .mb(metrics.space_xs())
        .rounded(metrics.radius_md())
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            div()
                .w(metrics.selection_bar_width())
                .h(metrics.avatar_inline())
                .rounded_full()
                .flex_shrink_0()
                .bg(hue),
        )
        .child(
            parts::detail_stack()
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hue)
                        .child(replying_to),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().muted_foreground)
                        .child(summary),
                ),
        )
        .child(
            ActionButton::new("cancel-reply")
                .ghost()
                .small(true)
                .icon(IconName::Close)
                .tooltip(crate::tr!(CancelReply))
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |view, cx| view.clear_reply(cx));
                }),
        )
}
