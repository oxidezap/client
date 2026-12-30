#[cfg(not(test))]
use std::env;
#[cfg(not(test))]
use std::fs::File;
#[cfg(not(test))]
use std::io::{BufReader, BufWriter};
#[cfg(not(test))]
use std::path::Path;

#[cfg(not(test))]
#[rustfmt::skip]
#[path = "src/metadata/loader.rs"]
mod loader;

#[cfg(not(test))]
#[rustfmt::skip]
#[path = "src/error.rs"]
mod error;

#[cfg(not(test))]
fn main() {
    let pnm_path = "assets/PhoneNumberMetadata.xml";
    let mut metadata = loader::load(BufReader::new(
        File::open(pnm_path).expect("could not open metadata file"),
    ))
    .expect("failed to load metadata");
    prepare_patterns(&mut metadata);
    println!("cargo:rerun-if-changed={pnm_path}");

    let mut out = BufWriter::new(
        File::create(Path::new(&env::var("OUT_DIR").unwrap()).join("database.bin"))
            .expect("could not create database file"),
    );

    postcard::to_io(&metadata, &mut out).expect("failed to serialize database");
}

#[cfg(test)]
use phonenumber::metadata::loader;

fn compact_pattern(pattern: &mut String) {
    if pattern.bytes().any(|b| b.is_ascii_whitespace()) {
        let mut parser = regex_syntax::ParserBuilder::new()
            .ignore_whitespace(true)
            .build();
        let original = parser
            .parse(pattern)
            .expect("invalid bundled phone metadata regex");
        let mut compact = pattern.clone();
        compact.retain(|c| !c.is_ascii_whitespace());
        // Escapes, comments and inline flags can make whitespace significant.
        if parser
            .parse(&compact)
            .is_ok_and(|parsed| parsed == original)
        {
            *pattern = compact;
        }
    }
    regex::RegexBuilder::new(pattern)
        .ignore_whitespace(true)
        .build()
        .expect("invalid bundled phone metadata regex");
}

// Database::from still validates caller-provided metadata at runtime.
fn prepare_patterns(metadata: &mut [loader::Metadata]) {
    // The validator compares these two pattern strings before it checks
    // mobile lengths. Preserve that shortcut even for equivalent regexes.
    let same_pattern = |meta: &loader::Metadata| {
        fn number(d: &loader::Descriptor) -> Option<&str> {
            d.national_number.as_deref()
        }
        meta.fixed_line.as_ref().and_then(number) == meta.mobile.as_ref().and_then(number)
    };
    for meta in metadata {
        let same = same_pattern(meta);
        for descriptor in [
            &mut meta.general,
            &mut meta.fixed_line,
            &mut meta.mobile,
            &mut meta.toll_free,
            &mut meta.premium_rate,
            &mut meta.shared_cost,
            &mut meta.personal_number,
            &mut meta.voip,
            &mut meta.pager,
            &mut meta.uan,
            &mut meta.emergency,
            &mut meta.voicemail,
            &mut meta.short_code,
            &mut meta.standard_rate,
            &mut meta.carrier,
            &mut meta.no_international,
        ]
        .into_iter()
        .flatten()
        {
            compact_pattern(
                descriptor
                    .national_number
                    .as_mut()
                    .expect("missing national number pattern"),
            );
        }
        assert_eq!(
            same_pattern(meta),
            same,
            "phone type changed for {:?}",
            meta.id
        );
        for pattern in [
            &mut meta.international_prefix,
            &mut meta.national_prefix_for_parsing,
            &mut meta.leading_digits,
        ]
        .into_iter()
        .flatten()
        {
            compact_pattern(pattern);
        }
        for format in meta
            .formats
            .iter_mut()
            .chain(&mut meta.international_formats)
        {
            compact_pattern(format.pattern.as_mut().expect("missing format pattern"));
            for pattern in &mut format.leading_digits {
                compact_pattern(pattern);
            }
        }
    }
}

// Compiled by oxidezap-core's phone_metadata_build integration-test target.
// Reuse the public loader types; no copy of the production visitor is tested.
#[cfg(test)]
mod tests {
    use super::*;
    use phonenumber::metadata::Database;
    use std::io::Cursor;
    use std::panic::catch_unwind;

