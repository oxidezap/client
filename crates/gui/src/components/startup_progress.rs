//! Startup progress card (`Loading` -> `Connecting` -> `Syncing`).

use gpui::{App, IntoElement, RenderOnce, Window};

use crate::theme::ActiveProductTheme as _;
use crate::widgets::{
    Align, Badge, BrandMark, Card, ChildElement, ContentBox, Heading, Icon, IconName, ProgressBar,
    Relevancy, Rhythm, Stack, StepList, Text, TextScale,
};

/// Ordered step during app launch before reaching the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StartupStep {
    Loading,
    Connecting,
    Syncing,
}

impl StartupStep {
    pub const ALL: [Self; 3] = [Self::Loading, Self::Connecting, Self::Syncing];

    pub const fn progress(self) -> f32 {
        match self {
            Self::Loading => 1.0 / 3.0,
            Self::Connecting => 2.0 / 3.0,
            Self::Syncing => 0.92,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Loading => crate::tr!(StartingUp),
            Self::Connecting => crate::tr!(Connecting),
            Self::Syncing => crate::tr!(AlmostThere),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Loading => crate::tr!(OpeningYourMessageStore),
            Self::Connecting => crate::tr!(ConnectingToWhatsapp),
            Self::Syncing => crate::tr!(SyncingRecentChats),
        }
    }
}

/// Elevated Tier-2 card showing live startup progress.
#[derive(IntoElement)]
pub struct StartupProgressCard {
    current: StartupStep,
}

impl StartupProgressCard {
    pub fn new(current: StartupStep) -> Self {
        Self { current }
    }
}

impl ChildElement for StartupProgressCard {}

impl RenderOnce for StartupProgressCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let max_w = cx.product().metrics.call_card_width_wide() * 1.15;

        Card::new()
            .id("startup-card")
            .max_width(max_w)
            .rhythm(Rhythm::Loose)
            .child(
                Stack::new()
                    .rhythm(Rhythm::Normal)
                    .align(Align::Center)
                    .child(BrandMark::new())
                    .child(Heading::title(self.current.title()).centered())
                    .child(ProgressBar::new(
                        "startup-progress",
                        self.current.progress(),
                    )),
            )
            .child(StepList::new().rhythm(Rhythm::Normal).items(
                StartupStep::ALL.into_iter().enumerate().map(|(ix, step)| {
                    let is_done = step < self.current;
                    let is_current = step == self.current;
                    let relevancy = if is_done {
                        Relevancy::Success
                    } else if is_current {
                        Relevancy::Accent
                    } else {
                        Relevancy::Muted
                    };
                    let text_relevancy = if is_current {
                        Relevancy::Primary
                    } else if is_done {
                        Relevancy::Secondary
                    } else {
                        Relevancy::Muted
                    };
                    let indicator = if is_done {
                        ContentBox::column()
                            .align(Align::Center)
                            .child(Icon::new(IconName::Check).relevancy(Relevancy::Success))
                    } else {
                        ContentBox::column()
                            .child(Badge::new((ix + 1).to_string()).relevancy(relevancy).mono())
                    };

                    ContentBox::row()
                        .rhythm(Rhythm::Relaxed)
                        .child(indicator)
                        .child(
                            Text::new(step.label())
                                .scale(TextScale::Body)
                                .relevancy(text_relevancy)
                                .medium(),
                        )
                }),
            ))
    }
}
