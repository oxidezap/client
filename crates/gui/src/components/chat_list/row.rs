//! Single standard chat row (1:1 or group) decomposed into clean sub-elements:
//! - Profile element: photo buffer / placeholder, stacked community+subgroup avatar,
//!   status ring indicator, and disappearing-messages clock badge
//! - Identity element: optional community parent eyebrow, LID-free name, timestamp
//! - Preview element: outgoing delivery ticks + inline emoji preview / typing indicator
//! - App state element: muted, pinned, unread counter (`99+`), and manual-unread dot

use std::sync::Arc;

use chrono::{DateTime, Datelike as _, Local, Utc};
use gpui::{
    App, FontWeight, ImageSource, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, div, img,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{
    BusinessKind, Chat, ComposingKind, GroupHierarchy, MediaType, MessageStatus, PreviewKind,
    SubgroupKind, SystemNotice,
};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Avatar, IconName, secondary_press};

pub struct RowProps {
    pub chat: Arc<Chat>,
    pub display_name: String,
    pub community_parent: Option<String>,
    pub parent_avatar_key: Option<String>,
    pub presence: Option<ComposingKind>,
    pub show_sticker: bool,
    pub status_ring: Option<bool>,
    pub selected: bool,
    pub multi_select: bool,
    pub checked: bool,
    pub now: DateTime<Utc>,
}

// A live summary can arrive before its message page, even in the same second.
fn current_message(chat: &Chat) -> Option<&oxidezap_core::ChatMessage> {
    let message = chat.messages.last()?;
    if chat.preview_kind == Some(PreviewKind::Reaction) {
        return None;
    }
    if let Some(text) = &chat.last_message
        && *text != message.content
        && *text != message.preview_text()
    {
        return None;
    }
    Some(message)
}

fn activity(kind: PreviewKind, text: &str) -> Option<(IconName, String)> {
    let labeled = |icon, label: &str, text: &str| {
        let text = text.trim();
        Some((
            icon,
            if text.is_empty() {
                label.to_owned()
            } else {
                format!("{label} · {text}")
            },
        ))
    };
    match kind {
        PreviewKind::Poll { voters } => {
            let text = text.strip_prefix("📊 ").unwrap_or(text);
            if voters == 0 {
                return labeled(IconName::ListPlus, crate::tr!(PreviewPoll), text);
            }
            let noun = if voters == 1 {
                crate::tr!(PreviewVoter)
            } else {
                crate::tr!(PreviewVoters)
            };
            labeled(IconName::ListPlus, &format!("{voters} {noun}"), text)
        }
        PreviewKind::Event {
            responses,
            canceled,
        } => {
            if canceled {
                return labeled(IconName::Calendar, crate::tr!(EventCanceled), text);
            }
            if responses == 0 {
                return labeled(IconName::Calendar, crate::tr!(PreviewEvent), text);
            }
            let noun = if responses == 1 {
                crate::tr!(PreviewResponse)
            } else {
                crate::tr!(PreviewResponses)
            };
            labeled(IconName::Calendar, &format!("{responses} {noun}"), text)
        }
        PreviewKind::Business(kind) => {
            let (icon, label) = match kind {
                BusinessKind::Question => (IconName::MessageSquare, crate::tr!(PreviewQuestion)),
                BusinessKind::Response => (IconName::Reply, crate::tr!(BusinessResponse)),
                BusinessKind::List => (IconName::ListPlus, crate::tr!(PreviewList)),
                BusinessKind::Form => (IconName::CheckSquare, crate::tr!(PreviewForm)),
                BusinessKind::Carousel => (IconName::Grid, crate::tr!(PreviewCarousel)),
                BusinessKind::Buttons => (IconName::MessageSquare, crate::tr!(PreviewButtons)),
                BusinessKind::Template | BusinessKind::Interactive => {
                    return Some((IconName::MessageSquare, text.to_owned()));
                }
            };
            labeled(icon, label, text)
        }
        PreviewKind::Edited => labeled(IconName::Edit, crate::tr!(Edited), text),
        PreviewKind::ForwardedChannel => labeled(IconName::Megaphone, crate::tr!(Forwarded), text),
        PreviewKind::Revoked => Some((
            IconName::MinusCircle,
            crate::tr!(ThisMessageWasDeleted).to_owned(),
        )),
        PreviewKind::ViewOnce(kind) => Some((IconName::CircleDashed, kind.preview())),
        PreviewKind::Reaction => None,
    }
}

