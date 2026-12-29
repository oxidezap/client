//! Build metadata known at compile time: the short git revision baked into
//! the binary so bug reports and logs identify the exact commit.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    revision();
}

/// Tell the window which commit it was built from.
///
/// Three answers, in order, and the last of them is silence rather than a
/// guess:
///   1. `OXIDEZAP_REV` from the build environment (release/CI builds).
///   2. `git rev-parse --short=7 HEAD` from a checkout.
///   3. Unset.
fn revision() {
    println!("cargo:rerun-if-env-changed=OXIDEZAP_REV");

    let from_env = std::env::var("OXIDEZAP_REV")
        .ok()
        .filter(|rev| !rev.trim().is_empty());
    let Some(rev) = from_env.or_else(git_revision) else {
        return;
    };
    let short: String = rev
        .trim()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(7)
        .collect();
    if !short.is_empty() {
        println!("cargo:rustc-env=OXIDEZAP_REV={short}");
    }
}

fn git_revision() -> Option<String> {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR")?);

    let mut watch = vec![
        "HEAD".to_owned(),
        "packed-refs".to_owned(),
        "logs/HEAD".to_owned(),
    ];
    watch.extend(git(&dir, &["symbolic-ref", "--quiet", "HEAD"]));
    for path in watch {
        if let Some(resolved) = git(&dir, &["rev-parse", "--git-path", &path]) {
            let resolved = dir.join(resolved);
            if resolved.exists() {
                println!("cargo:rerun-if-changed={}", resolved.display());
            }
        }
    }

    git(&dir, &["rev-parse", "--short=7", "HEAD"])
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}
