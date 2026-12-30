//! Headless favorite & recent sticker library store synced from WhatsApp app-state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::Context;
use indexmap::IndexMap;
use oxidezap_core::{DownloadableMedia, MediaContent, PickerSticker};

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

/// Observable slice holding the account's favorite and recent stickers plus
/// bounded preview cache and optimistic favorite toggles.
pub struct StickersStore {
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
            // A local favorite is sent by chat and stanza ID. A synced ID
            // stops working as soon as the phone removes its favorite.
            self.favorites.retain(|item| item.source.is_some());
            self.reindex();
            for item in items {
                if let Some(index) = self.index_of(&item.media) {
                    // A re-add may know only the encrypted hash. Learn the
                    // plaintext alias without replacing its original upload.
                    let local = &mut self.favorites[index];
                    if local.source.is_some() {
                        for key in keys(&item.media) {
                            self.removed.remove(&key);
                            self.favorite_index.insert(key, index);
                        }
                        if local.media.file_sha256.is_empty() {
                            local.media.file_sha256 = item.media.file_sha256;
                        }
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

    fn reindex(&mut self) {
        self.favorite_index.clear();
        for (index, item) in self.favorites.iter().enumerate() {
            self.favorite_index
                .extend(keys(&item.media).map(|key| (key, index)));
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
            let old = self.favorites.remove(index);
            self.removed.extend(keys(&old.media).chain(keys(dl)));
        } else {
            for key in keys(dl) {
                self.removed.remove(&key);
            }
            self.favorites.insert(
                0,
                PickerSticker {
                    id,
                    source: Some(source),
                    media: dl.clone(),
                },
            );
        }
        self.reindex();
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

    pub fn clear(&mut self, cx: &mut Context<Self>) {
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
            s.apply_stickers(true, vec![], cx);
            assert_eq!(s.favorites()[0].source.as_deref(), Some("chat"));
            assert_eq!(s.favorites()[0].id, "original");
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
