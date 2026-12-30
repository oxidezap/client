use super::WhatsAppClient;
use crate::exec::Task;
use m::interactive_message as im;
use m::interactive_response_message as ir;
use oxidezap_core::{
    BusinessAction, BusinessButton, BusinessContent, BusinessKind, BusinessReply, business_phone,
    business_url,
};
use oxidezap_wire::business::*;
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore_binary::jid::{Jid, JidExt as _};
use whatsapp_rust::waproto::whatsapp::{self as wa, message as m};

type Sent = Task<Result<(String, i64), String>>;

impl WhatsAppClient {
    pub fn send_buttons(&self, to: String, body: String, buttons: Vec<String>) -> Sent {
        self.send_business(to, move || buttons_message(body, buttons))
    }
    pub fn send_list(&self, to: String, body: String, sections: Vec<BusinessListSection>) -> Sent {
        self.send_business(to, move || list_message(body, sections))
    }
    pub fn send_interactive(&self, to: String, body: String, content: InteractiveContent) -> Sent {
        self.send_business(to, move || interactive_message(body, content))
    }
    pub fn send_form(&self, to: String, body: String, form: BusinessFormSpec) -> Sent {
        self.send_business(to, move || form_message(body, form))
    }
    pub fn send_question(&self, to: String, question: String) -> Sent {
        self.send_business(to, move || question_message(question))
    }

    fn send_business(
        &self,
        to: String,
        build: impl FnOnce() -> Result<wa::Message, String> + Send + 'static,
    ) -> Sent {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "invalid chat address")?;
            let message = build()?;
            let live = session.lock().await.clone().ok_or("no session yet")?;
            let sent = live
                .client
                .send_message(chat.clone(), message)
                .await
                .map_err(|e| e.to_string())?;
            live.remember_sent(&chat, sent.message_id.as_str(), &sent.message)
                .await;
            Ok((sent.message_id.to_string(), wacore::time::now_millis()))
        })
    }

    pub fn send_business_reply(
        &self,
        chat_jid: String,
        message_id: String,
        response: BusinessReply,
    ) -> Sent {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid.parse().map_err(|_| "invalid chat address")?;
            let live = session.lock().await.clone().ok_or("no session yet")?;
            let row = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| e.to_string())?
                .filter(|row| !row.revoked)
                .ok_or("original message unavailable")?;
            let original = row.message.ok_or("original message unavailable")?;
            if oxidezap_chat_store::view_once_kind(&original).is_some() {
                return Err("cannot quote a view-once message".into());
            }
            let content = oxidezap_chat_store::business_content(&original)
                .ok_or("message is not interactive")?;
            let mut key = wa::MessageKey::default();
            key.remote_jid = Some(chat.to_non_ad_string());
            key.id = Some(row.id.clone());
            key.from_me = Some(row.from_me);
            let sender = if row.from_me {
                live.client
                    .lid()
                    .or_else(|| live.client.pn())
                    .ok_or("missing own address")?
            } else {
                row.sender_jid
            };
            if chat.is_group() && !row.from_me {
                key.participant = Some(sender.to_non_ad_string());
            }
            let context = if matches!(&response, BusinessReply::Question { .. }) {
                wa::ContextInfo::default()
            } else {
                // A quote can contain a thumbnail or nested replies far larger than
                // the choice. Keep the key and a bounded preview in that case.
                let mut preview;
                let quote =
                    if whatsapp_rust::waproto::codec::message_encoded_len(&original) > 64 * 1024 {
                        preview = wa::Message::default();
                        preview.conversation = Some(content.body.clone());
                        &preview
                    } else {
                        &*original
                    };
                whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
                    row.id, &sender, &chat, &chat, quote,
                )
            };
            let message = reply(&content, response, context, key)?;
            let sent = live
                .client
                .send_message(chat.clone(), message)
                .await
                .map_err(|e| e.to_string())?;
            live.remember_sent(&chat, sent.message_id.as_str(), &sent.message)
                .await;
            Ok((sent.message_id.to_string(), wacore::time::now_millis()))
        })
    }
}

