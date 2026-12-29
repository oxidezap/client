//! Build the web front end into `web/dist`.
//!
//! The shared-memory target needs std rebuilt with atomics. Stable Rust runs
//! xtask; its Trunk child uses pinned nightly for build-std and wasm_thread's
//! unstable WASM atomic wait intrinsics. WEB_TOOLCHAIN overrides that pin.
//! Target flags live in /.cargo/config.toml.

use std::fs;
use std::path::{Path, PathBuf};

use crate::sourcemap;
use crate::util::{Result, Run, env_or, repo_root};
use crate::{err, say};

pub fn build() -> Result<()> {
    // What this build is *for*, which is the one thing here that is a choice.
    //
    //   release  (default)  the bundle a visitor downloads
    //   debug               the same bundle, with its symbols
    //   dwarf               the same bundle, with its source lines
    //
    // `WEB_PROFILE=debug cargo xtask web build` is what to reach for when a
    // page is misbehaving and a profile or a panic trace has to name
    // something. It is the *same* build — `[profile.web-debug]` inherits `web`
    // — with `strip` off, so the name section survives into the module and
    // DevTools has Rust functions to show rather than indices. A build you are
    // diagnosing should be the build that misbehaved.
    //
    // Both are release builds in cargo's sense; an unoptimized gpui is
    // unusable, which is why `[profile.dev.package.gpui]` exists at all.
    //
    // `[profile.web]` and `[profile.web-debug]` in the workspace manifest are
    // where the per-crate decisions and their measurements live. Selected here
    // rather than being a `cfg`, because cargo has no per-target profiles and
    // the desktop build must keep the one it was calibrated for.
    //
    // Through trunk's own flag, which is the only way in: `--config` on a
    // cargo command line does reach the per-package overrides and trunk cannot
    // forward one, while the `CARGO_PROFILE_RELEASE_PACKAGE_<NAME>_OPT_LEVEL`
    // environment form, which would have needed neither, is silently ignored —
    // measured, byte for byte the same as not setting it.
    //
    // `dwarf` is the third and it is a different question: names answer "which
    // function", and only the line table answers "which line". It is a
    // separate profile rather than more of the debug one because the cost is
    // in another order of magnitude — DWARF is several times the module — and
    // because it is the only build here that must not be run through wasm-opt.
    // See `dwarf_index` below for why that is not a flag.
    let (cargo_profile, dwarf, fast) = match env_or("WEB_PROFILE", "release").as_str() {
        "debug" => ("web-debug", false, false),
        "dwarf" => ("web-dwarf", true, false),
        "fast" => ("web-fast", false, true),
        _ => ("web", false, false),
    };

    // `TRUNK_ACTION=serve` runs the dev server through exactly the same
    // environment the published bundle is built with — a serve that differs
    // from the build is a difference nobody sees until deploy.
    let action = env_or("TRUNK_ACTION", "build");

    // The one combination that cannot mean what it says. A serve does not
    // finish, so nothing after it runs and the map is never written; and
    // a serve rebuilds the module whenever a file changes, so even a map
    // written for the first artifact would describe a module that is no
    // longer there — silently, since a stale map still parses. Refused by
    // name rather than served unmapped.
    if dwarf && action == "serve" {
        return Err(err!(
            "a dwarf build cannot be served: the map is written after the \
             build, a serve never finishes, and a serve that rebuilt would \
             leave the map describing a module that is gone. Build it and \
             serve web/dist with any static server instead."
        ));
    }

    // Overridable, and split on whitespace so more than one flag fits; set it
    // to a single space to pass none.
    let profile_flags: Vec<String> = std::env::var("TRUNK_PROFILE")
        .map(|v| v.split_whitespace().map(str::to_string).collect())
        .unwrap_or_else(|_| {
            if fast {
                Vec::new()
            } else {
                vec!["--release".to_string()]
            }
        });

    let web = repo_root().join("web");
    let dist = web.join("dist");

    // The target `index.html`, which is the shipped one unless this build
    // needs different attributes on the module's own link — trunk reads those
    // from the document and there is no flag for either of them.
    let index = if dwarf {
        Some(write_dwarf_index(&web)?)
    } else if fast {
        Some(write_fast_index(&web)?)
    } else {
        None
    };

    let mut trunk = Run::new("trunk")
        .arg(&action)
        .args(&profile_flags)
        .args(["--cargo-profile", cargo_profile])
        .args(["--public-url", &env_or("PUBLIC_URL", "/")]);
    if fast {
        trunk = trunk.args(["--html-output", "index.html"]);
    }
    if let Some(index) = &index {
        // Positional, because it is where trunk takes the document to drive
        // the build from and `Trunk.toml`'s own `target` is what it overrides.
        trunk = trunk.arg(index);
    }
    let toolchain = env_or("WEB_TOOLCHAIN", "nightly-2026-10-29");
    let cargo_bin = Run::new("rustup")
        .args(["which", "cargo", "--toolchain", &toolchain])
        .read()
        .unwrap_or_else(|_| "cargo".to_string());
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(parent) = std::path::Path::new(&cargo_bin).parent() {
        paths.insert(0, parent.to_path_buf());
    }
    let path = std::env::join_paths(paths).map_err(|e| err!("could not join PATH entries: {e}"))?;

    let stop_watcher = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watcher_handle = if fast && action == "serve" {
        let stop = std::sync::Arc::clone(&stop_watcher);
        let web_dir = web.clone();
        let src_index = web.join("index.html");
        Some(std::thread::spawn(move || {
            let mut last_mtime = fs::metadata(&src_index).and_then(|m| m.modified()).ok();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let now_mtime = fs::metadata(&src_index).and_then(|m| m.modified()).ok();
                if now_mtime != last_mtime {
                    last_mtime = now_mtime;
                    let _ = write_fast_index(&web_dir);
                }
            }
        }))
    } else {
        None
    };

    let run_result = trunk
        // Trunk finds `Trunk.toml` and `index.html` beside it.
        .current_dir(&web)
        // Named rather than exported, so nothing else this process goes on to
        // do inherits the web build's unstable features.
        .env_remove("RUSTC")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("MBX_CARGO_SHIM_MODE")
        .env_remove("MBX_CARGO_SHIM_PATH")
        .env("PATH", path)
        .env("MBX_DISABLE", "1")
        .env("CARGO", cargo_bin)
        .env("RUSTUP_TOOLCHAIN", toolchain)
        .env_remove("RUSTC_BOOTSTRAP")
        .env("CARGO_UNSTABLE_BUILD_STD", "std,panic_abort")
        // The standard library, which `build-std` is already paying to rebuild
        // and was rebuilding at the defaults. `optimize_for_size` is what
        // `opt-level = "s"` is for `core` and `alloc`, which are 20% of the
        // shipped code section between them and are reached by no profile
        // setting here: build-std compiles them as its own units.
        //
        // Its louder sibling `panic_immediate_abort` is *not* here, and not by
        // choice: it stopped being a build-std feature and became a panic
        // strategy (`panic = "immediate-abort"`), which cargo will only accept
        // behind `cargo-features` in the workspace manifest — a key stable
        // cargo rejects outright, so declaring it would move the desktop build
        // to nightly cargo to save bytes in the web one.
        //
        // Set for both profiles, because the diagnostic build differs from the
        // shipped one only in what it keeps: one that size-optimized its
        // standard library differently would not be the build being diagnosed.
        .env("CARGO_UNSTABLE_BUILD_STD_FEATURES", "optimize_for_size")
        .run();

    stop_watcher.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(handle) = watcher_handle {
        let _ = handle.join();
    }
    run_result?;

    // A serve is refused above, so this is every dwarf build there is.
    if dwarf {
        settle_index(&dist)?;
        map(&dist)?;
    }
    Ok(())
}

