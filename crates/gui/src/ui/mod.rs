//! Universal layered UI system (`Parent -> Child -> SubChild -> Content(Parent)`).
//!
//! `ui` is strictly decoupled from `crate::state`, `crate::session`, and
//! `crate::features`. All sizing derives from [`crate::theme::Metrics`] and
//! all colours derive from `cx.theme()` / `cx.product()`.

pub mod datetime_picker;
pub mod elements;
pub mod icons;
pub mod layers;
pub mod modifiers;
pub mod motion;
pub mod parts;
pub mod responsive;
pub mod rich_text;
pub mod rich_text_selection;
pub mod status_ticks;
pub mod sticker;
#[cfg(not(target_family = "wasm"))]
pub mod window_chrome;

#[allow(unused_imports)]
pub use datetime_picker::{DateTimeState, DateTimeUpdate, month_grid_days, render_datetime_picker};
#[allow(unused_imports)]
pub use elements::{
    ActionButton, AvatarNode, AvatarPresence, BadgePill, BannerStrip, ButtonTone, Card,
    DrawerLayer, EmptyState, FilterBar, IconButton, KeycapHint, ListRow, MediaFrame, ModalDialog,
    NoticeToast, NoticeTone, PageHeader, Panel, Presence, RichTextNode, STATUS_RING_FULL_AT,
    ScrollPane, SearchField, Section, SelectionCheckbox, ShortcutHint, SkeletonShimmer,
    StatusTicks, ToggleRow, UnderlineTabBar, VerifiedBadge, avatar_inner_size, filter_chip,
};
pub use icons::ProductIcon;
#[allow(unused_imports)]
pub use layers::{
    CenteredStage, LayerNode, LayerTier, NavRailItem, NavRailLayer, OverlayKind, OverlayLayer,
    SettingsLayout, SplitShell,
};
#[allow(unused_imports)]
pub use modifiers::{LayeredElementExt, RadiusRole, SpacingScale, SurfaceRole};
#[allow(unused_imports)]
pub use motion::{
    DETAIL_MS, MEDIA_FADE_MS, MediaRevealTracker, OVERLAY_MS, PAGE_MS, POPOVER_MS, TOGGLE_MS,
    TransitionFrame, TransitionKind, TransitionTracker, animate_layer, ease_smooth, ease_snap,
    media_reveal, media_reveal_settled, toggle_switch,
};
#[allow(unused_imports)]
pub use responsive::{
    AdaptiveSplit, Breakpoint, MobilePanel, ResponsiveGrid, ResponsiveLayout, ResponsiveStack,
};
#[allow(unused_imports)]
pub use rich_text::{
    BubbleText, BusinessText, RichTextTone, render_message_segment,
    render_message_segment_with_tone, render_rich_text,
};
#[allow(unused_imports)]
pub use rich_text_selection::{
    MessageSelection, MessageTextSegment, RetainedSelectionKeepalive,
    active_selection_message_snapshots, forget_window_selection_registry,
};
#[allow(unused_imports)]
pub use status_ticks::{bubble_status_ticks, status_ticks};
pub use sticker::sticker;

/// A click callback a render helper hands to an element.
pub type ClickHandler = Box<dyn Fn(&mut gpui::Window, &mut gpui::App) + 'static>;
