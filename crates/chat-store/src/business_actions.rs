use oxidezap_core::{
    BusinessAction, BusinessButton, BusinessContent, BusinessFormSpec, BusinessKind,
    BusinessListSection, business_label, business_phone, business_url,
};
use serde_json::Value;

use super::business::bounded_text;
use oxidezap_core::{
    BUSINESS_CHOICE_LIMIT as BUTTON_LIMIT, BUSINESS_LABEL_LIMIT as LABEL_LIMIT,
    BUSINESS_TEXT_LIMIT as TEXT_LIMIT,
};

pub(crate) const PHONE: &str = "Open this interaction on your phone.";

pub(crate) fn action(
    label: Option<&str>,
    kind: BusinessAction,
    target: Option<&str>,
) -> BusinessButton {
    let mut button = BusinessButton {
        label: bounded_text(
            label
                .filter(|s| !s.trim().is_empty())
                .or(Some("Unsupported button")),
            LABEL_LIMIT,
        ),
        ..Default::default()
    };
    if let (Some(label), Some(target)) = (label, target)
        && business_label(label)
    {
        match kind {
            BusinessAction::Reply if business_label(target) => button.id = Some(target.into()),
            BusinessAction::OpenLink => {
                let Some(url) = business_url(target) else {
                    return button;
                };
                button.url = Some(url);
            }
            BusinessAction::Call if business_phone(target) => button.phone = Some(target.into()),
            BusinessAction::CopyCode if business_label(target) => {
                button.copy_code = Some(target.into())
            }
            _ => return button,
        }
        button.action = kind;
    }
    button
}

pub(crate) fn native(
    name: Option<&str>,
    json: Option<&str>,
    mut out: Option<&mut BusinessContent>,
) -> BusinessButton {
    let params = json
        .filter(|s| s.len() <= TEXT_LIMIT)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_default();
    let get = |key: &str| params.get(key).and_then(Value::as_str);
    let label = get("display_text").or_else(|| get("title"));
    if params
        .get("disabled")
        .is_some_and(|v| v.as_bool() != Some(false))
    {
        return action(label, BusinessAction::Unsupported, None);
    }
    let mut button = match name {
        Some("quick_reply") => action(label, BusinessAction::Reply, get("id")),
        Some("cta_url") => action(label, BusinessAction::OpenLink, get("url")),
        Some("cta_call") => action(label, BusinessAction::Call, get("phone_number")),
        Some("cta_copy") => action(label, BusinessAction::CopyCode, get("copy_code")),
        Some("single_select")
            if let Some(out) = out.as_deref_mut()
                && out.sections.is_empty()
                && let Some(sections) = params.get("sections").and_then(|v| {
                    serde_json::from_value::<Vec<BusinessListSection>>(v.clone()).ok()
                })
                && sections_valid(&sections) =>
        {
            out.sections = sections;
            out.list_title = label.filter(|s| business_label(s)).map(str::to_owned);
            BusinessButton {
                label: out
                    .list_title
                    .clone()
                    .unwrap_or_else(|| "Choose an option".into()),
                action: BusinessAction::NativeFlow,
                ..Default::default()
            }
        }
        // Meta flow IDs and Bloks widgets need server state. Only the typed
        // local schema is embedded in button parameters.
        Some("oxidezap_form")
            if let Some(out) = out
                && out.form.is_none()
                && let Some(form) = params
                    .get("form")
                    .and_then(|v| serde_json::from_value::<BusinessFormSpec>(v.clone()).ok())
                && form.valid() =>
        {
            out.kind = BusinessKind::Form;
            out.form = Some(form);
            BusinessButton {
                label: label
                    .filter(|s| business_label(s))
                    .unwrap_or("Open form")
                    .into(),
                action: BusinessAction::NativeFlow,
                ..Default::default()
            }
        }
        _ => action(label, BusinessAction::Unsupported, None),
    };
    if button.action != BusinessAction::Unsupported {
        button.flow_name = name.map(str::to_owned);
        if let Some(id) = &button.id {
            button.params_json =
                Some(serde_json::json!({"id":id,"display_text":button.label}).to_string());
        }
    }
    button
}

pub fn sections_valid(sections: &[BusinessListSection]) -> bool {
    let mut ids = std::collections::HashSet::new();
    !sections.is_empty()
        && sections.len() <= BUTTON_LIMIT
        && sections.iter().all(|s| {
            s.title.len() <= LABEL_LIMIT
                && !s.rows.is_empty()
                && s.rows.len() <= BUTTON_LIMIT
                && s.rows.iter().all(|r| {
                    ids.len() < BUTTON_LIMIT
                        && business_label(&r.id)
                        && ids.insert(&r.id)
                        && business_label(&r.title)
                        && r.description.len() <= LABEL_LIMIT
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_actions_discard_unknown_or_sensitive_parameters() {
        for (kind, params) in [
            (
                "flow",
                r#"{"flow_token":"private","display_text":"Launch"}"#,
            ),
            ("galaxy_message", r#"{"flow_id":"private"}"#),
            (
                "cta_call",
                r#"{"display_text":"Call","phone_number":"+123;ext=456"}"#,
            ),
            (
                "cta_url",
                r#"{"display_text":"Open","url":"https://user:private@example.invalid/"}"#,
            ),
            (
                "cta_url",
                r#"{"display_text":"Open","url":"data:text/html,private"}"#,
            ),
            ("quick_reply", r#"{"display_text":"Buy"}"#),
            (
                "quick_reply",
                r#"{"display_text":"Buy","disabled":true,"id":"private"}"#,
            ),
        ] {
            let button = native(Some(kind), Some(params), None);
            assert_eq!(button.action, BusinessAction::Unsupported);
            assert!(!serde_json::to_string(&button).unwrap().contains("private"));
        }
    }

    #[test]
    fn single_select_accepts_only_listed_choices_and_never_returns_raw_json() {
        let mut card = BusinessContent::default();
        let button = native(
            Some("single_select"),
            Some(
                r#"{"title":"Choose","sections":[{"title":"Time","rows":[{"title":"Now","id":"now"}]}],"unknown":"private"}"#,
            ),
            Some(&mut card),
        );
        assert_eq!(button.action, BusinessAction::NativeFlow);
        assert_eq!(card.sections[0].rows[0].id, "now");
        assert!(button.params_json.is_none());
        let oversized = format!(
            r#"{{"display_text":"Buy","id":"{}"}}"#,
            "a".repeat(TEXT_LIMIT)
        );
        assert_eq!(
            native(Some("quick_reply"), Some(&oversized), None).action,
            BusinessAction::Unsupported
        );
    }
}
