use std::{cell::RefCell, rc::Rc, sync::Arc};

use gpui::{
    App, FontWeight, Hsla, ImageSource, InteractiveElement as _, IntoElement, MouseButton,
    ObjectFit, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, svg,
};
use oxidezap_core::{AlbumContent, ChatMessage, DownloadableMedia, MediaType};

use super::bubble::format_media_duration;
use super::rich_text::render_rich_message_body;
use crate::session::MediaCache;
use crate::stores::TimelineStore;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{IconName, Spinner};

pub(super) fn parent(row: &ChatMessage) -> Option<&str> {
    row.album.as_ref()?.parent_album_id.as_deref()
}

pub(super) fn is_grouped(row: &ChatMessage) -> bool {
    parent(row).is_some() && (row.revoked || gallery_item(row))
}

pub(super) fn gallery_item(row: &ChatMessage) -> bool {
    !row.revoked
        && row.view_once.is_none()
        && row
            .media
            .as_ref()
            .is_some_and(|m| matches!(m.media_type, MediaType::Image | MediaType::Video))
}

pub(super) fn gallery<'a>(
    messages: &'a [Arc<ChatMessage>],
    active: &ChatMessage,
) -> Vec<&'a ChatMessage> {
    if !gallery_item(active) {
        return Vec::new();
    }
    let album = parent(active);
    messages
        .iter()
        .map(Arc::as_ref)
        .filter(|m| gallery_item(m) && album.is_none_or(|id| parent(m) == Some(id)))
        .collect()
}

pub(super) fn filmstrip_range(
    total: usize,
    index: usize,
    visible: usize,
) -> std::ops::Range<usize> {
    let count = visible.max(1).min(total);
    let start = index.saturating_sub(count / 2).min(total - count);
    start..start + count
}

#[derive(Debug, PartialEq, Eq)]
struct Layout {
    columns: &'static [usize],
    overflow: u64,
}

