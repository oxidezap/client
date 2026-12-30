use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Envelope {
    version: String,
    payload: Payload,
}
#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: String,
    data: Data,
}
#[derive(Deserialize)]
struct Data {
    root: String,
    components: Vec<Component>,
}
#[derive(Deserialize)]
#[serde(tag = "component")]
enum Component {
    #[serde(rename = "form")]
    Form { id: String, children: Vec<String> },
    ChoicePicker {
        id: String,
        label: String,
        variant: Variant,
        options: Vec<Choice>,
        #[serde(default, alias = "allow_custom")]
        allow_custom_answer: bool,
        default_id: Option<Defaults>,
    },
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Variant {
    MutuallyExclusive,
    MultipleSelection,
}
#[derive(Deserialize)]
struct Choice {
    id: String,
    title: String,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Defaults {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessChoiceForm {
    pub defaults: BusinessAnswers,
    pub option_ids: BTreeMap<String, BTreeMap<String, String>>,
    pub has_custom_answers: bool,
}

impl BusinessChoiceForm {
    pub fn parse(json: &str, title: &str) -> Option<(BusinessFormSpec, Self)> {
        if json.len() > BUSINESS_TEXT_LIMIT {
            return None;
        }
        let envelope: Envelope = serde_json::from_str(json).ok()?;
        if envelope.version != "2" || envelope.payload.kind != "a2ui_form" {
            return None;
        }
        let Data { root, components } = envelope.payload.data;
        if !(2..=4).contains(&components.len()) || !business_label(&root) {
            return None;
        }
        let mut order = None;
        let mut fields = BTreeMap::new();
        let mut mapping = Self::default();
        for component in components {
            match component {
                Component::Form { id, children } => {
                    if id != root || order.is_some() || !(1..=3).contains(&children.len()) {
                        return None;
                    }
                    order = Some(children);
                }
                Component::ChoicePicker {
                    id,
                    label,
                    variant,
                    options,
                    default_id,
                    allow_custom_answer,
                } => {
                    if id == root || fields.contains_key(&id) || !(1..=5).contains(&options.len()) {
                        return None;
                    }
                    let mut labels = Vec::new();
                    let mut ids = BTreeMap::new();
                    for option in &options {
                        if !business_label(&option.id) || ids.values().any(|v| v == &option.id) {
                            return None;
                        }
                        labels.push(option.title.clone());
                        ids.insert(option.title.clone(), option.id.clone());
                    }
                    if let Some(default) = default_id {
                        let keys = match default {
                            Defaults::One(k) => vec![k],
                            Defaults::Many(v) => v,
                        };
                        let mut selected = keys
                            .into_iter()
                            .map(|k| options.iter().find(|o| o.id == k).map(|o| o.title.clone()))
                            .collect::<Option<Vec<_>>>()?;
                        let answer = match variant {
                            Variant::MutuallyExclusive if selected.len() == 1 => {
                                BusinessAnswer::Text(selected.pop()?)
                            }
                            Variant::MultipleSelection => BusinessAnswer::Multiple(selected),
                            _ => return None,
                        };
                        mapping.defaults.insert(id.clone(), answer);
                    }
                    mapping.has_custom_answers |= allow_custom_answer;
                    mapping.option_ids.insert(id.clone(), ids);
                    let input = match variant {
                        Variant::MutuallyExclusive => BusinessFormInput::SingleChoice(labels),
                        Variant::MultipleSelection => BusinessFormInput::MultiChoice(labels),
                    };
                    fields.insert(
                        id.clone(),
                        BusinessFormField {
                            id,
                            label,
                            required: false,
                            input,
                        },
                    );
                }
            }
        }
        let ordered = order?
            .iter()
            .map(|id| fields.remove(id))
            .collect::<Option<Vec<_>>>()?;
        let title = if business_label(title) { title } else { "Form" };
        let form = BusinessFormSpec {
            title: title.into(),
            fields: ordered,
        };
        (fields.is_empty() && form.accepts(&mapping.defaults)).then_some((form, mapping))
    }

    pub fn parameters(form: &BusinessFormSpec) -> Option<String> {
        if form.fields.len() > 3 || !form.valid() {
            return None;
        }
        let root = (0..=3)
            .map(|n| format!("form{n}"))
            .find(|id| form.fields.iter().all(|f| f.id != *id))?;
        let children: Vec<_> = form.fields.iter().map(|f| &f.id).collect();
        let mut components =
            vec![serde_json::json!({"id":root,"component":"form","children":children})];
        for field in &form.fields {
            if field.required {
                return None;
            }
            let (variant, labels) = match &field.input {
                BusinessFormInput::SingleChoice(options) => ("mutuallyExclusive", options),
                BusinessFormInput::MultiChoice(options) => ("multipleSelection", options),
                _ => return None,
            };
            if labels.len() > 5 {
                return None;
            }
            let options: Vec<_> = labels
                .iter()
                .enumerate()
                .map(|(i, title)| serde_json::json!({"id":i.to_string(),"title":title}))
                .collect();
            components.push(serde_json::json!({"component":"ChoicePicker","id":field.id,"label":field.label,"variant":variant,"options":options}));
        }
        Some(serde_json::json!({"version":"2","payload":{"type":"a2ui_form","data":{"root":root,"components":components}}}).to_string())
    }

    pub fn encode_answers(&self, mut answers: BusinessAnswers) -> Option<String> {
        for (id, answer) in &mut answers {
            let choices = self.option_ids.get(id)?;
            match answer {
                BusinessAnswer::Text(s) => *s = choices.get(s)?.clone(),
                BusinessAnswer::Multiple(items) => {
                    for s in items {
                        *s = choices.get(s)?.clone();
                    }
                }
                BusinessAnswer::Toggle(_) => return None,
            }
        }
        serde_json::to_string(&answers).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_choice_fields_use_labels_for_display_and_ids_for_submission() {
        let payload = r#"{"version":"2","payload":{"type":"a2ui_form","data":{"root":"root","components":[{"component":"form","id":"root","children":["day"]},{"component":"ChoicePicker","id":"day","label":"Day","variant":"mutuallyExclusive","options":[{"id":"m","title":"Mon"}],"default_id":"m"}]}}}"#;
        let (spec, mapping) = BusinessChoiceForm::parse(payload, "Booking").unwrap();
        assert_eq!(mapping.defaults["day"], BusinessAnswer::Text("Mon".into()));
        assert_eq!(
            mapping.encode_answers(mapping.defaults.clone()).unwrap(),
            r#"{"day":"m"}"#
        );
        assert!(BusinessChoiceForm::parameters(&spec).is_some());
        for bad in [
            payload.replace("mutuallyExclusive", "script"),
            payload.replace("[\"day\"]", "[\"day\",\"day\"]"),
            payload.replace("\"2\"", "\"3\""),
        ] {
            assert!(BusinessChoiceForm::parse(&bad, "Booking").is_none());
        }
    }
}
