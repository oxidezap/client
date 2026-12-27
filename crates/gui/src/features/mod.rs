//! Redesigned `crates/gui` feature screens, shells, overlays, and views.
//!
//! Every view composes strictly through the 4-tier layered traversal system in
//! `crate::ui` (`Parent -> Child -> SubChild -> Content(Parent)`), resolves all
//! colours from `cx.theme()` / `cx.product()`, and resolves all dimensions from
//! [`crate::theme::Metrics`].

pub mod call_overlay;
pub mod channel_info;
pub mod chat_header;
pub mod chat_item;
pub mod chat_list;
pub mod communities;
pub mod composer;
pub mod composer_picker;
pub mod contact_info;
pub mod conversation_search;
pub mod emoji_picker;
pub mod error;
pub mod group_info;
pub mod logged_out;
pub mod media_gallery;
pub mod message_bubble;
pub mod overlays;
pub mod pairing;
pub mod plugin_ui;
pub mod root;
pub mod settings;
pub mod shell;
pub mod startup;
pub mod status;
pub mod timeline;
pub mod viewer;

#[allow(unused_imports)]
pub use call_overlay::render_call_overlay;
#[allow(unused_imports)]
pub use chat_header::render_chat_header;
#[allow(unused_imports)]
pub use chat_item::render_chat_item;
#[allow(unused_imports)]
pub use chat_list::{ChatListProps, render_chat_list};
#[allow(unused_imports)]
pub use composer::InputAreaView;
#[allow(unused_imports)]
pub use conversation_search::render_conversation_search;
#[allow(unused_imports)]
pub use error::{render_error_view, render_refused_view};
#[allow(unused_imports)]
pub use logged_out::render_logged_out_view;
#[allow(unused_imports)]
pub use message_bubble::{BubbleProps, render_encryption_notice, render_message_bubble};
#[allow(unused_imports)]
pub use overlays::{
    PastePreviewProps, render_forward_pick, render_message_delete, render_offline_strip,
    render_paste_preview, render_selection_bar,
};
#[allow(unused_imports)]
pub use pairing::render_pairing_view;
#[allow(unused_imports)]
pub use plugin_ui::PluginContext;
#[allow(unused_imports)]
pub use settings::render_settings_view;
#[allow(unused_imports)]
pub use shell::render_connected_view;
#[allow(unused_imports)]
pub use startup::{render_connecting_view, render_loading_view, render_syncing_view};
#[allow(unused_imports)]
pub use status::{
    StatusListProps, StatusSelection, StatusViewProps, render_status_list, render_status_view,
};
#[allow(unused_imports)]
pub use timeline::render_message_list;
#[allow(unused_imports)]
pub use viewer::{ViewerProps, render_media_viewer};