/// Infer an icon + clean label from a message or its raw text preview.
///
/// Handles:
/// - Typing indicator
/// - Stub / system notices (call, group changed, membership updates)
/// - Sticker & emoji reactions on the latest message
/// - Revoked messages, polls, contacts, sticker packs, albums, media, text
/// - Raw fallback strings including channel admin invites & reaction summaries
fn classify_preview(chat: &Chat, is_typing: bool) -> (Option<IconName>, bool, String) {
    if is_typing {
        return (None, false, "typing…".to_string());
    }
    let latest = current_message(chat);
    if let Some(kind) = chat
        .preview_kind
        .or_else(|| latest.and_then(|m| m.preview_kind()))
        && let Some((icon, label)) = activity(
            kind,
            chat.last_message
                .as_deref()
                .or_else(|| latest.map(|m| m.content.as_str()))
                .unwrap_or_default(),
        )
    {
        return (Some(icon), false, label);
    }
    if let Some(msg) = latest {
        // System messages never carry sender prefixes or delivery ticks.
        if let Some(notice) = &msg.system {
            let text = match notice {
                SystemNotice::Call(call) => call.summary(),
                SystemNotice::GroupChanged(desc) => desc.clone(),
                SystemNotice::GroupMembership(_) => {
                    if !msg.content.trim().is_empty() {
                        msg.content.clone()
                    } else {
                        "Group membership updated".to_string()
                    }
                }
            };
            return (None, false, text);
        }

        let prefix = if msg.is_from_me && chat.is_group && !msg.revoked {
            "You: "
        } else {
            ""
        };
        if !msg.contacts.is_empty() {
            return (
                Some(IconName::User),
                false,
                format!("{prefix}{}", msg.contacts[0].display_name),
            );
        }
        if let Some(pack) = &msg.sticker_pack {
            return (
                Some(IconName::Sticker),
                false,
                format!("{prefix}{}", pack.name),
            );
        }
        if let Some(album) = &msg.album
            && album.parent_album_id.is_none()
        {
            let total =
                u64::from(album.expected_image_count) + u64::from(album.expected_video_count);
            let text = if total > 0 {
                format!("{prefix}Album ({total})")
            } else {
                format!("{prefix}Album")
            };
            return (Some(IconName::Grid), false, text);
        }
        if let Some(media) = &msg.media {
            let is_sticker = media.media_type == MediaType::Sticker;
            let (icon, fallback) = match media.media_type {
                MediaType::Image => (IconName::Image, crate::tr!(Photo)),
                MediaType::Video => (IconName::Film, crate::tr!(Video)),
                MediaType::Audio => (IconName::Mic, crate::tr!(VoiceMessage)),
                MediaType::Document => (
                    IconName::FileText,
                    media.file_name.as_deref().unwrap_or(crate::tr!(Document)),
                ),
                MediaType::Sticker => (IconName::Sticker, crate::tr!(StickerText)),
            };
            let caption = media
                .caption
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!msg.content.trim().is_empty()).then_some(msg.content.as_str()));
            let label = caption.unwrap_or(fallback);
            return (Some(icon), is_sticker, format!("{prefix}{label}"));
        }
        let trimmed_content = msg.content.trim();
        if trimmed_content.eq_ignore_ascii_case("Channel admin invite") {
            return (
                Some(IconName::Channels),
                false,
                format!("{prefix}Channel admin invite"),
            );
        }
        return (None, false, format!("{prefix}{}", msg.content));
    }

    let raw = chat
        .last_message
        .as_deref()
        .unwrap_or_else(|| crate::tr!(NoMessages));
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("Channel admin invite") {
        return (
            Some(IconName::Channels),
            false,
            "Channel admin invite".to_string(),
        );
    }
    if trimmed.contains("reacted ") {
        if let Some((before, after)) = trimmed.split_once("webp:") {
            let prefix = before.trim_end();
            let suffix = after
                .find(' ')
                .map(|i| after[i..].trim())
                .unwrap_or_default();
            let label = if suffix.is_empty() {
                format!("{prefix}Sticker")
            } else {
                format!("{prefix} {suffix}")
            };
            return (Some(IconName::Sticker), true, label);
        }
        if trimmed.contains("to: \"Sticker")
            || trimmed.contains("to: \"[sticker]")
            || trimmed.contains("reacted [sticker]")
            || trimmed.contains("reacted Sticker")
        {
            return (Some(IconName::Sticker), true, trimmed.to_string());
        }
        return (None, false, trimmed.to_string());
    }
    const EMOJI_PREFIXES: &[(&str, IconName, bool, &str)] = &[
        ("📷", IconName::Image, false, "Photo"),
        ("🎥", IconName::Film, false, "Video"),
        ("🎤", IconName::Mic, false, "Voice message"),
        ("📄", IconName::FileText, false, "Document"),
        ("🎭", IconName::Sticker, true, "Sticker"),
        ("📊", IconName::ListPlus, false, "Poll"),
    ];
    for &(marker, icon, is_sticker, fallback) in EMOJI_PREFIXES {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            let rest = rest.trim();
            return (
                Some(icon),
                is_sticker,
                if rest.is_empty() {
                    fallback.to_string()
                } else {
                    rest.to_string()
                },
            );
        }
    }
    if trimmed == "[sticker]" {
        return (
            Some(IconName::Sticker),
            true,
            crate::tr!(StickerText).to_string(),
        );
    }
    (None, false, raw.to_string())
}

