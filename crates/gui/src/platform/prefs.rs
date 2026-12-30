//! Where the theme document is kept.
//!
//! `theme.json` is a file a person edits in an editor, and the window polls
//! it so an edit shows up without a restart. A page has no file to poll and
//! no editor pointed at one — but it does have a place to keep a document
//! that survives a reload, and the Settings pane is itself an editor for the
//! same text.
//!
//! So this is the same three questions on both: where does it live, what does
//! it say, and has it changed since we read it. The answers differ; nothing
//! above this asks which.

/// A document's version, for noticing an edit without re-parsing it.
///
/// A modification time on disk, and a content hash in a browser — the two
/// have nothing in common except that they change when the document does,
/// which is the entire contract. Compared, never interpreted.
pub type Revision = u64;

/// Where the document lives, in words a person can act on.
///
/// `None` means there is nowhere to keep one, which is not an error: the
/// product default applies and Settings says the document is unavailable
/// rather than offering to edit something that cannot exist.
#[must_use]
pub fn location() -> Option<String> {
    imp::location()
}

/// The document, or `None` where there is none yet.
///
/// # Errors
///
/// There is somewhere to look and looking failed — a permission, a browser
/// with site data switched off. Absent is not an error.
pub fn read() -> Result<Option<String>, String> {
    imp::read()
}

/// Write the document back.
///
/// # Errors
///
/// Nowhere to keep one, or keeping it failed.
pub fn write(document: &str) -> Result<(), String> {
    imp::write(document)
}

#[derive(Clone, Copy)]
pub enum Preference {
    Mode(crate::theme::ThemeMode),
    Language(crate::i18n::Language),
    Preset(crate::theme::Preset),
    Density(crate::theme::metrics::Density),
    FontSize(f32),
}

fn with_preference(document: Option<&str>, edit: Preference) -> Result<String, String> {
    let mut fields: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(document.unwrap_or("{}")).map_err(|e| e.to_string())?;
    let (key, value) = match edit {
        Preference::Mode(mode) => ("mode", mode.id().into()),
        Preference::Language(language) => ("language", language.code().into()),
        Preference::Density(density) => ("density", density.id().into()),
        Preference::FontSize(size) => ("font_size", size.into()),
        Preference::Preset(preset) => {
            if fields.get("preset").is_none_or(serde_json::Value::is_null)
                && fields.get("mode").is_none_or(serde_json::Value::is_null)
                && let Some(mode) = crate::theme::config::legacy_mode(
                    fields.get("extends").and_then(|v| v.as_str()),
                )
            {
                fields.insert("mode".into(), mode.id().into());
            }
            fields.remove("extends");
            ("preset", preset.id().into())
        }
    };
    fields.insert(key.into(), value);
    let mut json = serde_json::to_string_pretty(&fields).map_err(|e| e.to_string())?;
    json.push('\n');
    Ok(json)
}

fn save_preference(edit: Preference) -> Result<(), String> {
    write(&with_preference(read()?.as_deref(), edit)?)
}

pub use imp::persist_preference;

#[test]
fn settings_changes_preserve_custom_roles_and_legacy_brightness() {
    use crate::theme::{Preset, ThemeMode, config::parse_for_appearance, metrics::Density};
    let mut raw =
        r##"{"extends":"tokyo-night","colors":{"sidebar":"#161717"},"language":"pt"}"##.to_string();
    for edit in [
        Preference::Preset(Preset::Emerald),
        Preference::FontSize(17.),
        Preference::Density(Density::Compact),
    ] {
        raw = with_preference(Some(&raw), edit).unwrap();
    }
    let settings = parse_for_appearance(&raw, false);
    assert!(settings.problems.is_empty());
    assert_eq!(settings.mode, ThemeMode::Dark);
    assert_eq!(settings.preset, Preset::Emerald);
    assert_eq!(settings.font_size, 17.);
    assert_eq!(settings.density, Density::Compact);
    assert_eq!(settings.palette.sidebar.0, 0x161717);
    assert_eq!(settings.language.code(), "pt");
}

