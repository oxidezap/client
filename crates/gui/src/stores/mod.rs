//! Zustand-like domain stores installed as a single GPUI [`Global`] (`AppStores`).
//!
//! `stores` is 100% headless: it never imports `hooks/`, `widgets/`, `components/`, or `screens/`.

pub mod calls;
pub mod chats;
pub mod intro;
pub mod nav;
pub mod session;
pub mod status;
pub mod stickers;
pub mod timeline;
pub mod ui;

use gpui::{App, AppContext as _, Entity, Global};

#[allow(unused_imports)]
pub use chats::{
    ChatListFilter, ChatListSubPage, ChatsStore, CommunityGroup, DisappearingOption,
    GroupPermissionField, GroupPermissions, WorkspaceDestination,
};
pub use intro::{AuthMethod, CardMode, IntroStore};
pub use nav::{NavPage, NavStore};
pub use session::{SessionStore, generate_qr_png};
#[allow(unused_imports)]
pub use status::{
    DEFAULT_STATUS_DURATION_MS, PickedStatusMedia, StatusComposerState, StatusMediaFilter,
    StatusMediaTool, StatusPrivacyOption, StatusStore, StatusSubPage, StatusViewerState,
};
pub use stickers::StickersStore;
#[allow(unused_imports)]
pub use timeline::{MediaHubEntry, TimelineStore};
pub use ui::{LayoutMode, UiStore};

/// Central registry of independent, observable store slices.
pub struct AppStores {
    pub calls: Entity<calls::CallsStore>,
    pub session: Entity<SessionStore>,
    pub intro: Entity<IntroStore>,
    pub nav: Entity<NavStore>,
    pub ui: Entity<UiStore>,
    pub chats: Entity<ChatsStore>,
    pub status: Entity<StatusStore>,
    pub stickers: Entity<StickersStore>,
    pub timeline: Entity<TimelineStore>,
}

impl Global for AppStores {}

/// Initialize all store slices and wire cross-store reactions once at startup.
pub fn init(cx: &mut App) {
    let session = cx.new(|_| SessionStore::new());
    let intro = cx.new(|_| IntroStore::new());
    let nav = cx.new(|_| NavStore::new());
    let ui = cx.new(|_| UiStore::new());
    let chats = cx.new(|_| ChatsStore::new());
    let status = cx.new(|_| StatusStore::new());
    let stickers = cx.new(|_| StickersStore::new());
    let timeline = cx.new(|_| TimelineStore::new());

    // Keep IntroStore synchronized with live AppState (auto-skipping Welcome
    // when an already-linked daemon advances to Syncing / Connected / Offline).
    let intro_ref = intro.downgrade();
    cx.observe(&session, move |session, cx| {
        let state = session.read(cx).app_state().clone();
        let _ = intro_ref.update(cx, |intro, cx| {
            intro.sync_with_app_state(&state, cx);
        });
    })
    .detach();

    let calls = cx.new(|_| calls::CallsStore::default());
    cx.set_global(AppStores {
        calls,
        session,
        intro,
        nav,
        ui,
        chats,
        status,
        stickers,
        timeline,
    });
}

/// Access the live [`StickersStore`] slice.
pub fn stickers(cx: &App) -> Entity<StickersStore> {
    cx.global::<AppStores>().stickers.clone()
}

/// Access the live [`SessionStore`] slice.
pub fn session(cx: &App) -> Entity<SessionStore> {
    cx.global::<AppStores>().session.clone()
}

/// Access the [`IntroStore`] slice.
pub fn intro(cx: &App) -> Entity<IntroStore> {
    cx.global::<AppStores>().intro.clone()
}

/// Access the [`NavStore`] slice.
pub fn nav(cx: &App) -> Entity<NavStore> {
    cx.global::<AppStores>().nav.clone()
}

/// Access the [`UiStore`] slice.
pub fn ui(cx: &App) -> Entity<UiStore> {
    cx.global::<AppStores>().ui.clone()
}

/// Access the [`ChatsStore`] slice.
pub fn chats(cx: &App) -> Entity<ChatsStore> {
    cx.global::<AppStores>().chats.clone()
}

/// Access the [`StatusStore`] slice.
pub fn status(cx: &App) -> Entity<StatusStore> {
    cx.global::<AppStores>().status.clone()
}

/// Access the [`TimelineStore`] slice.
pub fn timeline(cx: &App) -> Entity<TimelineStore> {
    cx.global::<AppStores>().timeline.clone()
}

pub fn calls(cx: &App) -> Entity<calls::CallsStore> {
    cx.global::<AppStores>().calls.clone()
}
