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
}

impl MediaViewer {
    /// Open at `message_id`, with the chat's other pictures either side.
    pub fn open(jid: String, message_id: &str, messages: &[ChatMessage]) -> Option<Self> {
        let items: Vec<String> = messages
            .iter()
            .filter(|message| is_viewable(message))
            .map(|message| message.id.clone())
            .collect();
        let current = items.iter().position(|id| id == message_id)?;
        Some(Self {
            jid,
            items,
            current,
        })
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

    /// Re-resolve against the chat's current messages.
    pub fn refresh(&mut self, messages: &[ChatMessage]) -> bool {
        let showing = self.current_id().map(str::to_string);
        self.items = messages
            .iter()
            .filter(|message| is_viewable(message))
            .map(|message| message.id.clone())
            .collect();
        if self.items.is_empty() {
            return false;
        }
        self.current = showing
            .and_then(|id| self.items.iter().position(|candidate| *candidate == id))
            .unwrap_or_else(|| self.current.min(self.items.len() - 1));
        true
    }
}

fn is_viewable(message: &ChatMessage) -> bool {
    message.media.as_ref().is_some_and(|media| {
        !message.revoked
            && media.media_type == MediaType::Image
            && (media.cache_key.is_some() || (!media.data.is_empty() && !media.data_is_preview))
    })
}
