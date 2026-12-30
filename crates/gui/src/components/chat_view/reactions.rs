use std::sync::Arc;

use super::*;
use gpui::StyledImage as _;
use oxidezap_core::{ChatMessage, DownloadableMedia};

pub(super) enum ReactionPopup {
    Details(String, Point<Pixels>),
    Picker(String, Point<Pixels>),
}

enum StickerSource {
    Library(DownloadableMedia),
    Saved(Arc<Vec<u8>>),
    Reaction(String),
}

pub(super) fn picker_trigger(
    view: Entity<ChatView>,
    mid: String,
    anchor: Point<Pixels>,
) -> impl IntoElement + use<> {
    IconButton::new("sticker-react", IconName::Sticker)
        .circular()
        .on_click(move |_, cx| {
            view.update(cx, |v, cx| {
                v.dismiss_popovers(cx);
                v.picker_tab = PickerTab::Stickers;
                v.picker_search_input.update(cx, |i, cx| i.clear(cx));
                v.reaction_popup = Some(ReactionPopup::Picker(mid.clone(), anchor));
                super::sticker_pack_modal::select_tab(v.sticker_tab, cx);
                cx.notify();
            });
        })
}

impl ChatView {
    pub(super) fn reaction_overlay(
        &self,
        messages: &[Arc<ChatMessage>],
        jid: &str,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let popup = self.reaction_popup.as_ref()?;
        let (ReactionPopup::Details(mid, anchor) | ReactionPopup::Picker(mid, anchor)) = popup;
        let msg = messages.iter().find(|m| &m.id == mid && !m.revoked)?;
        let panel = match popup {
            ReactionPopup::Details(..) => reaction_details(msg, jid, window.viewport_size(), cx),
            ReactionPopup::Picker(..) => self.reaction_picker(mid, jid, window.viewport_size(), cx),
        };
        let view = cx.entity();
        let viewport = window.viewport_size();
        Some(
            div()
                .child(
                    deferred(
                        anchored()
                            .position(point(Pixels::ZERO, Pixels::ZERO))
                            .child(
                                div()
                                    .id("reaction-backdrop")
                                    .w(viewport.width)
                                    .h(viewport.height)
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        view.update(cx, |v, cx| v.dismiss_popovers(cx));
                                    }),
                            ),
                    )
                    .with_priority(23),
                )
                .child(
                    deferred(
                        anchored()
                            .position(*anchor)
                            .snap_to_window_with_margin(cx.product().metrics.space_md())
                            .child(
                                div()
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(crate::widgets::Motion::pop(
                                        SharedString::from(format!("reaction-panel-{mid}")),
                                        panel,
                                    )),
                            ),
                    )
                    .with_priority(24),
                )
                .into_any_element(),
        )
    }

    fn reaction_picker(
        &self,
        mid: &str,
        jid: &str,
        viewport: gpui::Size<Pixels>,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let tab = cx.entity();
        let cat = cx.entity();
        let library = cx.entity();
        let emoji = cx.entity();
        let target = (jid.to_owned(), mid.to_owned());
        let send = {
            let target = target.clone();
            let view = cx.entity();
            Rc::new(move |source, cx: &mut App| {
                view.update(cx, |v, cx| v.react_with_sticker(target.clone(), source, cx));
            })
        };
        let pack = send.clone();
        let callbacks = PickerCallbacks {
            reacting: true,
            on_select_tab: Rc::new(move |next, _, cx| {
                tab.update(cx, |v, cx| {
                    v.picker_tab = next;
                    cx.notify();
                });
            }),
            on_select_emoji_cat: Rc::new(move |next, _, cx| {
                cat.update(cx, |v, cx| {
                    v.emoji_category = next;
                    cx.notify();
                });
            }),
            on_select_sticker_tab: Rc::new(move |next, _, cx| {
                library.update(cx, |v, cx| {
                    v.sticker_tab = next;
                    super::sticker_pack_modal::select_tab(next, cx);
                    cx.notify();
                });
            }),
            on_insert_emoji: Rc::new(move |key, _, cx| {
                emoji.update(cx, |v, cx| {
                    v.dismiss_popovers(cx);
                    crate::hooks::send_reaction(target.0.clone(), target.1.clone(), key, cx);
                });
            }),
            on_send_sticker: Rc::new(move |item, _, cx| {
                send(StickerSource::Library(item.media), cx)
            }),
            on_send_pack_sticker: Rc::new(move |bytes, _, cx| {
                pack(StickerSource::Saved(bytes), cx)
            }),
            on_new_sticker: Rc::new(|_, _| {}),
        };
        render_picker_popover(
            self.picker_tab,
            self.emoji_category,
            self.sticker_tab,
            self.picker_search_input.clone(),
            &self.picker_scroll,
            callbacks,
            viewport,
            cx,
        )
        .into_any_element()
    }

    fn react_with_sticker(
        &mut self,
        (jid, mid): (String, String),
        source: StickerSource,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_popovers(cx);
        let Some(client) = stores::session(cx).read(cx).client_arc() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let bytes = match source {
                StickerSource::Reaction(data) => oxidezap_core::base64::decode(&data).map(Arc::new),
                StickerSource::Saved(bytes) => Some(bytes),
                StickerSource::Library(media) => {
                    let hash = media.content_hash().to_vec();
                    let cached = if hash.is_empty() {
                        None
                    } else {
                        crate::session::read_persistent_media_async(hash)
                            .await
                            .ok()
                            .flatten()
                            .map(Arc::new)
                            .filter(|b| valid_reaction(b))
                    };
                    if cached.is_some() {
                        cached
                    } else {
                        client
                            .download_downloadable_media(media)
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .filter(|b| valid_reaction(b))
                    }
                }
            };
            let Ok(Some(rx)) = this.update(cx, |v, cx| {
                if !stores::session(cx)
                    .read(cx)
                    .client_arc()
                    .is_some_and(|c| Arc::ptr_eq(&c, &client))
                {
                    return None;
                }
                let Some(data) = bytes.filter(|b| valid_reaction(b)) else {
                    v.show_copied_toast(crate::tr!(UnavailableStickerReaction).into(), cx);
                    return None;
                };
                Some(client.send_sticker_reaction(jid, mid, Arc::unwrap_or_clone(data)))
            }) else {
                return;
            };
            if !matches!(rx.await, Ok(Ok(()))) {
                let _ = this.update(cx, |v, cx| {
                    v.show_copied_toast(crate::tr!(StickerReactionFailed).into(), cx)
                });
            }
        })
        .detach();
    }
}