#[test]
fn preset_edits_preserve_resolved_brightness_with_nullable_fields() {
    use crate::theme::{Preset, config::parse_for_appearance};
    for document in [
        r#"{"extends":"tokyo-night","mode":null}"#,
        r#"{"extends":"tokyo-night-storm","preset":null}"#,
        r#"{"extends":"tokyo-night-light","preset":null,"mode":null}"#,
        r#"{"extends":"tokyo-night","preset":null,"mode":"light"}"#,
        r#"{"extends":"tokyo-night","preset":"geist","mode":null}"#,
        r#"{"extends":"tokyo-night","mode":"system"}"#,
    ] {
        let saved = with_preference(Some(document), Preference::Preset(Preset::Emerald)).unwrap();
        for dark in [false, true] {
            let previous = parse_for_appearance(document, dark);
            let reloaded = parse_for_appearance(&saved, dark);
            assert!(reloaded.problems.is_empty());
            assert_eq!(reloaded.preset, Preset::Emerald);
            assert_eq!(reloaded.mode, previous.mode, "{document}");
        }
    }
}

#[test]
fn a_mode_edit_does_not_replace_an_external_language_edit() {
    let document = with_preference(
        Some(r#"{"language":"es"}"#),
        Preference::Mode(crate::theme::ThemeMode::Dark),
    )
    .unwrap();
    assert_eq!(crate::theme::config::parse(&document).language.code(), "es");
    let updated = with_preference(
        Some(r#"{"mode":"light"}"#),
        Preference::Language(crate::i18n::Language::Spanish),
    )
    .unwrap();
    assert_eq!(
        crate::theme::config::parse(&updated).mode,
        crate::theme::ThemeMode::Light
    );
}

#[test]
fn saving_appearance_keeps_the_language_selected_before_the_watcher_runs() {
    use crate::i18n::Language;
    use crate::theme::{ThemeMode, config::parse_for_appearance};
    for language in [Language::Portuguese, Language::Spanish] {
        for original in [None, Some(r#"{"language":"en","font_size":18}"#)] {
            let first = with_preference(original, Preference::Language(language)).unwrap();
            let updated = with_preference(Some(&first), Preference::Mode(ThemeMode::Dark)).unwrap();
            let reloaded = parse_for_appearance(&updated, false);
            assert_eq!(reloaded.language, language);
            assert_eq!(reloaded.mode, ThemeMode::Dark);
        }
    }
}

#[test]
fn changing_appearance_preserves_existing_preferences() {
    use crate::theme::{ThemeMode, config::parse_for_appearance};
    let legacy = r#"{"extends":"tokyo-night","language":"pt","font_size":18,"mode":"dark"}"#;
    let updated = with_preference(Some(legacy), Preference::Mode(ThemeMode::System)).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(raw["extends"], "tokyo-night");
    let light = parse_for_appearance(&updated, false);
    assert_eq!(light.mode, ThemeMode::System);
    assert_eq!(light.language.code(), "pt");
    assert_eq!(light.font_size, 18.);
    assert_ne!(light.palette, parse_for_appearance(&updated, true).palette);
    assert_eq!(
        parse_for_appearance(legacy, true).palette,
        parse_for_appearance(legacy, false).palette
    );
    assert!(with_preference(Some("{"), Preference::Mode(ThemeMode::Light)).is_err());
}

/// What the document's current version is, for the poll that watches it.
#[must_use]
pub fn revision() -> Option<Revision> {
    imp::revision()
}

#[cfg(not(target_family = "wasm"))]
mod imp {
    use std::path::PathBuf;

    pub async fn persist_preference(edit: super::Preference) -> Result<(), String> {
        smol::unblock(move || super::save_preference(edit)).await
    }

    /// Where this platform keeps a per-user configuration file.
    ///
    /// `%LOCALAPPDATA%` on Windows, the same side of the profile the daemon's
    /// own state is on: a theme is about this machine, and a roaming profile
    /// carries a file to another one. Elsewhere `$XDG_CONFIG_HOME`, falling
    /// back to `~/.config`. It used to be the XDG path everywhere, with
    /// `%USERPROFILE%` standing in for `$HOME` — so a Windows theme went into
    /// a hidden directory of a convention that platform does not have, and
    /// the message Settings shows told the reader to set `$XDG_CONFIG_HOME`
    /// or `$HOME`, neither of which exists there.
    fn path() -> Option<PathBuf> {
        let not_empty =
            |value: std::ffi::OsString| (!value.is_empty()).then(|| PathBuf::from(value));
        let dir = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA").and_then(not_empty)?
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .and_then(not_empty)
                .or_else(|| {
                    std::env::var_os("HOME")
                        .and_then(not_empty)
                        .map(|home| home.join(".config"))
                })?
        };
        Some(dir.join("oxidezap").join("theme.json"))
    }

    /// The path, in words: it is a file a person opens in an editor, so the
    /// path *is* the instruction.
    pub(super) fn location() -> Option<String> {
        path().map(|path| path.display().to_string())
    }

    pub(super) fn read() -> Result<Option<String>, String> {
        let Some(path) = path() else {
            return Ok(None);
        };
        match std::fs::read_to_string(&path) {
            Ok(raw) => Ok(Some(raw)),
            // Absent is the normal case, not a problem worth reporting.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("could not read {}: {e}", path.display())),
        }
    }

    pub(super) fn write(document: &str) -> Result<(), String> {
        let path = path().ok_or_else(|| {
            if cfg!(windows) {
                "no config directory: %LOCALAPPDATA% is not set".to_string()
            } else {
                "no config directory: set $XDG_CONFIG_HOME or $HOME".to_string()
            }
        })?;
        let parent = path
            .parent()
            .ok_or_else(|| "the theme path has no directory".to_string())?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;

        // Through a temporary and a rename, and flushed on both sides of it —
        // the same three steps the daemon's own state files take, for the same
        // reason. Written in place, a full disk or a power cut in the middle
        // leaves a half-written document, and the next start reports a theme
        // with a problem on line N: the customization is simply gone, and the
        // error the caller reports arrives after the file it was about.
        let temp = path.with_extension(format!("tmp{}", std::process::id()));
        write_and_sync(&temp, document).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("could not write {}: {e}", temp.display())
        })?;
        std::fs::rename(&temp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("could not replace {}: {e}", path.display())
        })?;
        // The rename itself, so a file that looked written is one that is
        // still there after a power cut: syncing the temporary persists its
        // contents and not the directory entry that names it.
        sync_dir(parent);
        Ok(())
    }

    fn write_and_sync(path: &std::path::Path, document: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        let mut file = std::fs::File::create(path)?;
        file.write_all(document.as_bytes())?;
        file.sync_all()
    }

    /// Best effort: a platform that will not open a directory as a file — or
    /// a filesystem that does not need this — is not a reason to report a
    /// write that did happen as one that did not.
    fn sync_dir(dir: &std::path::Path) {
        if let Ok(handle) = std::fs::File::open(dir) {
            let _ = handle.sync_all();
        }
    }

    /// The file's modification time, in milliseconds since the epoch.
    ///
    /// Only ever compared against another of these, so the epoch it counts
    /// from does not matter — only that it moves when the file does.
    pub(super) fn revision() -> Option<super::Revision> {
        let modified = std::fs::metadata(path()?)
            .and_then(|meta| meta.modified())
            .ok()?;
        let since = modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis();
        super::Revision::try_from(since).ok()
    }

    #[cfg(test)]
    mod tests {
        /// A theme written in place is one a full disk or a power cut can
        /// leave half-written, and the next start reads that as a problem on
        /// line N with the customization gone. The temporary carries the
        /// process id so two windows cannot collide over it.
        #[test]
        fn the_theme_is_replaced_rather_than_overwritten() {
            let dir = std::env::temp_dir().join(format!(
                "oxidezap-theme-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(&dir).expect("writable");
            let path = dir.join("theme.json");
            super::write_and_sync(&path, "{}").expect("written");
            assert_eq!(std::fs::read_to_string(&path).expect("readable"), "{}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use std::cell::{Cell, RefCell};
    use wasm_bindgen::JsCast as _;
    use wasm_bindgen::prelude::Closure;

    pub async fn persist_preference(edit: super::Preference) -> Result<(), String> {
        super::save_preference(edit)
    }

    /// The key the document is kept under.
    ///
    /// Namespaced, because a page shares its origin's storage with anything
    /// else served from it — which on a Pages deployment is every other
    /// project the same account publishes.
    const KEY: &str = "oxidezap.theme";

    /// The browser's own per-origin store, if this page is allowed one.
    ///
    /// `local_storage` throws rather than returning `None` where site data is
    /// blocked, which `Result` already covers — and a page with no storage is
    /// a page whose theme is the default, not a page that fails to start.
    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok().flatten()
    }

    pub(super) fn location() -> Option<String> {
        storage().map(|_| format!("browser storage ({KEY})"))
    }

    pub(super) fn read() -> Result<Option<String>, String> {
        let Some(storage) = storage() else {
            return Ok(None);
        };
        storage
            .get_item(KEY)
            .map_err(|e| format!("could not read the stored theme: {e:?}"))
    }

    pub(super) fn write(document: &str) -> Result<(), String> {
        let storage = storage().ok_or_else(|| {
            "this browser is not letting the page keep anything, so the theme cannot be saved"
                .to_string()
        })?;
        storage
            .set_item(KEY, document)
            .map_err(|e| format!("could not save the theme: {e:?}"))?;
        // This page's own write does not raise a `storage` event here — the
        // event is for the *other* tabs — so the memo is told directly.
        MEMO.with(|memo| memo.set(Some(Some(hash(document)))));
        Ok(())
    }

    thread_local! {
        /// The revision last computed, kept so the poll is not I/O.
        ///
        /// Three states, not two, and the third is the common one: no theme
        /// has been saved. `None` is "ask the store" — nothing read yet, or
        /// another tab wrote and the listener below cleared it. `Some(None)`
        /// is "asked, and there is no document", which has to be *rememberable*
        /// or the default configuration reads `localStorage` on every poll
        /// forever, which is the stall this memo exists to remove. `Some(Some)`
        /// is the document's hash.
        static MEMO: Cell<Option<Option<super::Revision>>> = const { Cell::new(None) };
        /// The listener that clears it, held for the life of the page.
        static ELSEWHERE: RefCell<Option<Closure<dyn FnMut(web_sys::StorageEvent)>>> =
            const { RefCell::new(None) };
    }

    /// FNV-1a: a few lines, no dependency, and nothing here is defending
    /// against anyone choosing the input — the document is the user's own.
    fn hash(document: &str) -> super::Revision {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in document.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// A number that moves exactly when the document does.
    ///
    /// There is no modification time to read: the store answers "what does it
    /// say", not "when did it change". So the answer is a hash — but not one
    /// recomputed off a fresh `getItem` every second. `localStorage` is
    /// synchronous I/O on the thread that draws, and a large theme pasted
    /// into Settings turned a 1 Hz poll into a stall a person could see.
    ///
    /// The two ways the document can change are both announced: this page's
    /// own [`write`], and another tab's, which arrives as a `storage` event.
    /// Anything else — a browser that will not fire the event, a first call —
    /// falls through to the read.
    pub(super) fn revision() -> Option<super::Revision> {
        watch_other_tabs();
        if let Some(known) = MEMO.with(Cell::get) {
            return known;
        }
        // A store this page cannot reach at all is left unmemoized: that is
        // not "there is no theme", it is "no answer", and a browser that
        // starts permitting storage later should be believed.
        let document = read().ok()?;
        let revision = document.as_deref().map(hash);
        MEMO.with(|memo| memo.set(Some(revision)));
        revision
    }

    /// Clear the memo whenever another tab writes the theme.
    ///
    /// Registered on the first ask rather than at startup, so a build that
    /// never looks at the theme never listens for it.
    fn watch_other_tabs() {
        ELSEWHERE.with(|held| {
            if held.borrow().is_some() {
                return;
            }
            let Some(window) = web_sys::window() else {
                return;
            };
            let changed = Closure::<dyn FnMut(web_sys::StorageEvent)>::new(
                move |event: web_sys::StorageEvent| {
                    // `key` is `None` for a whole-store clear, which changes
                    // this document as surely as writing it does.
                    if event.key().is_none_or(|key| key == KEY) {
                        MEMO.with(|memo| memo.set(None));
                    }
                },
            );
            if window
                .add_event_listener_with_callback("storage", changed.as_ref().unchecked_ref())
                .is_ok()
            {
                *held.borrow_mut() = Some(changed);
            }
        });
    }
}
