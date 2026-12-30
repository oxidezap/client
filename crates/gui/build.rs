//! Record the git revision and build the Linux text font collection.

use std::path::{Path, PathBuf};

#[path = "src/platform/fonts/faces.rs"]
mod faces;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    revision();
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux" {
        println!("cargo:rerun-if-changed=src/platform/fonts/faces.rs");
        println!("cargo:rerun-if-changed=assets/fonts");
        let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        std::fs::write(out.join("text.ttc"), text_collection()).unwrap();
    }
}

fn text_collection() -> Vec<u8> {
    use ttf_parser::RawFace;

    let faces = faces::BUNDLED;
    let count = u32::try_from(faces.len()).unwrap();
    let mut out = b"ttcf\0\x01\0\0".to_vec();
    out.extend(count.to_be_bytes());
    out.resize(12 + 4 * faces.len(), 0);

    // TTC offsets are absolute. Copy each directory and only rewrite its
    // offsets, so even variable font tables and glyph indices stay intact.
    let mut offsets = std::collections::HashMap::new();
    for (index, &(name, bytes)) in faces.iter().enumerate() {
        assert_eq!(
            &bytes[..4],
            &[0, 1, 0, 0],
            "{name} must be a standalone TTF"
        );
        let face = RawFace::parse(bytes, 0).expect("invalid text font");
        let directory = out.len();
        let slot = 12 + index * 4;
        out[slot..slot + 4].copy_from_slice(&u32::try_from(directory).unwrap().to_be_bytes());
        out.extend_from_slice(&bytes[..12 + 16 * usize::from(face.table_records.len())]);
        for (i, record) in face.table_records.into_iter().enumerate() {
            let data = face.table(record.tag).expect("invalid table range");
            if record.tag == ttf_parser::Tag::from_bytes(b"DSIG") {
                assert_eq!(data, &[0, 0, 0, 1, 0, 0, 0, 0], "signed font {name}");
            }
            let offset = offsets.entry(data).or_insert_with(|| {
                let offset = u32::try_from(out.len()).unwrap();
                out.extend_from_slice(data);
                out.resize(out.len().next_multiple_of(4), 0);
                offset
            });
            let field = directory + 12 + 16 * i + 8;
            out[field..field + 4].copy_from_slice(&offset.to_be_bytes());
        }
    }

    for (index, &(name, bytes)) in faces.iter().enumerate() {
        let old = RawFace::parse(bytes, 0).unwrap();
        let new = RawFace::parse(&out, u32::try_from(index).unwrap()).unwrap();
        assert_eq!(new.table_records.len(), old.table_records.len());
        for table in old.table_records {
            assert!(
                new.table(table.tag) == old.table(table.tag),
                "{name} {:?}",
                table.tag
            );
        }
    }
    out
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
