//! Application assets embedded directly from `assets/icons/`.

use gpui::{AssetSource, Result, SharedString};
use rust_embed::RustEmbed;
use std::borrow::Cow;

/// Our custom icons embedded at compile time.
#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icons/**/*.svg"]
#[include = "icons/**/*.png"]
pub struct CustomIcons;

/// Log whether every navigation-rail SVG asset is embedded in the binary.
/// Keeping this helper in `assets.rs` also ensures `RustEmbed` re-scans
/// `assets/icons/**/*.svg` whenever nav icons are added or updated.
pub fn log_nav_icon_diagnostics() {
    const NAV_PATHS: [&str; 8] = [
        "icons/nav-chats.svg",
        "icons/nav-calls.svg",
        "icons/nav-status.svg",
        "icons/nav-channels.svg",
        "icons/nav-communities.svg",
        "icons/nav-media.svg",
        "icons/nav-settings.svg",
        "icons/nav-archived.svg",
    ];
    for path in NAV_PATHS {
        match CustomIcons::get(path) {
            Some(file) => {
                log::info!(target: "gpui_diag", "nav icon OK: {path} ({} bytes)", file.data.len());
            }
            None => {
                log::error!(target: "gpui_diag", "nav icon MISSING from RustEmbed: {path}");
            }
        }
    }
}

/// Asset source backed directly by our embedded icon set.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.is_empty() {
            return Ok(None);
        }
        Ok(CustomIcons::get(path).map(|file| file.data))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(CustomIcons::iter()
            .filter_map(|p| p.starts_with(path).then(|| p.into()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `#[folder]`/`#[include]` pair is resolved at build time, so a
    /// renamed or moved icon fails here rather than as a blank button.
    #[test]
    fn every_embedded_icon_loads() {
        let icons: Vec<String> = CustomIcons::iter().map(|p| p.to_string()).collect();
        assert!(!icons.is_empty(), "no icons were embedded at all");

        for name in &icons {
            let loaded = Assets
                .load(name)
                .unwrap_or_else(|e| panic!("{name} failed to load: {e}"));
            let bytes = loaded.unwrap_or_else(|| panic!("{name} resolved to nothing"));
            if name.ends_with(".svg") {
                assert!(
                    bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml"),
                    "{name} does not look like an SVG"
                );
            } else if name.ends_with(".png") {
                assert!(
                    bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                    "{name} does not look like a PNG"
                );
            } else {
                panic!("{name} is embedded in a format this test does not validate");
            }
        }
    }

    #[test]
    fn list_returns_our_icons_under_their_prefix() {
        let listed = Assets.list("icons/").expect("list");
        for name in CustomIcons::iter() {
            assert!(
                listed.iter().any(|p| p.as_ref() == name.as_ref()),
                "{name} missing from list"
            );
        }
    }
}