pub(crate) fn single_line_preview(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        collapsed
    } else {
        let truncated: String = collapsed.chars().take(max_chars).collect();
        format!("{}…", truncated.trim_end())
    }
}

pub(crate) fn format_timestamp(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let local_ts = ts.with_timezone(&Local);
    let local_now = now.with_timezone(&Local);
    if local_ts.date_naive() == local_now.date_naive() {
        local_ts.format("%H:%M").to_string()
    } else if local_now
        .date_naive()
        .signed_duration_since(local_ts.date_naive())
        .num_days()
        == 1
    {
        "Yesterday".to_string()
    } else if local_now
        .date_naive()
        .signed_duration_since(local_ts.date_naive())
        .num_days()
        < 7
    {
        local_ts.weekday().to_string()
    } else {
        local_ts.format("%d/%m/%y").to_string()
    }
}

/// 1. Profile element: avatar photo buffer / placeholder, stacked community+subgroup
///    avatars, active status ring, and disappearing-messages clock badge.
fn render_profile_element(
    chat: &Chat,
    display_name: &str,
    photo: Option<ImageSource>,
    parent_photo: Option<ImageSource>,
    status_ring: Option<bool>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let micro_size = Pixels::from(f32::from(metrics.icon_micro()).round());
    let small_size = Pixels::from(f32::from(metrics.icon_small()).round());
    let has_status = status_ring.is_some() || chat.status_count > 0;
    let has_unseen_status = status_ring.unwrap_or(chat.status_count > 0);
    let has_disappearing = chat.ephemeral_expiration.is_some_and(|s| s > 0);
    let is_subgroup = matches!(chat.group_hierarchy, Some(GroupHierarchy::Subgroup { .. }));
    let is_announcement = matches!(
        chat.group_hierarchy,
        Some(GroupHierarchy::Subgroup {
            kind: SubgroupKind::Announcement,
            ..
        })
    );

    let core_avatar = if is_subgroup {
        let back_size = metrics.avatar_header();
        let front_size = metrics.avatar_inline();
        let back = div()
            .size(back_size)
            .rounded(theme.radius_md)
            .bg(theme.primary_soft)
            .border_1()
            .border_color(theme.border_subtle)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(p_img) = parent_photo {
                img(p_img)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element()
            } else {
                svg()
                    .path(IconName::NavCommunities.path())
                    .size(small_size)
                    .flex_shrink_0()
                    .text_color(theme.primary)
                    .into_any_element()
            });

        let front = div()
            .absolute()
            .bottom_0()
            .right_0()
            .size(front_size)
            .rounded_full()
            .bg(if is_announcement {
                theme.primary_soft
            } else {
                theme.elevated
            })
            .border_2()
            .border_color(theme.surface)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(s_img) = photo {
                img(s_img)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element()
            } else if is_announcement {
                svg()
                    .path(IconName::Megaphone.path())
                    .size(micro_size)
                    .flex_shrink_0()
                    .text_color(theme.primary)
                    .into_any_element()
            } else {
                svg()
                    .path(IconName::Users.path())
                    .size(micro_size)
                    .flex_shrink_0()
                    .text_color(theme.secondary_foreground)
                    .into_any_element()
            });

        div()
            .relative()
            .size(metrics.avatar_row() + metrics.space_xs())
            .flex_shrink_0()
            .child(back)
            .child(front)
            .into_any_element()
    } else {
        let mut avatar = Avatar::user_placeholder().photo(photo);
        if chat.is_group && chat.avatar_cache_key.is_none() {
            avatar = avatar.group();
        } else if chat.avatar_cache_key.is_none() {
            avatar = Avatar::from_name(display_name);
        }
        avatar.into_any_element()
    };

    let ringed = if has_status {
        let jid = chat.jid.clone();
        let ring_color = if has_unseen_status {
            theme.primary
        } else {
            theme.muted_foreground.opacity(0.5)
        };
        div()
            .id(SharedString::from(format!("chat-avatar-st-{}", chat.jid)))
            .debug_selector(|| "chat-avatar-status".into())
            .flex_shrink_0()
            .p(metrics.space_xxs())
            .rounded_full()
            .border_2()
            .border_color(ring_color)
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                window.blur(cx);
                crate::components::status_page::open_chat_status(&jid, cx);
            })
            .child(core_avatar)
            .into_any_element()
    } else {
        core_avatar
    };

    div()
        .relative()
        .flex_shrink_0()
        .child(ringed)
        .when(has_disappearing, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .size(metrics.checkbox_size_sm())
                    .rounded_full()
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::Clock.path())
                            .size(micro_size)
                            .text_color(theme.muted_foreground),
                    ),
            )
        })
        .into_any_element()
}