fn body_text(text: String) -> Result<String, String> {
    if text.trim().is_empty() || text.len() > BUSINESS_TEXT_LIMIT {
        return Err("message must contain 1 to 16384 bytes of text".into());
    }
    Ok(text)
}

fn buttons_message(body: String, labels: Vec<String>) -> Result<wa::Message, String> {
    if !(1..=BUSINESS_CHOICE_LIMIT).contains(&labels.len()) {
        return Err("expected 1 to 20 buttons".into());
    }
    let mut buttons = m::ButtonsMessage::default();
    buttons.content_text = Some(body_text(body)?);
    buttons.header_type = Some(m::buttons_message::HeaderType::Empty);
    for (index, label) in labels.into_iter().enumerate() {
        if !business_label(&label) {
            return Err("invalid button label".into());
        }
        let mut text = m::buttons_message::button::ButtonText::default();
        text.display_text = Some(label);
        let mut button = m::buttons_message::Button::default();
        button.button_text = MessageField::some(text);
        button.button_id = Some((index + 1).to_string());
        button.r#type = Some(m::buttons_message::button::Type::Response);
        buttons.buttons.push(button);
    }
    let mut message = wa::Message::default();
    message.buttons_message = MessageField::some(buttons);
    Ok(message)
}

fn list_message(body: String, sections: Vec<BusinessListSection>) -> Result<wa::Message, String> {
    if !oxidezap_chat_store::sections_valid(&sections) {
        return Err("invalid list sections or duplicate row IDs".into());
    }
    let mut list = m::ListMessage::default();
    list.description = Some(body_text(body)?);
    list.button_text = Some("Choose an option".into());
    list.list_type = Some(m::list_message::ListType::SingleSelect);
    for section in sections {
        let mut group = m::list_message::Section::default();
        group.title = Some(section.title);
        for row in section.rows {
            let mut item = m::list_message::Row::default();
            item.title = Some(row.title);
            item.row_id = Some(row.id);
            item.description = Some(row.description);
            group.rows.push(item);
        }
        list.sections.push(group);
    }
    let mut message = wa::Message::default();
    message.list_message = MessageField::some(list);
    Ok(message)
}

fn question_message(question: String) -> Result<wa::Message, String> {
    let mut ctx = wa::ContextInfo::default();
    ctx.is_question = Some(true);
    let mut ext = m::ExtendedTextMessage::default();
    ext.text = Some(body_text(question)?);
    ext.context_info = MessageField::some(ctx);
    ext.preview_type = Some(m::extended_text_message::PreviewType::None);
    let mut inner = wa::Message::default();
    inner.extended_text_message = MessageField::some(ext);
    let mut wrapper = m::FutureProofMessage::default();
    wrapper.message = MessageField::some(inner);
    let mut message = wa::Message::default();
    message.question_message = MessageField::some(wrapper);
    Ok(message)
}

type Native = im::native_flow_message::NativeFlowButton;

fn native_button(button: NativeButton) -> Result<Native, String> {
    let valid = match &button {
        NativeButton::QuickReply { display_text, id } => {
            business_label(display_text) && business_label(id)
        }
        NativeButton::CtaUrl { display_text, url } => {
            business_label(display_text) && business_url(url).is_some()
        }
        NativeButton::CtaCall {
            display_text,
            phone_number,
        } => business_label(display_text) && business_phone(phone_number),
        NativeButton::CtaCopy {
            display_text,
            copy_code,
        } => business_label(display_text) && business_label(copy_code),
    };
    if !valid {
        return Err("invalid native button".into());
    }
    let mut json = serde_json::to_value(button).map_err(|e| e.to_string())?;
    let mut item = Native::default();
    let Some(serde_json::Value::String(name)) =
        json.as_object_mut().and_then(|map| map.remove("type"))
    else {
        return Err("native button has no type".into());
    };
    item.name = Some(name);
    item.button_params_json = Some(json.to_string());
    Ok(item)
}

fn flow(buttons: Vec<Native>) -> im::InteractiveMessage {
    let mut flow = im::NativeFlowMessage::default();
    flow.message_version = Some(1);
    flow.buttons = buttons;
    im::InteractiveMessage::NativeFlowMessage(flow.into())
}

