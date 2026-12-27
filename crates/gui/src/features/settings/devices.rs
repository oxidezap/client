//! Audio and video device selection and pre-call camera preview.

use gpui::{
    App, Entity, IntoElement, ParentElement as _, Styled as _, div, img,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use oxidezap_core::{CallDevice, CallDevicePreferences, CameraMode, Ringtone};

use super::panes::{group, label};
use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{ActionButton, Card, MediaFrame, RadiusRole, SpacingScale, SurfaceRole, parts};

#[derive(Clone, Copy)]
enum Kind {
    Microphone,
    Speaker,
    RingtoneOutput,
    Camera,
}

impl Kind {
    fn value(self, p: &CallDevicePreferences) -> &Option<String> {
        match self {
            Self::Microphone => &p.microphone,
            Self::Speaker => &p.speaker,
            Self::RingtoneOutput => &p.ringtone_output,
            Self::Camera => &p.camera,
        }
    }

    fn assign(self, p: &mut CallDevicePreferences, id: Option<String>) {
        match self {
            Self::Microphone => p.microphone = id,
            Self::Speaker => p.speaker = id,
            Self::RingtoneOutput => p.ringtone_output = id,
            Self::Camera => p.camera = id,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn choices(
    title: &'static str,
    kind: Kind,
    devices: &[CallDevice],
    preferences: &CallDevicePreferences,
    entity: Entity<WhatsAppApp>,
    busy: bool,
    m: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut options = vec![(None, crate::tr!(SystemDefault).to_string())];
    options.extend(devices.iter().map(|d| {
        (
            Some(d.id.clone()),
            if d.is_default {
                crate::tr!(system_default_device, d.label)
            } else {
                d.label.clone()
            },
        )
    }));
    let selected = kind.value(preferences).clone();
    if let Some(id) = &selected
        && !devices.iter().any(|d| &d.id == id)
    {
        options.push((
            Some(id.clone()),
            crate::tr!(SavedDeviceUnavailableRefreshOrChooseAnotherDevice).into(),
        ));
    }
    group(
        label(title, m, cx),
        Card::new(m)
            .surface(SurfaceRole::Secondary)
            .padding(SpacingScale::Md)
            .gap(SpacingScale::Sm)
            .radius(RadiusRole::Md)
            .bordered(true)
            .children(options.into_iter().enumerate().map(|(index, (id, text))| {
                let entity = entity.clone();
                let chosen = selected == id;
                let mut preferences = preferences.clone();
                kind.assign(&mut preferences, id);
                ActionButton::new(gpui::SharedString::from(format!("device-{title}-{index}")))
                    .outline()
                    .small(true)
                    .label(text)
                    .selected(chosen)
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        let p = preferences.clone();
                        entity.update(cx, |app, cx| app.save_call_devices(p, cx));
                    })
            })),
        m,
    )
}

pub fn supported_mode(mode: CameraMode) -> bool {
    oxidezap_video::VideoQuality {
        width: mode.width,
        height: mode.height,
        fps: mode.fps,
        ..Default::default()
    }
    .checked()
    .is_ok()
}

pub fn camera_modes(cameras: &[CallDevice], selected: Option<&str>) -> Vec<CameraMode> {
    let camera = match selected {
        Some(id) => cameras.iter().find(|camera| camera.id == id),
        None => cameras.iter().find(|camera| camera.is_default),
    };
    let mut modes = camera
        .map(|camera| camera.modes.clone())
        .unwrap_or_default();
    modes.retain(|mode| supported_mode(*mode));
    modes.sort_by_key(|mode| (mode.width, mode.height, mode.fps));
    modes.dedup();
    modes
}

pub fn render(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    m: Metrics,
    cx: &App,
) -> gpui::AnyElement {
    let preferences = app.call_device_preferences(cx);
    let inventory = app.call_device_inventory(cx).cloned().unwrap_or_default();
    let busy = app.call_device_busy(cx);
    let ready = app.call_device_preferences_ready(cx);
    let edits_disabled = busy || !ready;
    let refresh = entity.clone();
    let mic_test = entity.clone();
    let speaker_test = entity.clone();
    let ringtone_test = entity.clone();
    let preview = entity.clone();
    let confirm = entity.clone();
    let cancel = entity.clone();
    let active = app.camera_preview_active(cx);
    let modes = camera_modes(&inventory.cameras, preferences.camera.as_deref());
    let modes_unavailable = modes.is_empty();

    let mut content = div()
        .flex()
        .flex_col()
        .gap(m.space_xl())
        .child(
            div()
                .text_size(m.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(crate::tr!(
                    PreferencesApplyToYourNextCallTestEachDeviceBeforeCallingDeviceTestsAccessOnlyTheDeviceYou
                )),
        )
        .child(
            ActionButton::new("refresh-call-devices")
                .outline()
                .label(crate::tr!(RefreshDevices))
                .disabled(busy || active)
                .on_click(move |_, _, cx| {
                    refresh.update(cx, |app, cx| app.refresh_call_devices(cx))
                }),
        )
        .child(choices(
            crate::tr!(Microphone),
            Kind::Microphone,
            &inventory.microphones,
            &preferences,
            entity.clone(),
            edits_disabled,
            m,
            cx,
        ))
        .child(
            ActionButton::new("test-call-microphone")
                .outline()
                .label(crate::tr!(TestMicrophone))
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    mic_test.update(cx, |app, cx| app.test_call_microphone(cx))
                }),
        )
        .child(choices(
            crate::tr!(Speaker),
            Kind::Speaker,
            &inventory.speakers,
            &preferences,
            entity.clone(),
            edits_disabled,
            m,
            cx,
        ))
        .child(
            ActionButton::new("test-call-speaker")
                .outline()
                .label(crate::tr!(TestSpeaker))
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    speaker_test.update(cx, |app, cx| app.test_call_speaker(cx))
                }),
        )
        .child(choices(
            crate::tr!(RingtoneOutput),
            Kind::RingtoneOutput,
            &inventory.speakers,
            &preferences,
            entity.clone(),
            edits_disabled,
            m,
            cx,
        ))
        .child(group(
            label(crate::tr!(Ringtone), m, cx),
            div().flex().gap(m.space_sm()).children(
                [
                    (Ringtone::Silent, crate::tr!(Silent)),
                    (Ringtone::Classic, crate::tr!(Classic)),
                    (Ringtone::Gentle, crate::tr!(Gentle)),
                ]
                .into_iter()
                .map(|(tone, label)| {
                    let entity = entity.clone();
                    let mut p = preferences.clone();
                    p.ringtone = tone;
                    ActionButton::new(gpui::SharedString::from(format!("ringtone-{label}")))
                        .outline()
                        .small(true)
                        .label(label)
                        .selected(preferences.ringtone == tone)
                        .disabled(edits_disabled)
                        .on_click(move |_, _, cx| {
                            let p = p.clone();
                            entity.update(cx, |app, cx| app.save_call_devices(p, cx));
                        })
                }),
            ),
            m,
        ))
        .child(
            ActionButton::new("test-call-ringtone")
                .outline()
                .label(crate::tr!(TestRingtone))
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    ringtone_test.update(cx, |app, cx| app.test_call_ringtone(cx))
                }),
        )
        .child(choices(
            crate::tr!(Camera),
            Kind::Camera,
            &inventory.cameras,
            &preferences,
            entity.clone(),
            edits_disabled,
            m,
            cx,
        ))
        .child(group(
            label(crate::tr!(ResolutionAndFrameRate), m, cx),
            div()
                .flex()
                .flex_wrap()
                .gap(m.space_sm())
                .children(modes.into_iter().enumerate().map(|(index, mode)| {
                    let entity = entity.clone();
                    let mut p = preferences.clone();
                    p.camera_mode = mode;
                    ActionButton::new(gpui::SharedString::from(format!("camera-mode-{index}")))
                        .outline()
                        .small(true)
                        .label(format!("{} × {} · {} FPS", mode.width, mode.height, mode.fps))
                        .selected(preferences.camera_mode == mode)
                        .disabled(edits_disabled)
                        .on_click(move |_, _, cx| {
                            let p = p.clone();
                            entity.update(cx, |app, cx| app.save_call_devices(p, cx));
                        })
                })),
            m,
        ))
        .when(modes_unavailable, |content| {
            content.child(
                div()
                    .text_size(m.text_small())
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::tr!(CameraModesUnavailable)),
            )
        })
        .child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(m.text_meta())
                .text_color(parts::subtle(cx))
                .child(crate::tr!(
                    requested_camera,
                    preferences.camera_mode.width,
                    preferences.camera_mode.height,
                    preferences.camera_mode.fps
                )),
        )
        .child(
            ActionButton::new("camera-preview")
                .outline()
                .label(if active {
                    crate::tr!(StopCameraPreview)
                } else {
                    crate::tr!(PreviewCamera)
                })
                .disabled((busy || !ready) && !active)
                .on_click(move |_, _, cx| {
                    preview.update(cx, |app, cx| {
                        if active {
                            app.cancel_camera_preview(cx);
                        } else {
                            app.start_camera_preview(cx);
                        }
                    });
                }),
        );

    if let Some(image) = app.camera_preview_image(cx) {
        content = content.child(
            MediaFrame::new("device-camera-preview", m)
                .already_settled(true)
                .surface(SurfaceRole::Secondary)
                .radius(RadiusRole::Md)
                .child(
                    img(crate::video::video_image(image))
                        .w_full()
                        .max_w(m.reading_width())
                        .rounded(m.radius_md()),
                ),
        );
    }
    if let Some(mode) = app.camera_preview_mode(cx) {
        content = content.child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(m.text_meta())
                .text_color(parts::subtle(cx))
                .child(crate::tr!(opened_camera, mode.width, mode.height, mode.fps)),
        );
    }
    content = content.child(
        div()
            .text_size(m.text_small())
            .text_color(cx.theme().muted_foreground)
            .child(app.call_device_status(cx)),
    );
    if app.preparing_call(cx) {
        content = content.child(
            div()
                .flex()
                .gap(m.space_md())
                .child(
                    ActionButton::new("confirm-device-call")
                        .primary()
                        .label(crate::tr!(StartCall))
                        .disabled(busy || !ready)
                        .on_click(move |_, _, cx| {
                            confirm.update(cx, |app, cx| app.confirm_prepared_call(cx))
                        }),
                )
                .child(
                    ActionButton::new("cancel-device-call")
                        .outline()
                        .label(crate::tr!(Cancel))
                        .on_click(move |_, _, cx| {
                            cancel.update(cx, |app, cx| {
                                app.close_settings(cx);
                            });
                        }),
                ),
        );
    }
    content.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(id: &str, is_default: bool, modes: Vec<CameraMode>) -> CallDevice {
        CallDevice {
            id: id.into(),
            label: format!("Camera {id}"),
            is_default,
            modes,
        }
    }

    #[test]
    fn supported_mode_validates_video_quality_limits() {
        assert!(supported_mode(CameraMode {
            width: 640,
            height: 480,
            fps: 30,
        }));
        assert!(supported_mode(CameraMode {
            width: 1280,
            height: 720,
            fps: 30,
        }));
        assert!(!supported_mode(CameraMode {
            width: 0,
            height: 480,
            fps: 30,
        }));
        assert!(!supported_mode(CameraMode {
            width: 640,
            height: 480,
            fps: 0,
        }));
    }

    #[test]
    fn camera_modes_filters_sorts_deduplicates_and_follows_selection() {
        let valid_hd = CameraMode {
            width: 1280,
            height: 720,
            fps: 30,
        };
        let valid_vga = CameraMode {
            width: 640,
            height: 480,
            fps: 30,
        };
        let invalid = CameraMode {
            width: 0,
            height: 0,
            fps: 30,
        };

        let cameras = vec![
            cam("cam-1", false, vec![valid_hd]),
            cam(
                "cam-default",
                true,
                vec![valid_hd, invalid, valid_vga, valid_vga],
            ),
        ];

        assert_eq!(camera_modes(&cameras, None), vec![valid_vga, valid_hd]);
        assert_eq!(camera_modes(&cameras, Some("cam-1")), vec![valid_hd]);
        assert!(camera_modes(&cameras, Some("missing")).is_empty());
    }
}
