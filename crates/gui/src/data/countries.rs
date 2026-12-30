//! Countries and territories supported by WhatsApp with ITU-T E.164 dial codes.

use crate::i18n::Language;

/// Country entry for the phone-number linking dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Country {
    pub iso: &'static str,
    pub name: &'static str,
    pub dial_code: &'static str,
}

const fn c(iso: &'static str, name: &'static str, dial_code: &'static str) -> Country {
    Country {
        iso,
        name,
        dial_code,
    }
}

/// Alphabetically sorted list of 195+ countries & territories supported by WhatsApp.
pub const WHATSAPP_COUNTRIES: &[Country] = &[
    c("AF", "Afghanistan", "+93"),
    c("AL", "Albania", "+355"),
    c("DZ", "Algeria", "+213"),
    c("AD", "Andorra", "+376"),
    c("AO", "Angola", "+244"),
    c("AG", "Antigua and Barbuda", "+1268"),
    c("AR", "Argentina", "+54"),
    c("AM", "Armenia", "+374"),
    c("AW", "Aruba", "+297"),
    c("AU", "Australia", "+61"),
    c("AT", "Austria", "+43"),
    c("AZ", "Azerbaijan", "+994"),
    c("BS", "Bahamas", "+1242"),
    c("BH", "Bahrain", "+973"),
    c("BD", "Bangladesh", "+880"),
    c("BB", "Barbados", "+1246"),
    c("BY", "Belarus", "+375"),
    c("BE", "Belgium", "+32"),
    c("BZ", "Belize", "+501"),
    c("BJ", "Benin", "+229"),
    c("BM", "Bermuda", "+1441"),
    c("BT", "Bhutan", "+975"),
    c("BO", "Bolivia", "+591"),
    c("BA", "Bosnia and Herzegovina", "+387"),
    c("BW", "Botswana", "+267"),
    c("BR", "Brazil", "+55"),
    c("BN", "Brunei", "+673"),
    c("BG", "Bulgaria", "+359"),
    c("BF", "Burkina Faso", "+226"),
    c("BI", "Burundi", "+257"),
    c("CV", "Cabo Verde", "+238"),
    c("KH", "Cambodia", "+855"),
    c("CM", "Cameroon", "+237"),
    c("CA", "Canada", "+1"),
    c("KY", "Cayman Islands", "+1345"),
    c("CF", "Central African Republic", "+236"),
    c("TD", "Chad", "+235"),
    c("CL", "Chile", "+56"),
    c("CN", "China", "+86"),
    c("CO", "Colombia", "+57"),
    c("KM", "Comoros", "+269"),
    c("CG", "Congo", "+242"),
    c("CD", "Congo (DRC)", "+243"),
    c("CR", "Costa Rica", "+506"),
    c("CI", "Côte d'Ivoire", "+225"),
    c("HR", "Croatia", "+385"),
    c("CU", "Cuba", "+53"),
    c("CW", "Curaçao", "+599"),
    c("CY", "Cyprus", "+357"),
    c("CZ", "Czechia", "+420"),
    c("DK", "Denmark", "+45"),
    c("DJ", "Djibouti", "+253"),
    c("DM", "Dominica", "+1767"),
    c("DO", "Dominican Republic", "+1809"),
    c("EC", "Ecuador", "+593"),
    c("EG", "Egypt", "+20"),
    c("SV", "El Salvador", "+503"),
    c("GQ", "Equatorial Guinea", "+240"),
    c("ER", "Eritrea", "+291"),
    c("EE", "Estonia", "+372"),
    c("SZ", "Eswatini", "+268"),
    c("ET", "Ethiopia", "+251"),
    c("FJ", "Fiji", "+679"),
    c("FI", "Finland", "+358"),
    c("FR", "France", "+33"),
    c("GA", "Gabon", "+241"),
    c("GM", "Gambia", "+220"),
    c("GE", "Georgia", "+995"),
    c("DE", "Germany", "+49"),
    c("GH", "Ghana", "+233"),
    c("GI", "Gibraltar", "+350"),
    c("GR", "Greece", "+30"),
    c("GL", "Greenland", "+299"),
    c("GD", "Grenada", "+1473"),
    c("GT", "Guatemala", "+502"),
    c("GN", "Guinea", "+224"),
    c("GW", "Guinea-Bissau", "+245"),
    c("GY", "Guyana", "+592"),
    c("HT", "Haiti", "+509"),
    c("HN", "Honduras", "+504"),
    c("HK", "Hong Kong", "+852"),
    c("HU", "Hungary", "+36"),
    c("IS", "Iceland", "+354"),
    c("IN", "India", "+91"),
    c("ID", "Indonesia", "+62"),
    c("IR", "Iran", "+98"),
    c("IQ", "Iraq", "+964"),
    c("IE", "Ireland", "+353"),
    c("IL", "Israel", "+972"),
    c("IT", "Italy", "+39"),
    c("JM", "Jamaica", "+1876"),
    c("JP", "Japan", "+81"),
    c("JO", "Jordan", "+962"),
    c("KZ", "Kazakhstan", "+7"),
    c("KE", "Kenya", "+254"),
    c("KI", "Kiribati", "+686"),
    c("XK", "Kosovo", "+383"),
    c("KW", "Kuwait", "+965"),
    c("KG", "Kyrgyzstan", "+996"),
    c("LA", "Laos", "+856"),
    c("LV", "Latvia", "+371"),
    c("LB", "Lebanon", "+961"),
    c("LS", "Lesotho", "+266"),
    c("LR", "Liberia", "+231"),
    c("LY", "Libya", "+218"),
    c("LI", "Liechtenstein", "+423"),
    c("LT", "Lithuania", "+370"),
    c("LU", "Luxembourg", "+352"),
    c("MO", "Macao", "+853"),
    c("MG", "Madagascar", "+261"),
    c("MW", "Malawi", "+265"),
    c("MY", "Malaysia", "+60"),
    c("MV", "Maldives", "+960"),
    c("ML", "Mali", "+223"),
    c("MT", "Malta", "+356"),
    c("MH", "Marshall Islands", "+692"),
    c("MR", "Mauritania", "+222"),
    c("MU", "Mauritius", "+230"),
    c("MX", "Mexico", "+52"),
    c("FM", "Micronesia", "+691"),
    c("MD", "Moldova", "+373"),
    c("MC", "Monaco", "+377"),
    c("MN", "Mongolia", "+976"),
    c("ME", "Montenegro", "+382"),
    c("MA", "Morocco", "+212"),
    c("MZ", "Mozambique", "+258"),
    c("MM", "Myanmar", "+95"),
    c("NA", "Namibia", "+264"),
    c("NR", "Nauru", "+674"),
    c("NP", "Nepal", "+977"),
    c("NL", "Netherlands", "+31"),
    c("NZ", "New Zealand", "+64"),
    c("NI", "Nicaragua", "+505"),
    c("NE", "Niger", "+227"),
    c("NG", "Nigeria", "+234"),
    c("MK", "North Macedonia", "+389"),
    c("NO", "Norway", "+47"),
    c("OM", "Oman", "+968"),
    c("PK", "Pakistan", "+92"),
    c("PW", "Palau", "+680"),
    c("PS", "Palestine", "+970"),
    c("PA", "Panama", "+507"),
    c("PG", "Papua New Guinea", "+675"),
    c("PY", "Paraguay", "+595"),
    c("PE", "Peru", "+51"),
    c("PH", "Philippines", "+63"),
    c("PL", "Poland", "+48"),
    c("PT", "Portugal", "+351"),
    c("PR", "Puerto Rico", "+1787"),
    c("QA", "Qatar", "+974"),
    c("RO", "Romania", "+40"),
    c("RU", "Russia", "+7"),
    c("RW", "Rwanda", "+250"),
    c("KN", "Saint Kitts and Nevis", "+1869"),
    c("LC", "Saint Lucia", "+1758"),
    c("VC", "Saint Vincent and the Grenadines", "+1784"),
    c("WS", "Samoa", "+685"),
    c("SM", "San Marino", "+378"),
    c("ST", "São Tomé and Príncipe", "+239"),
    c("SA", "Saudi Arabia", "+966"),
    c("SN", "Senegal", "+221"),
    c("RS", "Serbia", "+381"),
    c("SC", "Seychelles", "+248"),
    c("SL", "Sierra Leone", "+232"),
    c("SG", "Singapore", "+65"),
    c("SK", "Slovakia", "+421"),
    c("SI", "Slovenia", "+386"),
    c("SB", "Solomon Islands", "+677"),
    c("SO", "Somalia", "+252"),
    c("ZA", "South Africa", "+27"),
    c("KR", "South Korea", "+82"),
    c("SS", "South Sudan", "+211"),
    c("ES", "Spain", "+34"),
    c("LK", "Sri Lanka", "+94"),
    c("SD", "Sudan", "+249"),
    c("SR", "Suriname", "+597"),
    c("SE", "Sweden", "+46"),
    c("CH", "Switzerland", "+41"),
    c("SY", "Syria", "+963"),
    c("TW", "Taiwan", "+886"),
    c("TJ", "Tajikistan", "+992"),
    c("TZ", "Tanzania", "+255"),
    c("TH", "Thailand", "+66"),
    c("TL", "Timor-Leste", "+670"),
    c("TG", "Togo", "+228"),
    c("TO", "Tonga", "+676"),
    c("TT", "Trinidad and Tobago", "+1868"),
    c("TN", "Tunisia", "+216"),
    c("TR", "Türkiye", "+90"),
    c("TM", "Turkmenistan", "+993"),
    c("TV", "Tuvalu", "+688"),
    c("UG", "Uganda", "+256"),
    c("UA", "Ukraine", "+380"),
    c("AE", "United Arab Emirates", "+971"),
    c("GB", "United Kingdom", "+44"),
    c("US", "United States", "+1"),
    c("UY", "Uruguay", "+598"),
    c("UZ", "Uzbekistan", "+998"),
    c("VU", "Vanuatu", "+678"),
    c("VE", "Venezuela", "+58"),
    c("VN", "Vietnam", "+84"),
    c("YE", "Yemen", "+967"),
    c("ZM", "Zambia", "+260"),
    c("ZW", "Zimbabwe", "+263"),
];

