//! Intro screen with inline "Link your device" card supporting:
//! - Prefs (`Light`/`Dark`/`System` + `EN`/`PT`/`ES`) <-> Auth (`QR Code` | `Pair Code`)
//! - Searchable 195+ WhatsApp country dropdown + reusable phone `TextInput`
//! - Smooth background cross-fade on theme switch, text fade on language switch,
//!   and directional slide transitions when card sub-elements swap.

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Entity, Image, ImageFormat, IntoElement, Render, SharedString, Window,
};
use oxidezap_core::{AppState, CachedQrCode, Fault, Issued, Lifetime, Recovery};

use crate::components::{BrandHero, QuickPrefsBar, StartupStep};
use crate::data::{Country, WHATSAPP_COUNTRIES, default_country_for_language, full_phone_digits};
use crate::i18n::Language;
use crate::stores::{self, AuthMethod, CardMode, UiStore};
use crate::theme::ActiveProductTheme as _;
use crate::widgets::{
    ActionBar, Align, Badge, BrandMark, Button, Card, CodeDisplay, ContentBox, Disclosure, Divider,
    Dropdown, DropdownItem, DropdownState, Heading, Icon, IconEmblem, IconName, InputEvent, Motion,
    PillOption, PillToggle, ProgressBar, QrFrame, Region, Relevancy, Rhythm, SlideDirection,
    SplitRegion, Stack, Stage, StepList, SubGroup, Text, TextInput, TextInputState, TextScale,
};

fn build_language_items() -> Arc<[DropdownItem]> {
    [
        ("en", "English", "EN", "english en"),
        ("pt", "Português", "PT", "portugues português portuguese pt"),
        ("es", "Español", "ES", "espanol español spanish es"),
    ]
    .into_iter()
    .map(|(key, label, badge, search)| DropdownItem {
        key: key.into(),
        label: label.into(),
        badge: badge.into(),
        search_text: search.to_owned(),
    })
    .collect::<Vec<_>>()
    .into()
}

fn build_country_items() -> Arc<[DropdownItem]> {
    WHATSAPP_COUNTRIES
        .iter()
        .map(|country| DropdownItem {
            key: country.iso.into(),
            label: country.name.into(),
            badge: country.dial_code.into(),
            search_text: format!(
                "{} {} {}",
                country.name.to_ascii_lowercase(),
                country.iso.to_ascii_lowercase(),
                country.dial_code
            ),
        })
        .collect::<Vec<_>>()
        .into()
}

fn find_country(iso: &str) -> &'static Country {
    WHATSAPP_COUNTRIES
        .iter()
        .find(|c| c.iso == iso)
        .unwrap_or(&WHATSAPP_COUNTRIES[0])
}

/// Unified Intro & inline Linking screen observing domain stores and local form state.
pub struct IntroScreen {
    language_dropdown: Entity<DropdownState>,
    language_items: Arc<[DropdownItem]>,
    country_dropdown: Entity<DropdownState>,
    phone_input: Entity<TextInputState>,
    country_items: Arc<[DropdownItem]>,
}

impl IntroScreen {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = stores::session(cx);
        let intro = stores::intro(cx);
        let ui = stores::ui(cx);

        let initial_lang_code = Language::current().code();
        let language_dropdown =
            cx.new(|cx| DropdownState::new(initial_lang_code, crate::tr!(Search), cx));
        let default_country = default_country_for_language(Language::current());
        let country_dropdown =
            cx.new(|cx| DropdownState::new(default_country.iso, crate::tr!(SearchCountry), cx));
        let phone_input = cx.new(|cx| {
            TextInputState::new(crate::tr!(PhoneNumberPlaceholder), cx)
                .digits_only()
                .max_len(15)
        });