fn native_card(
    body: String,
    kind: Option<im::InteractiveMessage>,
) -> Result<m::InteractiveMessage, String> {
    let mut text = im::Body::default();
    text.text = Some(body_text(body)?);
    let mut card = m::InteractiveMessage::default();
    card.body = MessageField::some(text);
    card.interactive_message = kind;
    Ok(card)
}

fn wrap_native(body: String, kind: im::InteractiveMessage) -> Result<wa::Message, String> {
    let mut message = wa::Message::default();
    message.interactive_message = MessageField::some(native_card(body, Some(kind))?);
    Ok(message)
}

fn button_flow(buttons: Vec<NativeButton>) -> Result<im::InteractiveMessage, String> {
    let mut ids = std::collections::HashSet::new();
    if !(1..=BUSINESS_CHOICE_LIMIT).contains(&buttons.len())
        || buttons
            .iter()
            .any(|button| matches!(button,NativeButton::QuickReply{id,..} if !ids.insert(id)))
    {
        return Err("expected 1 to 20 buttons with distinct reply IDs".into());
    }
    Ok(flow(
        buttons
            .into_iter()
            .map(native_button)
            .collect::<Result<_, _>>()?,
    ))
}

fn interactive_message(body: String, content: InteractiveContent) -> Result<wa::Message, String> {
    let kind = match content {
        InteractiveContent::Buttons(buttons) => button_flow(buttons)?,
        InteractiveContent::Carousel(cards) => {
            if !(1..=BUSINESS_CARD_LIMIT).contains(&cards.len())
                || cards.iter().map(|c| c.buttons.len()).sum::<usize>() > BUSINESS_CHOICE_LIMIT
                || cards.iter().map(|c| c.body.len()).sum::<usize>() > BUSINESS_TEXT_LIMIT
            {
                return Err("carousel exceeds card, text or choice limits".into());
            }
            let mut carousel = im::CarouselMessage::default();
            carousel.message_version = Some(1);
            for card in cards {
                let kind = if card.buttons.is_empty() {
                    None
                } else {
                    Some(button_flow(card.buttons)?)
                };
                carousel.cards.push(native_card(card.body, kind)?);
            }
            im::InteractiveMessage::CarouselMessage(carousel.into())
        }
    };
    wrap_native(body, kind)
}

fn form_message(body: String, form: BusinessFormSpec) -> Result<wa::Message, String> {
    if !form.valid() {
        return Err("invalid form fields or options".into());
    }
    if let Some(params) = oxidezap_core::BusinessChoiceForm::parameters(&form) {
        if params.len() > BUSINESS_TEXT_LIMIT {
            return Err("form exceeds 16 KiB".into());
        }
        let mut item = Native::default();
        item.name = Some("form_message".into());
        let mut flow = im::NativeFlowMessage::default();
        flow.message_version = Some(1);
        flow.buttons.push(item);
        flow.message_params_json = Some(params);
        let mut message =
            wrap_native(body, im::InteractiveMessage::NativeFlowMessage(flow.into()))?;
        let mut header = im::Header::default();
        header.title = Some(form.title);
        message
            .interactive_message
            .as_option_mut()
            .ok_or("missing interactive message")?
            .header = MessageField::some(header);
        return Ok(message);
    }
    let params = serde_json::json!({"display_text":form.title,"form":form}).to_string();
    if params.len() > BUSINESS_TEXT_LIMIT {
        return Err("form exceeds 16 KiB".into());
    }
    let mut item = Native::default();
    item.name = Some("oxidezap_form".into());
    item.button_params_json = Some(params);
    wrap_native(body, flow(vec![item]))
}

const INVALID: &str = "selection does not match the original message";
fn find_button<'a>(buttons: &'a [BusinessButton], id: &str) -> Result<&'a BusinessButton, String> {
    let mut matches = buttons
        .iter()
        .filter(|b| b.action == BusinessAction::Reply && b.id.as_deref() == Some(id));
    let button = matches.next().ok_or(INVALID)?;
    if matches.next().is_some() {
        return Err(INVALID.into());
    }
    Ok(button)
}

