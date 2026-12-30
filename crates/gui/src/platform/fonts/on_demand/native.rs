//! Desktop packages ship the verified fallback alongside the app or in its data directory.

use super::Asset;
use std::io::Read as _;
use std::path::{Path, PathBuf};

pub(super) fn accepts(id: usize) -> bool {
    id == super::EMOJI
}

pub(super) fn listen(_: &mut gpui::App) {}

fn candidates(exe: &Path, file: &str) -> impl Iterator<Item = PathBuf> {
    let directory = exe.parent();
    let portable = directory.map(|dir| dir.join(file));
    let installed = directory
        .filter(|dir| dir.ends_with("bin"))
        .and_then(Path::parent)
        .map(|prefix| prefix.join("share/oxidezap").join(file));
    portable.into_iter().chain(installed)
}

fn read_verified(path: &Path, asset: &Asset) -> Result<Vec<u8>, String> {
    let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() != asset.size as u64 {
        return Err("unexpected font file type or size".into());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(asset.size + 1);
    file.take(asset.size as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    asset.verify(&bytes)?;
    Ok(bytes)
}

pub(super) async fn read(asset: &'static Asset) -> Result<Vec<u8>, String> {
    smol::unblock(move || {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        for path in candidates(&exe, asset.file) {
            if path.exists() {
                return read_verified(&path, asset);
            }
        }
        // Local cargo runs use the same pinned asset as the release archive.
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/fonts/noto-color-emoji")
            .join(asset.file);
        read_verified(&source, asset)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_and_installed_paths_are_relative_to_the_executable() {
        let file = super::super::CATALOG[super::super::EMOJI].file;
        let portable = Path::new("OxideZap release");
        assert_eq!(
            candidates(&portable.join("oxidezap.exe"), file).collect::<Vec<_>>(),
            [portable.join(file)]
        );
        let prefix = Path::new("AppDir/usr");
        assert_eq!(
            candidates(&prefix.join("bin/oxidezap"), file).collect::<Vec<_>>(),
            [
                prefix.join("bin").join(file),
                prefix.join("share/oxidezap").join(file)
            ]
        );
    }

    #[test]
    fn a_short_or_modified_font_never_reaches_the_parser() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/fonts/noto-color-emoji/OxideZapEmoji.ttf");
        let mut asset = super::super::CATALOG[super::super::EMOJI];
        assert!(read_verified(&path, &asset).is_ok());
        asset.sha256[0] ^= 1;
        assert!(read_verified(&path, &asset).is_err());
        asset.size -= 1;
        assert!(read_verified(&path, &asset).is_err());
    }
}
