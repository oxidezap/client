//! Unified recovery card for `Error`, `Refused`, and `LoggedOut` states.

use gpui::{App, IntoElement, RenderOnce, Window};
use oxidezap_core::{Fault, Recovery};

use crate::i18n::Language;
use crate::theme::ActiveProductTheme as _;
use crate::widgets::{
    ActionBar, Align, Button, Card, ChildElement, Disclosure, Heading, IconEmblem, IconName,
    Relevancy, Rhythm, Stack, Text, TextScale,
};

/// Recovery kind rendered by [`RecoveryCard`].
pub enum RecoveryKind<'a> {
    Error {
        fault: &'a Fault,
        retry_in: Option<u64>,
    },
    Refused {
        reason: &'a str,
    },
    LoggedOut {
        message: &'a str,
    },
}

/// Elevated Tier-2 card presenting recoverable failures and session endings.
#[derive(IntoElement)]
pub struct RecoveryCard {
    id: &'static str,
    icon: IconName,
    relevancy: Relevancy,
    headline: String,
    body: String,
    primary_label: Option<String>,
    primary_action: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    offline_action: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    detail: Option<(String, bool, Box<dyn Fn(&mut Window, &mut App) + 'static>)>,
}

impl RecoveryCard {
    pub fn from_kind(kind: RecoveryKind<'_>) -> Self {
        match kind {
            RecoveryKind::Error { fault, retry_in } => {
                let (headline, body) = Language::current().fault_labels(fault);
                let primary_label = (fault.recovery != Recovery::Nothing).then(|| match retry_in {
                    Some(secs) if secs > 0 => crate::tr!(retry_in, secs),
                    _ => crate::tr!(RetryNow).to_owned(),
                });
                Self {
                    id: "error-card",
                    icon: IconName::WifiOff,
                    relevancy: Relevancy::Warning,
                    headline: headline.to_owned(),
                    body: body.to_owned(),
                    primary_label,
                    primary_action: None,
                    offline_action: None,
                    detail: Some((fault.detail.clone(), false, Box::new(|_, _| {}))),
                }
            }
            RecoveryKind::Refused { reason } => Self {
                id: "refused-card",
                icon: IconName::Shield,
                relevancy: Relevancy::Danger,
                headline: crate::tr!(ThisWindowWonTOpenTheAccount).to_owned(),
                body: reason.to_owned(),
                primary_label: Some(crate::tr!(TryAgain).to_owned()),
                primary_action: None,
                offline_action: None,
                detail: Some((reason.to_owned(), false, Box::new(|_, _| {}))),
            },
            RecoveryKind::LoggedOut { message } => Self {
                id: "logged-out-card",
                icon: IconName::WifiOff,
                relevancy: Relevancy::Danger,
                headline: crate::tr!(SessionEnded).to_owned(),
                body: message.to_owned(),
                primary_label: Some(crate::tr!(PairAgain).to_owned()),
                primary_action: None,
                offline_action: None,
                detail: None,
            },
        }
    }

    pub fn on_primary(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.primary_action = Some(Box::new(handler));
        self
    }

    pub fn on_offline(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.offline_action = Some(Box::new(handler));
        self
    }

    pub fn detail(
        mut self,
        open: bool,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        if let Some((text, _, _)) = self.detail.take() {
            self.detail = Some((text, open, Box::new(on_toggle)));
        }
        self
    }
}

impl ChildElement for RecoveryCard {}

impl RenderOnce for RecoveryCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let max_w = cx.product().metrics.call_card_width_wide() * 1.15;

        Card::new()
            .id(self.id)
            .max_width(max_w)
            .rhythm(Rhythm::Loose)
            .child(
                Stack::new()
                    .rhythm(Rhythm::Normal)
                    .align(Align::Center)
                    .child(IconEmblem::new(self.icon, self.relevancy))
                    .child(Heading::title(self.headline).centered())
                    .child(
                        Text::new(self.body)
                            .scale(TextScale::Body)
                            .relevancy(Relevancy::Secondary)
                            .centered(),
                    ),
            )
            .child(
                ActionBar::new()
                    .centered()
                    .when_some(
                        self.primary_label.zip(self.primary_action),
                        |bar, (label, cb)| {
                            bar.child(
                                Button::new("recovery-primary", label)
                                    .primary()
                                    .on_click(cb),
                            )
                        },
                    )
                    .when_some(self.offline_action, |bar, cb| {
                        bar.child(
                            Button::new("recovery-offline", crate::tr!(WorkOffline))
                                .secondary()
                                .on_click(cb),
                        )
                    }),
            )
            .when_some(self.detail, |card, (text, open, on_toggle)| {
                let label = if open {
                    crate::tr!(HideTechnicalDetail)
                } else {
                    crate::tr!(TechnicalDetail)
                };
                card.child(
                    Disclosure::new("recovery-detail", label, open, text).on_toggle(on_toggle),
                )
            })
    }
}
