//! Headless favorite & recent sticker library store synced from WhatsApp app-state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::Context;
use indexmap::IndexMap;
use oxidezap_core::sticker_pack::SavedStickerPack;
use oxidezap_core::{
    ComposerMediaRequest, DownloadableMedia, MediaContent, PickerSticker, StickerSource,
};

const MAX_PREVIEWS: usize = 64;
const MAX_REQUESTS: usize = 4;

fn identity(media: &oxidezap_core::DownloadableMedia) -> &[u8] {
    if media.file_sha256.is_empty() {
        media.content_hash()
    } else {
        &media.file_sha256
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StickerKey {
    Plain([u8; 32]),
    Encrypted([u8; 32]),
}

fn keys(media: &DownloadableMedia) -> impl Iterator<Item = StickerKey> + use<> {
    [
        media
            .file_sha256
            .as_slice()
            .try_into()
            .ok()
            .map(StickerKey::Plain),
        media
            .file_enc_sha256
            .as_slice()
            .try_into()
            .ok()
            .map(StickerKey::Encrypted),
    ]
    .into_iter()
    .flatten()
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum LibraryState {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed,
}

struct LocalFavorite {
    primary: PickerSticker,
    fallbacks: Vec<StickerSource>,
}

#[derive(Default)]
pub enum PackPage {
    #[default]
    Closed,
    Loading,
    Failed,
    Ready(PackGrid),
}

pub struct PackGrid {
    pub pack: SavedStickerPack,
    pub archive: Option<Arc<Vec<u8>>>,
    pub items: Vec<Arc<Vec<u8>>>,
    pub previews: Vec<Option<Arc<gpui::RenderImage>>>,
    pub preview: Option<usize>,
    pub saving: bool,
}

impl Drop for PackGrid {
    fn drop(&mut self) {
        for image in self.previews.drain(..).flatten() {
            crate::utils::queue_gpu_drop(image);
        }
    }
}

/// Observable slice holding the account's favorite and recent stickers plus
/// bounded preview cache and optimistic favorite toggles.
pub struct StickersStore {
    pub saved_packs: Vec<SavedStickerPack>,
    pub packs_state: LibraryState,
    pub pack_page: PackPage,
    pub pack_ticket: u64,
    pub list_ticket: u64,

    // Local additions occupy the first slots. While a matching phone
    // favorite exists, its send ID takes precedence over the chat source.
    local_favorites: Vec<LocalFavorite>,
    favorites: Vec<PickerSticker>,
    recent: Vec<PickerSticker>,
    favorite_index: HashMap<StickerKey, usize>,
    removed: HashSet<StickerKey>,
    previews: IndexMap<Vec<u8>, Arc<gpui::RenderImage>>,
    requested_previews: HashSet<Vec<u8>>,
    failed_previews: HashSet<Vec<u8>>,
    generation: u64,
    favorites_state: LibraryState,
    recent_state: LibraryState,
}

impl StickersStore {
    pub fn new() -> Self {
        Self {
            saved_packs: Vec::new(),
            packs_state: LibraryState::Idle,
            pack_page: PackPage::Closed,
            pack_ticket: 0,
            list_ticket: 0,
            local_favorites: Vec::new(),
            favorites: Vec::new(),
            recent: Vec::new(),
            favorite_index: HashMap::new(),
            removed: HashSet::new(),
            previews: IndexMap::new(),
            generation: 0,
            failed_previews: HashSet::new(),
            requested_previews: HashSet::new(),
            favorites_state: LibraryState::Idle,
            recent_state: LibraryState::Idle,
        }
    }

    pub fn favorites(&self) -> &[PickerSticker] {
        &self.favorites
    }

    pub fn recent(&self) -> &[PickerSticker] {
        &self.recent
    }

    pub fn state(&self, favorites: bool) -> LibraryState {
        if favorites {
            self.favorites_state
        } else {
            self.recent_state
        }
    }

    pub fn set_state(&mut self, favorites: bool, state: LibraryState, cx: &mut Context<Self>) {
        let slot = if favorites {
            &mut self.favorites_state
        } else {
            &mut self.recent_state
        };
        if *slot != state {
            *slot = state;
            cx.notify();
        }
    }

    pub fn apply_stickers(
        &mut self,
        favorites: bool,
        items: Vec<PickerSticker>,
        cx: &mut Context<Self>,
    ) {
        if favorites {
            self.favorites.clear();
            self.favorites.extend(
                self.local_favorites
                    .iter()
                    .map(|local| local.primary.clone()),
            );
            self.favorite_index
                .retain(|_, i| *i < self.local_favorites.len());
            for item in items {
                if let Some(index) = self.merge_aliases(&item.media) {
                    for key in keys(&item.media) {
                        self.removed.remove(&key);
                        self.favorite_index.insert(key, index);
                    }
                    if self.favorites[index].source.is_some() {
                        self.favorites[index] = item;
                    }
                } else if keys(&item.media).any(|key| self.removed.contains(&key)) {
                    self.removed.extend(
                        keys(&item.media).filter(|key| matches!(key, StickerKey::Plain(_))),
                    );
                } else {
                    let index = self.favorites.len();
                    self.favorite_index
                        .extend(keys(&item.media).map(|key| (key, index)));
                    self.favorites.push(item);
                }
            }
            self.favorites_state = LibraryState::Ready;
        } else {
            self.recent = items;
            self.recent_state = LibraryState::Ready;
        }
        cx.notify();
    }

    // A phone entry can connect an encrypted-only upload to a reupload
    // already indexed by plaintext. Keep one slot and all learned aliases.
    fn merge_aliases(&mut self, media: &DownloadableMedia) -> Option<usize> {
        let (first, second) = {
            let mut slots = keys(media).filter_map(|k| self.favorite_index.get(&k).copied());
            (slots.next()?, slots.next())
        };
        let Some(second) = second.filter(|&other| other != first) else {
            return Some(first);
        };
        let keep = first.min(second);
        let drop = first.max(second);
        self.favorites.remove(drop);
        if drop < self.local_favorites.len() {
            let other = self.local_favorites.remove(drop);
            let retained = &mut self.local_favorites[keep].fallbacks;
            if let Some(chat_jid) = other.primary.source {
                retained.push(StickerSource {
                    chat_jid,
                    message_id: other.primary.id,
                });
            }
            retained.extend(other.fallbacks);
        }
        for slot in self.favorite_index.values_mut() {
            if *slot == drop {
                *slot = keep;
            } else if *slot > drop {
                *slot -= 1;
            }
        }
        Some(keep)
    }

    pub fn send_request(&self, item: PickerSticker, target: String) -> ComposerMediaRequest {
        let local = self
            .index_of(&item.media)
            .and_then(|i| self.local_favorites.get(i));
        if let Some(local) = local {
            let mut fallbacks = local.fallbacks.clone();
            if let Some(source) = item.source {
                // Recent stickers keep their own primary stanza, even if a
                // matching local favorite came from a different conversation.
                fallbacks.retain(|f| f.chat_jid != source || f.message_id != item.id);
                if let Some(chat) = &local.primary.source
                    && (chat != &source || local.primary.id != item.id)
                {
                    fallbacks.push(StickerSource {
                        chat_jid: chat.clone(),
                        message_id: local.primary.id.clone(),
                    });
                }
                return ComposerMediaRequest {
                    source: Some(source),
                    message_id: item.id,
                    target,
                    favorite_id: None,
                    fallbacks,
                };
            }
            return ComposerMediaRequest {
                source: local.primary.source.clone(),
                message_id: local.primary.id.clone(),
                target,
                favorite_id: Some(item.id),
                fallbacks,
            };
        }
        ComposerMediaRequest {
            source: item.source,
            message_id: item.id,
            target,
            favorite_id: None,
            fallbacks: Vec::new(),
        }
    }

    fn index_of(&self, sticker: &DownloadableMedia) -> Option<usize> {
        keys(sticker).find_map(|key| self.favorite_index.get(&key).copied())
    }

    fn reusable(media: &MediaContent) -> Option<&DownloadableMedia> {
        if media.media_type != oxidezap_core::MediaType::Sticker {
            return None;
        }
        media
            .downloadable
            .as_ref()
            .filter(|dl| !dl.is_thumbnail && keys(dl).next().is_some())
    }

    pub fn favorite_state(&self, media: &MediaContent) -> Option<bool> {
        Self::reusable(media).map(|dl| self.index_of(dl).is_some())
    }

    pub fn toggle_local_favorite(
        &mut self,
        media: &MediaContent,
        source: String,
        id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dl) = Self::reusable(media) else {
            return false;
        };
        let existing = self.index_of(dl);
        if let Some(index) = existing {
            self.favorites.remove(index);
            if index < self.local_favorites.len() {
                self.local_favorites.remove(index);
            }
            self.removed.extend(keys(dl));
            self.favorite_index.retain(|key, slot| {
                if *slot == index {
                    self.removed.insert(*key);
                    return false;
                }
                if *slot > index {
                    *slot -= 1;
                }
                true
            });
        } else {
            for slot in self.favorite_index.values_mut() {
                *slot += 1;
            }
            for key in keys(dl) {
                self.removed.remove(&key);
                self.favorite_index.insert(key, 0);
            }
            let item = PickerSticker {
                id,
                source: Some(source),
                media: dl.clone(),
            };
            self.local_favorites.insert(
                0,
                LocalFavorite {
                    primary: item.clone(),
                    fallbacks: Vec::new(),
                },
            );
            self.favorites.insert(0, item);
        }
        cx.notify();
        existing.is_none()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn retry_previews(&mut self) {
        self.failed_previews.clear();
    }

    pub fn preview(&self, item: &PickerSticker) -> Option<Arc<gpui::RenderImage>> {
        self.previews.get(identity(&item.media)).cloned()
    }

    pub fn begin_preview(&mut self, item: &PickerSticker) -> bool {
        let key = identity(&item.media);
        !key.is_empty()
            && self.requested_previews.len() < MAX_REQUESTS
            && !self.previews.contains_key(key)
            && !self.failed_previews.contains(item.media.content_hash())
            && self.requested_previews.insert(key.to_vec())
    }

    pub fn finish_preview(
        &mut self,
        item: &PickerSticker,
        preview: Option<Arc<gpui::RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        let key = identity(&item.media);
        self.requested_previews.remove(key);
        if let Some(image) = preview {
            self.previews.insert(key.to_vec(), image);
            if self.previews.len() > MAX_PREVIEWS
                && let Some((_, old)) = self.previews.shift_remove_index(0)
            {
                crate::utils::queue_gpu_drop(old);
            }
        } else {
            self.failed_previews
                .insert(item.media.content_hash().to_vec());
        }
        cx.notify();
    }

    pub fn close_pack(&mut self, cx: &mut Context<Self>) {
        if matches!(self.pack_page, PackPage::Closed) {
            return;
        }
        self.pack_ticket = self.pack_ticket.wrapping_add(1);
        self.pack_page = PackPage::Closed;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.close_pack(cx);
        self.list_ticket = self.list_ticket.wrapping_add(1);
        self.packs_state = LibraryState::Idle;
        self.saved_packs.clear();
        self.local_favorites.clear();
        self.favorites.clear();
        self.recent.clear();
        self.favorite_index.clear();
        self.removed.clear();
        self.generation = self.generation.wrapping_add(1);
        self.failed_previews.clear();
        for (_, image) in self.previews.drain(..) {
            crate::utils::queue_gpu_drop(image);
        }
        self.requested_previews.clear();
        self.favorites_state = LibraryState::Idle;
        self.recent_state = LibraryState::Idle;
        cx.notify();
    }
}

impl Default for StickersStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::AppContext as _;
    use oxidezap_core::{DownloadableMedia, MediaContent};

    pub(crate) fn sample_sticker(id: &str, sha: u8) -> PickerSticker {
        PickerSticker {
            id: id.to_string(),
            source: None,
            media: DownloadableMedia {
                direct_path: "/v/t62/sticker".into(),
                media_key: vec![1u8; 32],
                file_enc_sha256: vec![sha.wrapping_add(1); 32],
                file_sha256: vec![sha; 32],
                static_url: None,
                is_thumbnail: false,
                file_length: 1234,
                mime_type: "image/webp".into(),
                duration_secs: None,
                download_type: wacore::download::MediaType::Sticker,
            },
        }
    }

    #[gpui::test]
    fn previews_survive_repaints_and_share_content_across_tabs(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let raw = crate::stores::generate_qr_png("picker").unwrap();
        let image = crate::utils::sticker_preview(&raw).unwrap();
        let library: Vec<_> = (1..=120)
            .map(|i| sample_sticker(&i.to_string(), i))
            .collect();
        store.update(cx, |st, cx| {
            st.apply_stickers(false, library.clone(), cx);
            for item in &library[70..100] {
                assert!(st.begin_preview(item));
                assert!(!st.begin_preview(item));
                st.finish_preview(item, Some(image.clone()), cx);
            }
            for _ in 0..4 {
                for item in &library[70..100] {
                    assert!(Arc::ptr_eq(&st.preview(item).unwrap(), &image));
                    assert!(!st.begin_preview(item));
                }
            }
            let mut favorite = library[75].clone();
            favorite.id = "different-id".into();
            favorite.media.file_enc_sha256 = vec![129; 32];
            assert!(st.preview(&favorite).is_some());
            let before = st.generation();
            st.clear(cx);
            assert_ne!(before, st.generation());
            assert!(st.preview(&favorite).is_none());
        });
    }

    #[gpui::test]
    fn failed_requests_retry_on_reopen_without_a_render_loop(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let item = sample_sticker("first", 1);
        store.update(cx, |st, cx| {
            assert!(st.begin_preview(&item));
            st.finish_preview(&item, None, cx);
            assert!(!st.begin_preview(&item));
            st.retry_previews();
            assert!(st.begin_preview(&item));
            for i in 2..=4 {
                assert!(st.begin_preview(&sample_sticker("id", i)));
            }
            assert!(!st.begin_preview(&sample_sticker("other", 5)));
        });
    }

    fn sticker_content(sticker: &PickerSticker) -> MediaContent {
        let mut media =
            MediaContent::sticker(Arc::new(Vec::new()), "image/webp".into(), false, false);
        media.downloadable = Some(sticker.media.clone());
        media
    }

    #[gpui::test]
    fn local_favorite_keeps_its_send_source_across_phone_refreshes(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let synced = sample_sticker("synced", 9);
        let content = sticker_content(&synced);
        store.update(cx, |s, cx| {
            assert!(s.toggle_local_favorite(&content, "chat".into(), "original".into(), cx));
            s.apply_stickers(true, vec![synced], cx);
            assert_eq!(s.favorites().len(), 1);
            assert_eq!(s.favorites()[0].source, None);
            assert_eq!(s.favorites()[0].id, "synced");
            let rendered = s.favorites()[0].clone();
            assert_eq!(
                s.send_request(rendered.clone(), "other".into()).message_id,
                "original"
            );
            s.apply_stickers(true, vec![], cx);
            assert_eq!(
                s.send_request(rendered.clone(), "other".into()).message_id,
                "original"
            );
            assert_eq!(s.favorites()[0].source.as_deref(), Some("chat"));
            assert_eq!(s.favorites()[0].id, "original");
        });
    }

    #[gpui::test]
    fn changing_other_favorites_keeps_both_upload_keys(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let local = sample_sticker("original", 9);
        let mut synced = sample_sticker("synced", 9);
        synced.media.file_enc_sha256 = vec![44; 32];
        let mut historical = synced.clone();
        historical.media.file_sha256.clear();
        let other = sticker_content(&sample_sticker("other", 17));
        store.update(cx, |s, cx| {
            s.toggle_local_favorite(
                &sticker_content(&local),
                "chat".into(),
                "original".into(),
                cx,
            );
            s.apply_stickers(true, vec![synced], cx);
            for _ in 0..2 {
                s.toggle_local_favorite(&other, "chat".into(), "other".into(), cx);
                assert_eq!(s.favorite_state(&sticker_content(&historical)), Some(true));
                assert_eq!(s.favorite_state(&sticker_content(&local)), Some(true));
            }
            assert!(!s.toggle_local_favorite(
                &sticker_content(&historical),
                "chat".into(),
                "old".into(),
                cx
            ));
            s.apply_stickers(true, vec![], cx);
            assert!(s.favorites().is_empty());
        });
    }

    #[gpui::test]
    fn a_phone_alias_merges_encrypted_only_and_reuploaded_local_favorites(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| StickersStore::new());
        let synced = sample_sticker("synced", 9);
        let mut historical = synced.clone();
        historical.media.file_sha256.clear();
        let mut reupload = synced.clone();
        reupload.media.file_enc_sha256 = vec![44; 32];
        let one = sticker_content(&historical);
        let two = sticker_content(&reupload);
        store.update(cx, |s, cx| {
            s.toggle_local_favorite(&one, "first".into(), "id1".into(), cx);
            s.toggle_local_favorite(&two, "second".into(), "id2".into(), cx);
            assert_eq!(s.favorites().len(), 2);
            s.apply_stickers(true, vec![synced.clone()], cx);
            assert_eq!(s.favorites().len(), 1);
            let request = s.send_request(synced.clone(), "other".into());
            assert_eq!(request.favorite_id.as_deref(), Some("synced"));
            assert_eq!(
                request.local_sources().collect::<Vec<_>>(),
                [("second", "id2"), ("first", "id1")]
            );
            s.apply_stickers(true, vec![], cx);
            let offline = s.send_request(s.favorites()[0].clone(), "other".into());
            assert_eq!(offline.favorite_id, None);
            assert!(offline.local_sources().eq(request.local_sources()));
            assert!(!s.toggle_local_favorite(&one, "first".into(), "id1".into(), cx));
            s.apply_stickers(true, vec![synced], cx);
            assert!(s.favorites().is_empty());
            assert_eq!(s.favorite_state(&two), Some(false));
        });
    }

    #[gpui::test]
    fn removing_by_encrypted_hash_also_hides_the_synced_entry(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let synced = sample_sticker("synced", 9);
        let mut encrypted = synced.clone();
        encrypted.media.file_sha256.clear();
        let content = sticker_content(&encrypted);
        store.update(cx, |s, cx| {
            s.apply_stickers(true, vec![synced.clone()], cx);
            assert_eq!(s.favorite_state(&content), Some(true));
            assert!(!s.toggle_local_favorite(&content, "chat".into(), "id".into(), cx));
            assert!(s.favorites().is_empty());
            s.apply_stickers(true, vec![synced.clone()], cx);
            assert!(s.favorites().is_empty());
            assert_eq!(s.favorite_state(&sticker_content(&synced)), Some(false));
            assert!(s.toggle_local_favorite(&content, "chat".into(), "again".into(), cx));
            s.apply_stickers(true, vec![synced.clone()], cx);
            assert_eq!(s.favorite_state(&sticker_content(&synced)), Some(true));
            let mut reuploaded = synced.clone();
            reuploaded.media.file_enc_sha256 = vec![44; 32];
            assert_eq!(s.favorite_state(&sticker_content(&reuploaded)), Some(true));
            assert_eq!(s.favorites().len(), 1);
        });
    }

    #[gpui::test]
    fn a_preview_without_download_metadata_is_not_a_reusable_favorite(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| StickersStore::new());
        let media = MediaContent::sticker(Arc::new(vec![1]), "image/webp".into(), true, false);
        store.update(cx, |s, cx| {
            assert_eq!(s.favorite_state(&media), None);
            assert!(!s.toggle_local_favorite(&media, "chat".into(), "id".into(), cx));
            assert!(s.favorites().is_empty());
        });
    }

    #[gpui::test]
    fn recognizes_synced_favorites_and_local_toggle(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let st = sample_sticker("AQID", 9);
        let mut content =
            MediaContent::sticker(Arc::new(Vec::new()), "image/webp".into(), false, false);
        content.downloadable = Some(st.media.clone());

        store.read_with(cx, |s, _| {
            assert_eq!(s.favorite_state(&content), Some(false))
        });
        store.update(cx, |s, cx| s.apply_stickers(true, vec![st], cx));
        store.read_with(cx, |s, _| {
            assert_eq!(s.favorite_state(&content), Some(true))
        });

        let next = store.update(cx, |s, cx| {
            s.toggle_local_favorite(&content, "source".into(), "id".into(), cx)
        });
        assert!(!next);
        store.read_with(cx, |s, _| {
            assert_eq!(s.favorite_state(&content), Some(false));
            assert!(s.favorites().is_empty());
        });
        store.update(cx, |s, cx| {
            assert!(s.toggle_local_favorite(&content, "source".into(), "id".into(), cx));
            s.apply_stickers(true, Vec::new(), cx);
            assert_eq!(s.favorites()[0].source.as_deref(), Some("source"));
        });
    }
}