/// Write the source map for the module in `dist`, and point the module at it.
///
/// Its own task as well as the tail of a `dwarf` build, because the build is
/// the expensive half: a map that came out wrong is worth another minute
/// rather than another hour.
pub fn map(dist: &Path) -> Result<()> {
    let wasm = module_in(dist)?;
    let summary = sourcemap::write(&wasm, &repo_root())?;
    say!(
        "{} -> {} ({} rows over {} sources, {} of them embedded, {:.1} MiB)",
        wasm.file_name().unwrap_or_default().to_string_lossy(),
        summary
            .map
            .file_name()
            .unwrap_or_default()
            .to_string_lossy(),
        summary.rows,
        summary.sources,
        summary.embedded,
        summary.bytes as f64 / (1024.0 * 1024.0),
    );
    Ok(())
}

/// The one `*_bg.wasm` trunk emitted. Named by a content hash, so it is found
/// rather than known — and more than one of them is a directory holding two
/// builds, which is a question rather than a thing to guess at.
fn module_in(dist: &Path) -> Result<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dist)
        .map_err(|e| err!("could not read {}: {e}", dist.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("_bg.wasm"))
        })
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(err!("no *_bg.wasm in {}", dist.display())),
        n => Err(err!(
            "{n} modules in {}; it holds more than one build",
            dist.display()
        )),
    }
}

/// The name trunk gives the output document is the name of the one it was
/// given, so a build driven from `index-dwarf.html` produces a directory whose
/// entry point is not `index.html`. Nothing else in this repository — the
/// bundle check, a static server, the service worker — knows that name, so it
/// is put back here rather than becoming a second thing to remember.
fn settle_index(dist: &Path) -> Result<()> {
    let generated = dist.join(DWARF_INDEX);
    if !generated.is_file() {
        return Ok(());
    }
    let index = dist.join("index.html");
    fs::rename(&generated, &index).map_err(|e| {
        err!(
            "could not rename {} to index.html: {e}",
            generated.display()
        )
    })
}

