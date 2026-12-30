//! Domain-aware components composed strictly from `crate::widgets` 4-tier elements.

pub mod archived_page;
pub mod brand_hero;
pub mod calls_page;
pub mod channels_page;
pub mod chat_list;
pub mod chat_view;
pub mod communities_page;
pub mod media_modal;
pub mod nav_pages;
pub mod nav_rail;
pub mod pairing_card;
pub mod quick_prefs;
pub mod recovery_card;
pub mod settings;
pub mod startup_progress;
pub mod status_page;

pub use archived_page::{ArchivedPage, render_archived_detail};
pub use brand_hero::BrandHero;
pub use calls_page::{CallsPage, render_calls_detail};
pub use channels_page::{ChannelsPage, render_channels_detail};
pub use chat_list::ChatListColumn;
pub use chat_view::ChatView;
pub use communities_page::{CommunitiesPage, render_communities_detail};
pub use media_modal::MediaModal;
pub use nav_pages::render_profile;
pub use nav_rail::NavRail;
pub use pairing_card::PairingCard;
pub use quick_prefs::QuickPrefsBar;
pub use recovery_card::{RecoveryCard, RecoveryKind};
pub use startup_progress::{StartupProgressCard, StartupStep};
pub use status_page::{StatusOverlay, StatusPage, render_status_detail};
