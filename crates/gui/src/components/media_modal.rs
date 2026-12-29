//! Rich deferred Media Hub modal with centered `Media` | `Docs` | `Links` tabs,
//! 5-column date-grouped media grid, Docs & Links rows, search/filter/select, and scrollbar.

use std::collections::{BTreeMap, HashSet};

use chrono::{Datelike as _, NaiveDate};
use gpui::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, deferred, div,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::MediaType;

use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    CustomScrollbar, Divider, Heading, IconButton, IconName, InputEvent, Relevancy, Text,
    TextInput, TextInputState, TextScale,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaTab {
    #[default]
    Media,
    Docs,
    Links,
}

#[derive(Clone)]
struct MediaItemView {
    id: String,
    sender_label: String,
    date: NaiveDate,
    is_video: bool,
    duration_label: Option<String>,
    title: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SentByFilter {
    #[default]
    All,
    You,
    Others,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    Newest,
    Oldest,
    Largest,
}

pub struct MediaModal {
    active_tab: MediaTab,
    search_open: bool,
    search_query: String,
    search_input: Entity<TextInputState>,
    filter_only_videos: bool,
    filter_menu_open: bool,
    sent_by: SentByFilter,
    sort_by: SortOrder,
    select_mode: bool,
    selected_ids: HashSet<String>,
    scroll: ScrollHandle,
}

impl MediaModal {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                this.search_query = q.clone();
                cx.notify();
            }
        })
        .detach();

        let timeline = stores::timeline(cx);
        let chats = stores::chats(cx);
        cx.observe(&timeline, |_, _, cx| cx.notify()).detach();
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();

        Self {
            active_tab: MediaTab::Media,
            search_open: false,
            search_query: String::new(),
            search_input,
            filter_only_videos: false,
            filter_menu_open: false,
            sent_by: SentByFilter::All,
            sort_by: SortOrder::Newest,
            select_mode: false,
            selected_ids: HashSet::new(),
            scroll: ScrollHandle::new(),
        }
    }

    pub fn set_tab(&mut self, tab: MediaTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.selected_ids.clear();
            cx.notify();
        }
    }
}

fn format_duration(secs: u32) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins}:{rem:02}")
}

fn date_heading(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        crate::tr!(Today).to_string()
    } else if date.succ_opt() == Some(today) {
        crate::tr!(Yesterday).to_string()
    } else {
        format!(
            "{} {} {}",
            date.day(),
            match date.month() {
                1 => "January",
                2 => "February",
                3 => "March",
                4 => "April",
                5 => "May",
                6 => "June",
                7 => "July",
                8 => "August",
                9 => "September",
                10 => "October",
                11 => "November",
                _ => "December",
            },
            date.year()
        )
    }
}

fn extract_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") || w.starts_with("http://"))
        .map(str::to_owned)
}

fn tab_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id(id)
        .h_full()
        .px(metrics.space_lg())
        .border_b_2()
        .border_color(if active {
            theme.primary
        } else {
            theme.surface.opacity(0.0)
        })
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(metrics.text_strong())
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child(label),
        )
        .into_any_element()
}

