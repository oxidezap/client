//! The fullscreen media viewer.
//!
//! A photo in a bubble is a thumbnail of a photo, and the bubble is the wrong
//! size to look at one. The viewer is the same picture at the size of the
//! window, and it walks the conversation's other pictures, because that is
//! what someone who opened one is usually doing.

use gpui::{Context, FocusHandle};
use oxidezap_core::{ChatMessage, MediaType};

/// The picture on screen full size, and the keyboard it takes while it is.
pub struct Viewer {
    /// The picture being looked at full screen, when one is.
    showing: Option<MediaViewer>,
    /// Focus target, which owns the arrow keys only while the viewer is up.
    focus: FocusHandle,
}

impl Viewer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            showing: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn showing(&self) -> Option<&MediaViewer> {
        self.showing.as_ref()
    }

    /// Which conversation's pictures are being walked, if any.
    pub fn jid(&self) -> Option<&str> {
        self.showing.as_ref().map(|viewer| viewer.jid.as_str())
    }

    /// The id of the picture on screen, which may not be evicted from the
    /// decoded cache while it is.
    pub fn current_id(&self) -> Option<&str> {
        self.showing.as_ref().and_then(MediaViewer::current_id)
    }

    pub fn open(&mut self, viewer: MediaViewer, cx: &mut Context<Self>) {
        self.showing = Some(viewer);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.showing.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// Walk to the next picture in the conversation.
    pub fn step(
        &mut self,
        forward: bool,
        messages: Option<&[ChatMessage]>,
        cx: &mut Context<Self>,
    ) {
        if self.reconcile(messages, cx)
            && let Some(viewer) = &mut self.showing
        {
            viewer.step(forward);
            cx.notify();
        }
    }

    /// Point the viewer at what its chat holds now, closing it when there is
    /// nothing left to look at. Says whether one is still open.
    pub fn reconcile(&mut self, messages: Option<&[ChatMessage]>, cx: &mut Context<Self>) -> bool {
        let survives = Self::resolve(&mut self.showing, messages);
        cx.notify();
        survives
    }

    fn resolve(showing: &mut Option<MediaViewer>, messages: Option<&[ChatMessage]>) -> bool {
        let Some(viewer) = showing else {
            return false;
        };
        if viewer.refresh(messages.unwrap_or_default()) {
            return true;
        }
        *showing = None;
        false
    }

    /// Close a viewer that is not about `jid`.
    pub fn close_unless_about(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self
            .showing
            .as_ref()
            .is_some_and(|viewer| viewer.jid != jid)
        {
            self.showing = None;
            cx.notify();
        }
    }

    /// Adopt downloaded bytes into a fallback message, so a shared
    /// photo sharpens in place when its full file arrives.
    pub fn adopt_fallback_media(
        &mut self,
        message_id: &str,
        data: std::sync::Arc<Vec<u8>>,
        preview: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(media) = self
            .showing
            .as_mut()
            .and_then(|viewer| viewer.fallback.get_mut(message_id))
            .and_then(|message| message.media.as_mut())
        {
            if preview {
                media.adopt_server_preview(data);
            } else {
                media.adopt_full_bytes(data);
            }
            cx.notify();
        }
    }

    /// Adopt cache-hydrated bytes into a fallback message, when
    /// it still holds the media the hydration was asked for.
    pub fn adopt_fallback_bytes(
        &mut self,
        message_id: &str,
        expected: &oxidezap_core::MediaContent,
        data: std::sync::Arc<Vec<u8>>,
        preview: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(media) = self
            .showing
            .as_mut()
            .and_then(|viewer| viewer.fallback.get_mut(message_id))
            .and_then(|message| message.media.as_mut())
            .filter(|media| *media == expected)
        {
            // The cache key stays, as in the timeline adopt: it
            // makes releasing the bytes reversible.
            if preview {
                media.data = data;
            } else {
                media.adopt_full_bytes(data);
            }
            cx.notify();
        }
    }

    pub fn fallback_media(&self) -> Vec<(String, usize, usize, i64, bool)> {
        self.showing
            .as_ref()
            .map(MediaViewer::fallback_media)
            .unwrap_or_default()
    }

    pub fn release_fallback(&mut self, payloads: &std::collections::HashSet<usize>) {
        if let Some(viewer) = &mut self.showing {
            viewer.release_fallback(payloads);
        }
    }

    /// Close a viewer whose conversation has gone.
    pub fn close_if_about_any(&mut self, jids: &[String], cx: &mut Context<Self>) {
        if self
            .showing
            .as_ref()
            .is_some_and(|viewer| jids.contains(&viewer.jid))
        {
            self.showing = None;
            cx.notify();
        }
    }
}

