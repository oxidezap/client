//! The product's own icons.
//!
//! gpui-component ships a general-purpose set; a messaging client needs a
//! call, a paperclip, a double tick. Those live in `assets/icons` and are
//! embedded at build time by [`crate::assets`].
//!
//! They are addressed through this enum rather than by path string so a
//! renamed or deleted file is a compile error at every call site instead of a
//! blank square at runtime — the same guarantee `IconName` gives for the
//! library's own set.

use gpui_component::Icon;

/// An icon this product ships itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductIcon {
    Phone,
    PhoneOff,
    Video,
    VideoOff,
    Mic,
    MicOff,
    Play,
    Pause,
    Stop,
    CheckCheck,
    Clock,
    Paperclip,
    Smile,
    Users,
    UserPlus,
    Reply,
    Forward,
    Image,
    Film,
    FileText,
    Sticker,
    Trash,
    Volume,
    Shield,
    Key,
    Lock,
    Grid,
    MessageSquare,
    WifiOff,
    MinimizeCard,
    /// The status ring: a circle drawn as segments, one per update.
    CircleDashed,
    Channels,
    CirclePlus,
    Pin,
    BellOff,
    VerifiedBadge,
    Unfollow,
    Edit,
    NavChats,
    NavCalls,
    NavStatus,
    NavChannels,
    NavCommunities,
    NavMedia,
    NavArchived,
}

impl ProductIcon {
    /// Every icon, so tests can verify every asset resolves.
    pub const ALL: [Self; 45] = [
        Self::Phone,
        Self::PhoneOff,
        Self::Video,
        Self::VideoOff,
        Self::Mic,
        Self::MicOff,
        Self::Play,
        Self::Pause,
        Self::Stop,
        Self::CheckCheck,
        Self::Clock,
        Self::Paperclip,
        Self::Smile,
        Self::Users,
        Self::UserPlus,
        Self::Reply,
        Self::Forward,
        Self::Image,
        Self::Film,
        Self::FileText,
        Self::Sticker,
        Self::Trash,
        Self::Volume,
        Self::Shield,
        Self::Key,
        Self::Lock,
        Self::Grid,
        Self::MessageSquare,
        Self::WifiOff,
        Self::MinimizeCard,
        Self::CircleDashed,
        Self::Channels,
        Self::CirclePlus,
        Self::Pin,
        Self::BellOff,
        Self::VerifiedBadge,
        Self::Unfollow,
        Self::Edit,
        Self::NavChats,
        Self::NavCalls,
        Self::NavStatus,
        Self::NavChannels,
        Self::NavCommunities,
        Self::NavMedia,
        Self::NavArchived,
    ];

    /// Path inside the embedded asset bundle.
    pub fn path(self) -> &'static str {
        match self {
            Self::Phone => "icons/phone.svg",
            Self::PhoneOff => "icons/phone-off.svg",
            Self::Video => "icons/video.svg",
            Self::VideoOff => "icons/video-off.svg",
            Self::Mic => "icons/mic.svg",
            Self::MicOff => "icons/mic-off.svg",
            Self::Play => "icons/play.svg",
            Self::Pause => "icons/pause.svg",
            Self::Stop => "icons/stop.svg",
            Self::CheckCheck => "icons/check-check.svg",
            Self::Clock => "icons/clock.svg",
            Self::Paperclip => "icons/paperclip.svg",
            Self::Smile => "icons/smile.svg",
            Self::Users => "icons/users.svg",
            Self::UserPlus => "icons/user-plus.svg",
            Self::Reply => "icons/reply.svg",
            Self::Forward => "icons/forward.svg",
            Self::Image => "icons/image.svg",
            Self::Film => "icons/film.svg",
            Self::FileText => "icons/file-text.svg",
            Self::Sticker => "icons/sticker.svg",
            Self::Trash => "icons/trash.svg",
            Self::Volume => "icons/volume.svg",
            Self::Shield => "icons/shield.svg",
            Self::Key => "icons/key.svg",
            Self::Lock => "icons/lock.svg",
            Self::Grid => "icons/grid.svg",
            Self::MessageSquare => "icons/message-square.svg",
            Self::WifiOff => "icons/wifi-off.svg",
            Self::MinimizeCard => "icons/minimize-card.svg",
            Self::CircleDashed => "icons/circle-dashed.svg",
            Self::Channels => "icons/channels.svg",
            Self::CirclePlus => "icons/circle-plus.svg",
            Self::Pin => "icons/pin.svg",
            Self::BellOff => "icons/bell-off.svg",
            Self::VerifiedBadge => "icons/verified-badge.svg",
            Self::Unfollow => "icons/unfollow.svg",
            Self::Edit => "icons/edit.svg",
            Self::NavChats => "icons/nav-chats.svg",
            Self::NavCalls => "icons/nav-calls.svg",
            Self::NavStatus => "icons/nav-status.svg",
            Self::NavChannels => "icons/nav-channels.svg",
            Self::NavCommunities => "icons/nav-communities.svg",
            Self::NavMedia => "icons/nav-media.svg",
            Self::NavArchived => "icons/nav-archived.svg",
        }
    }
}

impl From<ProductIcon> for Icon {
    fn from(icon: ProductIcon) -> Self {
        Icon::default().path(icon.path())
    }
}
