//! Pairing card: QR code, pair code, numbered steps, and live expiry bars.

use std::sync::Arc;

use gpui::{App, Image, ImageFormat, IntoElement, RenderOnce, Window};
use oxidezap_core::{CachedQrCode, Issued, Lifetime};

use crate::theme::ActiveProductTheme as _;
use crate::widgets::{
    ActionBar, Align, Badge, Button, Card, ChildElement, CodeDisplay, ContentBox, Divider, Heading,
    ProgressBar, QrFrame, Relevancy, Rhythm, Stack, StepList, Text, TextScale,
};

/// Elevated Tier-2 pairing card rendered while waiting for phone linking.
#[derive(IntoElement)]
pub struct PairingCard {
    qr_code: Option<Issued<CachedQrCode>>,
    pair_code: Option<Issued<String>>,
    has_retained_history: bool,
    on_back: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_retained: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
}

impl PairingCard {
    pub fn new(
        qr_code: Option<Issued<CachedQrCode>>,
        pair_code: Option<Issued<String>>,
        has_retained_history: bool,
    ) -> Self {
        Self {
            qr_code,
            pair_code,
            has_retained_history,
            on_back: None,
            on_retained: None,
        }
    }

    pub fn on_back(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_back = Some(Box::new(handler));
        self
    }

    pub fn on_retained(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_retained = Some(Box::new(handler));
        self
    }
}

impl ChildElement for PairingCard {}

impl RenderOnce for PairingCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let max_w = cx.product().metrics.call_card_width_wide() * 1.25;
        let qr_image = self.qr_code.as_ref().map(|qr| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                qr.value.png_bytes.to_vec(),
            ))
        });
        let qr_life = self.qr_code.as_ref().map(|qr| qr.life);

        let steps = [
            crate::tr!(OpenWhatsappOnYourPhone),
            crate::tr!(GoToSettingsLinkedDevices),
            crate::tr!(TapLinkADeviceAndScanThisCode),
        ];

        Card::new()
            .id("pairing-card")
            .max_width(max_w)
            .rhythm(Rhythm::Relaxed)
            .child(
                Stack::new()
                    .rhythm(Rhythm::Tight)
                    .align(Align::Center)
                    .child(Heading::title(crate::tr!(LinkYourPhone)).centered())
                    .child(
                        Text::new(crate::tr!(ThisDeviceStaysLinkedUntilYouUnlinkIt))
                            .scale(TextScale::Meta)
                            .relevancy(Relevancy::Muted)
                            .centered(),
                    ),
            )
            .child(
                Stack::new()
                    .rhythm(Rhythm::Normal)
                    .align(Align::Center)
                    .child(QrFrame::new(qr_image, crate::tr!(WaitingForACode)))
                    .child(expiry_content(
                        "qr-expiry",
                        qr_life,
                        crate::tr!(CodeRefreshesIn),
                    )),
            )
            .when_some(self.pair_code, |card, code| {
                card.child(Stack::new().child(Divider::new())).child(
                    Stack::new()
                        .rhythm(Rhythm::Normal)
                        .align(Align::Center)
                        .child(
                            Text::new(crate::tr!(OrEnterThisCodeOnYourPhone))
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted)
                                .centered(),
                        )
                        .child(CodeDisplay::new(code.value))
                        .child(expiry_content(
                            "pair-code-expiry",
                            Some(code.life),
                            crate::tr!(CodeExpiresIn),
                        )),
                )
            })
            .child(Stack::new().child(Divider::new()))
            .child(
                StepList::new()
                    .rhythm(Rhythm::Normal)
                    .items(steps.into_iter().enumerate().map(|(ix, step)| {
                        ContentBox::row()
                            .rhythm(Rhythm::Relaxed)
                            .child(Badge::new((ix + 1).to_string()).mono())
                            .child(
                                Text::new(step)
                                    .scale(TextScale::Meta)
                                    .relevancy(Relevancy::Secondary),
                            )
                    })),
            )
            .child(
                ActionBar::new()
                    .centered()
                    .when_some(self.on_back, |bar, cb| {
                        bar.child(
                            Button::new("pairing-back", crate::tr!(Back))
                                .ghost()
                                .on_click(cb),
                        )
                    })
                    .when_some(
                        self.has_retained_history
                            .then_some(self.on_retained)
                            .flatten(),
                        |bar, cb| {
                            bar.child(
                                Button::new(
                                    "pairing-retained-history",
                                    crate::tr!(BackToRetainedHistory),
                                )
                                .secondary()
                                .on_click(cb),
                            )
                        },
                    ),
            )
    }
}

fn expiry_content(id: &'static str, life: Option<Lifetime>, label: &'static str) -> ContentBox {
    let Some(life) = life else {
        return ContentBox::column();
    };
    let now = oxidezap_core::time::now_utc();
    let (remaining, fraction) = life.left_at(now);
    let text = if remaining > 0 {
        format!("{label} {remaining}s")
    } else {
        crate::tr!(Refreshing).to_owned()
    };

    ContentBox::column()
        .align(Align::Center)
        .rhythm(Rhythm::Tight)
        .child(
            ProgressBar::new(id, fraction).relevancy(if remaining <= 10 {
                Relevancy::Warning
            } else {
                Relevancy::Accent
            }),
        )
        .child(
            Text::new(text)
                .scale(TextScale::Micro)
                .relevancy(Relevancy::Muted)
                .centered(),
        )
}