/// What the viewer is showing.
pub struct MediaViewer {
    /// The conversation it was opened from. Leaving that conversation closes
    /// it: the pictures it walks are that chat's.
    pub jid: String,
    /// Every viewable message in the chat, oldest first — the order the
    /// timeline puts them in, so left and right mean what they look like.
    pub items: Vec<String>,
    pub current: usize,
    /// Messages the timeline never loaded (older shared items),
    /// held so the viewer can show and step through them.
    pub fallback: std::collections::HashMap<String, ChatMessage>,
}

impl MediaViewer {
    /// Open at `message_id`, with the chat's other pictures either
    /// side, plus shared items the timeline does not hold, oldest
    /// first across both.
    pub fn open_with_fallback(
        jid: String,
        message_id: &str,
        messages: &[ChatMessage],
        fallback: Vec<ChatMessage>,
    ) -> Option<Self> {
        let loaded: std::collections::HashSet<&str> =
            messages.iter().map(|m| m.id.as_str()).collect();
        let fallback: std::collections::HashMap<String, ChatMessage> = fallback
            .into_iter()
            .filter(|m| !loaded.contains(m.id.as_str()) && is_viewable(m))
            .map(|m| (m.id.clone(), m))
            .collect();
        let mut dated: Vec<(chrono::DateTime<chrono::Utc>, String)> = messages
            .iter()
            .filter(|message| is_viewable(message))
            .map(|m| (m.timestamp, m.id.clone()))
            .chain(fallback.values().map(|m| (m.timestamp, m.id.clone())))
            .collect();
        dated.sort();
        let items: Vec<String> = dated.into_iter().map(|(_, id)| id).collect();
        let current = items.iter().position(|id| id == message_id)?;
        Some(Self {
            jid,
            items,
            current,
            fallback,
        })
    }

    pub fn fallback_message(&self, message_id: &str) -> Option<&ChatMessage> {
        self.fallback.get(message_id)
    }

    /// Every fallback copy holding bytes: id, payload identity,
    /// weight, timestamp. The retained-media sweep counts these
    /// with every other holder — a fallback clone shares the
    /// shared page's `Arc`, so releasing the page alone freed
    /// nothing while the viewer kept the handle.
    pub fn fallback_media(&self) -> Vec<(String, usize, usize, i64, bool)> {
        self.fallback
            .values()
            .filter_map(|message| {
                let media = message.media.as_ref()?;
                (!media.data.is_empty()).then(|| {
                    (
                        message.id.clone(),
                        std::sync::Arc::as_ptr(&media.data) as usize,
                        media.data.len(),
                        message.timestamp.timestamp_millis(),
                        super::media_ctl::media_recoverable(media),
                    )
                })
            })
            .collect()
    }

    /// Let go of fallback bytes the sweep evicted, named by
    /// payload identity — the `Arc` the sweep counted — never
    /// by message id: ids repeat across chats, and releasing
    /// by id blanked an unrelated fallback item that merely
    /// shared the id of a row holding the evicted payload,
    /// even when its own bytes were pinned or irreplaceable.
    pub fn release_fallback(&mut self, payloads: &std::collections::HashSet<usize>) {
        for message in self.fallback.values_mut() {
            if let Some(media) = message.media.as_mut()
                && payloads.contains(&(std::sync::Arc::as_ptr(&media.data) as usize))
            {
                media.data = std::sync::Arc::new(Vec::new());
            }
        }
    }

    pub fn current_id(&self) -> Option<&str> {
        self.items.get(self.current).map(String::as_str)
    }

    /// "3 of 12", or nothing when there is only the one.
    pub fn position(&self) -> Option<String> {
        (self.items.len() > 1).then(|| crate::tr!(match_count, self.current + 1, self.items.len()))
    }

    pub fn can_step(&self) -> bool {
        self.items.len() > 1
    }

    /// Step to the next picture, wrapping.
    pub fn step(&mut self, forward: bool) {
        if self.items.len() < 2 {
            return;
        }
        let last = self.items.len() - 1;
        self.current = if forward {
            if self.current >= last {
                0
            } else {
                self.current + 1
            }
        } else if self.current == 0 {
            last
        } else {
            self.current - 1
        };
    }

    /// Re-resolve against the chat's current messages, keeping any
    /// shared-item fallback the timeline still does not hold.
    pub fn refresh(&mut self, messages: &[ChatMessage]) -> bool {
        let showing = self.current_id().map(str::to_string);
        let loaded: std::collections::HashSet<&str> =
            messages.iter().map(|m| m.id.as_str()).collect();
        self.fallback.retain(|id, _| !loaded.contains(id.as_str()));
        let mut dated: Vec<(chrono::DateTime<chrono::Utc>, String)> = messages
            .iter()
            .filter(|message| is_viewable(message))
            .map(|m| (m.timestamp, m.id.clone()))
            .chain(self.fallback.values().map(|m| (m.timestamp, m.id.clone())))
            .collect();
        dated.sort();
        self.items = dated.into_iter().map(|(_, id)| id).collect();
        if self.items.is_empty() {
            return false;
        }
        self.current = showing
            .and_then(|id| self.items.iter().position(|candidate| *candidate == id))
            .unwrap_or_else(|| self.current.min(self.items.len() - 1));
        true
    }
}