/// 2. Identity element: optional parent community eyebrow, LID-free name, and timestamp.
#[allow(clippy::too_many_arguments)]
fn render_identity_element(
    display_name: String,
    is_verified: bool,
    community_parent: Option<String>,
    is_announcement: bool,
    time_label: String,
    emphasize: bool,
    mono_family: SharedString,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let badge_size = Pixels::from(f32::from(metrics.icon_small()).round());

    let has_community_parent = community_parent.is_some();
    let main_name = if is_announcement && community_parent.as_deref() == Some(display_name.as_str())
    {
        crate::tr!(Announcements).to_string()
    } else {
        display_name
    };

    let time_node = (!time_label.is_empty()).then(|| {
        div()
            .flex_shrink_0()
            .font_family(mono_family)
            .text_size(metrics.text_micro())
            .text_color(if emphasize {
                theme.primary
            } else {
                theme.muted_foreground
            })
            .child(time_label)
    });

    let (eyebrow_time, title_time) = if has_community_parent {
        (time_node, None)
    } else {
        (None, time_node)
    };

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .when_some(community_parent, |el, parent| {
            el.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(metrics.space_sm())
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics.text_micro())
                            .text_color(theme.muted_foreground)
                            .child(parent),
                    )
                    .when_some(eyebrow_time, |row, t| row.child(t)),
            )
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .min_w(Pixels::ZERO)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(metrics.text_strong())
                                .font_weight(if emphasize {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(theme.foreground)
                                .child(main_name),
                        )
                        .when(is_verified, |el| {
                            el.child(
                                svg()
                                    .path(IconName::VerifiedBadge.path())
                                    .size(badge_size)
                                    .flex_shrink_0()
                                    .text_color(theme.ring),
                            )
                        }),
                )
                .when_some(title_time, |el, t| el.child(t)),
        )
        .into_any_element()
}

