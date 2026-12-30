use std::sync::Arc;

use gpui::{ObjectFit, StyledImage as _, img};
use oxidezap_core::{
    StickerPackContent,
    sticker_pack::{self, SavedStickerPack},
};

use super::*;
use crate::stores::stickers::{LibraryState, PackGrid, PackPage};
use crate::widgets::Modal;

pub(super) type PackAction = Rc<dyn Fn(Arc<Vec<u8>>, &mut Window, &mut App)>;

fn subtitle(pack: &StickerPackContent) -> String {
    let count = format!("{} {}", pack.sticker_count, crate::tr!(Stickers));
    if pack.publisher.is_empty() {
        count
    } else {
        format!("{} · {count}", pack.publisher)
    }
}

pub(super) fn cover(
    pack: &StickerPackContent,
    id: &str,
    image: Option<ImageSource>,
    width: Pixels,
    foreground: gpui::Hsla,
    muted: gpui::Hsla,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let m = cx.product().metrics;
    let icon = match image {
        Some(src) => img(src)
            .id(SharedString::from(format!("pack-cover-{id}")))
            .size_full()
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => svg()
            .path(IconName::Sticker.path())
            .size(m.avatar_inline())
            .text_color(theme.primary)
            .into_any_element(),
    };
    div()
        .w(width.min(m.sticker_pack_card_width()))
        .flex()
        .flex_col()
        .gap(m.space_sm())
        .text_color(foreground)
        .text_size(m.text_body())
        .child(
            div()
                .flex()
                .items_center()
                .gap(m.space_md())
                .p(m.space_xs())
                .rounded(theme.radius_md)
                .bg(theme.inset.opacity(0.6))
                .child(
                    div()
                        .size(m.thumb_md())
                        .flex_shrink_0()
                        .rounded(theme.radius_sm)
                        .bg(theme.primary_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .gap(m.space_xxs())
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(pack.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(m.text_small())
                                .text_color(muted)
                                .child(subtitle(pack)),
                        ),
                ),
        )
        .when_some(pack.description.clone(), |el, text| {
            el.child(div().text_color(muted).child(text))
        })
        .when_some(
            pack.caption
                .clone()
                .filter(|c| Some(c) != pack.description.as_ref()),
            |el, text| el.child(text),
        )
}

pub(super) fn select_tab(tab: StickerTab, cx: &mut App) {
    stores::stickers(cx).update(cx, |s, cx| s.close_pack(cx));
    match tab {
        StickerTab::Saved => refresh_saved(cx),
        _ => crate::hooks::load_synced_stickers(tab == StickerTab::Favorites, cx),
    }
}

fn refresh_saved(cx: &mut App) {
    let store = stores::stickers(cx);
    let client = stores::session(cx).read(cx).client_arc();
    let ticket = store.update(cx, |s, cx| {
        s.list_ticket = s.list_ticket.wrapping_add(1);
        s.packs_state = if client.is_some() {
            LibraryState::Loading
        } else {
            LibraryState::Failed
        };
        cx.notify();
        s.list_ticket
    });
    let Some(client) = client else { return };
    let rx = client.saved_sticker_packs();
    cx.spawn(async move |cx| {
        let result = rx.await;
        store.update(cx, |s, cx| {
            if ticket != s.list_ticket {
                return;
            }
            if let Ok(Ok(packs)) = result {
                s.saved_packs = packs;
                s.packs_state = LibraryState::Ready;
            } else {
                s.packs_state = LibraryState::Failed;
            }
            cx.notify();
        });
    })
    .detach();
}

enum Source {
    Message(Box<StickerPackContent>),
    Saved(SavedStickerPack),
}

fn load(source: Source, cx: &mut App) {
    let store = stores::stickers(cx);
    let source = match source {
        Source::Message(meta) => {
            let saved = meta.archive.as_ref().and_then(|media| {
                store
                    .read(cx)
                    .saved_packs
                    .iter()
                    .find(|p| p.hash.as_slice() == media.file_sha256)
                    .cloned()
            });
            saved.map_or(Source::Message(meta), Source::Saved)
        }
        source => source,
    };
    let request = stores::session(cx)
        .read(cx)
        .client_arc()
        .and_then(|client| match &source {
            Source::Message(meta) => meta
                .archive
                .as_ref()
                .filter(|m| m.file_length <= sticker_pack::MAX_ARCHIVE_BYTES as u64)
                .map(|m| client.download_downloadable_media(m.clone())),
            Source::Saved(meta) => Some(client.saved_sticker_pack(meta.hash)),
        });
    let ticket = store.update(cx, |s, cx| {
        s.pack_ticket = s.pack_ticket.wrapping_add(1);
        s.pack_page = if request.is_some() {
            PackPage::Loading
        } else {
            PackPage::Failed
        };
        cx.notify();
        s.pack_ticket
    });
    let Some(rx) = request else { return };
    cx.spawn(async move |cx| {
        let result = rx.await;
        if !store.read_with(cx, |s, _| s.pack_ticket == ticket) {
            return;
        }
        let page = match result {
            Ok(Ok(zip)) => {
                cx.background_spawn(async move { extract(source, zip) })
                    .await
            }
            _ => None,
        };
        let count = page.as_ref().map_or(0, |p| p.items.len());
        store.update(cx, |s, cx| {
            if s.pack_ticket == ticket {
                s.pack_page = page.map_or(PackPage::Failed, PackPage::Ready);
                cx.notify();
            }
        });
        // All tiles share one decoded-image allowance. Decode one at a
        // time so closing the dialog cancels the rest of the work.
        for i in 0..count {
            let Some(bytes) = store.read_with(cx, |s, _| match &s.pack_page {
                PackPage::Ready(g) if s.pack_ticket == ticket => g.items.get(i).cloned(),
                _ => None,
            }) else {
                return;
            };
            let preview = cx
                .background_spawn(async move {
                    let frames = (oxidezap_core::DECODED_IMAGE_BUDGET_BYTES as usize
                        / (64 * 64 * 4 * count))
                        .min(48);
                    crate::utils::animated_webp(&bytes, 64, frames)
                        .or_else(|| crate::utils::sticker_preview(&bytes))
                })
                .await;
            store.update(cx, |s, cx| {
                if s.pack_ticket == ticket
                    && let PackPage::Ready(g) = &mut s.pack_page
                {
                    g.previews.push(preview);
                    cx.notify();
                }
            });
        }
    })
    .detach();
}

fn extract(source: Source, zip: Arc<Vec<u8>>) -> Option<PackGrid> {
    if zip.len() > sticker_pack::MAX_ARCHIVE_BYTES {
        return None;
    }
    let hash = sticker_pack::archive_hash(&zip);
    let (pack, keep) = match source {
        Source::Saved(pack) if pack.hash == hash => (pack, false),
        Source::Saved(_) => return None,
        Source::Message(pack) => {
            if let Some(media) = &pack.archive
                && !media.file_sha256.is_empty()
                && media.file_sha256 != hash
            {
                return None;
            }
            (
                SavedStickerPack {
                    hash,
                    name: pack.name,
                    tray_icon_file_name: pack.tray_icon_file_name,
                },
                true,
            )
        }
    };
    let items = sticker_pack::unpack(&zip, pack.tray_icon_file_name.as_deref())?;
    Some(PackGrid {
        pack,
        archive: keep.then_some(zip),
        items,
        previews: Vec::new(),
        preview: None,
        saving: false,
    })
}

fn grid(g: &PackGrid, action: PackAction, ticket: u64, cx: &App) -> gpui::AnyElement {
    let m = cx.product().metrics;
    let theme = cx.theme();
    let hover = theme.list_hover;
    let mut rows = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(m.space_xs());
    for start in (0..g.items.len()).step_by(4) {
        let mut row = div().w_full().flex_shrink_0().flex().gap(m.space_xs());
        for i in start..start + 4 {
            let cell = div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .h(m.avatar_call() + m.space_md())
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius_sm);
            let Some(bytes) = g.items.get(i).cloned() else {
                row = row.child(cell);
                continue;
            };
            let cell = cell
                .id(("pack-tile", i))
                .debug_selector(move || format!("pack-tile-{i}"));
            let cell = match g.previews.get(i) {
                Some(Some(image)) => {
                    let action = action.clone();
                    cell.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(move |_, w, cx| {
                            if stores::stickers(cx).read(cx).pack_ticket == ticket {
                                action(bytes.clone(), w, cx);
                            }
                        })
                        .child(
                            img(image.clone())
                                .id(SharedString::from(format!("pack-webp-{ticket}-{i}")))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        )
                }
                Some(None) => cell.child(crate::tr!(Unavailable)),
                None => cell.child(
                    svg()
                        .path(IconName::Sticker.path())
                        .size(m.icon_media())
                        .text_color(theme.muted_foreground),
                ),
            };
            row = row.child(cell);
        }
        rows = rows.child(row);
    }
    rows.into_any_element()
}