/// Return only the digits of a country's dial code (e.g. `"+55"` -> `"55"`).
pub fn dial_digits(country: &Country) -> &str {
    country.dial_code.trim_start_matches('+')
}

/// Build an E.164 digit string (without `+`) from `country` and local user input.
/// Strips non-digit characters and leading national trunk zeros.
pub fn full_phone_digits(country: &Country, local_number: &str) -> String {
    let local: String = local_number
        .chars()
        .filter(|c| c.is_ascii_digit())
        .skip_while(|c| *c == '0')
        .collect();
    format!("{}{local}", dial_digits(country))
}

/// Choose a sensible default country matching the active UI language.
pub fn default_country_for_language(language: Language) -> &'static Country {
    let target_iso = match language {
        Language::English => "US",
        Language::Portuguese => "BR",
        Language::Spanish => "ES",
    };
    WHATSAPP_COUNTRIES
        .iter()
        .find(|c| c.iso == target_iso)
        .unwrap_or(&WHATSAPP_COUNTRIES[0])
}

fn match_longest_dial_code(digits: &str) -> Option<&'static Country> {
    WHATSAPP_COUNTRIES
        .iter()
        .filter(|c| digits.starts_with(dial_digits(c)))
        .max_by_key(|c| dial_digits(c).len())
}

