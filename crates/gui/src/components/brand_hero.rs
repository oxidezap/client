//! Branded OxideZap hero component for the Intro screen (Tier 2 `ChildElement`).

use gpui::{App, IntoElement, RenderOnce, SharedString, Window};
use oxidezap_core::AppState;

use crate::widgets::{
    Align, Badge, BrandMark, ChildElement, FeatureItem, Heading, IconName, Motion, Region,
    Relevancy, Rhythm, Stack, StepList, Text, TextScale,
};

/// Left-side branded hero column composing strictly through the 4-tier hierarchy.
#[derive(IntoElement)]
pub struct BrandHero {
    status_label: &'static str,
    status_relevancy: Relevancy,
    lang_seq: u64,
    lang_active: bool,
}

impl BrandHero {
    pub fn new(app_state: &AppState, lang_seq: u64, lang_active: bool) -> Self {
        let (status_label, status_relevancy) = match app_state {
            AppState::WaitingForPairing { .. } => (crate::tr!(ReadyToPair), Relevancy::Success),
            AppState::Connected => (crate::tr!(TitleOnline), Relevancy::Success),
            AppState::Syncing => (crate::tr!(AlmostThere), Relevancy::Accent),
            AppState::Loading | AppState::Connecting => {
                (crate::tr!(Connecting), Relevancy::Warning)
            }
            AppState::Error(_) | AppState::Refused { .. } | AppState::LoggedOut { .. } => {
                (crate::tr!(TitleOffline), Relevancy::Danger)
            }
            AppState::Offline | AppState::OfflineLoggedOut { .. } => {
                (crate::tr!(TitleOffline), Relevancy::Muted)
            }
        };
        Self {
            status_label,
            status_relevancy,
            lang_seq,
            lang_active,
        }
    }
}

impl ChildElement for BrandHero {}

impl RenderOnce for BrandHero {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let pillars = [
            (
                IconName::Lock,
                crate::tr!(PillarEncryptedTitle),
                crate::tr!(PillarEncryptedDesc),
            ),
            (
                IconName::Shield,
                crate::tr!(PillarDaemonTitle),
                crate::tr!(PillarDaemonDesc),
            ),
            (
                IconName::CheckCheck,
                crate::tr!(PillarNativeTitle),
                crate::tr!(PillarNativeDesc),
            ),
        ];

        let head = Stack::new()
            .rhythm(Rhythm::Relaxed)
            .align(Align::Start)
            .child(BrandMark::new())
            .child(
                Badge::new(self.status_label)
                    .relevancy(self.status_relevancy)
                    .with_dot(),
            )
            .child(Heading::display(crate::tr!(WelcomeToOxideZap)))
            .child(
                Text::new(crate::tr!(IntroSubtitle))
                    .scale(TextScale::Body)
                    .relevancy(Relevancy::Secondary),
            );

        let list = StepList::new().rhythm(Rhythm::Relaxed).items(
            pillars
                .into_iter()
                .map(|(icon, title, desc)| FeatureItem::new(icon, title, desc)),
        );

        Region::new()
            .rhythm(Rhythm::Loose)
            .align(Align::Start)
            .child(
                Motion::fade(
                    SharedString::from(format!("hero-head-{}", self.lang_seq)),
                    head,
                )
                .active(self.lang_active)
                .full_width(),
            )
            .child(
                Motion::fade(
                    SharedString::from(format!("hero-list-{}", self.lang_seq)),
                    list,
                )
                .active(self.lang_active)
                .full_width(),
            )
    }
}
