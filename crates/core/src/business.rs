mod choice_form;
pub use choice_form::BusinessChoiceForm;
pub use oxidezap_wire::business::{
    BUSINESS_CARD_LIMIT, BUSINESS_CHOICE_LIMIT, BUSINESS_LABEL_LIMIT, BUSINESS_TEXT_LIMIT,
    BusinessAnswer, BusinessAnswers, BusinessFormField, BusinessFormInput, BusinessFormSpec,
    BusinessListRow, BusinessListSection, NativeResponse, business_label,
};
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessContent {
    pub kind: BusinessKind,
    pub header: String,
    pub body: String,
    pub footer: String,
    pub buttons: Vec<BusinessButton>,
    pub sections: Vec<BusinessListSection>,
    pub list_title: Option<String>,
    pub cards: Vec<BusinessCarouselCard>,
    pub form: Option<BusinessFormSpec>,
    pub choice_form: Option<Box<BusinessChoiceForm>>,
    pub question_prompt: Option<String>,
    /// A readable limitation, never raw protobuf identifiers or payloads.
    pub notice: Option<String>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessKind {
    Template,
    Buttons,
    List,
    #[default]
    Interactive,
    Form,
    Carousel,
    Question,
    Response,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessCarouselCard {
    pub header: String,
    pub body: String,
    pub footer: String,
    pub buttons: Vec<BusinessButton>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusinessButton {
    pub label: String,
    pub action: BusinessAction,
    pub id: Option<String>,
    pub index: Option<u32>,
    pub url: Option<String>,
    pub phone: Option<String>,
    pub copy_code: Option<String>,
    pub flow_name: Option<String>,
    /// Only normalized parameters of recognized local actions.
    pub params_json: Option<String>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessAction {
    Reply,
    OpenLink,
    Call,
    NativeFlow,
    CopyCode,
    #[default]
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusinessReply {
    Button { id: String },
    List { id: String },
    Native(NativeResponse),
    Question { text: String },
}

pub fn business_url(value: &str) -> Option<String> {
    if value.len() > 2048
        || value.contains(['\\', '\0'])
        || value.contains(char::is_whitespace)
        || value.contains(char::is_control)
        || !value.starts_with("https://") && !value.starts_with("http://")
    {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    (url.has_host() && url.username().is_empty() && url.password().is_none())
        .then(|| url.to_string())
}

pub fn business_phone(value: &str) -> bool {
    let digits = value.strip_prefix('+').unwrap_or(value);
    (3..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

impl BusinessContent {
    /// Human-readable output for CLI clients which do not draw a business card.
    pub fn summary(&self) -> String {
        let mut lines: Vec<&str> = [&self.header, &self.body, &self.footer]
            .into_iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        lines.extend(self.buttons.iter().map(|button| button.label.as_str()));
        for section in &self.sections {
            lines.extend(
                [section.title.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty()),
            );
            for row in &section.rows {
                lines.extend(
                    [row.title.as_str(), row.description.as_str()]
                        .into_iter()
                        .filter(|s| !s.is_empty()),
                );
            }
        }
        for card in &self.cards {
            lines.extend(
                [
                    card.header.as_str(),
                    card.body.as_str(),
                    card.footer.as_str(),
                ]
                .into_iter()
                .filter(|s| !s.is_empty()),
            );
            lines.extend(card.buttons.iter().map(|b| b.label.as_str()));
        }
        lines.extend(self.notice.as_deref());
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn business_cards_cross_daemon_serialization_and_old_messages_still_decode() {
        let mut message = crate::ChatMessage::new_incoming(
            "synthetic".into(),
            "example@lid".into(),
            "Ready".into(),
        );
        message.business = Some(BusinessContent {
            kind: BusinessKind::Template,
            header: "Order".into(),
            body: "Ready".into(),
            footer: "Example shop".into(),
            buttons: vec![BusinessButton {
                label: "Thanks".into(),
                action: BusinessAction::Reply,
                ..Default::default()
            }],
            notice: None,
            ..Default::default()
        });
        let encoded = serde_json::to_value(&message).unwrap();
        assert_eq!(
            serde_json::from_value::<crate::ChatMessage>(encoded.clone()).unwrap(),
            message
        );
        let mut old = encoded;
        old.as_object_mut().unwrap().remove("business");
        assert!(
            serde_json::from_value::<crate::ChatMessage>(old)
                .unwrap()
                .business
                .is_none()
        );
        message.status = crate::MessageStatus::Failed;
        message.is_from_me = true;
        assert!(
            message.resend().is_none(),
            "a business body must not become a button response or resend"
        );
    }
    #[test]
    fn accepted_revoke_discards_business_text_and_choices() {
        let mut message =
            crate::ChatMessage::new_outgoing("synthetic".into(), "original body".into());
        message.business = Some(BusinessContent {
            kind: BusinessKind::Template,
            header: "original header".into(),
            body: "original body".into(),
            footer: "original footer".into(),
            buttons: vec![BusinessButton {
                label: "original choice".into(),
                action: BusinessAction::Reply,
                ..Default::default()
            }],
            notice: None,
            ..Default::default()
        });
        message.mark_revoked();
        assert!(message.revoked);
        assert!(message.business.is_none());
        assert_eq!(message.preview_text(), "[Message deleted]");
        assert!(
            !serde_json::to_string(&message)
                .unwrap()
                .contains("original")
        );
    }
}