pub(super) fn saved_picker(action: PackAction, query: &str, cx: &App) -> gpui::AnyElement {
    let store = stores::stickers(cx);
    let s = store.read(cx);
    let m = cx.product().metrics;
    let mut body = div()
        .id("saved-packs")
        .overflow_y_scroll()
        .size_full()
        .flex()
        .flex_col()
        .gap(m.space_sm())
        .text_size(m.text_secondary());
    if !matches!(s.pack_page, PackPage::Closed) {
        body = body.child(
            Button::new("packs-back", crate::tr!(Back))
                .ghost()
                .on_click(|_, cx| {
                    stores::stickers(cx).update(cx, |s, cx| s.close_pack(cx));
                }),
        );
    }
    match &s.pack_page {
        PackPage::Loading => body.child(crate::tr!(Loading)),
        PackPage::Failed => body.child(crate::tr!(StickerPackUnavailable)),
        PackPage::Ready(g) => {
            body.child(g.pack.name.clone())
                .child(grid(g, action, s.pack_ticket, cx))
        }
        PackPage::Closed => {
            if s.packs_state == LibraryState::Loading {
                body = body.child(crate::tr!(Loading));
            } else if s.packs_state == LibraryState::Failed {
                body = body.child(
                    Button::new("packs-retry", crate::tr!(TryAgain))
                        .secondary()
                        .on_click(|_, cx| refresh_saved(cx)),
                );
            } else if s.saved_packs.is_empty() {
                body = body.child(crate::tr!(NoSavedPacks));
            }
            for (i, pack) in s.saved_packs.iter().enumerate() {
                if !pack.name.to_lowercase().contains(query) {
                    continue;
                }
                let pack = pack.clone();
                body = body.child(
                    div().flex_shrink_0().child(
                        Button::new(format!("saved-pack-{i}"), pack.name.clone())
                            .icon(IconName::Sticker)
                            .secondary()
                            .full_width()
                            .on_click(move |_, cx| load(Source::Saved(pack.clone()), cx)),
                    ),
                );
            }
            body
        }
    }
    .into_any_element()
}

