//! The readable part of a shared contact, reused by live rendering, history,
//! previews and search. The original vCard stays in the stored protobuf.

use std::{borrow::Cow, collections::HashSet};
use waproto::whatsapp as wa;

/// Structured view of a shared vCard contact extracted from `contact_message`
/// or `contacts_array_message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedContact {
    pub display_name: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    pub organization: Option<String>,
    pub vcard: String,
}

/// Parse single and multiple shared contacts into structured records.
pub fn parse_shared_contacts(message: &wa::Message) -> Vec<ParsedContact> {
    let base = crate::normalized_message(message);
    if let Some(contact) = base.contact_message.as_option() {
        return vec![parse_contact(contact)];
    }
    let Some(contacts) = base.contacts_array_message.as_option() else {
        return Vec::new();
    };
    contacts.contacts.iter().map(parse_contact).collect()
}

/// Project single and multiple shared contacts to names and phone numbers.
/// Unknown vCard fields are retained in the proto rather than displayed as
/// raw markup. A nameless/empty card still has a readable contact label.
pub fn shared_contacts_text(message: &wa::Message) -> Option<String> {
    let base = crate::normalized_message(message);
    if let Some(contact) = base.contact_message.as_option() {
        return Some(contact_text(contact));
    }
    let contacts = base.contacts_array_message.as_option()?;
    if contacts.contacts.is_empty() {
        return Some(label(contacts.display_name.as_deref()).unwrap_or_else(|| "Contacts".into()));
    }
    Some(
        contacts
            .contacts
            .iter()
            .map(contact_text)
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

fn is_quoted_printable(property: &str) -> bool {
    property.split(';').skip(1).any(|parameter| {
        parameter.split_once('=').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("ENCODING")
                && value
                    .trim_matches('"')
                    .eq_ignore_ascii_case("QUOTED-PRINTABLE")
        })
    })
}

fn decoded_value<'a>(property: &str, value: &'a str) -> Cow<'a, str> {
    if !is_quoted_printable(property) {
        return Cow::Borrowed(value);
    }
    let charset = property.split(';').skip(1).find_map(|parameter| {
        parameter
            .split_once('=')
            .filter(|(name, _)| name.eq_ignore_ascii_case("CHARSET"))
            .map(|(_, value)| value.trim_matches('"'))
    });
    let mut bytes = Vec::with_capacity(value.len());
    let mut input = value.as_bytes();
    while let Some((&first, rest)) = input.split_first() {
        if first == b'='
            && rest.len() >= 2
            && let (Some(high), Some(low)) = (
                (rest[0] as char).to_digit(16),
                (rest[1] as char).to_digit(16),
            )
        {
            bytes.push((high * 16 + low) as u8);
            input = &rest[2..];
        } else {
            // Preserve malformed sequences as readable text instead of dropping data.
            bytes.push(first);
            input = rest;
        }
    }
    let encoding = charset
        .and_then(|charset| encoding_rs::Encoding::for_label(charset.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    Cow::Owned(encoding.decode_without_bom_handling(&bytes).0.into_owned())
}

fn parse_contact(contact: &wa::message::ContactMessage) -> ParsedContact {
    let raw_vcard = contact.vcard.as_deref().unwrap_or_default().to_owned();
    let lines = unfold_vcard_lines(&raw_vcard);
    let mut formatted_name = None;
    let mut structured_name = None;
    let mut organization = None;
    let mut phones = Vec::new();
    let mut seen_phones = HashSet::new();
    let mut emails = Vec::new();
    let mut seen_emails = HashSet::new();
    for line in lines {
        let Some((property, value)) = line.split_once(':') else {
            continue;
        };
        let decoded = decoded_value(property, value);
        let value = decoded.as_ref();
        // iOS commonly groups properties as item1.TEL / item1.X-ABLabel.
        let property = property.split(';').next().unwrap_or_default();
        let property = property.rsplit('.').next().unwrap_or_default();
        match property.to_ascii_uppercase().as_str() {
            "FN" => formatted_name = label(Some(&unescape(value))),
            "N" => {
                let fields = split_structured(value);
                // N is family;given;additional;prefix;suffix, not display order.
                structured_name = label(Some(
                    &[3, 1, 2, 0, 4]
                        .into_iter()
                        .filter_map(|i| fields.get(i))
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" "),
                ));
            }
            "ORG" => {
                // Structured like `N`: an escaped `\;` is part of the
                // organization name, not a unit separator.
                let org_parts: Vec<String> = split_structured(value)
                    .into_iter()
                    .filter_map(|p| label(Some(&p)))
                    .collect();
                if !org_parts.is_empty() {
                    organization = Some(org_parts.join(" - "));
                }
            }
            "TEL" => {
                let value = unescape(value);
                let value = if value
                    .get(..4)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("tel:"))
                {
                    &value[4..]
                } else {
                    &value
                };
                if let Some(phone) = label(Some(value))
                    && seen_phones.insert(phone.clone())
                {
                    phones.push(phone);
                }
            }
            "EMAIL" => {
                let value = unescape(value);
                if let Some(email) = label(Some(&value))
                    && seen_emails.insert(email.clone())
                {
                    emails.push(email);
                }
            }
            _ => {}
        }
    }
    let display_name = label(contact.display_name.as_deref())
        .or(formatted_name)
        .or(structured_name)
        .unwrap_or_else(|| "Contact".into());
    ParsedContact {
        display_name,
        phones,
        emails,
        organization,
        vcard: raw_vcard,
    }
}

