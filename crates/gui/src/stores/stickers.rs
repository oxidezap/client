//! Headless favorite & recent sticker library store synced from WhatsApp app-state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::Context;
use indexmap::IndexMap;
use oxidezap_core::{MediaContent, PickerSticker};

const MAX_PREVIEWS: usize = 64;
const MAX_REQUESTS: usize = 4;

fn identity(media: &oxidezap_core::DownloadableMedia) -> &[u8] {
    if media.file_sha256.is_empty() {
        media.content_hash()
    } else {
        &media.file_sha256
    }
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
    favorite_hashes: HashSet<Vec<u8>>,
    local_toggles: HashMap<Vec<u8>, bool>,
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
            favorite_hashes: HashSet::new(),
            local_toggles: HashMap::new(),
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
        mut items: Vec<PickerSticker>,
        cx: &mut Context<Self>,
    ) {
        if favorites {
            self.favorite_hashes.clear();
            for item in &items {
                if !item.media.file_sha256.is_empty() {
                    self.favorite_hashes.insert(item.media.file_sha256.clone());
                }
                if !item.media.file_enc_sha256.is_empty() {
                    self.favorite_hashes
                        .insert(item.media.file_enc_sha256.clone());
                }
                if let Some(decoded) = oxidezap_core::base64::decode(&item.id)
                    && !decoded.is_empty()
                {
                    self.favorite_hashes.insert(decoded);
                }
            }
            items.retain(|item| self.local_toggles.get(identity(&item.media)) != Some(&false));
            for item in &self.favorites {
                let hash = identity(&item.media);
                if self.local_toggles.get(hash) == Some(&true)
                    && !self.favorite_hashes.contains(hash)
                {
                    items.push(item.clone());
                }
            }
            self.favorites = items;
            self.favorites_state = LibraryState::Ready;
        } else {
            self.recent = items;
            self.recent_state = LibraryState::Ready;
        }
        cx.notify();
    }

    pub fn is_sticker_favorite(&self, media: &MediaContent) -> bool {
        let Some(dl) = media.downloadable.as_ref() else {
            return false;
        };
        for candidate in [&dl.file_sha256, &dl.file_enc_sha256] {
            if candidate.is_empty() {
                continue;
            }
            if let Some(&overridden) = self.local_toggles.get(candidate) {
                return overridden;
            }
            if self.favorite_hashes.contains(candidate) {
                return true;
            }
        }
        false
    }

    pub fn toggle_local_favorite(
        &mut self,
        media: &MediaContent,
        source: String,
        id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let next = !self.is_sticker_favorite(media);
        if let Some(dl) = media.downloadable.as_ref() {
            let hash = identity(dl);
            self.favorites.retain(|item| identity(&item.media) != hash);
            if next {
                self.favorites.insert(
                    0,
                    PickerSticker {
                        id,
                        source: Some(source),
                        media: dl.clone(),
                    },
                );
            }
            if !dl.file_sha256.is_empty() {
                self.local_toggles.insert(dl.file_sha256.clone(), next);
            }
            if !dl.file_enc_sha256.is_empty() {
                self.local_toggles.insert(dl.file_enc_sha256.clone(), next);
            }
        }
        cx.notify();
        next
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
        self.favorite_hashes.clear();
        self.local_toggles.clear();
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

    #[gpui::test]
    fn recognizes_synced_favorites_and_local_toggle(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let st = sample_sticker("AQID", 9);
        let mut content =
            MediaContent::sticker(Arc::new(Vec::new()), "image/webp".into(), false, false);
        content.downloadable = Some(st.media.clone());

        store.read_with(cx, |s, _| assert!(!s.is_sticker_favorite(&content)));
        store.update(cx, |s, cx| s.apply_stickers(true, vec![st], cx));
        store.read_with(cx, |s, _| assert!(s.is_sticker_favorite(&content)));

        let next = store.update(cx, |s, cx| {
            s.toggle_local_favorite(&content, "source".into(), "id".into(), cx)
        });
        assert!(!next);
        store.read_with(cx, |s, _| {
            assert!(!s.is_sticker_favorite(&content));
            assert!(s.favorites().is_empty());
        });
        store.update(cx, |s, cx| {
            assert!(s.toggle_local_favorite(&content, "source".into(), "id".into(), cx));
            s.apply_stickers(true, Vec::new(), cx);
            assert_eq!(s.favorites()[0].source.as_deref(), Some("source"));
        });
    }
}
