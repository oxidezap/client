use oxidezap_core::{CallState, VideoStream};
use std::sync::Arc;

#[derive(Default)]
pub struct CallsStore {
    pub calls: CallState,
    pub local: Option<Arc<gpui::RenderImage>>,
    pub remote: Option<Arc<gpui::RenderImage>>,
}

impl CallsStore {
    pub fn adopt(&mut self, next: CallState) {
        let same_call = self
            .calls
            .active()
            .zip(next.active())
            .is_some_and(|(a, b)| a.call_id == b.call_id);
        if !same_call || !next.video().local {
            self.local = None;
        }
        if !same_call || !next.video().remote {
            self.remote = None;
        }
        self.calls = next;
    }

    pub fn drain(&mut self, frames: &crate::video::LatestFrames) -> bool {
        let ready = frames.take_for(&self.calls);
        let changed = !ready.is_empty();
        for frame in ready {
            match frame.stream {
                VideoStream::Local => self.local = Some(frame.image),
                VideoStream::Remote => self.remote = Some(frame.image),
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ending_or_replacing_a_call_retires_its_picture() {
        let mut store = CallsStore::default();
        let mut calls = CallState::default();
        calls.set_outgoing(oxidezap_core::OutgoingCall::new(
            "one",
            "10002@lid".into(),
            "Example".into(),
            true,
        ));
        let id = "one".to_owned();
        assert!(calls.connect(&id));
        assert!(calls.set_video(&id, VideoStream::Remote, true));
        store.adopt(calls);
        store.remote = Some(Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(image::RgbaImage::new(1, 1)),
        ])));
        store.adopt(CallState::default());
        assert!(store.remote.is_none());
        assert!(!store.calls.is_busy());
    }
}