/// Infer the user's country dial code from their linked WhatsApp JID (longest prefix match),
/// falling back to the active UI language default.
pub fn infer_dial_code_from_jid(jid: Option<&str>, lang: Language) -> &'static str {
    if let Some(raw) = jid {
        let user = raw.split('@').next().unwrap_or(raw);
        let user = user.split(':').next().unwrap_or(user);
        if user.chars().all(|c| c.is_ascii_digit())
            && !user.is_empty()
            && let Some(country) = match_longest_dial_code(user)
        {
            return country.dial_code;
        }
    }
    default_country_for_language(lang).dial_code
}

fn group_national_digits(national: &str) -> String {
    let len = national.len();
    match len {
        0..=4 => national.to_string(),
        5..=6 => format!("{} {}", &national[..3], &national[3..]),
        7 => format!("{} {}", &national[..3], &national[3..]),
        8 => format!("{} {}", &national[..4], &national[4..]),
        9 => format!("{} {} {}", &national[..3], &national[3..6], &national[6..]),
        10 => format!("{} {} {}", &national[..3], &national[3..6], &national[6..]),
        11 => format!("{} {} {}", &national[..3], &national[3..7], &national[7..]),
        _ => {
            let mut groups = Vec::new();
            let mut rest = national;
            while rest.len() > 4 {
                groups.push(&rest[..3]);
                rest = &rest[3..];
            }
            if !rest.is_empty() {
                groups.push(rest);
            }
            groups.join(" ")
        }
    }
}