        let dropdown_sub = country_dropdown.clone();
        let session_submit = session.clone();
        cx.subscribe(&phone_input, move |_, input, event, cx| match event {
            InputEvent::Change(_) => {
                session_submit.update(cx, |s, cx| s.clear_pair_code_error(cx));
            }
            InputEvent::Submit(_) => {
                let iso = dropdown_sub.read(cx).selected_key().clone();
                let country = find_country(iso.as_ref());
                let full_digits = full_phone_digits(country, input.read(cx).value());
                crate::hooks::request_pair_code(full_digits, cx);
            }
        })
        .detach();

        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&intro, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |this, _, cx| {
            let search_ph = crate::tr!(SearchCountry);
            let phone_ph = crate::tr!(PhoneNumberPlaceholder);
            let lang_search = crate::tr!(Search);
            this.language_dropdown.update(cx, |d, cx| {
                let code = Language::current().code();
                if d.selected_key().as_ref() != code {
                    d.select(code, cx);
                }
                d.set_search_placeholder(lang_search, cx);
            });
            this.country_dropdown
                .update(cx, |d, cx| d.set_search_placeholder(search_ph, cx));
            this.phone_input
                .update(cx, |p, cx| p.set_placeholder(phone_ph, cx));
            cx.notify();
        })
        .detach();
        cx.observe(&language_dropdown, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&country_dropdown, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&phone_input, |_, _, cx| cx.notify()).detach();

        Self {
            language_dropdown,
            language_items: build_language_items(),
            country_dropdown,
            phone_input,
            country_items: build_country_items(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_body(
        &self,
        app_state: &AppState,
        card_mode: CardMode,
        auth_method: AuthMethod,
        auth_seq: u64,
        auth_slide: SlideDirection,
        auth_active: bool,
        lang_seq: u64,
        lang_active: bool,
        qr_size: gpui::Pixels,
        cx: &mut Context<Self>,
    ) -> SubGroup {
        let session_entity = stores::session(cx);
        let intro_entity = stores::intro(cx);
        let (retry_in, has_retained, pair_requesting, pair_error) = {
            let s = session_entity.read(cx);
            (
                s.retry_in(),
                s.has_retained_history(),
                s.pair_code_requesting(),
                s.pair_code_error().map(str::to_owned),
            )
        };
        let detail_open = intro_entity.read(cx).error_detail_open();

        match app_state {
            AppState::Error(fault) => {
                render_inline_error(fault, retry_in, detail_open, session_entity, intro_entity)
            }
            AppState::Refused { reason } => {
                render_inline_refused(reason, detail_open, session_entity, intro_entity)
            }
            AppState::LoggedOut { message } => render_inline_logged_out(message, session_entity),
            AppState::Syncing => render_inline_syncing(),
            _ if card_mode == CardMode::Prefs => {
                let go_auth = intro_entity;
                SubGroup::new()
                    .rhythm(Rhythm::Loose)
                    .child(
                        Motion::fade(
                            SharedString::from(format!("prefs-bar-{lang_seq}")),
                            QuickPrefsBar::new(
                                self.language_dropdown.clone(),
                                self.language_items.clone(),
                            ),
                        )
                        .active(lang_active)
                        .full_width(),
                    )
                    .child(Stack::new().child(Divider::new()))
                    .child(
                        ActionBar::new().child(
                            Button::new("intro-get-started", crate::tr!(GetStarted))
                                .primary()
                                .full_width()
                                .on_click(move |_, cx| {
                                    go_auth.update(cx, |s, cx| s.proceed_to_auth(cx));
                                }),
                        ),
                    )
            }
            _ => {
                let (qr_code, pair_code) = match app_state {
                    AppState::WaitingForPairing { qr_code, pair_code } => {
                        (qr_code.clone(), pair_code.clone())
                    }
                    _ => (None, None),
                };

                let prev_auth_ix = intro_entity.read(cx).prev_auth_index();
                let method_intro = intro_entity.clone();
                let switcher = PillToggle::new(
                    auth_method,
                    [
                        PillOption::icon_label(
                            AuthMethod::Qr,
                            "auth-tab-qr",
                            IconName::QrCode,
                            crate::tr!(QrCodeTab),
                        ),
                        PillOption::icon_label(
                            AuthMethod::PairCode,
                            "auth-tab-pair-code",
                            IconName::Smartphone,
                            crate::tr!(PairCodeTab),
                        ),
                    ],
                )
                .full_width()
                .transition(auth_seq, prev_auth_ix, auth_active)
                .on_select(move |next, _, cx| {
                    method_intro.update(cx, |s, cx| s.set_auth_method(next, cx));
                });

                let auth_content = match auth_method {
                    AuthMethod::Qr => render_qr_panel(app_state, qr_code, qr_size),
                    AuthMethod::PairCode => {
                        let selected_iso = self.country_dropdown.read(cx).selected_key().clone();
                        let selected_country = find_country(selected_iso.as_ref());
                        let local_digits = self.phone_input.read(cx).value();
                        let can_request = !pair_requesting && local_digits.len() >= 4;
                        let dropdown = self.country_dropdown.clone();
                        let phone_input = self.phone_input.clone();

                        render_pair_code_panel(
                            self.country_dropdown.clone(),
                            self.country_items.clone(),
                            self.phone_input.clone(),
                            selected_country.dial_code,
                            pair_code,
                            pair_error,
                            pair_requesting,
                            can_request,
                            move |_, cx| {
                                let iso = dropdown.read(cx).selected_key().clone();
                                let country = find_country(iso.as_ref());
                                let full_digits =
                                    full_phone_digits(country, phone_input.read(cx).value());
                                crate::hooks::request_pair_code(full_digits, cx);
                            },
                        )
                    }
                };

                let back_intro = intro_entity;
                let retained_session = session_entity;

                SubGroup::new()
                    .rhythm(Rhythm::Relaxed)
                    .child(Stack::new().child(switcher))
                    .child(
                        Stack::new().child(
                            Motion::slide(
                                SharedString::from(format!("auth-panel-{auth_seq}")),
                                auth_slide,
                                auth_content,
                            )
                            .active(auth_active)
                            .full_width(),
                        ),
                    )
                    .child(Stack::new().child(Divider::new()))
                    .child(
                        ActionBar::new()
                            .centered()
                            .child(Button::new("auth-back", crate::tr!(Back)).ghost().on_click(
                                move |_, cx| {
                                    back_intro.update(cx, |s, cx| s.return_to_prefs(cx));
                                },
                            ))
                            .when_some(has_retained.then_some(retained_session), |bar, s| {
                                bar.child(
                                    Button::new(
                                        "auth-retained-history",
                                        crate::tr!(BackToRetainedHistory),
                                    )
                                    .secondary()
                                    .on_click(move |_, cx| {
                                        s.update(cx, |store, cx| store.open_retained_history(cx));
                                    }),
                                )
                            }),
                    )
            }
        }
    }
}

impl Render for IntroScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (app_state, has_paired_account) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            let paired = store.account().and_then(|a| a.jid.as_ref()).is_some()
                || store.has_retained_history();
            (store.app_state().clone(), paired)
        };
        let (theme_seq, theme_active, prev_colors) = {
            let ui = stores::ui(cx);
            let u = ui.read(cx);
            (
                u.theme_seq(),
                u.theme_transition_active(),
                u.previous_colors(),
            )
        };

        // Minimal logo-only splash on launch: real OxideZap logo, app name, and status.
        if matches!(
            app_state,
            AppState::Loading | AppState::Connecting | AppState::Syncing
        ) || (has_paired_account && matches!(app_state, AppState::Connected))
        {
            let (status_label, status_relevancy) = match app_state {
                AppState::Connected => ("Connected", Relevancy::Success),
                AppState::Syncing => ("Syncing chats…", Relevancy::Primary),
                _ => ("Connecting…", Relevancy::Muted),
            };
            return Stage::centered("intro-screen")
                .bg_transition(theme_seq, theme_active, prev_colors.map(|c| c.canvas))
                .child(
                    Region::new()
                        .rhythm(Rhythm::Normal)
                        .align(Align::Center)
                        .child(
                            Stack::new()
                                .rhythm(Rhythm::Normal)
                                .align(Align::Center)
                                .child(BrandMark::new())
                                .child(Heading::title("OxideZap").centered())
                                .child(
                                    Badge::new(status_label)
                                        .relevancy(status_relevancy)
                                        .with_dot(),
                                ),
                        ),
                );
        }

        let (
            card_mode,
            card_seq,
            card_slide,
            card_active,
            auth_method,
            auth_seq,
            auth_slide,
            auth_active,
        ) = {
            let intro = stores::intro(cx);
            let i = intro.read(cx);
            (
                i.card_mode(),
                i.card_seq(),
                i.card_slide(),
                i.card_slide_active(),
                i.auth_method(),
                i.auth_seq(),
                i.auth_slide(),
                i.auth_slide_active(),
            )
        };
        let (lang_seq, lang_active) = {
            let ui = stores::ui(cx);
            let u = ui.read(cx);
            (u.language_seq(), u.lang_transition_active())
        };

        let compact = UiStore::is_compact(window, cx);
        let metrics = cx.product().metrics;
        let max_w = metrics.call_card_width_wide() * 2.55;
        let viewport_h = window.viewport_size().height;
        let qr_size = (viewport_h * 0.27).clamp(metrics.qr_size() * 0.58, metrics.qr_size() * 0.84);

        let card_body = self.render_card_body(
            &app_state,
            card_mode,
            auth_method,
            auth_seq,
            auth_slide,
            auth_active,
            lang_seq,
            lang_active,
            qr_size,
            cx,
        );

        let card_header = Motion::fade(
            SharedString::from(format!("card-header-{lang_seq}")),
            Stack::new()
                .rhythm(Rhythm::Tight)
                .align(Align::Start)
                .child(Heading::title(crate::tr!(IntroCardTitle)))
                .child(
                    Text::new(crate::tr!(IntroCardSubtitle))
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Muted),
                ),
        )
        .active(lang_active)
        .full_width();

        let action_card = Card::new()
            .id("intro-action-card")
            .rhythm(Rhythm::Relaxed)
            .surface_transition(
                theme_seq,
                theme_active,
                prev_colors.map(|c| c.elevated),
                prev_colors.map(|c| c.border),
            )
            .child(card_header)
            .child(Stack::new().child(Divider::new()))
            .child(
                Motion::slide(
                    SharedString::from(format!("card-mode-{card_seq}")),
                    card_slide,
                    card_body,
                )
                .active(card_active)
                .full_width(),
            );

        Stage::centered("intro-screen")
            .scrollable(compact)
            .bg_transition(theme_seq, theme_active, prev_colors.map(|c| c.canvas))
            .child(
                SplitRegion::new(
                    BrandHero::new(&app_state, lang_seq, lang_active),
                    action_card,
                )
                .compact(compact)
                .max_width(max_w),
            )
    }
}