const DWARF_INDEX: &str = "index-dwarf.html";
const FAST_INDEX: &str = "index-fast.html";

fn write_fast_index(web: &Path) -> Result<PathBuf> {
    let source = web.join("index.html");
    let html = fs::read_to_string(&source)
        .map_err(|e| err!("could not read {}: {e}", source.display()))?;
    let target = web.join(FAST_INDEX);
    fs::write(&target, fast_index(&html)?)
        .map_err(|e| err!("could not write {}: {e}", target.display()))?;
    Ok(target)
}

fn fast_index(html: &str) -> Result<String> {
    let opt = "data-wasm-opt=\"z\"";
    if !html.contains(opt) {
        return Err(err!(
            "web/index.html no longer carries {opt}, which the fast dev build \
             disables to skip wasm-opt."
        ));
    }
    let generated = html.replace(opt, "data-wasm-opt=\"0\"");
    Ok(format!(
        "<!-- Generated by `WEB_PROFILE=fast cargo xtask web build` from \n\
         index.html beside it. Edit that one; this is rewritten per build. -->\n\
         {generated}"
    ))
}

/// The shipped document with the two attributes this build needs, written
/// beside it.
///
/// Both are properties of the module's own `<link>` and trunk reads them from
/// the document, so there is no command line that expresses either — which
/// leaves deriving a second document from the first, generated per build so it
/// cannot drift from the one it is derived from. It is gitignored for the same
/// reason.
fn write_dwarf_index(web: &Path) -> Result<PathBuf> {
    let source = web.join("index.html");
    let html = fs::read_to_string(&source)
        .map_err(|e| err!("could not read {}: {e}", source.display()))?;
    let target = web.join(DWARF_INDEX);
    fs::write(&target, dwarf_index(&html)?)
        .map_err(|e| err!("could not write {}: {e}", target.display()))?;
    Ok(target)
}

/// What that derivation is.
///
/// `data-wasm-opt="0"` turns wasm-opt off, and it is the half that is not
/// negotiable. wasm-opt moves code, and DWARF describes where code *is*: it
/// will rewrite the line table it is asked to keep, but only for the
/// transformations it knows how to follow, and `-Oz` is a pipeline of the
/// ones it does not. What comes out is a module with a line table that still
/// parses and no longer describes it, which is the one failure worth designing
/// against here — a debugger confidently naming the wrong line is worse than a
/// debugger naming nothing, because nothing about it looks broken.
///
/// `data-keep-debug` is wasm-bindgen's, and is the same sentence one step
/// earlier: it rewrites the module too, and throws the debug sections away
/// unless told not to.
fn dwarf_index(html: &str) -> Result<String> {
    let opt = "data-wasm-opt=\"z\"";
    if !html.contains(opt) {
        return Err(err!(
            "web/index.html no longer carries {opt}, which is what this build \
             has to turn off. `dwarf_index` in xtask/src/web.rs is what has to \
             learn the new spelling."
        ));
    }
    let generated = html.replace(opt, "data-wasm-opt=\"0\"\n      data-keep-debug");
    Ok(format!(
        "<!-- Generated by `WEB_PROFILE=dwarf cargo xtask web build` from \n\
         index.html beside it. Edit that one; this is rewritten per build. -->\n\
         {generated}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rewrite is a string replacement against a file it does not own, so
    /// what this really asserts is that the file still says what the
    /// replacement is looking for — the failure it exists to catch is
    /// `index.html` being reformatted and this quietly producing an optimized
    /// module with a line table describing some other module.
    #[test]
    fn the_shipped_document_is_one_the_dwarf_build_can_derive_from() {
        let html = fs::read_to_string(repo_root().join("web").join("index.html"))
            .expect("web/index.html is beside this crate");
        let generated = dwarf_index(&html).expect("the attribute is still there");
        assert!(generated.contains("data-wasm-opt=\"0\""));
        assert!(generated.contains("data-keep-debug"));
        assert!(!generated.contains("data-wasm-opt=\"z\""));
    }

    #[test]
    fn a_document_without_the_attribute_is_refused_rather_than_passed_through() {
        assert!(dwarf_index("<link data-trunk rel=\"rust\" />").is_err());
        assert!(fast_index("<link data-trunk rel=\"rust\" />").is_err());
    }

    #[test]
    fn the_shipped_document_is_one_the_fast_build_can_derive_from() {
        let html = fs::read_to_string(repo_root().join("web").join("index.html"))
            .expect("web/index.html is beside this crate");
        let generated = fast_index(&html).expect("the attribute is still there");
        assert!(generated.contains("data-wasm-opt=\"0\""));
        assert!(!generated.contains("data-wasm-opt=\"z\""));
    }
}
