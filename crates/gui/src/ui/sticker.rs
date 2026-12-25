//! Animated WebP sticker playback element.

use std::{sync::Arc, time::Duration};

use gpui::{Corners, ImageId, ObjectFit, RenderImage, SharedString, Styled as _, Task, canvas};
use wacore::time::Instant;

use crate::retained_image::RetainedImage;

const MIN_DELAY: Duration = Duration::from_millis(1);

enum Timing {
    Paused(Option<Duration>),
    Running { deadline: Instant, _wake: Task<()> },
}

struct Playback {
    image: ImageId,
    frame: usize,
    timing: Timing,
}

impl Playback {
    fn new(image: ImageId) -> Self {
        Self {
            image,
            frame: 0,
            timing: Timing::Paused(None),
        }
    }

    fn next_delay(&mut self, image: &RenderImage, now: Instant, playing: bool) -> Option<Duration> {
        match (&self.timing, playing) {
            (Timing::Running { deadline, .. }, false) => {
                self.timing = Timing::Paused(Some(deadline.saturating_duration_since(now)));
                None
            }
            (Timing::Paused(_), false) => None,
            (Timing::Paused(remaining), true) => Some(
                remaining
                    .unwrap_or_else(|| image.delay(self.frame).into())
                    .max(MIN_DELAY),
            ),
            (Timing::Running { deadline, .. }, true) if now < *deadline => None,
            (Timing::Running { deadline, .. }, true) => {
                self.frame = (self.frame + 1) % image.frame_count();
                let duration = Duration::from(image.delay(self.frame)).max(MIN_DELAY);
                let remaining = (*deadline + duration).saturating_duration_since(now);
                // Re-anchor when even the next frame's deadline has passed.
                Some(if remaining.is_zero() {
                    duration
                } else {
                    remaining.max(MIN_DELAY)
                })
            }
        }
    }
}

/// Renders a static or animated sticker inside its container bounds.
pub fn sticker(id: SharedString, owner: RetainedImage) -> impl gpui::IntoElement + use<> {
    canvas(
        move |bounds, window, cx| {
            window.with_global_id(id.into(), |id, window| {
                let data = owner.use_data(true, window, cx)?.ok()?;
                if data.frame_count() < 2 {
                    return (data.frame_count() == 1).then_some((data, 0));
                }
                let playing = window.is_visible()
                    && window.is_window_active()
                    && !cx.reduce_motion()
                    && !bounds.is_empty()
                    && !window
                        .content_mask()
                        .bounds
                        .intersect(&ObjectFit::Contain.get_bounds(bounds, data.size(0)))
                        .is_empty();
                let view = window.current_view();
                let frame = window.with_element_state(id, |state: Option<Playback>, window| {
                    let mut state = state
                        .filter(|state| state.image == data.id)
                        .unwrap_or_else(|| Playback::new(data.id));
                    let now = Instant::now();
                    if let Some(delay) = state.next_delay(&data, now, playing) {
                        let deadline = now + delay;
                        state.timing = Timing::Running {
                            deadline,
                            _wake: window.spawn(cx, async move |cx| {
                                let mut remaining =
                                    deadline.saturating_duration_since(Instant::now());
                                while !remaining.is_zero() {
                                    let delay = remaining.max(MIN_DELAY);
                                    #[cfg(not(test))]
                                    crate::platform::clock::sleep(delay).await;
                                    // The GPUI test scheduler rejects wakes from the OS timer thread.
                                    #[cfg(test)]
                                    cx.background_executor().timer(delay).await;
                                    remaining = deadline.saturating_duration_since(Instant::now());
                                }
                                cx.update(|_, cx| cx.notify(view)).ok();
                            }),
                        };
                    }
                    (state.frame, state)
                });
                Some((data, frame))
            })
        },
        |bounds, frame: Option<(Arc<RenderImage>, usize)>, window, _| {
            if let Some((image, frame)) = frame.filter(|_| !bounds.is_empty()) {
                let image_bounds = ObjectFit::Contain.get_bounds(bounds, image.size(frame));
                if let Err(error) = window.paint_image(
                    bounds,
                    image_bounds,
                    Corners::default(),
                    image,
                    frame,
                    false,
                ) {
                    log::error!("could not paint sticker: {error}");
                }
            }
        },
    )
    .size_full()
}
