//! Headless favorite & recent sticker library store synced from WhatsApp app-state.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::Context;
use indexmap::IndexMap;
use oxidezap_core::{MediaContent, PickerSticker};

const MAX_STICKER_PREVIEW_BYTES: usize = 48;

/// Observable slice holding the account's favorite and recent stickers plus
/// bounded preview byte cache and optimistic favorite toggles.
pub struct StickersStore {
    favorites: Vec<PickerSticker>,
    recent: Vec<PickerSticker>,
    favorite_hashes: HashSet<Vec<u8>>,
    local_toggles: HashMap<Vec<u8>, bool>,
    preview_bytes: IndexMap<String, Arc<Vec<u8>>>,
    requested_previews: HashSet<String>,
    favorites_loaded: bool,
    recent_loaded: bool,
    loading_favorites: bool,
    loading_recent: bool,
}

impl StickersStore {
    pub fn new() -> Self {
        Self {
            favorites: Vec::new(),
            recent: Vec::new(),
            favorite_hashes: HashSet::new(),
            local_toggles: HashMap::new(),
            preview_bytes: IndexMap::new(),
            requested_previews: HashSet::new(),
            favorites_loaded: false,
            recent_loaded: false,
            loading_favorites: false,
            loading_recent: false,
        }
    }

    pub fn favorites(&self) -> &[PickerSticker] {
        &self.favorites
    }

    pub fn recent(&self) -> &[PickerSticker] {
        &self.recent
    }

    #[allow(dead_code)]
    pub fn favorites_loaded(&self) -> bool {
        self.favorites_loaded
    }

    #[allow(dead_code)]
    pub fn recent_loaded(&self) -> bool {
        self.recent_loaded
    }

    pub fn is_loading(&self, favorites: bool) -> bool {
        if favorites {
            self.loading_favorites
        } else {
            self.loading_recent
        }
    }

    pub fn set_loading(&mut self, favorites: bool, loading: bool, cx: &mut Context<Self>) {
        if favorites {
            if self.loading_favorites == loading {
                return;
            }
            self.loading_favorites = loading;
        } else {
            if self.loading_recent == loading {
                return;
            }
            self.loading_recent = loading;
        }
        cx.notify();
    }

    pub fn apply_stickers(
        &mut self,
        favorites: bool,
        items: Vec<PickerSticker>,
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
            self.favorites = items;
            self.favorites_loaded = true;
            self.loading_favorites = false;
        } else {
            self.recent = items;
            self.recent_loaded = true;
            self.loading_recent = false;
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

    pub fn toggle_local_favorite(&mut self, media: &MediaContent, cx: &mut Context<Self>) -> bool {
        let next = !self.is_sticker_favorite(media);
        if let Some(dl) = media.downloadable.as_ref() {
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

    pub fn needs_preview(&self, id: &str) -> bool {
        !self.preview_bytes.contains_key(id) && !self.requested_previews.contains(id)
    }

    pub fn mark_preview_requested(&mut self, id: String) {
        self.requested_previews.insert(id);
    }

    pub fn apply_preview_bytes(&mut self, id: String, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.requested_previews.remove(&id);
        self.preview_bytes.shift_remove(&id);
        self.preview_bytes.insert(id, Arc::new(bytes));
        while self.preview_bytes.len() > MAX_STICKER_PREVIEW_BYTES {
            self.preview_bytes.shift_remove_index(0);
        }
        cx.notify();
    }

    pub fn preview_bytes_for(&self, id: &str) -> Option<Arc<Vec<u8>>> {
        self.preview_bytes.get(id).cloned()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.favorites.clear();
        self.recent.clear();
        self.favorite_hashes.clear();
        self.local_toggles.clear();
        self.preview_bytes.clear();
        self.requested_previews.clear();
        self.favorites_loaded = false;
        self.recent_loaded = false;
        self.loading_favorites = false;
        self.loading_recent = false;
        cx.notify();
    }
}

impl Default for StickersStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use oxidezap_core::{DownloadableMedia, MediaContent};

    fn sample_sticker(id: &str, sha: u8) -> PickerSticker {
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
    fn recognizes_synced_favorites_and_local_toggle(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StickersStore::new());
        let st = sample_sticker("AQID", 9);
        let mut content =
            MediaContent::sticker(Arc::new(Vec::new()), "image/webp".into(), false, false);
        content.downloadable = Some(st.media.clone());

        store.read_with(cx, |s, _| assert!(!s.is_sticker_favorite(&content)));
        store.update(cx, |s, cx| s.apply_stickers(true, vec![st], cx));
        store.read_with(cx, |s, _| assert!(s.is_sticker_favorite(&content)));

        let next = store.update(cx, |s, cx| s.toggle_local_favorite(&content, cx));
        assert!(!next);
        store.read_with(cx, |s, _| assert!(!s.is_sticker_favorite(&content)));
    }
}
