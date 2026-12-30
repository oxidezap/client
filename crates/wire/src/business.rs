use serde::{Deserialize, Serialize};

pub const BUSINESS_TEXT_LIMIT: usize = 16 * 1024;
pub const BUSINESS_CHOICE_LIMIT: usize = 20;
pub const BUSINESS_LABEL_LIMIT: usize = 512;
pub const BUSINESS_CARD_LIMIT: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessListSection {
    #[serde(default)]
    pub title: String,
    pub rows: Vec<BusinessListRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessListRow {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessFormSpec {
    pub title: String,
    pub fields: Vec<BusinessFormField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusinessFormField {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub required: bool,
    pub input: BusinessFormInput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessFormInput {
    Text,
    SingleChoice(Vec<String>),
    MultiChoice(Vec<String>),
    Toggle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BusinessAnswer {
    Text(String),
    Multiple(Vec<String>),
    Toggle(bool),
}

pub type BusinessAnswers = std::collections::BTreeMap<String, BusinessAnswer>;

pub fn business_label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= BUSINESS_LABEL_LIMIT && !s.contains(char::is_control)
}

fn choices_valid(choices: &[String]) -> bool {
    (1..=BUSINESS_CHOICE_LIMIT).contains(&choices.len())
        && choices
            .iter()
            .enumerate()
            .all(|(i, s)| business_label(s) && !choices[..i].contains(s))
}

impl BusinessFormSpec {
    pub fn valid(&self) -> bool {
        business_label(&self.title)
            && (1..=BUSINESS_CHOICE_LIMIT).contains(&self.fields.len())
            && self.fields.iter().enumerate().all(|(i, f)| {
                business_label(&f.id)
                    && business_label(&f.label)
                    && !self.fields[..i].iter().any(|other| other.id == f.id)
                    && match &f.input {
                        BusinessFormInput::Text | BusinessFormInput::Toggle => true,
                        BusinessFormInput::SingleChoice(opts)
                        | BusinessFormInput::MultiChoice(opts) => choices_valid(opts),
                    }
            })
    }

    pub fn accepts(&self, answers: &BusinessAnswers) -> bool {
        self.valid()
            && answers.len() <= self.fields.len()
            && answers
                .keys()
                .all(|id| self.fields.iter().any(|f| f.id == *id))
            && self.fields.iter().all(|field| {
                use BusinessAnswer as A;
                use BusinessFormInput as I;
                match (&field.input, answers.get(&field.id)) {
                    (_, None) => !field.required,
                    (I::Text, Some(A::Text(s))) => {
                        s.len() <= BUSINESS_TEXT_LIMIT && !s.trim().is_empty()
                    }
                    (I::SingleChoice(opts), Some(A::Text(s))) => opts.contains(s),
                    (I::MultiChoice(opts), Some(A::Multiple(items))) => {
                        choices_valid(items) && items.iter().all(|s| opts.contains(s))
                    }
                    (I::Toggle, Some(A::Toggle(value))) => !field.required || *value,
                    _ => false,
                }
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeButton {
    QuickReply {
        display_text: String,
        id: String,
    },
    CtaUrl {
        display_text: String,
        url: String,
    },
    CtaCall {
        display_text: String,
        phone_number: String,
    },
    CtaCopy {
        display_text: String,
        copy_code: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeCard {
    pub body: String,
    #[serde(default)]
    pub buttons: Vec<NativeButton>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractiveContent {
    Buttons(Vec<NativeButton>),
    Carousel(Vec<NativeCard>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeResponse {
    QuickReply { card: Option<usize>, id: String },
    Selection { id: String },
    Form(BusinessAnswers),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_rejects_unlisted_options_extra_keys_missing_required_and_duplicate_selections() {
        let form: BusinessFormSpec = serde_json::from_str(r#"{"title":"Book","fields":[{"id":"days","label":"Days","required":true,"input":{"multi_choice":["Mon","Tue"]}}]}"#).unwrap();
        for bad in [
            r#"{}"#,
            r#"{"days":"Mon"}"#,
            r#"{"days":["Wed"]}"#,
            r#"{"days":["Tue","Tue"]}"#,
            r#"{"days":["Mon"],"extra":true}"#,
        ] {
            assert!(!form.accepts(&serde_json::from_str(bad).unwrap()));
        }
        assert!(form.accepts(&serde_json::from_str(r#"{"days":["Tue","Mon"]}"#).unwrap()));
    }
}