fn unfold_vcard_lines(vcard: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    // RFC 2425/6350 folding removes exactly the first space or tab of a
    // continuation line, before property parsing and vCard text unescaping.
    for line in vcard.lines() {
        if let Some(last) = lines.last_mut()
            && last.ends_with('=')
            && last
                .split_once(':')
                .is_some_and(|(property, _)| is_quoted_printable(property))
        {
            // vCard 2.1 quoted-printable soft line breaks are distinct from
            // the ordinary whitespace folding used by newer vCards.
            last.pop();
            last.push_str(line.strip_prefix([' ', '\t']).unwrap_or(line));
            continue;
        }
        if let Some(tail) = line.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(tail);
        } else {
            lines.push(line.into());
        }
    }
    lines
}

fn contact_text(contact: &wa::message::ContactMessage) -> String {
    let parsed = parse_contact(contact);
    let mut text = parsed.display_name;
    for phone in parsed.phones {
        text.push('\n');
        text.push_str(&phone);
    }
    text
}

fn label(value: Option<&str>) -> Option<String> {
    let text = value?.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    (!text.is_empty()).then_some(text)
}

fn unescape(value: &str) -> String {
    let mut chars = value.chars();
    let mut text = String::new();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => text.push('\n'),
                Some(ch) => text.push(ch),
                None => text.push('\\'),
            }
        } else {
            text.push(ch);
        }
    }
    text
}