fn valid_reaction(bytes: &[u8]) -> bool {
    bytes.len() <= 1024 * 1024 && matches!(image::guess_format(bytes), Ok(image::ImageFormat::WebP))
}

fn history_image(
    key: &str,
    sticker: &oxidezap_core::ReactionSticker,
    cx: &App,
) -> Option<gpui::ImageSource> {
    stores::timeline(cx)
        .read(cx)
        .downloaded_media_for(key)
        .and_then(|bytes| crate::utils::decode_photo_buffer(&bytes))
        .or_else(|| {
            sticker
                .thumbnail
                .as_deref()
                .and_then(crate::utils::reaction_image)
                .map(|(_, source)| source)
        })
}

pub(super) fn history_glyph(
    key: &str,
    message: Arc<ChatMessage>,
    id: String,
    cx: &App,
) -> gpui::AnyElement {
    let size = cx.product().metrics.avatar_header();
    let key = key.to_owned();

    // A history page can contain hundreds of stickers. Only visible glyphs
    // should compete for a slot in the shared sequential download queue.
    gpui::canvas(
        move |bounds, window, cx| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return None;
            }
            let sticker = message.reaction_stickers.get(&key)?;
            if stores::timeline(cx).read(cx).needs_media_download(&key)
                && stores::session(cx).read(cx).client_arc().is_some()
            {
                crate::hooks::ensure_message_media_downloaded(
                    key.clone(),
                    sticker.download.clone(),
                    cx,
                );
            }
            let mut glyph = if let Some(source) = history_image(&key, sticker, cx) {
                gpui::img(source)
                    .id(SharedString::from(format!("{id}-{key}")))
                    .size(size)
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element()
            } else {
                svg()
                    .path(IconName::Sticker.path())
                    .size(size)
                    .text_color(cx.theme().foreground)
                    .into_any_element()
            };
            glyph.prepaint_as_root(
                bounds.origin,
                bounds.size.map(gpui::AvailableSpace::Definite),
                window,
                cx,
            );
            Some(glyph)
        },
        |_, glyph, window, cx| {
            if let Some(mut glyph) = glyph {
                glyph.paint(window, cx);
            }
        },
    )
    .size(size)
    .flex_shrink_0()
    .into_any_element()
}