pub(super) fn modal(
    view: Entity<ChatView>,
    jid: String,
    pack: &StickerPackContent,
    cx: &App,
) -> impl IntoElement + use<> {
    let close = view.clone();
    let store = stores::stickers(cx);
    let s = store.read(cx);
    let ticket = s.pack_ticket;
    let m = cx.product().metrics;
    let mut body = div().flex().flex_col().gap(m.space_md());
    match &s.pack_page {
        PackPage::Ready(g) => {
            if let Some(bytes) = g.preview.and_then(|i| g.items.get(i)).cloned() {
                let send = view.clone();
                body = body
                    .child(
                        div()
                            .w_full()
                            .h(m.touch_target() * 5.)
                            .flex()
                            .justify_center()
                            .when_some(crate::utils::decode_photo_buffer(&bytes), |d, src| {
                                d.child(
                                    img(src)
                                        .id(SharedString::from(format!(
                                            "pack-preview-{ticket}-{}",
                                            g.preview.unwrap_or_default()
                                        )))
                                        .size_full()
                                        .object_fit(ObjectFit::Contain),
                                )
                            }),
                    )
                    .child(
                        Button::new("pack-send", crate::tr!(Send))
                            .disabled(!stores::chats(cx).read(cx).can_post(&jid))
                            .primary()
                            .full_width()
                            .on_click(move |_, cx| {
                                if stores::stickers(cx).read(cx).pack_ticket == ticket {
                                    send.update(cx, |v, cx| {
                                        v.send_pack_sticker(jid.clone(), bytes.clone(), cx)
                                    });
                                }
                            }),
                    )
                    .child(
                        Button::new("pack-back", crate::tr!(Back))
                            .secondary()
                            .on_click(|_, cx| {
                                stores::stickers(cx).update(cx, |s, cx| {
                                    if let PackPage::Ready(g) = &mut s.pack_page {
                                        g.preview = None;
                                        cx.notify();
                                    }
                                });
                            }),
                    );
            } else {
                let saved =
                    g.archive.is_none() || s.saved_packs.iter().any(|p| p.hash == g.pack.hash);
                let label = if saved {
                    crate::tr!(StickerPackSaved)
                } else if g.saving {
                    crate::tr!(Loading)
                } else {
                    crate::tr!(SaveStickerPack)
                };
                let choose: PackAction = Rc::new(|bytes, _, cx| {
                    stores::stickers(cx).update(cx, |s, cx| {
                        if let PackPage::Ready(g) = &mut s.pack_page {
                            g.preview = g.items.iter().position(|b| Arc::ptr_eq(b, &bytes));
                            cx.notify();
                        }
                    });
                });
                body = body
                    .child(
                        Button::new("pack-save", label)
                            .primary()
                            .full_width()
                            .disabled(saved || g.saving)
                            .on_click(move |_, cx| {
                                view.update(cx, |v, cx| v.save_pack(ticket, cx))
                            }),
                    )
                    .child(grid(g, choose, ticket, cx));
            }
        }
        PackPage::Loading => body = body.child(crate::tr!(Loading)),
        _ => {
            let pack = pack.clone();
            body = body.child(crate::tr!(StickerPackUnavailable)).child(
                Button::new("pack-retry", crate::tr!(TryAgain))
                    .secondary()
                    .on_click(move |_, cx| load(Source::Message(Box::new(pack.clone())), cx)),
            );
        }
    }
    Modal::new("sticker-pack", pack.name.clone())
        .subtitle(subtitle(pack))
        .body(body)
        .on_close(move |_, cx| close.update(cx, |v, cx| v.dismiss_popovers(cx)))
}