fn native_response(
    content: &BusinessContent,
    response: NativeResponse,
    context: wa::ContextInfo,
) -> Result<wa::Message, String> {
    let mut message = wa::Message::default();
    let (name, params, text) = match response {
        NativeResponse::QuickReply { card, id } => {
            let buttons = match card {
                Some(i) => &content.cards.get(i).ok_or(INVALID)?.buttons,
                None => &content.buttons,
            };
            let button = find_button(buttons, &id)?;
            if button.flow_name.as_deref() != Some("quick_reply") {
                return Err(INVALID.into());
            }
            let mut response = m::TemplateButtonReplyMessage::default();
            response.selected_id = Some(id);
            response.selected_display_text = Some(button.label.clone());
            response.selected_index = buttons
                .iter()
                .position(|candidate| candidate == button)
                .map(|i| i as u32);
            response.selected_carousel_card_index = card.map(|i| i as u32);
            response.context_info = MessageField::some(context);
            message.template_button_reply_message = MessageField::some(response);
            return Ok(message);
        }
        NativeResponse::Selection { id } => {
            if !content
                .buttons
                .iter()
                .any(|b| b.flow_name.as_deref() == Some("single_select"))
            {
                return Err(INVALID.into());
            }
            let row = content
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|r| r.id == id)
                .ok_or(INVALID)?;
            (
                "single_select",
                serde_json::json!({"id":id,"title":row.title}).to_string(),
                row.title.clone(),
            )
        }
        NativeResponse::Form(answers) => {
            let form = content
                .form
                .as_ref()
                .filter(|form| form.accepts(&answers))
                .ok_or(INVALID)?;
            let mut lines = vec![form.title.clone()];
            for field in &form.fields {
                if let Some(answer) = answers.get(&field.id) {
                    let value = match answer {
                        BusinessAnswer::Text(text) => text.clone(),
                        BusinessAnswer::Multiple(values) => values.join(", "),
                        BusinessAnswer::Toggle(value) => if *value { "Yes" } else { "No" }.into(),
                    };
                    lines.push(format!("{} · {value}", field.label));
                }
            }
            let (name, params) = if let Some(native) = &content.choice_form {
                (
                    "form_message",
                    native.encode_answers(answers).ok_or(INVALID)?,
                )
            } else {
                (
                    "oxidezap_form",
                    serde_json::to_string(&answers).map_err(|e| e.to_string())?,
                )
            };
            if params.len() > BUSINESS_TEXT_LIMIT {
                return Err("answers exceed 16 KiB".into());
            }
            (name, params, body_text(lines.join("\n"))?)
        }
    };
    let mut native = ir::NativeFlowResponseMessage::default();
    native.name = Some(name.into());
    native.params_json = Some(params);
    native.version = Some(1);
    let mut body = ir::Body::default();
    body.text = Some(text);
    let mut response = m::InteractiveResponseMessage::default();
    response.body = MessageField::some(body);
    response.interactive_response_message = Some(
        ir::InteractiveResponseMessage::NativeFlowResponseMessage(native.into()),
    );
    response.context_info = MessageField::some(context);
    message.interactive_response_message = MessageField::some(response);
    Ok(message)
}