/// Split a structured vCard value (`N`, `ORG`) on unescaped semicolons,
/// unescaping each field. `Research\; Development;Lab` is the organization
/// "Research; Development" with unit "Lab", not three fields.
fn split_structured(value: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut escaped = false;
    for ch in value.chars() {
        if ch == ';' && !escaped {
            fields.push(String::new());
        } else {
            fields.last_mut().expect("one field exists").push(ch);
        }
        escaped = ch == '\\' && !escaped;
    }
    fields.into_iter().map(|field| unescape(&field)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use waproto::protobuf::MessageField;

    #[test]
    fn quoted_printable_names_decode_utf8_soft_breaks_and_legacy_charsets() {
        for (vcard, expected) in [
            (
                "FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Jos=C3=A9",
                "José",
            ),
            (
                "FN;encoding=quoted-printable;charset=utf-8:Jos=C3=\r\n=A9",
                "José",
            ),
            (
                "FN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:Andr=E9",
                "André",
            ),
            (
                "N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Example;Jos=C3=A9;;;",
                "José Example",
            ),
            ("FN;ENCODING=QUOTED-PRINTABLE:Malformed=ZZ", "Malformed=ZZ"),
        ] {
            assert_eq!(
                contact_text(&{
                    let mut constructed: wa::message::ContactMessage = Default::default();
                    constructed.vcard = Some(vcard.into());
                    constructed
                }),
                expected
            );
        }
    }

    #[test]
    fn contact_names_phones_folding_and_vcard_escapes_are_readable() {
        let contact = {
            let mut constructed: wa::message::ContactMessage = Default::default();
            constructed.vcard = Some("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Example\\, Contact\r\nitem1.TEL;waid=559900000001:+55 99 0000-\r\n 0001\r\nTEL;VALUE=uri:tel:+55 99 0000-0001\r\nEND:VCARD".into());
            constructed
        };
        assert_eq!(contact_text(&contact), "Example, Contact\n+55 99 0000-0001");
        let named = {
            let mut constructed: wa::message::ContactMessage = contact;
            constructed.display_name = Some("Shared name".into());
            constructed
        };
        assert_eq!(contact_text(&named), "Shared name\n+55 99 0000-0001");
    }

    #[test]
    fn multiple_contacts_and_structured_names_do_not_drop_cards() {
        let contacts = {
            let mut constructed: wa::Message = Default::default();
            constructed.contacts_array_message = MessageField::some({
                let mut constructed: wa::message::ContactsArrayMessage = Default::default();
                constructed.contacts = vec![
                    {
                        let mut constructed: wa::message::ContactMessage = Default::default();
                        constructed.vcard =
                            Some("N:Family\\;Name;Given;;;\nTEL:+559900000001".into());
                        constructed
                    },
                    wa::message::ContactMessage::default(),
                ];
                constructed
            });
            constructed
        };
        assert_eq!(
            shared_contacts_text(&contacts).as_deref(),
            Some("Given Family;Name\n+559900000001\n\nContact")
        );
        assert!(shared_contacts_text(&wa::Message::default()).is_none());
    }

    #[test]
    fn parses_structured_contact_fields() {
        let mut msg = wa::Message::default();
        msg.contact_message = MessageField::some({
            let mut c = wa::message::ContactMessage::default();
            c.display_name = Some("Ada Lovelace".into());
            c.vcard = Some(
                "BEGIN:VCARD\nVERSION:3.0\nFN:Ada Lovelace\nORG:Analytical Engines;R&D\nTEL;type=CELL:+15550100999\nEMAIL:ada@example.org\nEND:VCARD"
                    .into(),
            );
            c
        });
        let parsed = parse_shared_contacts(&msg);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].display_name, "Ada Lovelace");
        assert_eq!(parsed[0].phones, vec!["+15550100999"]);
        assert_eq!(parsed[0].emails, vec!["ada@example.org"]);
        assert_eq!(
            parsed[0].organization.as_deref(),
            Some("Analytical Engines - R&D")
        );
    }

    #[test]
    fn organization_escaped_semicolon_is_not_a_unit_separator() {
        let mut msg = wa::Message::default();
        msg.contact_message = MessageField::some({
            let mut c = wa::message::ContactMessage::default();
            c.display_name = Some("Ada Lovelace".into());
            c.vcard = Some(
                "BEGIN:VCARD\nVERSION:3.0\nFN:Ada Lovelace\nORG:Research\\; Development;Lab\nEND:VCARD"
                    .into(),
            );
            c
        });
        let parsed = parse_shared_contacts(&msg);
        assert_eq!(
            parsed[0].organization.as_deref(),
            Some("Research; Development - Lab")
        );
    }
}