impl ChatView {
    pub(super) fn open_pack(&mut self, mid: String, cx: &mut Context<Self>) {
        let Some(jid) = self.last_chat_jid.as_deref() else {
            return;
        };
        let Some(pack) = stores::timeline(cx)
            .read(cx)
            .sticker_pack(jid, &mid)
            .cloned()
        else {
            return;
        };
        self.dismiss_popovers(cx);
        self.sticker_pack_msg_id = Some(mid);
        refresh_saved(cx);
        load(Source::Message(Box::new(pack)), cx);
        cx.notify();
    }

    pub(super) fn send_pack_sticker(
        &mut self,
        jid: String,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        if !self.owns_composer(&jid, cx) || !stores::chats(cx).read(cx).can_post(&jid) {
            return;
        }
        let Some(client) = stores::session(cx).read(cx).client_arc() else {
            self.show_copied_toast(crate::tr!(PackStickerSendFailed).into(), cx);
            return;
        };
        let store = stores::stickers(cx);
        let generation = store.read(cx).generation();
        let rx = client.send_sticker_bytes(jid.clone(), bytes.as_ref().clone());
        self.dismiss_popovers(cx);
        cx.spawn(async move |view, cx| {
            if !matches!(rx.await, Ok(Ok(()))) {
                let _ = view.update(cx, |v, cx| {
                    if store.read(cx).generation() == generation
                        && v.last_chat_jid.as_ref() == Some(&jid)
                    {
                        v.show_copied_toast(crate::tr!(PackStickerSendFailed).into(), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn save_pack(&mut self, ticket: u64, cx: &mut Context<Self>) {
        let store = stores::stickers(cx);
        let Some(client) = stores::session(cx).read(cx).client_arc() else {
            self.show_copied_toast(crate::tr!(StickerPackSaveFailed).into(), cx);
            return;
        };
        let Some((pack, zip, generation)) = store.update(cx, |s, cx| {
            let generation = s.generation();
            let PackPage::Ready(g) = &mut s.pack_page else {
                return None;
            };
            if s.pack_ticket != ticket || g.saving {
                return None;
            }
            let bytes = g.archive.clone()?;
            g.saving = true;
            cx.notify();
            Some((g.pack.clone(), bytes, generation))
        }) else {
            return;
        };
        let rx = client.save_sticker_pack(pack.clone(), zip.as_ref().clone());
        cx.spawn(async move |view, cx| {
            let saved = matches!(rx.await, Ok(Ok(())));
            let current = store.update(cx, |s, cx| {
                if generation != s.generation() {
                    return false;
                }
                if saved {
                    s.list_ticket = s.list_ticket.wrapping_add(1);
                    s.packs_state = LibraryState::Ready;
                    s.saved_packs.retain(|p| p.hash != pack.hash);
                    s.saved_packs.insert(0, pack);
                }
                if s.pack_ticket == ticket
                    && let PackPage::Ready(g) = &mut s.pack_page
                {
                    g.saving = false;
                    if saved {
                        g.archive = None;
                    }
                }
                cx.notify();
                s.pack_ticket == ticket
            });
            if current && !saved {
                let _ = view.update(cx, |v, cx| {
                    v.show_copied_toast(crate::tr!(StickerPackSaveFailed).into(), cx)
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
#[cfg(debug_assertions)]
mod tests {
    use super::*;
    use gpui::{px, size};
    use oxidezap_core::fixtures;
    use wacore::sticker_pack::{StickerInput, create_sticker_pack_zip};

    fn image(index: u8) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 4, image::Rgba([index, 100, 200, 255]))
            .write_to(&mut bytes, image::ImageFormat::WebP)
            .unwrap();
        bytes.into_inner()
    }

    #[gpui::test]
    fn sticker_pack_grid_previews_a_tile_and_releases_it_on_close(cx: &mut gpui::TestAppContext) {
        let images: Vec<_> = (0..5).map(image).collect();
        let entries: Vec<_> = images.iter().map(|b| StickerInput::new(b)).collect();
        let zip = create_sticker_pack_zip("demo", &entries, &images[0]).unwrap();
        let metadata = StickerPackContent {
            name: "Paint".into(),
            publisher: "Example".into(),
            pack_id: "demo".into(),
            description: None,
            caption: None,
            tray_icon_file_name: Some(zip.tray_icon_file_name),
            thumbnail: None,
            archive: None,
            stickers: vec![],
            sticker_count: 5,
        };
        let archive = Arc::new(zip.zip_bytes);
        let mut page =
            extract(Source::Message(Box::new(metadata.clone())), archive.clone()).unwrap();
        assert_eq!(page.items.len(), 5);
        let mut wrong = page.pack.clone();
        wrong.hash[0] ^= 1;
        assert!(extract(Source::Saved(wrong), archive.clone()).is_none());
        let reloaded = extract(Source::Saved(page.pack.clone()), archive).unwrap();
        assert_eq!(page.items, reloaded.items);
        assert!(reloaded.archive.is_none());
        page.previews = page
            .items
            .iter()
            .map(|b| crate::utils::sticker_preview(b))
            .collect();
        assert!(page.previews.iter().all(Option::is_some));
        let mut msg = fixtures::message("pack", fixtures::PEER, "");
        msg.sticker_pack = Some(metadata);
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(fixtures::PEER, vec![msg], cx);
            });
        });
        let handle = cx.open_window(size(px(1050.), px(800.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        handle
            .update(&mut visual, |v, _, cx| {
                v.sticker_pack_msg_id = Some("pack".into());
                stores::stickers(cx).update(cx, |s, cx| {
                    s.pack_page = PackPage::Ready(page);
                    cx.notify();
                });
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        let one = visual.debug_bounds("pack-tile-0").unwrap();
        let four = visual.debug_bounds("pack-tile-3").unwrap();
        let five = visual.debug_bounds("pack-tile-4").unwrap();
        assert_eq!(one.origin.y, four.origin.y);
        assert!(one.origin.x < four.origin.x);
        assert!(one.origin.y < five.origin.y);
        visual.simulate_click(one.center(), Default::default());
        visual.run_until_parked();
        handle
            .update(&mut visual, |v, _, cx| {
                let store = stores::stickers(cx);
                let PackPage::Ready(g) = &store.read(cx).pack_page else {
                    panic!()
                };
                assert_eq!(g.preview, Some(0));
                let ticket = store.read(cx).pack_ticket;
                v.dismiss_popovers(cx);
                assert!(matches!(store.read(cx).pack_page, PackPage::Closed));
                assert_ne!(store.read(cx).pack_ticket, ticket);
            })
            .unwrap();
    }
}