/// 3. Preview element: outgoing delivery ticks, inline sticker thumbnail or media icon,
///    and single-line truncated preview text or typing state.
fn render_preview_element(
    preview_text: String,
    preview_icon: Option<IconName>,
    preview_sticker: Option<ImageSource>,
    is_sticker: bool,
    is_typing: bool,
    out_status: Option<MessageStatus>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_size = Pixels::from(f32::from(metrics.icon_small()).round());
    let sticker_thumb_size = Pixels::from(f32::from(metrics.icon_media()).round());
    let preview_color = if is_typing {
        theme.ring
    } else {
        theme.muted_foreground
    };

    let tick_el = out_status.map(|status| match status {
        MessageStatus::Read | MessageStatus::Played => svg()
            .path(IconName::CheckCheck.path())
            .size(icon_size)
            .flex_shrink_0()
            .text_color(theme.ring)
            .into_any_element(),
        MessageStatus::Delivered => svg()
            .path(IconName::CheckCheck.path())
            .size(icon_size)
            .flex_shrink_0()
            .text_color(theme.muted_foreground)
            .into_any_element(),
        MessageStatus::Pending => svg()
            .path(IconName::Clock.path())
            .size(icon_size)
            .flex_shrink_0()
            .text_color(theme.muted_foreground)
            .into_any_element(),
        MessageStatus::Sent => svg()
            .path(IconName::Check.path())
            .size(icon_size)
            .flex_shrink_0()
            .text_color(theme.muted_foreground)
            .into_any_element(),
        MessageStatus::Failed => svg()
            .path(IconName::MinusCircle.path())
            .size(icon_size)
            .flex_shrink_0()
            .text_color(theme.danger)
            .into_any_element(),
    });

    let sticker_or_icon = if is_sticker && let Some(src) = preview_sticker {
        Some(
            img(src)
                .size(sticker_thumb_size)
                .flex_shrink_0()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
        )
    } else {
        preview_icon.map(|ic| {
            svg()
                .path(ic.path())
                .size(icon_size)
                .flex_shrink_0()
                .text_color(theme.muted_foreground)
                .into_any_element()
        })
    };

    let content = if crate::emoji::ranges(&preview_text).is_empty() {
        div()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(preview_text)
            .into_any_element()
    } else {
        crate::emoji::render_inline_text(preview_text, metrics.text_secondary()).into_any_element()
    };

    div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .flex()
        .items_center()
        .gap(metrics.space_xs())
        .text_size(metrics.text_secondary())
        .text_color(preview_color)
        .when_some(tick_el, |el, tick| el.child(tick))
        .when_some(sticker_or_icon, |el, node| el.child(node))
        .child(div().flex_1().min_w(Pixels::ZERO).child(content))
        .into_any_element()
}