fn layout(header: &AlbumContent, received: usize) -> Layout {
    let expected = u64::from(header.expected_image_count) + u64::from(header.expected_video_count);
    let count = expected.max(received as u64);
    Layout {
        columns: match count {
            0 | 1 => &[1],
            2 => &[2],
            3 => &[1, 2],
            _ => &[2, 2],
        },
        overflow: count.saturating_sub(4),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ready,
    Remote,
    Downloading,
    Missing,
}

impl State {
    fn opens(self, selecting: bool) -> bool {
        !selecting && self != Self::Missing
    }
}

struct Tile {
    id: String,
    unread: Option<oxidezap_core::VisibleMessage>,
    image: Option<ImageSource>,
    state: State,
    video_label: Option<String>,
}

pub(super) struct Preview {
    layout: Layout,
    tiles: Vec<Tile>,
    captions: Vec<String>,
    visible_reads: Option<VisibleAlbumReads>,
}

/// Filled in prepaint with the tiles that actually intersect the scroll clip.
pub(super) type OpenTile = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub(super) type VisibleAlbumReads = Rc<RefCell<Vec<oxidezap_core::VisibleMessage>>>;

pub(super) fn thumbnail(
    row: &ChatMessage,
    tl: &TimelineStore,
    cache: Option<&dyn MediaCache>,
) -> Option<ImageSource> {
    if row.revoked || row.view_once.is_some() {
        return None;
    }
    let media = row.media.as_ref()?;
    if media.media_type == MediaType::Video {
        return tl
            .video_poster_for(&row.id)
            .or_else(|| tl.video_preview(row, |key| cache?.image_source(key)));
    }
    tl.downloaded_media_for(&row.id)
        .as_deref()
        .and_then(|bytes| crate::utils::decode_photo_buffer(bytes))
        .or_else(|| crate::utils::decode_photo_buffer(&media.data))
        .or_else(|| cache?.image_source(media.cache_key.as_deref()?))
        .or_else(|| cache?.image_source(media.preview_cache_key.as_deref()?))
}

pub(super) fn preview(
    header: &ChatMessage,
    children: &[&ChatMessage],
    tl: &TimelineStore,
    cache: Option<&dyn MediaCache>,
    recent: bool,
    downloads: &mut Vec<(String, DownloadableMedia)>,
) -> Option<Preview> {
    let album = header
        .album
        .as_ref()
        .filter(|a| !header.revoked && header.view_once.is_none() && a.parent_album_id.is_none())?;
    let captions = children
        .iter()
        .filter_map(|child| {
            child
                .media
                .as_ref()?
                .caption
                .as_deref()
                .filter(|c| !c.trim().is_empty())
                .or_else(|| (!child.content.trim().is_empty()).then_some(child.content.as_str()))
        })
        .map(str::to_owned)
        .collect();
    let tiles = children
        .iter()
        .take(4)
        .filter_map(|child| {
            let media = child.media.as_ref()?;
            let id = &child.id;
            let video = media.media_type == MediaType::Video;
            let downloaded = tl.downloaded_media_for(id);
            let image = thumbnail(child, tl, cache);
            let local = media.cache_key.is_some()
                || if video {
                    tl.video_sources(id, media).next().is_some()
                } else {
                    downloaded.is_some() || (!media.data_is_preview && !media.data.is_empty())
                };
            let state = if local {
                State::Ready
            } else if tl.is_downloading_media(id) || (video && tl.video_poster_pending(id)) {
                State::Downloading
            } else if media.downloadable.is_some()
                || (!video && media.preview_downloadable.is_some() && image.is_none())
            {
                State::Remote
            } else if image.is_some() && !video {
                State::Ready
            } else {
                State::Missing
            };
            // The viewer fetches video files through its bounded decoder path.
            // Only request their posters while showing the grid.
            if recent && downloaded.is_none() && tl.needs_media_download(id) {
                let download = if !video && !local && media.downloadable.is_some() {
                    media.downloadable.as_ref()
                } else if image.is_none() {
                    media.preview_downloadable.as_ref()
                } else {
                    None
                };
                if let Some(dl) = download {
                    downloads.push((id.clone(), dl.clone()));
                }
            }
            Some(Tile {
                id: id.clone(),
                unread: child
                    .is_unread_incoming()
                    .then(|| oxidezap_core::VisibleMessage {
                        id: id.clone(),
                        sender: child.sender.clone(),
                    }),
                image,
                state,
                video_label: video.then(|| {
                    media
                        .duration_secs
                        .or_else(|| media.downloadable.as_ref()?.duration_secs)
                        .map(format_media_duration)
                        .unwrap_or_else(|| crate::tr!(Video).to_string())
                }),
            })
        })
        .collect();
    Some(Preview {
        layout: layout(album, children.len()),
        tiles,
        captions,
        visible_reads: None,
    })
}

impl Preview {
    pub(super) fn watch_unread(&mut self, reads: &VisibleAlbumReads) -> bool {
        let unread = self.tiles.iter().any(|tile| tile.unread.is_some());
        if unread {
            self.visible_reads = Some(reads.clone());
        }
        unread
    }

    pub(super) fn render(
        self,
        max_width: Pixels,
        from_me: bool,
        color: Hsla,
        selecting: bool,
        open: &OpenTile,
        cx: &App,
    ) -> gpui::AnyElement {
        let metrics = cx.product().metrics;
        let width = (max_width - metrics.space_md() * 2.).min(metrics.media_max_size());
        let gap = metrics.space_xxs();
        let mut grid = div().w(width).flex().flex_col().gap(gap);
        let mut tiles = self.tiles.into_iter();
        let mut slot = 0;
        for &columns in self.layout.columns {
            let mut row = div()
                .flex()
                .w_full()
                .gap(gap)
                .h(if self.layout.columns == [1] {
                    width * 0.75
                } else {
                    (width - gap) * 0.5
                });
            for _ in 0..columns {
                slot += 1;
                let more = if slot == 4 { self.layout.overflow } else { 0 };
                row = row.child(render_tile(
                    tiles.next(),
                    slot,
                    more,
                    selecting,
                    self.visible_reads.as_ref(),
                    open,
                    cx,
                ));
            }
            grid = grid.child(row);
        }
        grid.children(self.captions.into_iter().map(|cap| {
            div()
                .pt(metrics.space_xs())
                .child(render_rich_message_body(&cap, from_me, color, cx))
        }))
        .into_any_element()
    }
}

fn render_tile(
    tile: Option<Tile>,
    slot: usize,
    more: u64,
    selecting: bool,
    visible_reads: Option<&VisibleAlbumReads>,
    open: &OpenTile,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let ink = theme.primary_foreground;
    let mut frame = div()
        .debug_selector(|| format!("album-slot-{slot}"))
        .relative()
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .rounded(theme.radius_sm)
        .overflow_hidden()
        .bg(theme.inset)
        .flex()
        .items_center()
        .justify_center();
    let mut tile = tile;
    if let Some(src) = tile.as_mut().and_then(|t| t.image.take()) {
        frame = frame.child(img(src).size_full().object_fit(ObjectFit::Cover));
    } else {
        frame = frame.child(
            div()
                .absolute()
                .inset_0()
                .bg(theme.muted_foreground.opacity(0.09))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(IconName::Image.path())
                        .size(metrics.icon_media_large())
                        .text_color(theme.muted_foreground.opacity(0.32)),
                ),
        );
    }
    if more > 0 {
        frame = frame.child(
            div()
                .absolute()
                .inset_0()
                .bg(theme.scrim)
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics.text_heading())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .child(format!("+{more}")),
        );
    }
    let Some(tile) = tile else {
        return frame.into_any_element();
    };
    if let Some((reads, key)) = visible_reads.cloned().zip(tile.unread) {
        frame = frame.child(
            gpui::canvas(
                move |bounds, window, _| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        let mut displayed = reads.borrow_mut();
                        if displayed.len() < oxidezap_core::MAX_VISIBLE_READ
                            && !displayed.contains(&key)
                        {
                            displayed.push(key.clone());
                        }
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0()
            .size_full(),
        );
    }
    if let Some(label) = tile.video_label {
        frame = frame.child(
            div()
                .absolute()
                .left(metrics.space_xs())
                .bottom(metrics.space_xs())
                .rounded_full()
                .bg(theme.scrim)
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .px(metrics.space_sm())
                .py(metrics.space_xxs())
                .child(
                    svg()
                        .path(IconName::Play.path())
                        .size(metrics.icon_micro())
                        .text_color(ink),
                )
                .text_color(ink)
                .text_size(metrics.text_micro())
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        );
    }
    if matches!(tile.state, State::Remote | State::Downloading) {
        let badge = if tile.state == State::Downloading {
            Spinner::new(SharedString::from(format!("album-spinner-{}", tile.id)))
                .size(metrics.icon())
                .color(ink)
                .into_any_element()
        } else {
            svg()
                .path(IconName::Download.path())
                .size(metrics.icon())
                .text_color(ink)
                .into_any_element()
        };
        frame = frame.child(
            div()
                .absolute()
                .right(metrics.space_xs())
                .top(metrics.space_xs())
                .size(metrics.avatar_inline())
                .rounded_full()
                .bg(theme.scrim)
                .flex()
                .items_center()
                .justify_center()
                .child(badge),
        );
    }
    if !tile.state.opens(selecting) {
        return frame.into_any_element();
    }
    let open = open.clone();
    frame
        .id(SharedString::from(format!("album-tile-{}", tile.id)))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, w, cx| open(tile.id.clone(), w, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::{ViewOnceContent, ViewOnceKind, fixtures};

    fn header(images: u32, videos: u32) -> AlbumContent {
        AlbumContent {
            expected_image_count: images,
            expected_video_count: videos,
            parent_album_id: None,
        }
    }

    fn child(id: &str, parent: &str, kind: MediaType) -> ChatMessage {
        let mut row = fixtures::message(id, fixtures::PEER, "");
        row.album = Some(AlbumContent {
            parent_album_id: Some(parent.into()),
            ..header(0, 0)
        });
        row.media = Some(fixtures::media(kind));
        row
    }

    #[gpui::test]
    fn album_read_tracking_only_records_tiles_in_the_scroll_clip(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, px, size};
        struct Fixture(VisibleAlbumReads);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let mut row = fixtures::message("album", fixtures::PEER, "");
                row.album = Some(header(5, 0));
                let children: Vec<_> = (0..5)
                    .map(|number| child(&number.to_string(), "album", MediaType::Image))
                    .collect();
                let children: Vec<_> = children.iter().collect();
                let mut view = preview(
                    &row,
                    &children,
                    &TimelineStore::new(),
                    None,
                    false,
                    &mut Vec::new(),
                )
                .unwrap();
                assert!(view.watch_unread(&self.0));
                let theme = cx.theme();
                let open: OpenTile = Rc::new(|_, _, _| {});
                div().size_full().overflow_hidden().child(view.render(
                    px(300.),
                    false,
                    theme.foreground,
                    false,
                    &open,
                    cx,
                ))
            }
        }
        cx.update(|cx| {
            crate::theme::init(cx);
            crate::platform::fonts(cx);
        });
        let reads = VisibleAlbumReads::default();
        cx.open_window(size(px(350.), px(110.)), |_, _| Fixture(reads.clone()));
        cx.run_until_parked();
        assert_eq!(
            reads
                .borrow()
                .iter()
                .map(|id| id.id.as_str())
                .collect::<Vec<_>>(),
            ["0", "1"]
        );
    }

    #[test]
    fn documents_outside_the_gallery_keep_their_own_bubble() {
        let doc = child("scan", "set", MediaType::Document);
        assert!(!gallery_item(&doc));
        assert!(!is_grouped(&doc));
        assert!(is_grouped(&child("photo", "set", MediaType::Image)));
    }

    #[test]
    fn layout_counts_missing_tiles_without_allocating_for_remote_counts() {
        assert_eq!(layout(&header(0, 0), 0).columns, [1]);
        assert_eq!(layout(&header(1, 0), 1).columns, [1]);
        assert_eq!(layout(&header(1, 1), 0).columns, [2]);
        assert_eq!(layout(&header(1, 2), 1).columns, [1, 2]);
        assert_eq!(layout(&header(1, 0), 4).columns, [2, 2]);
        assert_eq!(layout(&header(2, 3), 2).overflow, 1);
        assert_eq!(layout(&header(1, 1), 7).overflow, 3);
        assert_eq!(
            layout(&header(u32::MAX, u32::MAX), 0).overflow,
            8_589_934_586
        );
    }

    #[test]
    fn album_strip_keeps_the_active_tile_visible() {
        assert_eq!(filmstrip_range(0, 0, 0), 0..0);
        assert_eq!(filmstrip_range(3, 2, 8), 0..3);
        assert_eq!(filmstrip_range(100, 0, 5), 0..5);
        assert_eq!(filmstrip_range(100, 50, 5), 48..53);
        assert_eq!(filmstrip_range(100, 99, 5), 95..100);
    }

    #[test]
    fn album_navigation_skips_private_revoked_and_unrelated_media() {
        let mut once = child("private", "a", MediaType::Image);
        once.view_once = Some(ViewOnceContent {
            kind: ViewOnceKind::Image,
            available: true,
        });
        let mut revoked = child("deleted", "a", MediaType::Video);
        revoked.revoked = true;
        let mut plain = child("standalone", "a", MediaType::Image);
        plain.album = None;
        let messages = [
            child("one", "a", MediaType::Video),
            once,
            revoked,
            child("other", "b", MediaType::Image),
            plain,
            child("two", "a", MediaType::Image),
            child("three", "a", MediaType::Video),
            child("four", "a", MediaType::Image),
            child("five", "a", MediaType::Image),
        ]
        .map(Arc::new);
        let rows = gallery(&messages, &messages[5]);
        assert_eq!(
            rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["one", "two", "three", "four", "five"]
        );
        assert!(gallery(&messages, &messages[1]).is_empty());
        assert!(
            gallery(&messages, &messages[4])
                .iter()
                .all(|m| m.view_once.is_none() && !m.revoked)
        );
    }

    #[test]
    fn album_preview_limits_downloads_and_preserves_caption_and_video_badge() {
        let mut tl = TimelineStore::new();
        let mut row = fixtures::message("a", fixtures::PEER, "");
        row.album = Some(header(4, 1));
        let mut downloads = Vec::new();
        let empty = preview(&row, &[], &tl, None, true, &mut downloads).unwrap();
        assert_eq!(empty.layout.columns, [2, 2]);
        assert!(empty.tiles.is_empty());
        let mut children: Vec<_> = (0..5)
            .map(|i| {
                let kind = if i == 1 {
                    MediaType::Video
                } else {
                    MediaType::Image
                };
                let mut item = child(&i.to_string(), "a", kind);
                let media = item.media.as_mut().unwrap();
                let mut source = crate::stores::stickers::tests::sample_sticker("test", i).media;
                source.mime_type = (if i == 1 { "video/mp4" } else { "image/jpeg" }).into();
                source.download_type = if i == 1 {
                    wacore::download::MediaType::Video
                } else {
                    wacore::download::MediaType::Image
                };
                media.downloadable = Some(source);
                item
            })
            .collect();
        children[0].media.as_mut().unwrap().caption = Some("First tile".into());
        children[4].media.as_mut().unwrap().caption = Some("Last tile".into());
        let children = children.iter().collect::<Vec<_>>();
        let filled = preview(&row, &children, &tl, None, true, &mut downloads).unwrap();
        assert_eq!(filled.tiles.len(), 4);
        assert_eq!(filled.tiles[1].video_label.as_deref(), Some("0:12"));
        assert_eq!(filled.tiles[1].state, State::Remote);
        assert_eq!(filled.captions, ["First tile", "Last tile"]);
        assert_eq!(
            downloads
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["0", "2", "3"]
        );
        tl.mark_video_poster_requested("1");
        let pending = preview(&row, &children, &tl, None, false, &mut downloads).unwrap();
        assert_eq!(pending.tiles[1].state, State::Downloading);
        row.revoked = true;
        assert!(preview(&row, &children, &tl, None, true, &mut downloads).is_none());
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn album_skeletons_and_navigation_render_in_the_chat(cx: &mut gpui::TestAppContext) {
        use crate::components::chat_view::ChatView;
        use crate::stores;
        use gpui::{px, size};

        let mut row = fixtures::message("album", fixtures::PEER, "");
        row.album = Some(header(3, 0));
        row.forwarded_channel = Some(oxidezap_core::ForwardedChannel {
            newsletter_jid: "2@newsletter".into(),
            newsletter_name: Some("News".into()),
            server_message_id: None,
        });
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |chats, cx| {
                chats.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                chats.select_chat(Some(fixtures::PEER.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(fixtures::PEER, vec![row.clone()], cx);
            });
        });
        let window = cx.open_window(size(px(1050.), px(750.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let hero = visual.debug_bounds("album-slot-1").unwrap();
        let left = visual.debug_bounds("album-slot-2").unwrap();
        let right = visual.debug_bounds("album-slot-3").unwrap();
        assert!(hero.size.width > left.size.width && left.size.width > Pixels::ZERO);
        assert!(hero.origin.y < left.origin.y);
        assert_eq!(left.origin.y, right.origin.y);
        assert!(left.origin.x < right.origin.x);
        assert!(visual.debug_bounds("album-slot-4").is_none());
        assert!(visual.debug_bounds("view-channel").is_some());

        let photo = fixtures::image(stores::generate_qr_png("album").unwrap());
        let mut rows = vec![row];
        for id in ["one", "two", "three"] {
            let mut item = child(id, "album", MediaType::Image);
            item.media = Some(photo.clone());
            rows.push(item);
        }
        visual.update(|_, cx| {
            stores::timeline(cx)
                .update(cx, |tl, cx| tl.set_test_messages(fixtures::PEER, rows, cx));
        });
        for (id, prev, next) in [
            ("one", false, true),
            ("two", true, true),
            ("three", true, false),
        ] {
            window
                .update(&mut visual, |view, _, cx| {
                    view.open_media_viewer(id.into(), cx)
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("album-position").is_some());
            assert_eq!(visual.debug_bounds("album-previous").is_some(), prev);
            assert_eq!(visual.debug_bounds("album-next").is_some(), next);
        }
    }

    #[test]
    fn album_previews_open_the_child_and_selection_stays_on_the_parent() {
        for state in [State::Ready, State::Remote, State::Downloading] {
            assert!(state.opens(false));
            assert!(!state.opens(true));
        }
        assert!(!State::Missing.opens(false));
    }
}
