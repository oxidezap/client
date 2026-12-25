//! Status destination: sidebar author list, border-based ring, and status viewer.

mod list;
mod ring;
mod view;

pub use list::{StatusListProps, StatusSelection, render_status_list};
pub use ring::status_ring;
pub use view::{StatusViewProps, render_status_view};