fn reaction_details(
    msg: &Arc<ChatMessage>,
    jid: &str,
    viewport: gpui::Size<Pixels>,
    cx: &Context<ChatView>,
) -> gpui::AnyElement {
    let metrics = cx.product().metrics;
    let theme = cx.theme();
    let session = stores::session(cx);
    let account = session.read(cx).account();
    let pn = account.and_then(|a| a.jid.as_deref());
    let lid = account.and_then(|a| a.lid.as_deref());
    let mut rows = Vec::new();
    let message = msg.clone();
    for (key, senders) in &msg.reactions {
        let key: Rc<str> = Rc::from(key.as_str());
        for sender in senders {
            let own = stores::timeline::own_reactor(sender, account);
            let name = if own {
                crate::tr!(You).to_owned()
            } else {
                stores::chats(cx)
                    .read(cx)
                    .sender_display_name(sender, None, false, pn, lid)
                    .0
            };
            rows.push((!own, name, sender.clone(), key.clone()));
        }
    }
    rows.sort_unstable();
    let target = (jid.to_owned(), msg.id.clone());
    let view = cx.entity();
    let height = metrics.avatar_header() + metrics.space_md();
    div()
        .w(stores::LayoutMode::clamp_extent(
            metrics.sidebar_width(),
            viewport.width,
            metrics,
        ))
        .rounded(theme.radius_lg)
        .bg(theme.elevated)
        .border_1()
        .border_color(theme.border)
        .p(metrics.space_sm())
        .flex()
        .flex_col()
        .gap(metrics.space_sm())
        .child(
            div()
                .px(metrics.space_sm())
                .text_color(theme.foreground)
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{} ({})", crate::tr!(Reactions), rows.len())),
        )
        .child(
            gpui::uniform_list("reaction-rows", rows.len(), move |range, _, cx| {
                range
                    .map(|index| {
                        let (peer, name, sender, key) = &rows[index];
                        let own = !*peer;
                        let source = if own {
                            let store = stores::session(cx);
                            let account = store.read(cx);
                            account.account_avatar_source().or_else(|| {
                                crate::hooks::resolve_avatar_image(account.account_avatar_key(), cx)
                            })
                        } else {
                            let avatar = stores::chats(cx).read(cx).avatar_key_for_sender(sender);
                            crate::hooks::resolve_avatar_image(avatar.as_deref(), cx)
                        };
                        let target = target.clone();
                        let sticker = message.reaction_stickers.get(key.as_ref());
                        let glyph = bubble::render_reaction_glyph(
                            key,
                            &message,
                            format!("detail-{}-{sender}", target.1),
                            metrics.text_body(),
                            cx,
                        );
                        let view = view.clone();
                        let download = sticker.map(|s| s.download.clone());
                        let key = key.clone();
                        let theme = cx.theme();
                        div()
                            .id(SharedString::from(format!("reactor-{sender}")))
                            .w_full()
                            .h(height)
                            .px(metrics.space_sm())
                            .flex()
                            .items_center()
                            .gap(metrics.space_sm())
                            .rounded(theme.radius_sm)
                            .when(own || key.as_ref() != "[sticker]", |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |v, cx| {
                                            if !own && let Some(media) = &download {
                                                v.react_with_sticker(
                                                    target.clone(),
                                                    StickerSource::Library(media.clone()),
                                                    cx,
                                                );
                                            } else if !own
                                                && let Some(data) = key.strip_prefix("webp:")
                                            {
                                                v.react_with_sticker(
                                                    target.clone(),
                                                    StickerSource::Reaction(data.to_owned()),
                                                    cx,
                                                );
                                            } else {
                                                v.dismiss_popovers(cx);
                                                crate::hooks::send_reaction(
                                                    target.0.clone(),
                                                    target.1.clone(),
                                                    if own {
                                                        String::new()
                                                    } else {
                                                        key.to_string()
                                                    },
                                                    cx,
                                                );
                                            }
                                        });
                                    })
                            })
                            .child(Avatar::from_name(name).small().photo(source))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .truncate()
                                    .text_size(metrics.text_body())
                                    .text_color(theme.foreground)
                                    .child(name.clone()),
                            )
                            .child(glyph)
                    })
                    .collect()
            })
            .w_full()
            .h(stores::LayoutMode::clamp_extent(
                height
                    * (msg
                        .reactions
                        .values()
                        .map(Vec::len)
                        .sum::<usize>()
                        .clamp(1, 6) as f32),
                viewport.height,
                metrics,
            )),
        )
        .into_any_element()
}

#[cfg(test)]
mod historical_tests {
    use super::*;

    #[gpui::test]
    fn downloaded_history_reaction_renders_the_animated_sticker(cx: &mut gpui::TestAppContext) {
        let bytes = Arc::new(crate::utils::animated_webp_tests::animation(4));
        crate::utils::predecode_photo_buffer_sync(&bytes);
        let sticker = oxidezap_core::ReactionSticker {
            download: crate::stores::stickers::tests::sample_sticker("history", 5).media,
            thumbnail: None,
        };
        let key = "sticker:history";
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
            assert!(history_image(key, &sticker, cx).is_none());
            stores::timeline(cx).update(cx, |tl,cx| tl.apply_media_downloaded(key.into(), bytes.clone(),cx));
            assert!(matches!(history_image(key, &sticker, cx),Some(gpui::ImageSource::Render(image)) if image.frame_count()==4));
        });
    }
}