/// 4. App state element: muted, pinned, unread counter (`99+` cap), and manual-unread dot.
fn render_app_state_element(
    is_muted: bool,
    is_pinned: bool,
    unread: u32,
    manual_unread: bool,
    mono_family: SharedString,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_size = Pixels::from(f32::from(metrics.icon_small()).round());

    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .when(is_muted, |el| {
            el.child(
                svg()
                    .path(IconName::BellOff.path())
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
        })
        .when(is_pinned, |el| {
            el.child(
                svg()
                    .path(IconName::Pin.path())
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
        })
        .when(unread > 0, |el| {
            let label = if unread > 99 {
                "99+".to_string()
            } else {
                unread.to_string()
            };
            el.child(
                div()
                    .min_w(metrics.checkbox_size())
                    .h(metrics.checkbox_size())
                    .px(metrics.space_xs())
                    .rounded_full()
                    .bg(theme.primary)
                    .font_family(mono_family)
                    .text_color(theme.primary_foreground)
                    .text_size(metrics.text_micro())
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(label),
            )
        })
        .when(unread == 0 && manual_unread, |el| {
            el.child(div().size(metrics.dot()).rounded_full().bg(theme.primary))
        })
        .into_any_element()
}

// Preserve variable row heights for scroll layout. Resolving offscreen photos
// on each cache notification would cycle the same images through the LRU.
fn viewport_row(
    height: Pixels,
    build: impl FnOnce(&mut App) -> gpui::AnyElement + 'static,
) -> gpui::AnyElement {
    gpui::canvas(
        move |bounds, window, cx| {
            if bounds.size.width <= Pixels::ZERO
                || bounds.size.height <= Pixels::ZERO
                || !bounds.intersects(&window.content_mask().bounds)
            {
                return None;
            }
            let mut row = build(cx);
            row.prepaint_as_root(
                bounds.origin,
                bounds.size.map(gpui::AvailableSpace::Definite),
                window,
                cx,
            );
            Some(row)
        },
        |_, row, window, cx| {
            if let Some(mut row) = row {
                row.paint(window, cx);
            }
        },
    )
    .w_full()
    .h(height)
    .flex_shrink_0()
    .into_any_element()
}

fn sticker_preview(chat: &Chat, cx: &mut App) -> Option<ImageSource> {
    let msg = current_message(chat).filter(|msg| msg.view_once.is_none())?;
    let media = msg
        .media
        .as_ref()
        .filter(|m| m.media_type == MediaType::Sticker)?;
    let preview = crate::stores::timeline(cx)
        .read(cx)
        .downloaded_media_for(&msg.id)
        .and_then(|b| crate::utils::decode_photo_buffer_preview(&b))
        .or_else(|| {
            let client = crate::stores::session(cx).read(cx).client_arc()?;
            let key = media
                .cache_key
                .as_deref()
                .or(media.preview_cache_key.as_deref())?;
            client.media_cache().static_image_source(key)
        });
    if preview.is_none()
        && let Some(dl) = media.downloadable.clone()
    {
        crate::hooks::ensure_message_media_downloaded(msg.id.clone(), dl, cx);
    }
    preview
}

pub fn render_chat_row(
    props: RowProps,
    on_select: impl Fn(&mut gpui::Window, &mut App) + 'static,
    on_context: impl Fn(gpui::Point<Pixels>, &mut gpui::Window, &mut App) + 'static,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = cx.product().metrics;
    let height = if props.community_parent.is_some() {
        metrics.chat_row_height() + metrics.space_md()
    } else {
        metrics.chat_row_height()
    };
    viewport_row(height, move |cx| {
        let preview = if props.show_sticker {
            sticker_preview(&props.chat, cx)
        } else {
            None
        };
        render_visible_row(props, preview, on_select, on_context, cx)
    })
}

fn render_visible_row(
    props: RowProps,
    preview_sticker: Option<ImageSource>,
    on_select: impl Fn(&mut gpui::Window, &mut App) + 'static,
    on_context: impl Fn(gpui::Point<Pixels>, &mut gpui::Window, &mut App) + 'static,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let mono_family = theme.mono_font_family.clone();

    let chat = props.chat;
    let jid = chat.jid.clone();
    let time_label = chat
        .last_message_time
        .map(|ts| format_timestamp(ts, props.now))
        .unwrap_or_default();

    let last_msg = current_message(&chat);
    let is_typing = props.presence.is_some();
    let out_status = if is_typing {
        None
    } else {
        last_msg.and_then(|msg| (msg.is_from_me && msg.system.is_none()).then_some(msg.status))
    };
    let (preview_icon, is_sticker, raw_preview) = classify_preview(&chat, is_typing);
    let preview_text = single_line_preview(&raw_preview, 56);

    let is_pinned = chat.pinned_at.is_some();
    let is_muted = crate::utils::mute_active(chat.muted_until, props.now);
    let is_announcement = matches!(
        chat.group_hierarchy,
        Some(GroupHierarchy::Subgroup {
            kind: SubgroupKind::Announcement,
            ..
        })
    );
    let unread = chat.unread_count;
    let manual_unread = chat.manually_unread;
    let emphasize = unread > 0 || manual_unread;

    let photo = crate::hooks::resolve_avatar_image(chat.avatar_cache_key.as_deref(), cx);
    let parent_photo = crate::hooks::resolve_avatar_image(props.parent_avatar_key.as_deref(), cx);

    let bg = if props.selected {
        theme.list_active
    } else {
        theme.surface.opacity(0.0)
    };
    let hover_bg = if props.selected {
        theme.list_active
    } else {
        theme.list_hover
    };
    let micro_size = Pixels::from(f32::from(metrics.icon_micro()).round());

    let profile_el = render_profile_element(
        &chat,
        &props.display_name,
        photo,
        parent_photo,
        props.status_ring,
        cx,
    );
    let is_verified = crate::stores::chats::is_meta_ai_jid(&chat.jid);
    let identity_el = render_identity_element(
        props.display_name,
        is_verified,
        props.community_parent,
        is_announcement,
        time_label,
        emphasize,
        mono_family.clone(),
        cx,
    );
    let preview_el = render_preview_element(
        preview_text,
        preview_icon,
        preview_sticker,
        is_sticker,
        is_typing,
        out_status,
        cx,
    );
    let state_el =
        render_app_state_element(is_muted, is_pinned, unread, manual_unread, mono_family, cx);

    div()
        .id(SharedString::from(format!("chat-row-{jid}")))
        .relative()
        .w_full()
        .flex_shrink_0()
        .h_full()
        .overflow_hidden()
        .px(metrics.chat_row_padding_x())
        .py(metrics.space_md())
        .rounded(theme.radius_md)
        .bg(bg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, window, cx| on_select(window, cx))
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .when(props.multi_select, |el| {
            el.child(
                div()
                    .size(metrics.checkbox_size())
                    .flex_shrink_0()
                    .rounded(theme.radius_sm)
                    .border_1()
                    .border_color(if props.checked {
                        theme.primary
                    } else {
                        theme.border
                    })
                    .bg(if props.checked {
                        theme.primary
                    } else {
                        theme.surface.opacity(0.0)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(props.checked, |el| {
                        el.child(
                            svg()
                                .path(IconName::Check.path())
                                .size(micro_size)
                                .text_color(theme.primary_foreground),
                        )
                    }),
            )
        })
        .child(profile_el)
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .child(identity_el)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics.space_md())
                        .child(preview_el)
                        .child(state_el),
                ),
        )
        .when(!props.multi_select, |el| {
            el.child(secondary_press(move |position, window, cx| {
                on_context(position, window, cx);
            }))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::single_line_preview;

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn avatar_status_click_opens_the_active_slide_without_selecting_the_chat(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::stores;
        use gpui::{div, prelude::*, px, size};
        use oxidezap_core::{STATUS_BROADCAST_JID, fixtures};
        struct Row;
        impl Render for Row {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let chat = stores::chats(cx)
                    .read(cx)
                    .chat_by_jid(fixtures::PEER)
                    .unwrap();
                div()
                    .id("chat")
                    .size_full()
                    .on_click(|_, _, _| panic!("avatar click selected the chat"))
                    .child(super::render_profile_element(
                        &chat, "Contact", None, None, None, cx,
                    ))
            }
        }
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            let mut chat = fixtures::chat(fixtures::PEER, 0);
            chat.status_count = 1;
            stores::chats(cx).update(cx, |s, cx| {
                s.set_test_chats(vec![chat], cx);
                s.apply_phones_resolved(
                    vec![(fixtures::PEER_LID.into(), fixtures::PEER.into())],
                    cx,
                );
            });
            let mut slide = fixtures::message("one", fixtures::PEER_LID, "hello");
            slide.timestamp = oxidezap_core::time::now_utc();
            stores::timeline(cx).update(cx, |s, cx| {
                s.set_test_messages(STATUS_BROADCAST_JID, vec![slide], cx)
            });
        });
        let handle = cx.open_window(size(px(340.), px(196.)), |_, _| Row);
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let bounds = visual.debug_bounds("chat-avatar-status").unwrap();
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
        handle
            .update(&mut visual, |_, _, cx| {
                let state = stores::status(cx);
                let viewer = state.read(cx).viewer().unwrap();
                assert_eq!(viewer.author_jid, fixtures::PEER_LID);
                assert_eq!(viewer.message_id, "one");
                assert!(state.read(cx).is_watched("one"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn chat_repaints_only_demand_images_inside_the_scrolled_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{div, point, prelude::*, px, size};
        use std::{cell::RefCell, rc::Rc};
        struct Rows(gpui::ScrollHandle, Rc<RefCell<Vec<usize>>>);
        impl Render for Rows {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .id("rows")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.0)
                    .flex()
                    .flex_col()
                    .child(super::viewport_row(px(0.), |_| {
                        panic!("zero-height row was painted")
                    }))
                    .children((0..300).map(|ix| {
                        let demands = self.1.clone();
                        let height = px(if ix % 2 == 0 { 30. } else { 20. });
                        super::viewport_row(height, move |_| {
                            demands.borrow_mut().push(ix);
                            div().size_full().into_any_element()
                        })
                    }))
            }
        }
        let scroll = gpui::ScrollHandle::new();
        let demands = Rc::new(RefCell::new(Vec::new()));
        let handle = cx.open_window(size(px(300.), px(49.)), |_, _| {
            Rows(scroll.clone(), demands.clone())
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        for (offset, expected) in [
            (0., vec![0, 1]),
            (5010., vec![200, 201, 202]),
            (0., vec![0, 1]),
        ] {
            demands.borrow_mut().clear();
            scroll.set_offset(point(px(0.), px(-offset)));
            visual.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            assert_eq!(*demands.borrow(), expected);
        }
    }

    #[test]
    fn typed_activity_previews_win_over_cached_rows_and_hide_private_bodies() {
        use super::{IconName, classify_preview};
        use oxidezap_core::{BusinessKind, PreviewKind, fixtures};
        let mut chat = fixtures::chat_with(
            fixtures::GROUP,
            1,
            vec![fixtures::message("old", fixtures::PEER, "old content")],
        );
        chat.last_message = Some("Where?".into());
        chat.preview_kind = Some(PreviewKind::Poll { voters: 2 });
        let (icon, _, text) = classify_preview(&chat, false);
        assert_eq!(icon, Some(IconName::ListPlus));
        assert!(text.contains('2') && text.ends_with("Where?"));
        chat.preview_kind = Some(PreviewKind::Event {
            responses: 3,
            canceled: false,
        });
        assert!(classify_preview(&chat, false).2.contains('3'));
        chat.preview_kind = Some(PreviewKind::Event {
            responses: 3,
            canceled: true,
        });
        assert!(
            classify_preview(&chat, false)
                .2
                .contains(crate::tr!(EventCanceled))
        );
        chat.preview_kind = Some(PreviewKind::Business(BusinessKind::Response));
        assert!(
            classify_preview(&chat, false)
                .2
                .contains(crate::tr!(BusinessResponse))
        );
        chat.preview_kind = Some(PreviewKind::ViewOnce(oxidezap_core::ViewOnceKind::Text));
        assert_eq!(classify_preview(&chat, false).2, "① Text");
        assert!(!classify_preview(&chat, true).2.contains("Where?"));
        chat.preview_kind = Some(PreviewKind::Reaction);
        chat.last_message = Some("Someone reacted 🎭".into());
        assert_eq!(classify_preview(&chat, false).2, "Someone reacted 🎭");
        chat.last_message = Some("Where?".into());
        chat.preview_kind = None;
        assert_eq!(classify_preview(&chat, false).2, "Where?");
    }

    #[test]
    fn single_line_preview_collapses_newlines_and_truncates_with_ellipsis() {
        assert_eq!(
            single_line_preview("line 1\n\nline 2\tline 3", 50),
            "line 1 line 2 line 3"
        );
        let long = "For the Lord hath created a new thing on the earth today and tomorrow";
        let clipped = single_line_preview(long, 30);
        assert!(clipped.ends_with('…'));
        assert!(clipped.chars().count() <= 31);
        assert!(!clipped.contains('\n'));
    }
}