fn reply(
    content: &BusinessContent,
    response: BusinessReply,
    context: wa::ContextInfo,
    key: wa::MessageKey,
) -> Result<wa::Message, String> {
    let mut message = wa::Message::default();
    match response {
        BusinessReply::Button { id } => {
            let button = find_button(&content.buttons, &id)?;
            if button.flow_name.is_some() {
                return Err(INVALID.into());
            }
            if content.kind == BusinessKind::Template {
                let mut response = m::TemplateButtonReplyMessage::default();
                response.selected_id = Some(id);
                response.selected_display_text = Some(button.label.clone());
                response.selected_index = button.index;
                response.context_info = MessageField::some(context);
                message.template_button_reply_message = MessageField::some(response);
            } else if content.kind == BusinessKind::Buttons {
                let mut response = m::ButtonsResponseMessage::default();
                response.selected_button_id = Some(id);
                response.r#type = Some(m::buttons_response_message::Type::DisplayText);
                response.response =
                    Some(m::buttons_response_message::Response::SelectedDisplayText(
                        button.label.clone(),
                    ));
                response.context_info = MessageField::some(context);
                message.buttons_response_message = MessageField::some(response);
            } else {
                return Err(INVALID.into());
            }
        }
        BusinessReply::List { id } if content.kind == BusinessKind::List => {
            let row = content
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|r| r.id == id)
                .ok_or(INVALID)?;
            let mut choice = m::list_response_message::SingleSelectReply::default();
            choice.selected_row_id = Some(id);
            let mut response = m::ListResponseMessage::default();
            response.title = Some(row.title.clone());
            response.description = Some(row.description.clone());
            response.list_type = Some(m::list_response_message::ListType::SingleSelect);
            response.single_select_reply = MessageField::some(choice);
            response.context_info = MessageField::some(context);
            message.list_response_message = MessageField::some(response);
        }
        BusinessReply::Question { text } if content.question_prompt.is_some() => {
            let mut response = m::QuestionResponseMessage::default();
            response.text = Some(body_text(text)?);
            response.key = MessageField::some(key);
            message.question_response_message = MessageField::some(response);
        }
        BusinessReply::Native(native) => return native_response(content, native, context),
        _ => return Err(INVALID.into()),
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(message: &wa::Message) -> BusinessContent {
        use whatsapp_rust::waproto::codec::{message_decode, message_to_vec};
        let bytes = message_to_vec(message);
        oxidezap_chat_store::business_content(&message_decode(&bytes).unwrap()).unwrap()
    }

    fn respond(content: &BusinessContent, action: BusinessReply) -> Result<wa::Message, String> {
        let mut key = wa::MessageKey::default();
        key.id = Some("original".into());
        let mut context = wa::ContextInfo::default();
        context.stanza_id = key.id.clone();
        reply(content, action, context, key)
    }

    #[test]
    fn buttons_bind_the_original_label_and_reject_fabricated_reply_ids() {
        let mut card =
            project(&buttons_message("Lunch?".into(), vec!["Yes".into(), "No".into()]).unwrap());
        let selected = || BusinessReply::Button { id: "2".into() };
        let message = respond(&card, selected()).unwrap();
        assert_eq!(project(&message).body, "No");
        let response = message.buttons_response_message.as_option().unwrap();
        assert_eq!(response.selected_button_id.as_deref(), Some("2"));
        assert_eq!(
            response
                .context_info
                .as_option()
                .unwrap()
                .stanza_id
                .as_deref(),
            Some("original")
        );
        assert!(respond(&card, BusinessReply::Button { id: "3".into() }).is_err());
        card.kind = BusinessKind::Template;
        card.buttons[1].index = Some(4);
        let message = respond(&card, selected()).unwrap();
        assert_eq!(
            message
                .template_button_reply_message
                .as_option()
                .unwrap()
                .selected_index,
            Some(4)
        );
    }

    #[test]
    fn lists_and_questions_keep_their_source_after_serialization() {
        let sections =
            serde_json::from_str(r#"[{"title":"Pickup","rows":[{"id":"am","title":"Morning"}]}]"#)
                .unwrap();
        let card = project(&list_message("When?".into(), sections).unwrap());
        let message = respond(&card, BusinessReply::List { id: "am".into() }).unwrap();
        assert_eq!(project(&message).body, "Morning");
        let card = project(&question_message("When?".into()).unwrap());
        assert_eq!(card.question_prompt.as_deref(), Some("When?"));
        assert!(respond(&card, BusinessReply::List { id: "am".into() }).is_err());
        let message = respond(
            &card,
            BusinessReply::Question {
                text: "Tomorrow".into(),
            },
        )
        .unwrap();
        assert_eq!(
            message
                .question_response_message
                .as_option()
                .unwrap()
                .key
                .as_option()
                .unwrap()
                .id
                .as_deref(),
            Some("original")
        );
        assert_eq!(project(&message).body, "Tomorrow");
    }

    #[test]
    fn carousel_buttons_resolve_only_against_the_selected_card() {
        let content = serde_json::from_str(r#"{"carousel":[{"body":"Tea"},{"body":"Coffee","buttons":[{"type":"quick_reply","display_text":"Buy coffee","id":"item-b"}]}]}"#).unwrap();
        let card = project(&interactive_message("Menu".into(), content).unwrap());
        assert_eq!(card.cards.len(), 2);
        let pick = |index| {
            BusinessReply::Native(NativeResponse::QuickReply {
                card: Some(index),
                id: "item-b".into(),
            })
        };
        assert!(respond(&card, pick(0)).is_err());
        let message = respond(&card, pick(1)).unwrap();
        let response = message.template_button_reply_message.as_option().unwrap();
        assert_eq!(response.selected_index, Some(0));
        assert_eq!(response.selected_carousel_card_index, Some(1));
        assert_eq!(response.selected_id.as_deref(), Some("item-b"));
        assert_eq!(project(&message).body, "Buy coffee");
    }

    #[test]
    fn native_choice_form_submits_option_ids_and_displays_labels() {
        let form = serde_json::from_str(r#"{"title":"Day","fields":[{"id":"time","label":"When","input":{"single_choice":["Morning","Evening"]}}]}"#).unwrap();
        let card = project(&form_message("Pickup".into(), form).unwrap());
        assert!(card.choice_form.is_some());
        let answers = serde_json::from_str(r#"{"time":"Evening"}"#).unwrap();
        let message = respond(&card, BusinessReply::Native(NativeResponse::Form(answers))).unwrap();
        let response = message.interactive_response_message.as_option().unwrap();
        let Some(ir::InteractiveResponseMessage::NativeFlowResponseMessage(flow)) =
            response.interactive_response_message.as_ref()
        else {
            panic!()
        };
        assert_eq!(flow.name.as_deref(), Some("form_message"));
        assert_eq!(flow.params_json.as_deref(), Some(r#"{"time":"1"}"#));
        assert!(project(&message).body.contains("Evening"));
    }

    #[test]
    fn form_roundtrip_validates_all_four_inputs_and_summarizes_without_json() {
        let form = serde_json::from_str(
            r#"{"title":"Order","fields":[
          {"id":"note","label":"Note","input":"text"},
          {"id":"size","label":"Size","input":{"single_choice":["S","M"]}},
          {"id":"days","label":"Days","input":{"multi_choice":["Mon","Tue"]}},
          {"id":"terms","label":"Confirm","input":"toggle","required":true}]}"#,
        )
        .unwrap();
        let card = project(&form_message("Order now".into(), form).unwrap());
        assert_eq!(card.kind, BusinessKind::Form);
        assert!(
            respond(
                &card,
                BusinessReply::Native(NativeResponse::Form(Default::default()))
            )
            .is_err()
        );
        let answers = serde_json::from_str(
            r#"{"note":"Hello","size":"M","days":["Mon","Tue"],"terms":true}"#,
        )
        .unwrap();
        let message = respond(&card, BusinessReply::Native(NativeResponse::Form(answers))).unwrap();
        let summary = project(&message).summary();
        assert!(summary.contains("Mon, Tue"));
        assert!(!summary.contains("terms"));
    }

    #[test]
    fn outbound_limits_reject_unsafe_urls_oversized_text_and_duplicate_ids() {
        assert!(question_message("é".repeat(BUSINESS_TEXT_LIMIT)).is_err());
        assert!(
            buttons_message("Hi".into(), vec!["Yes".into(); BUSINESS_CHOICE_LIMIT + 1]).is_err()
        );
        let bad: InteractiveContent = serde_json::from_str(
            r#"{"buttons":[{"type":"cta_url","display_text":"Open","url":"javascript:void(0)"}]}"#,
        )
        .unwrap();
        assert!(interactive_message("Hi".into(), bad).is_err());
        let duplicate = serde_json::from_str(
            r#"[{"rows":[{"id":"same","title":"A"},{"id":"same","title":"B"}]}]"#,
        )
        .unwrap();
        assert!(list_message("Hi".into(), duplicate).is_err());
    }
}