impl Render for MediaModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::MediaModal,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let this = cx.entity();

        let vw = f32::from(window.viewport_size().width);
        let vh = f32::from(window.viewport_size().height);
        let modal_w = (vw - f32::from(metrics.space_xxxl()) * 2.0).clamp(
            f32::from(metrics.modal_min_width()).min(vw),
            f32::from(metrics.modal_max_width()),
        );
        let modal_h = (vh - f32::from(metrics.space_xxxl()) * 2.0).clamp(
            f32::from(metrics.modal_min_height()).min(vh),
            f32::from(metrics.modal_max_height()),
        );

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };
        let entries = stores::timeline(cx).read(cx).all_messages_snapshot();
        let q = self.search_query.trim().to_lowercase();
        let today = oxidezap_core::time::now_utc().date_naive();

        let mut media_items: Vec<MediaItemView> = Vec::new();
        let mut doc_items: Vec<MediaItemView> = Vec::new();
        let mut link_items: Vec<MediaItemView> = Vec::new();

        {
            let chats = stores::chats(cx);
            let chat_store = chats.read(cx);
            for entry in entries {
                let msg = &entry.message;
                let sender_label = msg
                    .sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && !s.contains("@lid"))
                    .map(str::to_owned)
                    .or_else(|| {
                        chat_store.chat_by_jid(&entry.chat_jid).map(|chat| {
                            chat_store.display_name_for(
                                &chat,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            )
                        })
                    })
                    .unwrap_or_else(|| "Contact".to_string());
                let date = msg.timestamp.date_naive();
                match self.sent_by {
                    SentByFilter::All => {}
                    SentByFilter::You if !msg.is_from_me => continue,
                    SentByFilter::Others if msg.is_from_me => continue,
                    _ => {}
                }

                if let Some(media) = &msg.media {
                    match media.media_type {
                        MediaType::Image | MediaType::Video => {
                            let is_video = media.media_type == MediaType::Video;
                            if self.filter_only_videos && !is_video {
                                continue;
                            }
                            let title = media
                                .caption
                                .clone()
                                .or_else(|| media.file_name.clone())
                                .unwrap_or_else(|| {
                                    if is_video {
                                        "Video".to_string()
                                    } else {
                                        "Photo".to_string()
                                    }
                                });
                            if !q.is_empty()
                                && !sender_label.to_lowercase().contains(&q)
                                && !title.to_lowercase().contains(&q)
                            {
                                continue;
                            }
                            media_items.push(MediaItemView {
                                id: msg.id.clone(),
                                sender_label: sender_label.clone(),
                                date,
                                is_video,
                                duration_label: media.duration_secs.map(format_duration),
                                title,
                            });
                        }
                        MediaType::Document => {
                            let title = media
                                .file_name
                                .clone()
                                .unwrap_or_else(|| "Document".to_string());
                            if !q.is_empty()
                                && !sender_label.to_lowercase().contains(&q)
                                && !title.to_lowercase().contains(&q)
                            {
                                continue;
                            }
                            doc_items.push(MediaItemView {
                                id: msg.id.clone(),
                                sender_label: sender_label.clone(),
                                date,
                                is_video: false,
                                duration_label: None,
                                title,
                            });
                        }
                        _ => {}
                    }
                }

                if let Some(url) = msg
                    .link_preview
                    .as_ref()
                    .map(|p| p.url.clone())
                    .or_else(|| extract_url(&msg.content))
                    && (q.is_empty()
                        || url.to_lowercase().contains(&q)
                        || sender_label.to_lowercase().contains(&q))
                {
                    link_items.push(MediaItemView {
                        id: msg.id.clone(),
                        sender_label,
                        date,
                        is_video: false,
                        duration_label: None,
                        title: url,
                    });
                }
            }
        }

        let body: gpui::AnyElement = match self.active_tab {
            MediaTab::Media => {
                if media_items.is_empty() {
                    div()
                        .size_full()
                        .py(metrics.space_xxxl())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Text::new(crate::tr!(NoMediaYet))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted),
                        )
                        .into_any_element()
                } else {
                    let mut grouped: BTreeMap<NaiveDate, Vec<MediaItemView>> = BTreeMap::new();
                    for item in media_items {
                        grouped.entry(item.date).or_default().push(item);
                    }
                    let tile_h = metrics.thumb_lg() + metrics.space_xxl();
                    let select_mode = self.select_mode;
                    let selected_ids = self.selected_ids.clone();
                    let e_sel = this.clone();

                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xl())
                        .children(grouped.into_iter().rev().map(|(date, items)| {
                            let rows: Vec<Vec<MediaItemView>> =
                                items.chunks(5).map(|c| c.to_vec()).collect();
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(metrics.space_sm())
                                .child(
                                    Text::new(date_heading(date, today))
                                        .scale(TextScale::Body)
                                        .semibold()
                                        .relevancy(Relevancy::Primary),
                                )
                                .children(rows.into_iter().map(|chunk| {
                                    let fillers = 5usize.saturating_sub(chunk.len());
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .gap(metrics.space_xs())
                                        .children(chunk.into_iter().map(|item| {
                                            let is_sel = selected_ids.contains(&item.id);
                                            let item_id = item.id.clone();
                                            let e_item = e_sel.clone();
                                            div()
                                                .id(SharedString::from(format!(
                                                    "media-tile-{item_id}"
                                                )))
                                                .relative()
                                                .flex_1()
                                                .h(tile_h)
                                                .rounded(theme.radius_sm)
                                                .bg(theme.inset)
                                                .border_1()
                                                .border_color(if is_sel {
                                                    theme.primary
                                                } else {
                                                    theme.border_subtle
                                                })
                                                .overflow_hidden()
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    if select_mode {
                                                        e_item.update(cx, |m, cx| {
                                                            if !m.selected_ids.remove(&item_id) {
                                                                m.selected_ids
                                                                    .insert(item_id.clone());
                                                            }
                                                            cx.notify();
                                                        });
                                                    }
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    svg()
                                                        .path(if item.is_video {
                                                            IconName::Film.path()
                                                        } else {
                                                            IconName::Image.path()
                                                        })
                                                        .size(metrics.icon_media_large())
                                                        .text_color(theme.muted_foreground),
                                                )
                                                .when(select_mode, |el| {
                                                    el.child(
                                                        div()
                                                            .absolute()
                                                            .top(metrics.space_xs())
                                                            .right(metrics.space_xs())
                                                            .size(metrics.checkbox_size_sm())
                                                            .rounded(theme.radius_sm)
                                                            .bg(if is_sel {
                                                                theme.primary
                                                            } else {
                                                                theme.elevated
                                                            })
                                                            .border_1()
                                                            .border_color(if is_sel {
                                                                theme.primary
                                                            } else {
                                                                theme.border
                                                            }),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .bottom_0()
                                                        .left_0()
                                                        .right_0()
                                                        .px(metrics.space_sm())
                                                        .py(metrics.space_xs())
                                                        .bg(theme.scrim)
                                                        .flex()
                                                        .flex_col()
                                                        .gap(metrics.space_xxs())
                                                        .when_some(
                                                            item.duration_label,
                                                            |bar, dur| {
                                                                bar.child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(metrics.space_xs())
                                                                        .child(
                                                                            svg()
                                                                                .path(
                                                                                    IconName::Video
                                                                                        .path(),
                                                                                )
                                                                                .size(
                                                                                    metrics
                                                                                        .icon_micro(
                                                                                        ),
                                                                                )
                                                                                .text_color(
                                                                                    theme
                                                                                        .foreground,
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_size(
                                                                                    metrics
                                                                                        .text_micro(
                                                                                        ),
                                                                                )
                                                                                .text_color(
                                                                                    theme
                                                                                        .foreground,
                                                                                )
                                                                                .child(dur),
                                                                        ),
                                                                )
                                                            },
                                                        )
                                                        .child(
                                                            div()
                                                                .overflow_hidden()
                                                                .text_ellipsis()
                                                                .whitespace_nowrap()
                                                                .text_size(metrics.text_micro())
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme.foreground)
                                                                .child(item.sender_label),
                                                        ),
                                                )
                                        }))
                                        .children((0..fillers).map(|_| div().flex_1()))
                                }))
                        }))
                        .into_any_element()
                }
            }
            MediaTab::Docs => {
                if doc_items.is_empty() {
                    div()
                        .size_full()
                        .py(metrics.space_xxxl())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Text::new(crate::tr!(NoDocsYet))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted),
                        )
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .children(doc_items.into_iter().map(|item| {
                            div()
                                .w_full()
                                .p(metrics.space_md())
                                .rounded(theme.radius_md)
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    svg()
                                        .path(IconName::FileText.path())
                                        .size(metrics.icon_media())
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .whitespace_nowrap()
                                                .text_size(metrics.text_body())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(item.title),
                                        )
                                        .child(
                                            Text::new(item.sender_label)
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                        ),
                                )
                                .child(
                                    Text::new(date_heading(item.date, today))
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Muted),
                                )
                        }))
                        .into_any_element()
                }
            }
            MediaTab::Links => {
                if link_items.is_empty() {
                    div()
                        .size_full()
                        .py(metrics.space_xxxl())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Text::new(crate::tr!(NoLinksYet))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted),
                        )
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .children(link_items.into_iter().map(|item| {
                            div()
                                .w_full()
                                .p(metrics.space_md())
                                .rounded(theme.radius_md)
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    svg()
                                        .path(IconName::Link.path())
                                        .size(metrics.icon_media())
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .whitespace_nowrap()
                                                .text_size(metrics.text_body())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.primary)
                                                .child(item.title),
                                        )
                                        .child(
                                            Text::new(item.sender_label)
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                        ),
                                )
                                .child(
                                    Text::new(date_heading(item.date, today))
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Muted),
                                )
                        }))
                        .into_any_element()
                }
            }
        };

        let e_t1 = this.clone();
        let e_t2 = this.clone();
        let e_t3 = this.clone();
        let e_s = this.clone();
        let e_f = this.clone();
        let e_sel = this;

        deferred(
            div()
                .id("media-modal-backdrop")
                .absolute()
                .inset_0()
                .size_full()
                .bg(theme.scrim)
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics.space_xl())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    stores::nav(cx).update(cx, |n, cx| n.close_media_modal(cx));
                })
                .child(
                    div()
                        .id("media-modal-panel")
                        .w(Pixels::from(modal_w))
                        .h(Pixels::from(modal_h))
                        .rounded(metrics.radius_xl())
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border)
                        .overflow_hidden()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .min_h(Pixels::ZERO)
                        .child(
                            div()
                                .w_full()
                                .h(metrics.header_height())
                                .px(metrics.space_xl())
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(metrics.space_lg())
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .child(Heading::subtitle(crate::tr!(Media)))
                                        .child(
                                            Text::new(crate::tr!(MediaFromAllChats))
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                        ),
                                )
                                .child(
                                    div()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .child(tab_button(
                                            "media-tab-media",
                                            crate::tr!(TabMedia),
                                            self.active_tab == MediaTab::Media,
                                            cx,
                                            move |_, cx| {
                                                e_t1.update(cx, |m, cx| {
                                                    m.set_tab(MediaTab::Media, cx)
                                                });
                                            },
                                        ))
                                        .child(tab_button(
                                            "media-tab-docs",
                                            crate::tr!(TabDocs),
                                            self.active_tab == MediaTab::Docs,
                                            cx,
                                            move |_, cx| {
                                                e_t2.update(cx, |m, cx| {
                                                    m.set_tab(MediaTab::Docs, cx)
                                                });
                                            },
                                        ))
                                        .child(tab_button(
                                            "media-tab-links",
                                            crate::tr!(TabLinks),
                                            self.active_tab == MediaTab::Links,
                                            cx,
                                            move |_, cx| {
                                                e_t3.update(cx, |m, cx| {
                                                    m.set_tab(MediaTab::Links, cx)
                                                });
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .child(
                                            IconButton::new("media-search-btn", IconName::Search)
                                                .circular()
                                                .active(self.search_open)
                                                .on_click(move |_, cx| {
                                                    e_s.update(cx, |m, cx| {
                                                        m.search_open = !m.search_open;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .child(
                                            IconButton::new(
                                                "media-filter-btn",
                                                IconName::FilterLines,
                                            )
                                            .circular()
                                            .active(
                                                self.filter_menu_open
                                                    || self.sent_by != SentByFilter::All
                                                    || self.sort_by != SortOrder::Newest,
                                            )
                                            .on_click(
                                                move |_, cx| {
                                                    e_f.update(cx, |m, cx| {
                                                        m.filter_menu_open = !m.filter_menu_open;
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        )
                                        .child(
                                            IconButton::new(
                                                "media-select-btn",
                                                IconName::CheckSquare,
                                            )
                                            .circular()
                                            .active(self.select_mode)
                                            .on_click(
                                                move |_, cx| {
                                                    e_sel.update(cx, |m, cx| {
                                                        m.select_mode = !m.select_mode;
                                                        if !m.select_mode {
                                                            m.selected_ids.clear();
                                                        }
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        )
                                        .child(
                                            IconButton::new("media-close-btn", IconName::X)
                                                .circular()
                                                .on_click(|_, cx| {
                                                    stores::nav(cx).update(cx, |n, cx| {
                                                        n.close_media_modal(cx)
                                                    });
                                                }),
                                        ),
                                ),
                        )
                        .child(Divider::new())
                        .when(self.filter_menu_open, |el| {
                            let this_f = cx.entity();
                            let e_all = this_f.clone();
                            let e_you = this_f.clone();
                            let e_oth = this_f.clone();
                            let e_new = this_f.clone();
                            let e_old = this_f.clone();
                            let e_big = this_f;
                            let pill = |id: &'static str,
                                        label: &'static str,
                                        active: bool,
                                        on_c: Box<dyn Fn(&mut Window, &mut App) + 'static>| {
                                div()
                                    .id(id)
                                    .px(metrics.space_md())
                                    .py(metrics.space_xxs())
                                    .rounded_full()
                                    .bg(if active {
                                        theme.primary_soft
                                    } else {
                                        theme.elevated
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, w, cx| on_c(w, cx))
                                    .text_size(metrics.text_small())
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active {
                                        theme.primary
                                    } else {
                                        theme.foreground
                                    })
                                    .child(label)
                            };
                            el.child(
                                div()
                                    .px(metrics.space_xl())
                                    .py(metrics.space_sm())
                                    .bg(theme.surface)
                                    .border_b_1()
                                    .border_color(theme.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_xs())
                                            .child(
                                                div()
                                                    .text_size(metrics.text_micro())
                                                    .text_color(theme.muted_foreground)
                                                    .child("Sent by:"),
                                            )
                                            .child(pill(
                                                "mf-all",
                                                "All",
                                                self.sent_by == SentByFilter::All,
                                                Box::new(move |_, cx| {
                                                    e_all.update(cx, |m, cx| {
                                                        m.sent_by = SentByFilter::All;
                                                        cx.notify();
                                                    });
                                                }),
                                            ))
                                            .child(pill(
                                                "mf-you",
                                                "You",
                                                self.sent_by == SentByFilter::You,
                                                Box::new(move |_, cx| {
                                                    e_you.update(cx, |m, cx| {
                                                        m.sent_by = SentByFilter::You;
                                                        cx.notify();
                                                    });
                                                }),
                                            ))
                                            .child(pill(
                                                "mf-others",
                                                "Others",
                                                self.sent_by == SentByFilter::Others,
                                                Box::new(move |_, cx| {
                                                    e_oth.update(cx, |m, cx| {
                                                        m.sent_by = SentByFilter::Others;
                                                        cx.notify();
                                                    });
                                                }),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_xs())
                                            .child(
                                                div()
                                                    .text_size(metrics.text_micro())
                                                    .text_color(theme.muted_foreground)
                                                    .child("Sort by:"),
                                            )
                                            .child(pill(
                                                "ms-newest",
                                                "Newest",
                                                self.sort_by == SortOrder::Newest,
                                                Box::new(move |_, cx| {
                                                    e_new.update(cx, |m, cx| {
                                                        m.sort_by = SortOrder::Newest;
                                                        cx.notify();
                                                    });
                                                }),
                                            ))
                                            .child(pill(
                                                "ms-oldest",
                                                "Oldest",
                                                self.sort_by == SortOrder::Oldest,
                                                Box::new(move |_, cx| {
                                                    e_old.update(cx, |m, cx| {
                                                        m.sort_by = SortOrder::Oldest;
                                                        cx.notify();
                                                    });
                                                }),
                                            ))
                                            .child(pill(
                                                "ms-largest",
                                                "Largest",
                                                self.sort_by == SortOrder::Largest,
                                                Box::new(move |_, cx| {
                                                    e_big.update(cx, |m, cx| {
                                                        m.sort_by = SortOrder::Largest;
                                                        cx.notify();
                                                    });
                                                }),
                                            )),
                                    ),
                            )
                        })
                        .when(self.search_open, |el| {
                            el.child(
                                div().px(metrics.space_xl()).py(metrics.space_sm()).child(
                                    TextInput::new("media-search-input", self.search_input.clone())
                                        .pill()
                                        .leading_icon(IconName::Search),
                                ),
                            )
                        })
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h(Pixels::ZERO)
                                .w_full()
                                .child(
                                    div()
                                        .id("media-modal-scroll")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&self.scroll)
                                        .p(metrics.space_xl())
                                        .child(body),
                                )
                                .child(CustomScrollbar::vertical(
                                    "media-modal-scrollbar",
                                    self.scroll.clone(),
                                )),
                        )
                        .when(self.select_mode, |el| {
                            let count = self.selected_ids.len();
                            el.child(
                                div()
                                    .w_full()
                                    .h(metrics.header_height())
                                    .flex_shrink_0()
                                    .px(metrics.space_xl())
                                    .bg(theme.surface)
                                    .border_t_1()
                                    .border_color(theme.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        IconButton::new("mm-sel-trash", IconName::Trash)
                                            .circular()
                                            .disabled(count == 0),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted_foreground)
                                            .child(format!("{count} selected")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_xs())
                                            .child(
                                                IconButton::new("mm-sel-star", IconName::Star)
                                                    .circular()
                                                    .disabled(count == 0),
                                            )
                                            .child(
                                                IconButton::new("mm-sel-dl", IconName::Download)
                                                    .circular()
                                                    .disabled(count == 0),
                                            )
                                            .child(
                                                IconButton::new("mm-sel-fwd", IconName::Forward)
                                                    .circular()
                                                    .disabled(count == 0),
                                            ),
                                    ),
                            )
                        }),
                ),
        )
        .with_priority(30)
    }
}