/// What the viewer can open: a photo or a video that is either in
/// hand (full bytes or a cache key) or fetchable (a downloadable, or
/// preview bytes to show while the full file downloads). Opening
/// starts that fetch; a tile the drawer can draw must not be a tile
/// that does nothing when clicked.
fn is_viewable(message: &ChatMessage) -> bool {
    message.media.as_ref().is_some_and(|media| {
        !message.revoked
            && matches!(media.media_type, MediaType::Image | MediaType::Video)
            && (media.cache_key.is_some()
                || media.preview_cache_key.is_some()
                || media.downloadable.is_some()
                || !media.data.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::fixtures;

    fn with_media(id: &str, media: oxidezap_core::MediaContent) -> ChatMessage {
        let mut message = fixtures::message(id, fixtures::PEER, "");
        message.media = Some(media);
        message
    }

    #[test]
    fn viewer_opens_videos_and_preview_only_photos_it_can_fetch() {
        // A video with nothing but a downloadable.
        let mut video = fixtures::media(MediaType::Video);
        assert!(!is_viewable(&with_media("v0", video.clone())));
        video.downloadable = Some(oxidezap_core::DownloadableMedia {
            direct_path: "/v/fixture".into(),
            media_key: vec![1; 32],
            file_enc_sha256: vec![2; 32],
            file_sha256: vec![],
            static_url: None,
            is_thumbnail: false,
            file_length: 1024,
            mime_type: "video/mp4".into(),
            duration_secs: Some(12),
            download_type: wacore::download::MediaType::Video,
        });
        assert!(is_viewable(&with_media("v1", video)));

        // A preview-only photo: preview bytes in hand, full file fetchable.
        let mut photo = fixtures::media(MediaType::Image);
        photo.data = std::sync::Arc::new(vec![1, 2, 3]);
        photo.data_is_preview = true;
        assert!(is_viewable(&with_media("p1", photo)));

        // Nothing in hand and nothing to fetch stays closed, as does
        // a revoked message.
        assert!(!is_viewable(&with_media(
            "p0",
            fixtures::media(MediaType::Image)
        )));
        // A shared item the timeline never loaded opens and steps
        // with the loaded pictures, oldest first.
        let mut older = with_media("old", fixtures::media(MediaType::Image));
        older.media.as_mut().unwrap().cache_key = Some("k".to_string());
        older.timestamp = fixtures::at(-60);
        let mut loaded = with_media("new", fixtures::media(MediaType::Image));
        loaded.media.as_mut().unwrap().cache_key = Some("k".to_string());
        let viewer = MediaViewer::open_with_fallback(
            fixtures::PEER.to_string(),
            "old",
            std::slice::from_ref(&loaded),
            vec![older],
        )
        .expect("shared item opens");
        assert_eq!(viewer.items, vec!["old".to_string(), "new".to_string()]);
        assert_eq!(viewer.current_id(), Some("old"));
        assert!(viewer.fallback_message("old").is_some());

        let mut revoked = with_media("p2", fixtures::media(MediaType::Image));
        revoked.revoked = true;
        revoked.media.as_mut().unwrap().cache_key = Some("k".to_string());
        assert!(!is_viewable(&revoked));
    }

    /// Eviction releases fallback bytes by payload, not by id:
    /// another chat's row can share the evicted payload under
    /// an id this viewer's fallback also holds, with different
    /// bytes of its own — releasing by that id blanked it.
    #[test]
    fn eviction_releases_only_the_evicted_fallback_payload() {
        let photo = |bytes: &[u8]| {
            let mut media = fixtures::media(MediaType::Image);
            media.data = std::sync::Arc::new(bytes.to_vec());
            media.cache_key = Some("k".to_string());
            media
        };
        let evicted = photo(&[1, 2, 3]);
        let evicted_payload = std::sync::Arc::as_ptr(&evicted.data) as usize;
        let mut viewer = MediaViewer {
            jid: fixtures::PEER.to_string(),
            items: vec!["m1".into(), "m2".into()],
            current: 0,
            fallback: [
                ("m1".to_string(), with_media("m1", photo(&[9, 9]))),
                ("m2".to_string(), with_media("m2", evicted)),
            ]
            .into_iter()
            .collect(),
        };
        viewer.release_fallback(&std::collections::HashSet::from([evicted_payload]));
        // The item holding the evicted payload lets go; the
        // same-id stranger keeps its bytes.
        assert!(
            viewer.fallback["m2"]
                .media
                .as_ref()
                .unwrap()
                .data
                .is_empty()
        );
        assert_eq!(
            viewer.fallback["m1"]
                .media
                .as_ref()
                .unwrap()
                .data
                .as_slice(),
            [9, 9]
        );
    }
}
