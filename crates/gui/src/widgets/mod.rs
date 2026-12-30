//! Pure, domain-free 4-tier Element Hierarchy & widget kit.
//!
//! `Parent` (`Stage`, `WindowShell`) -> `Child` (`Card`, `Region`, `SplitRegion`)
//! -> `SubElement` (`Stack`, `Row`, `ActionBar`, `StepList`, `Disclosure`)
//! -> `Content` (`ContentBox`, `Heading`, `Text`, `Button`, `PillToggle`, `Badge`,
//! `Icon`, `IconEmblem`, `BrandMark`, `ProgressBar`, `QrFrame`, `CodeDisplay`, `Divider`).
//!
//! Widgets never depend on `stores/`, `components/`, or `screens/`.

pub mod child;
pub mod content;
pub mod dropdown;
pub mod hierarchy;
pub mod input;
pub mod modal;
pub mod motion;
pub mod parent;
pub mod press;
pub mod scrollbar;
pub mod sub_element;
#[cfg(not(target_family = "wasm"))]
pub mod window_chrome;

#[allow(unused_imports)]
pub use child::{Card, Region, SplitRegion};
#[allow(unused_imports)]
pub use content::{
    Avatar, Badge, BrandMark, Button, ButtonVariant, CodeDisplay, ContentBox, Divider, FeatureItem,
    Heading, Icon, IconButton, IconEmblem, IconName, NavBadge, PillOption, PillToggle, ProgressBar,
    QrFrame, Spinner, Switch, Text, TextScale,
};
#[allow(unused_imports)]
pub use dropdown::{Dropdown, DropdownItem, DropdownState};
#[allow(unused_imports)]
pub use hierarchy::{
    Align, ChildElement, ChildRole, ContentElement, ContentRole, Relevancy, Rhythm, SubElement,
    SubRole, SurfaceDepth, Tier, ViewSlot, relevancy_ink, relevancy_soft_bg, rhythm_gap,
    surface_bg,
};
#[allow(unused_imports)]
pub use input::{InputEvent, InputKind, TextInput, TextInputState};
#[allow(unused_imports)]
pub use modal::Modal;
#[allow(unused_imports)]
pub use motion::{
    FAST_MS, Motion, MotionEffect, NORMAL_MS, SMOOTH_MS, SlideDirection, THEME_MS,
    TransitionTracker, ease_in_out_cubic, ease_out_cubic, ease_snap, lerp_hsla,
};
#[allow(unused_imports)]
pub use parent::{Stage, WindowShell};
#[allow(unused_imports)]
pub use press::secondary_press;
#[allow(unused_imports)]
pub use scrollbar::CustomScrollbar;
#[allow(unused_imports)]
pub use sub_element::{ActionBar, Disclosure, Row, Stack, StepList, SubGroup};

#[cfg(test)]
mod guardrails {
    use std::path::Path;

    fn collect_rs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    fn strip_test_module(src: &str) -> &str {
        src.find("#[cfg(test)]").map_or(src, |idx| &src[..idx])
    }

    fn contains_call(code: &str, name: &str) -> bool {
        let bytes = code.as_bytes();
        let needle = format!("{name}(");
        let mut start = 0;
        while let Some(pos) = code[start..].find(&needle) {
            let abs = start + pos;
            let prev = abs.checked_sub(1).map(|i| bytes[i]).unwrap_or(b' ');
            if !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'.') {
                return true;
            }
            start = abs + needle.len();
        }
        false
    }

    #[test]
    fn no_hardcoded_px_or_colour_literals_in_v2_ui() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        for dir in ["widgets", "components", "screens"] {
            collect_rs(&root.join(dir), &mut files);
        }

        let px_allow = ["window_chrome.rs"];
        let colour_allow = ["content.rs"];
        let banned_colours = [
            "rgb", "rgba", "hsla", "white", "black", "red", "blue", "green", "yellow",
        ];

        for path in files {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let src = std::fs::read_to_string(&path).expect("read source file");
            let code = strip_test_module(&src);

            if !px_allow.contains(&name) {
                assert!(
                    !contains_call(code, "px"),
                    "hardcoded px(...) literal found in {} — use Metrics/rem instead",
                    path.display()
                );
            }
            if !colour_allow.contains(&name) {
                for colour in banned_colours {
                    assert!(
                        !contains_call(code, colour),
                        "hardcoded {colour}(...) colour literal found in {} — use cx.theme() instead",
                        path.display()
                    );
                }
            }
        }
    }
}