/// Format raw local or international phone input into `(e164_digits, human_display)`.
/// Example: `format_phone_number("08062795602", "+234")` -> `Some(("2348062795602", "+234 806 279 5602"))`.
pub fn format_phone_number(raw: &str, default_dial_code: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let has_plus = trimmed.starts_with('+');
    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return None;
    }

    let default_cc = default_dial_code.trim_start_matches('+');
    let (cc, national): (&str, String) = if has_plus {
        if let Some(country) = match_longest_dial_code(&digits) {
            let cc = dial_digits(country);
            (cc, digits[cc.len()..].to_string())
        } else {
            return Some((digits.clone(), format!("+{digits}")));
        }
    } else if oxidezap_core::valid_national_number(default_cc, &digits) {
        (default_cc, digits)
    } else if digits.starts_with('0') {
        let stripped: String = digits.chars().skip_while(|c| *c == '0').collect();
        if stripped.is_empty() {
            return None;
        }
        (default_cc, stripped)
    } else if let Some(country) = match_longest_dial_code(&digits) {
        let cc = dial_digits(country);
        (cc, digits[cc.len()..].to_string())
    } else {
        (default_cc, digits)
    };

    let e164 = format!("{cc}{national}");
    let display = if national.is_empty() {
        format!("+{cc}")
    } else {
        format!("+{cc} {}", group_national_digits(&national))
    };
    Some((e164, display))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn bare_national_numbers_take_precedence_over_foreign_prefixes() {
        assert_eq!(
            format_phone_number("91234567", "+47").unwrap().0,
            "4791234567"
        );
        assert_eq!(
            format_phone_number("+91234567", "+47").unwrap().0,
            "91234567"
        );
        assert_eq!(
            format_phone_number("2025550123", "+1").unwrap().0,
            "12025550123"
        );
    }

    #[test]
    fn short_international_numbers_keep_their_country_code() {
        for number in ["68820123", "+68820123", "688 20123"] {
            assert_eq!(format_phone_number(number, "+1").unwrap().0, "68820123");
        }
    }

    #[test]
    fn country_list_covers_190_plus_unique_entries() {
        assert!(
            WHATSAPP_COUNTRIES.len() >= 190,
            "expected at least 190 countries, got {}",
            WHATSAPP_COUNTRIES.len()
        );
        let mut seen = HashSet::new();
        for country in WHATSAPP_COUNTRIES {
            assert!(
                seen.insert(country.iso),
                "duplicate ISO code: {}",
                country.iso
            );
            assert!(
                country.dial_code.starts_with('+'),
                "dial code must start with +: {:?}",
                country
            );
            assert!(
                country.dial_code[1..].chars().all(|c| c.is_ascii_digit()),
                "dial code must contain only digits after +: {:?}",
                country
            );
        }
    }

    #[test]
    fn full_phone_digits_strips_formatting_and_trunk_zero() {
        let uk = WHATSAPP_COUNTRIES
            .iter()
            .find(|c| c.iso == "GB")
            .expect("GB");
        assert_eq!(full_phone_digits(uk, "07700 900123"), "447700900123");
        let br = WHATSAPP_COUNTRIES
            .iter()
            .find(|c| c.iso == "BR")
            .expect("BR");
        assert_eq!(full_phone_digits(br, "(11) 98765-4321"), "5511987654321");
    }

    #[test]
    fn formats_local_nigerian_number_with_inferred_country_code() {
        assert_eq!(
            infer_dial_code_from_jid(Some("2348060000000@s.whatsapp.net"), Language::English),
            "+234"
        );
        assert_eq!(
            format_phone_number("08062795602", "+234"),
            Some(("2348062795602".into(), "+234 806 279 5602".into()))
        );
        assert_eq!(
            format_phone_number("+12025550123", "+234"),
            Some(("12025550123".into(), "+1 202 555 0123".into()))
        );
    }
}
