//! Universal layered UI elements (`SubChild` containers & `Content` primitives).
//!
//! Every component resolves dimensions from [`crate::theme::Metrics`]
//! (`Pixels::ZERO`, `metrics.hairline()`) and colours from `cx.theme()` /
//! `cx.product()`.

mod avatar;
mod containers;
mod controls;
mod feedback;
mod media;
mod navigation;

pub use avatar::{AvatarNode, AvatarPresence, Presence, STATUS_RING_FULL_AT, avatar_inner_size};
pub use containers::{Card, DrawerLayer, ModalDialog, Panel, ScrollPane, Section};
pub use controls::{
    ActionButton, ButtonTone, IconButton, ListRow, SearchField, SelectionCheckbox, ToggleRow,
};
pub use feedback::{
    BadgePill, BannerStrip, EmptyState, KeycapHint, NoticeToast, NoticeTone, ShortcutHint,
    SkeletonShimmer, VerifiedBadge,
};
pub use media::{MediaFrame, RichTextNode, StatusTicks};
pub use navigation::{FilterBar, PageHeader, UnderlineTabBar, filter_chip};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Metrics;
    use crate::ui::layers::{LayerNode, LayerTier};
    use crate::ui::modifiers::{SpacingScale, SurfaceRole};
    use crate::ui::rich_text::BubbleText;
    use gpui::{IntoElement, ParentElement as _, Render, TestAppContext, Window, div, px, size};
    use gpui_component::IconName;
    use oxidezap_core::MessageStatus;

    #[test]
    fn subchild_and_content_tier_declarations_and_ring_math() {
        assert_eq!(Panel::TIER, LayerTier::SubChild);
        assert_eq!(PageHeader::TIER, LayerTier::SubChild);
        assert_eq!(Section::TIER, LayerTier::SubChild);
        assert_eq!(Card::TIER, LayerTier::SubChild);
        assert_eq!(ScrollPane::TIER, LayerTier::SubChild);
        assert_eq!(FilterBar::TIER, LayerTier::SubChild);
        assert_eq!(UnderlineTabBar::TIER, LayerTier::SubChild);
        assert_eq!(BannerStrip::TIER, LayerTier::SubChild);
        assert_eq!(NoticeToast::TIER, LayerTier::SubChild);
        assert_eq!(DrawerLayer::TIER, LayerTier::SubChild);
        assert_eq!(ModalDialog::TIER, LayerTier::SubChild);

        assert_eq!(AvatarNode::TIER, LayerTier::Content);
        assert_eq!(ListRow::TIER, LayerTier::Content);
        assert_eq!(ActionButton::TIER, LayerTier::Content);
        assert_eq!(IconButton::TIER, LayerTier::Content);
        assert_eq!(SearchField::TIER, LayerTier::Content);
        assert_eq!(SelectionCheckbox::TIER, LayerTier::Content);
        assert_eq!(ToggleRow::TIER, LayerTier::Content);
        assert_eq!(BadgePill::TIER, LayerTier::Content);
        assert_eq!(RichTextNode::TIER, LayerTier::Content);
        assert_eq!(StatusTicks::TIER, LayerTier::Content);
        assert_eq!(MediaFrame::TIER, LayerTier::Content);
        assert_eq!(EmptyState::TIER, LayerTier::Content);
        assert_eq!(SkeletonShimmer::TIER, LayerTier::Content);
        assert_eq!(KeycapHint::TIER, LayerTier::Content);
        assert_eq!(VerifiedBadge::TIER, LayerTier::Content);

        assert_eq!(STATUS_RING_FULL_AT, 8);

        let metrics = Metrics::default();
        let inner = avatar_inner_size(
            metrics.avatar_row(),
            metrics.ring_thickness(),
            metrics.ring_gap(),
            &metrics,
        );
        assert!(inner < metrics.avatar_row());
        assert!(inner >= metrics.hairline());

        // Extreme tiny outer size must clamp to hairline(), never negative or zero.
        let clamped = avatar_inner_size(px(2.0), px(5.0), px(5.0), &metrics);
        assert_eq!(clamped, metrics.hairline());

        let av = AvatarNode::new("id-1", "Alice", metrics.avatar_row()).status_ring(5, 2);
        assert_eq!(av.ring_counts(), Some((5, 2)));

        let row = ListRow::new("row-1", metrics)
            .selected(true)
            .disabled(false);
        assert!(row.is_selected());
    }

    #[gpui::test]
    fn universal_elements_compose_and_render_across_all_variants(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
        });

        struct ElementsShowcase;
        impl Render for ElementsShowcase {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let m = Metrics::default();
                ScrollPane::new("showcase-scroll", m)
                    .surface(SurfaceRole::Background)
                    .padding(SpacingScale::Md)
                    .gap(SpacingScale::Md)
                    .child(
                        BannerStrip::new(m)
                            .tone(SurfaceRole::Warning)
                            .leading(BadgePill::new("Offline", m).tone(SurfaceRole::Danger))
                            .trailing(ActionButton::new("btn-retry").outline().label("Retry"))
                            .child(div().child("Reconnecting")),
                    )
                    .child(
                        FilterBar::new(m)
                            .child(filter_chip(
                                "chip-all",
                                "All",
                                None,
                                true,
                                m,
                                |_, _, _| {},
                                cx,
                            ))
                            .child(filter_chip(
                                "chip-unread",
                                "Unread",
                                Some(3),
                                false,
                                m,
                                |_, _, _| {},
                                cx,
                            )),
                    )
                    .child(
                        UnderlineTabBar::new(m)
                            .tab("tab-media", "Media", true, |_, _, _| {})
                            .tab("tab-docs", "Docs", false, |_, _, _| {}),
                    )
                    .child(
                        Section::new("Contacts", m)
                            .subtitle("Active")
                            .accessory(KeycapHint::new("Ctrl+K", m))
                            .child(
                                ListRow::new("contact-1", m)
                                    .selected(true)
                                    .leading(
                                        AvatarNode::new("u1", "Bob", m.avatar_row())
                                            .status_ring(4, 2)
                                            .presence(Some(Presence::Online))
                                            .child(div().child("overlay")),
                                    )
                                    .body(div().child("Bob"))
                                    .trailing(VerifiedBadge::new(m))
                                    .trailing(SelectionCheckbox::new("chk-1", true, m))
                                    .trailing(StatusTicks::new(
                                        MessageStatus::Read,
                                        m.icon_small(),
                                    )),
                            )
                            .child(
                                ListRow::new("contact-2", m)
                                    .disabled(true)
                                    .leading(
                                        AvatarNode::new("g1", "Team", m.avatar_row()).group(true),
                                    )
                                    .body(div().child("Team"))
                                    .trailing(
                                        SkeletonShimmer::new(m.space_xxl(), m.space_md(), m)
                                            .pulse("skel-demo"),
                                    ),
                            ),
                    )
                    .child(
                        DrawerLayer::new(m)
                            .header(PageHeader::new("Media", m).subtitle("2 items").back_button(
                                "hdr-back",
                                "Back",
                                |_, _, _| {},
                            ))
                            .footer(ActionButton::new("btn-close").primary().label("Done"))
                            .child(
                                MediaFrame::new("mf-1", m)
                                    .already_settled(false)
                                    .width(m.media_max_size_compact())
                                    .height(m.preset_preview_height())
                                    .bordered(true)
                                    .child(ActionButton::new("mf-play").danger().label("Play")),
                            ),
                    )
                    .child(
                        Card::new(m)
                            .elevated(true)
                            .interactive(true)
                            .child(
                                RichTextNode::new(
                                    BubbleText::of("See https://example.com"),
                                    std::sync::Arc::<str>::from("card-msg"),
                                    0,
                                )
                                .from_me(true),
                            )
                            .child(
                                StatusTicks::new(MessageStatus::Read, m.icon_small())
                                    .on_accent(true),
                            ),
                    )
                    .child(
                        EmptyState::new("Nothing selected")
                            .description("Choose an item")
                            .icon(IconName::Inbox)
                            .shortcut("Enter", "Open")
                            .action("Refresh", |_, _| {})
                            .child(NoticeToast::new(7, "Tip", m).tone(NoticeTone::Info)),
                    )
            }
        }

        let handle = cx.open_window(size(px(800.0), px(700.0)), |_, _| ElementsShowcase);
        let visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
    }

    /// Regression lint guard: ensures no raw `px(...)` or colour constructor
    /// literals sneak back into non-test code under `src/features/` or
    /// `src/ui/` outside the explicitly documented allowlist.
    #[test]
    fn no_hardcoded_px_or_colour_literals_in_ui() {
        use std::fs;
        use std::path::{Path, PathBuf};

        fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect_rs(&path, out);
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(path);
                }
            }
        }

        fn contains_raw_call(line: &str, name: &str) -> bool {
            let needle = format!("{name}(");
            let mut search_from = 0;
            while let Some(rel_idx) = line[search_from..].find(&needle) {
                let idx = search_from + rel_idx;
                let prev = line[..idx].chars().next_back();
                let is_ident_boundary =
                    prev.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '.');
                if is_ident_boundary {
                    return true;
                }
                search_from = idx + needle.len();
            }
            false
        }

        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&src_root.join("features"), &mut files);
        collect_rs(&src_root.join("ui"), &mut files);
        files.sort();

        // OS window-frame geometry constants live in window_chrome.rs.
        let px_allowlist = ["ui/window_chrome.rs"];
        // Content-colour exceptions: QR raster, user-picked emoji swatches,
        // and theme preset preview cards.
        let colour_allowlist = [
            "features/pairing.rs",
            "features/chat_list/mod.rs",
            "features/settings/appearance.rs",
        ];
        let colour_fns = [
            "rgb", "rgba", "hsla", "white", "black", "red", "blue", "green", "yellow",
        ];

        let mut violations = Vec::new();
        for path in files {
            let rel = path
                .strip_prefix(&src_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let content = fs::read_to_string(&path).expect("read source file");
            let allow_px = px_allowlist.contains(&rel.as_str());
            let allow_colour = colour_allowlist.contains(&rel.as_str());

            for (idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("#[cfg(test)]") {
                    break;
                }
                if trimmed.starts_with("//") {
                    continue;
                }
                if !allow_px && contains_raw_call(line, "px") {
                    violations.push(format!("{rel}:{}: hardcoded px(): {trimmed}", idx + 1));
                }
                if !allow_colour {
                    for name in colour_fns {
                        if contains_raw_call(line, name) {
                            violations
                                .push(format!("{rel}:{}: hardcoded {name}(): {trimmed}", idx + 1));
                        }
                    }
                }
            }
        }

        assert!(
            violations.is_empty(),
            "Found disallowed hardcoded UI literals:\n{}",
            violations.join("\n")
        );
    }
}