fn render_qr_panel(
    app_state: &AppState,
    qr_code: Option<Issued<CachedQrCode>>,
    qr_size: gpui::Pixels,
) -> ContentBox {
    let qr_image = qr_code.as_ref().map(|qr| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            qr.value.png_bytes.to_vec(),
        ))
    });
    let qr_life = qr_code.as_ref().map(|qr| qr.life);
    let waiting = match app_state {
        AppState::Connecting => crate::tr!(ConnectingToWhatsapp),
        _ => crate::tr!(WaitingForACode),
    };

    let steps = [
        crate::tr!(OpenWhatsappOnYourPhone),
        crate::tr!(GoToSettingsLinkedDevices),
        crate::tr!(TapLinkADeviceAndScanThisCode),
    ];

    ContentBox::column()
        .align(Align::Center)
        .rhythm(Rhythm::Normal)
        .child(QrFrame::new(qr_image, waiting).size(qr_size))
        .child(expiry_content(
            "qr-expiry",
            qr_life,
            crate::tr!(CodeRefreshesIn),
        ))
        .child(
            ContentBox::column()
                .align(Align::Start)
                .rhythm(Rhythm::Tight)
                .child(step_row(1, steps[0]))
                .child(step_row(2, steps[1]))
                .child(step_row(3, steps[2])),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_pair_code_panel(
    dropdown: Entity<DropdownState>,
    items: Arc<[DropdownItem]>,
    phone_input: Entity<TextInputState>,
    dial_code: &'static str,
    pair_code: Option<Issued<String>>,
    pair_error: Option<String>,
    requesting: bool,
    can_request: bool,
    on_submit: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> ContentBox {
    let btn_label = if requesting {
        crate::tr!(RequestingPairCode)
    } else {
        crate::tr!(GetPairCode)
    };

    let mut col = ContentBox::column()
        .align(Align::Stretch)
        .rhythm(Rhythm::Relaxed)
        .child(
            Text::new(crate::tr!(EnterPhoneForPairCode))
                .scale(TextScale::Meta)
                .relevancy(Relevancy::Muted),
        )
        .child(
            ContentBox::column()
                .align(Align::Stretch)
                .rhythm(Rhythm::Tight)
                .child(
                    Text::new(crate::tr!(CountryLabel))
                        .scale(TextScale::Meta)
                        .relevancy(Relevancy::Secondary)
                        .medium(),
                )
                .child(Dropdown::new("pair-country-dropdown", dropdown, items)),
        )
        .child(
            ContentBox::column()
                .align(Align::Stretch)
                .rhythm(Rhythm::Tight)
                .child(
                    Text::new(crate::tr!(PhoneNumberLabel))
                        .scale(TextScale::Meta)
                        .relevancy(Relevancy::Secondary)
                        .medium(),
                )
                .child(
                    TextInput::new("pair-phone-input", phone_input)
                        .kind(crate::widgets::InputKind::Phone)
                        .prefix(dial_code),
                ),
        );

    if let Some(err) = pair_error {
        col = col.child(
            Text::new(err)
                .scale(TextScale::Meta)
                .relevancy(Relevancy::Danger),
        );
    }

    col = col.child(
        Button::new("pair-request-code", btn_label)
            .primary()
            .full_width()
            .disabled(!can_request)
            .on_click(on_submit),
    );

    if let Some(code) = pair_code {
        col = col.child(
            ContentBox::column()
                .align(Align::Center)
                .rhythm(Rhythm::Normal)
                .child(Divider::new())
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
        );
    }

    col
}

fn step_row(num: usize, label: &'static str) -> ContentBox {
    ContentBox::row()
        .rhythm(Rhythm::Normal)
        .child(Badge::new(num.to_string()).mono())
        .child(
            Text::new(label)
                .scale(TextScale::Meta)
                .relevancy(Relevancy::Secondary),
        )
}

fn expiry_content(id: &'static str, life: Option<Lifetime>, label: &'static str) -> ContentBox {
    let Some(life) = life else {
        return ContentBox::column();
    };
    let (remaining, fraction) = life.left_at(oxidezap_core::time::now_utc());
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

fn render_inline_syncing() -> SubGroup {
    SubGroup::new()
        .rhythm(Rhythm::Relaxed)
        .child(
            Stack::new()
                .rhythm(Rhythm::Relaxed)
                .align(Align::Center)
                .child(Heading::title(StartupStep::Syncing.title()).centered())
                .child(ProgressBar::new(
                    "sync-progress",
                    StartupStep::Syncing.progress(),
                )),
        )
        .child(StepList::new().rhythm(Rhythm::Normal).items(
            StartupStep::ALL.into_iter().enumerate().map(|(ix, step)| {
                let done = step < StartupStep::Syncing;
                let indicator = if done {
                    ContentBox::column()
                        .align(Align::Center)
                        .child(Icon::new(IconName::Check).relevancy(Relevancy::Success))
                } else {
                    ContentBox::column().child(
                        Badge::new((ix + 1).to_string())
                            .relevancy(Relevancy::Accent)
                            .mono(),
                    )
                };
                ContentBox::row()
                    .rhythm(Rhythm::Relaxed)
                    .child(indicator)
                    .child(
                        Text::new(step.label())
                            .scale(TextScale::Body)
                            .relevancy(if done {
                                Relevancy::Secondary
                            } else {
                                Relevancy::Primary
                            })
                            .medium(),
                    )
            }),
        ))
}

fn render_inline_error(
    fault: &Fault,
    retry_in: Option<u64>,
    detail_open: bool,
    session_entity: Entity<stores::SessionStore>,
    intro_entity: Entity<stores::IntroStore>,
) -> SubGroup {
    let (headline, body) = Language::current().fault_labels(fault);
    let primary_label = (fault.recovery != Recovery::Nothing).then(|| match retry_in {
        Some(secs) if secs > 0 => crate::tr!(retry_in, secs),
        _ => crate::tr!(RetryNow).to_owned(),
    });
    let detail_label = if detail_open {
        crate::tr!(HideTechnicalDetail)
    } else {
        crate::tr!(TechnicalDetail)
    };
    let offline_s = session_entity;

    SubGroup::new()
        .rhythm(Rhythm::Relaxed)
        .child(
            Stack::new()
                .rhythm(Rhythm::Relaxed)
                .align(Align::Center)
                .child(IconEmblem::new(IconName::WifiOff, Relevancy::Warning))
                .child(Heading::title(headline).centered())
                .child(
                    Text::new(body)
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Secondary)
                        .centered(),
                ),
        )
        .child(
            ActionBar::new()
                .centered()
                .when_some(primary_label, |bar, label| {
                    bar.child(Button::new("inline-retry", label).primary().on_click(
                        move |_, cx| {
                            crate::hooks::retry_connection(cx);
                        },
                    ))
                })
                .child(
                    Button::new("inline-offline", crate::tr!(WorkOffline))
                        .secondary()
                        .on_click(move |_, cx| {
                            offline_s.update(cx, |s, cx| s.work_offline(cx));
                        }),
                ),
        )
        .child(
            Disclosure::new(
                "inline-error-detail",
                detail_label,
                detail_open,
                fault.detail.clone(),
            )
            .on_toggle(move |_, cx| {
                intro_entity.update(cx, |s, cx| s.toggle_error_detail(cx));
            }),
        )
}

fn render_inline_refused(
    reason: &str,
    detail_open: bool,
    session_entity: Entity<stores::SessionStore>,
    intro_entity: Entity<stores::IntroStore>,
) -> SubGroup {
    let offline_s = session_entity;
    let detail_label = if detail_open {
        crate::tr!(HideTechnicalDetail)
    } else {
        crate::tr!(TechnicalDetail)
    };

    SubGroup::new()
        .rhythm(Rhythm::Relaxed)
        .child(
            Stack::new()
                .rhythm(Rhythm::Relaxed)
                .align(Align::Center)
                .child(IconEmblem::new(IconName::Shield, Relevancy::Danger))
                .child(Heading::title(crate::tr!(ThisWindowWonTOpenTheAccount)).centered())
                .child(
                    Text::new(reason.to_owned())
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Secondary)
                        .centered(),
                ),
        )
        .child(
            ActionBar::new()
                .centered()
                .child(
                    Button::new("inline-try-again", crate::tr!(TryAgain))
                        .primary()
                        .on_click(move |_, cx| {
                            crate::hooks::retry_connection(cx);
                        }),
                )
                .child(
                    Button::new("inline-refused-offline", crate::tr!(WorkOffline))
                        .secondary()
                        .on_click(move |_, cx| {
                            offline_s.update(cx, |s, cx| s.work_offline(cx));
                        }),
                ),
        )
        .child(
            Disclosure::new(
                "inline-refused-detail",
                detail_label,
                detail_open,
                reason.to_owned(),
            )
            .on_toggle(move |_, cx| {
                intro_entity.update(cx, |s, cx| s.toggle_error_detail(cx));
            }),
        )
}

fn render_inline_logged_out(
    message: &str,
    session_entity: Entity<stores::SessionStore>,
) -> SubGroup {
    let offline_s = session_entity;

    SubGroup::new()
        .rhythm(Rhythm::Relaxed)
        .child(
            Stack::new()
                .rhythm(Rhythm::Relaxed)
                .align(Align::Center)
                .child(IconEmblem::new(IconName::WifiOff, Relevancy::Danger))
                .child(Heading::title(crate::tr!(SessionEnded)).centered())
                .child(
                    Text::new(message.to_owned())
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Secondary)
                        .centered(),
                ),
        )
        .child(
            ActionBar::new()
                .centered()
                .child(
                    Button::new("inline-pair-again", crate::tr!(PairAgain))
                        .primary()
                        .on_click(move |_, cx| {
                            crate::hooks::pair_again(cx);
                        }),
                )
                .child(
                    Button::new("inline-logout-offline", crate::tr!(WorkOffline))
                        .secondary()
                        .on_click(move |_, cx| {
                            offline_s.update(cx, |s, cx| s.work_offline(cx));
                        }),
                ),
        )
}