    fn valid_metadata() -> loader::Metadata {
        let descriptor = || {
            Some(loader::Descriptor {
                national_number: Some("[0-9]{7}".into()),
                ..Default::default()
            })
        };
        let format = || loader::Format {
            pattern: Some("([0-9]{3})([0-9]{4})".into()),
            format: Some("$1 $2".into()),
            leading_digits: vec!["[0-9]".into(), "[0-9]{2}".into()],
            ..Default::default()
        };
        loader::Metadata {
            id: Some("ZZ".into()),
            country_code: Some(999),
            general: descriptor(),
            fixed_line: descriptor(),
            mobile: descriptor(),
            toll_free: descriptor(),
            premium_rate: descriptor(),
            shared_cost: descriptor(),
            personal_number: descriptor(),
            voip: descriptor(),
            pager: descriptor(),
            uan: descriptor(),
            emergency: descriptor(),
            voicemail: descriptor(),
            short_code: descriptor(),
            standard_rate: descriptor(),
            carrier: descriptor(),
            no_international: descriptor(),
            international_prefix: Some("00".into()),
            national_prefix_for_parsing: Some("0".into()),
            leading_digits: Some("[0-9]".into()),
            formats: vec![format()],
            international_formats: vec![format()],
            ..Default::default()
        }
    }

    fn assert_rejected(metadata: loader::Metadata, category: &str) {
        // Ensure this fixture really reaches a checked runtime regex field.
        assert!(
            Database::from(vec![metadata.clone()]).is_err(),
            "{category}: checked path accepted invalid regex"
        );
        assert!(
            catch_unwind(|| prepare_patterns(&mut [metadata])).is_err(),
            "{category}: build visitor omitted invalid regex"
        );
    }

    #[test]
    fn every_runtime_regex_category_is_validated_during_build() {
        let valid = valid_metadata();
        assert!(Database::from(vec![valid.clone()]).is_ok());
        prepare_patterns(&mut [valid.clone()]);

        macro_rules! descriptors {
            ($($field:ident),+ $(,)?) => {$(
                let mut bad = valid.clone();
                bad.$field.as_mut().unwrap().national_number = Some("[".into());
                assert_rejected(bad, stringify!($field));
            )+};
        }
        descriptors!(
            general,
            fixed_line,
            mobile,
            toll_free,
            premium_rate,
            shared_cost,
            personal_number,
            voip,
            pager,
            uan,
            emergency,
            voicemail,
            short_code,
            standard_rate,
            carrier,
            no_international
        );

        macro_rules! optional_patterns {
            ($($field:ident),+ $(,)?) => {$(
                let mut bad = valid.clone();
                bad.$field = Some("[".into());
                assert_rejected(bad, stringify!($field));
            )+};
        }
        optional_patterns!(
            international_prefix,
            national_prefix_for_parsing,
            leading_digits
        );

        for international in [false, true] {
            let mut bad = valid.clone();
            let formats = if international {
                &mut bad.international_formats
            } else {
                &mut bad.formats
            };
            formats[0].pattern = Some("[".into());
            assert_rejected(
                bad,
                if international {
                    "international format"
                } else {
                    "national format"
                },
            );
            // Test every leading-digit entry, not only the final one used by
            // the formatter when selecting a rule.
            for index in 0..2 {
                let mut bad = valid.clone();
                let formats = if international {
                    &mut bad.international_formats
                } else {
                    &mut bad.formats
                };
                formats[0].leading_digits[index] = "[".into();
                assert_rejected(
                    bad,
                    if international {
                        "international leading digits"
                    } else {
                        "national leading digits"
                    },
                );
            }
        }
    }

    #[test]
    fn compact_only_ignored_whitespace_in_patterns() {
        for original in [r"(?-x:1 2)", r"1\ 2", "1# comment\n2"] {
            let mut value = original.to_owned();
            compact_pattern(&mut value);
            assert_eq!(value, original);
        }
        let mut meta = valid_metadata();
        meta.general.as_mut().unwrap().national_number = Some(" 1 \n 2 ".into());
        prepare_patterns(std::slice::from_mut(&mut meta));
        assert_eq!(meta.general.unwrap().national_number.as_deref(), Some("12"));
        assert_eq!(meta.formats[0].format.as_deref(), Some("$1 $2"));
    }

    #[test]
    fn bundled_xml_passes_build_and_original_checked_runtime_paths() {
        let mut metadata =
            loader::load(Cursor::new(include_str!("assets/PhoneNumberMetadata.xml"))).unwrap();
        assert!(metadata.len() > 200);
        assert!(Database::from(metadata.clone()).is_ok());
        prepare_patterns(&mut metadata);
        assert!(Database::from(metadata).is_ok());
    }
}
