use super::*;
use crate::widgets::{Modal, TextInput};
use oxidezap_core::{
    BUSINESS_TEXT_LIMIT, BusinessAction, BusinessAnswer as Answer, BusinessAnswers, BusinessButton,
    BusinessContent, BusinessFormInput as Input, BusinessFormSpec, BusinessKind, BusinessReply,
    NativeResponse, business_phone, business_url,
};

pub(super) type Callback = Rc<dyn Fn(String, Interaction, &mut App)>;

#[derive(Clone)]
pub(super) enum Interaction {
    Reply(BusinessReply),
    Copy(String),
    Show(Panel),
}

#[derive(Clone)]
pub(super) enum Panel {
    List,
    Form(Vec<String>, BusinessAnswers),
    Question,
    Link(String),
    Call(String),
}

pub(super) struct Dialog {
    pub mid: String,
    panel: Panel,
    inputs: HashMap<String, Entity<TextInputState>>,
    answers: BusinessAnswers,
    error: Option<&'static str>,
}

fn interaction(
    button: &BusinessButton,
    card: Option<usize>,
    content: &BusinessContent,
) -> Option<Interaction> {
    match button.action {
        BusinessAction::Reply => {
            let id = button.id.clone()?;
            let reply = if button.flow_name.as_deref() == Some("quick_reply") {
                BusinessReply::Native(NativeResponse::QuickReply { card, id })
            } else {
                BusinessReply::Button { id }
            };
            Some(Interaction::Reply(reply))
        }
        BusinessAction::OpenLink => Some(Interaction::Show(Panel::Link(business_url(
            button.url.as_deref()?,
        )?))),
        BusinessAction::Call => Some(Interaction::Show(Panel::Call(
            button.phone.clone().filter(|p| business_phone(p))?,
        ))),
        BusinessAction::CopyCode => Some(Interaction::Copy(button.copy_code.clone()?)),
        BusinessAction::NativeFlow => match button.flow_name.as_deref() {
            Some("single_select") => Some(Interaction::Show(Panel::List)),
            Some("oxidezap_form" | "form_message") => Some(Interaction::Show(Panel::Form(
                content
                    .form
                    .as_ref()?
                    .fields
                    .iter()
                    .filter(|field| matches!(field.input, Input::Text))
                    .map(|f| f.id.clone())
                    .collect(),
                content
                    .choice_form
                    .as_ref()
                    .map(|f| f.defaults.clone())
                    .unwrap_or_default(),
            ))),
            _ => None,
        },
        BusinessAction::Unsupported => None,
    }
}

pub(super) fn card(
    msg: &oxidezap_core::ChatMessage,
    content: &BusinessContent,
    width: Pixels,
    fg: gpui::Hsla,
    callback: Option<Callback>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let width = width.min(metrics.sticker_pack_card_width());
    let button = |key: String, label: String, action: Option<Interaction>| {
        let callback = callback.clone();
        let mid = msg.id.clone();
        let icon = match &action {
            Some(Interaction::Reply(_)) | Some(Interaction::Show(Panel::Question)) => {
                IconName::Reply
            }
            Some(Interaction::Copy(_)) => IconName::Copy,
            Some(Interaction::Show(Panel::Link(_))) => IconName::Link,
            Some(Interaction::Show(Panel::Call(_))) => IconName::Phone,
            _ => IconName::ChevronRight,
        };
        Button::new(format!("business-{mid}-{key}"), label)
            .icon(icon)
            .secondary()
            .full_width()
            .disabled(action.is_none() || callback.is_none())
            .on_click(move |_, cx| {
                cx.stop_propagation();
                if let (Some(action), Some(callback)) = (&action, &callback) {
                    callback(mid.clone(), action.clone(), cx);
                }
            })
    };
    let mut root = div()
        .w(width)
        .max_w_full()
        .min_w(Pixels::ZERO)
        .flex()
        .flex_col()
        .gap(metrics.space_sm())
        .text_color(fg)
        .text_size(metrics.text_secondary());
    if content.kind == BusinessKind::Response {
        root = root.child(
            div()
                .text_size(metrics.text_small())
                .text_color(fg.opacity(0.72))
                .child(crate::tr!(BusinessResponse)),
        );
    }
    if !content.header.is_empty() {
        root = root.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(content.header.clone()),
        );
    }
    if !content.body.is_empty() {
        root = root.child(super::rich_text::render_rich_message_body(
            &content.body,
            msg.is_from_me,
            fg,
            cx,
        ));
    }
    if !content.cards.is_empty() {
        let mut strip = div()
            .id(SharedString::from(format!("carousel-{}", msg.id)))
            .w_full()
            .flex()
            .overflow_x_scroll()
            .gap(metrics.space_sm());
        for (index, card) in content.cards.iter().enumerate() {
            let mut tile = div()
                .w(width * 0.85)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(metrics.space_sm())
                .p(metrics.space_sm())
                .rounded(cx.theme().radius_lg)
                .bg(fg.opacity(0.07));
            for field in [&card.header, &card.body, &card.footer] {
                if !field.is_empty() {
                    tile = tile.child(div().child(field.clone()));
                }
            }
            for (n, b) in card.buttons.iter().enumerate() {
                tile = tile.child(button(
                    format!("card-{index}-{n}"),
                    b.label.clone(),
                    interaction(b, Some(index), content),
                ));
            }
            strip = strip.child(tile);
        }
        root = root.child(strip);
    }
    if !content.footer.is_empty() {
        root = root.child(
            div()
                .text_size(metrics.text_small())
                .text_color(fg.opacity(0.72))
                .child(content.footer.clone()),
        );
    }
    for (index, b) in content.buttons.iter().enumerate() {
        root = root.child(button(
            index.to_string(),
            b.label.clone(),
            interaction(b, None, content),
        ));
    }
    if content.kind == BusinessKind::List && !content.sections.is_empty() {
        root = root.child(button(
            "list".into(),
            content
                .list_title
                .clone()
                .unwrap_or_else(|| crate::tr!(SelectOne).into()),
            Some(Interaction::Show(Panel::List)),
        ));
    }
    if content.question_prompt.is_some() {
        root = root.child(button(
            "question".into(),
            crate::tr!(Reply).into(),
            Some(Interaction::Show(Panel::Question)),
        ));
    }
    if let Some(notice) = &content.notice {
        root = root.child(
            div()
                .text_size(metrics.text_small())
                .text_color(fg.opacity(0.72))
                .child(notice.clone()),
        );
    }
    root
}

impl ChatView {
    pub(super) fn interact(
        &mut self,
        jid: String,
        mid: String,
        action: Interaction,
        cx: &mut Context<Self>,
    ) {
        if !self.owns_composer(&jid, cx) || self.business_pending.is_some() {
            return;
        }
        match action {
            Interaction::Copy(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code));
                self.show_copied_toast(crate::tr!(BusinessCopied).into(), cx);
            }
            Interaction::Show(panel) => {
                let keys: &[String] = match &panel {
                    Panel::Form(ids, _) => ids,
                    Panel::Question => &[String::new()],
                    _ => &[],
                };
                let inputs = keys
                    .iter()
                    .map(|id| (id.clone(), cx.new(|cx| TextInputState::new("", cx))))
                    .collect();
                let answers = if let Panel::Form(_, defaults) = &panel {
                    defaults.clone()
                } else {
                    BusinessAnswers::new()
                };
                self.business_dialog = Some(Dialog {
                    mid,
                    panel,
                    inputs,
                    answers,
                    error: None,
                });
                cx.notify();
            }
            Interaction::Reply(response) => {
                let Some(client) = stores::session(cx).read(cx).client_arc() else {
                    self.business_error(crate::tr!(BusinessFailed), cx);
                    return;
                };
                let seq = self.next_seq();
                self.business_pending = Some(seq);
                let rx = client.send_business_reply(jid, mid, response);
                cx.notify();
                cx.spawn(async move |view, cx| {
                    let success = matches!(rx.await, Ok(Ok(())));
                    let _ = view.update(cx, |v, cx| {
                        if v.business_pending != Some(seq) {
                            return;
                        }
                        v.business_pending = None;
                        if success {
                            v.business_dialog = None;
                        } else {
                            v.business_error(crate::tr!(BusinessFailed), cx);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn business_error(&mut self, error: &'static str, cx: &mut Context<Self>) {
        if let Some(dialog) = self.business_dialog.as_mut() {
            dialog.error = Some(error);
            cx.notify();
        } else {
            self.show_copied_toast(error.into(), cx);
        }
    }

    fn submit_business(
        &mut self,
        jid: String,
        form: Option<&BusinessFormSpec>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.business_dialog.as_ref() else {
            return;
        };
        let mut answers = dialog.answers.clone();
        for (id, input) in &dialog.inputs {
            let text = input.read(cx).value().trim();
            if !text.is_empty() {
                answers.insert(id.clone(), Answer::Text(text.to_owned()));
            }
        }
        let response = match form {
            Some(form) if form.accepts(&answers) => {
                BusinessReply::Native(NativeResponse::Form(answers))
            }
            None if let Some(Answer::Text(text)) = answers.remove("")
                && text.len() <= BUSINESS_TEXT_LIMIT =>
            {
                BusinessReply::Question { text }
            }
            _ => {
                self.business_error(crate::tr!(BusinessIncomplete), cx);
                return;
            }
        };
        self.interact(jid, dialog.mid.clone(), Interaction::Reply(response), cx);
    }
}

fn select(answers: &mut BusinessAnswers, id: &str, choice: &str, multiple: bool) {
    if !multiple {
        if matches!(answers.get(id),Some(Answer::Text(value)) if value==choice) {
            answers.remove(id);
        } else {
            answers.insert(id.into(), Answer::Text(choice.into()));
        }
        return;
    }
    let Some(Answer::Multiple(items)) = answers.get_mut(id) else {
        answers.insert(id.into(), Answer::Multiple(vec![choice.into()]));
        return;
    };
    if let Some(i) = items.iter().position(|s| s == choice) {
        items.remove(i);
        if items.is_empty() {
            answers.remove(id);
        }
    } else {
        items.push(choice.to_owned());
    }
}

impl Dialog {
    fn input(&self, id: &str, index: usize, pending: bool) -> Option<TextInput> {
        Some(
            TextInput::new(
                format!("business-input-{index}"),
                self.inputs.get(id)?.clone(),
            )
            .disabled(pending),
        )
    }

    pub(super) fn render(
        &self,
        content: &BusinessContent,
        jid: &str,
        pending: bool,
        cx: &Context<ChatView>,
    ) -> Option<Modal> {
        let metrics = cx.product().metrics;
        let view = cx.entity();
        let mut body = div()
            .id("business-fields")
            .flex()
            .flex_col()
            .gap(metrics.space_sm())
            .max_h(metrics.touch_target() * 8.)
            .overflow_y_scroll();
        let mut form = None;
        let title = match self.panel.clone() {
            Panel::List => {
                let native = content.kind != BusinessKind::List;
                if content.sections.is_empty() {
                    return None;
                }
                for (s, section) in content.sections.iter().enumerate() {
                    if !section.title.is_empty() {
                        body = body.child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(section.title.clone()),
                        );
                    }
                    for (i, row) in section.rows.iter().enumerate() {
                        let target = view.clone();
                        let jid = jid.to_owned();
                        let mid = self.mid.clone();
                        let id = row.id.clone();
                        let mut row_el = div().flex().flex_col().gap(metrics.space_xxs()).child(
                            Button::new(format!("list-{s}-{i}"), row.title.clone())
                                .secondary()
                                .full_width()
                                .disabled(pending)
                                .on_click(move |_, cx| {
                                    let reply = if native {
                                        BusinessReply::Native(NativeResponse::Selection {
                                            id: id.clone(),
                                        })
                                    } else {
                                        BusinessReply::List { id: id.clone() }
                                    };
                                    target.update(cx, |v, cx| {
                                        v.interact(
                                            jid.clone(),
                                            mid.clone(),
                                            Interaction::Reply(reply),
                                            cx,
                                        )
                                    });
                                }),
                        );
                        if !row.description.is_empty() {
                            row_el = row_el.child(
                                Text::new(row.description.clone())
                                    .scale(TextScale::Meta)
                                    .relevancy(Relevancy::Secondary),
                            );
                        }
                        body = body.child(row_el.flex_shrink_0());
                    }
                }
                content
                    .list_title
                    .clone()
                    .unwrap_or_else(|| crate::tr!(SelectOne).into())
            }
            Panel::Form(..) => {
                let spec = content.form.as_ref()?;
                for (index, field) in spec.fields.iter().enumerate() {
                    let id = field.id.clone();
                    let text = if field.required {
                        format!("{} *", field.label)
                    } else {
                        field.label.clone()
                    };
                    let mut group = div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs());
                    match &field.input {
                        Input::Text => {
                            group = group.child(text).child(self.input(&id, index, pending)?)
                        }
                        Input::Toggle => {
                            let target = view.clone();
                            let checked =
                                matches!(self.answers.get(&id), Some(Answer::Toggle(true)));
                            let button = Button::new(format!("toggle-{index}"), text)
                                .disabled(pending)
                                .full_width()
                                .on_click(move |_, cx| {
                                    target.update(cx, |v, cx| {
                                        if let Some(dialog) = v.business_dialog.as_mut() {
                                            dialog
                                                .answers
                                                .insert(id.clone(), Answer::Toggle(!checked));
                                            cx.notify();
                                        }
                                    })
                                });
                            group = group.child(if checked {
                                button.icon(IconName::Check)
                            } else {
                                button.secondary()
                            });
                        }
                        Input::SingleChoice(options) | Input::MultiChoice(options) => {
                            let multiple = matches!(&field.input, Input::MultiChoice(_));
                            group = group.child(text).child(
                                Text::new(if multiple {
                                    crate::tr!(SelectOneOrMore)
                                } else {
                                    crate::tr!(SelectOne)
                                })
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                            );
                            for (n, option) in options.iter().enumerate() {
                                let target = view.clone();
                                let selected = match self.answers.get(&id) {
                                    Some(Answer::Text(s)) => s == option,
                                    Some(Answer::Multiple(items)) => items.contains(option),
                                    _ => false,
                                };
                                let id = id.clone();
                                let choice = option.clone();
                                let button =
                                    Button::new(format!("option-{index}-{n}"), option.clone())
                                        .disabled(pending)
                                        .full_width()
                                        .on_click(move |_, cx| {
                                            target.update(cx, |v, cx| {
                                                if let Some(dialog) = v.business_dialog.as_mut() {
                                                    select(
                                                        &mut dialog.answers,
                                                        &id,
                                                        &choice,
                                                        multiple,
                                                    );
                                                    cx.notify();
                                                }
                                            })
                                        });
                                group = group.child(if selected {
                                    button.icon(IconName::Check)
                                } else {
                                    button.secondary()
                                });
                            }
                        }
                    }
                    body = body.child(group);
                }
                form = Some(spec.clone());
                spec.title.clone()
            }
            Panel::Question => {
                body = body
                    .child(content.question_prompt.clone()?)
                    .child(self.input("", 0, pending)?);
                crate::tr!(Reply).into()
            }
            Panel::Link(_) | Panel::Call(_) => {
                let (title, address, url) = match &self.panel {
                    Panel::Link(link) => (crate::tr!(Open), link.clone(), business_url(link)?),
                    Panel::Call(number) if business_phone(number) => (
                        crate::tr!(StartCall),
                        number.clone(),
                        format!("tel:{number}"),
                    ),
                    _ => return None,
                };
                let target = view.clone();
                body = body.child(address).child(
                    Button::new("confirm-destination", title)
                        .full_width()
                        .on_click(move |_, cx| {
                            cx.open_url(&url);
                            target.update(cx, |v, cx| {
                                v.business_dialog = None;
                                cx.notify();
                            });
                        }),
                );
                title.into()
            }
        };
        if matches!(self.panel, Panel::Question | Panel::Form(..)) {
            let target = view.clone();
            let jid = jid.to_owned();
            body = body.child(
                Button::new("business-submit", crate::tr!(Send))
                    .full_width()
                    .disabled(pending)
                    .on_click(move |_, cx| {
                        target.update(cx, |v, cx| {
                            v.submit_business(jid.clone(), form.as_ref(), cx)
                        })
                    }),
            );
        }
        if let Some(error) = self.error {
            body = body.child(div().text_color(cx.theme().danger).child(error));
        }
        Some(
            Modal::new("business-dialog", title)
                .body(body)
                .on_close(move |_, cx| {
                    view.update(cx, |v, cx| {
                        v.business_dialog = None;
                        cx.notify();
                    })
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_replaces_radio_and_toggles_multiselect_without_empty_values() {
        let mut answers = BusinessAnswers::new();
        select(&mut answers, "single", "first", false);
        select(&mut answers, "single", "second", false);
        assert_eq!(answers["single"], Answer::Text("second".into()));
        select(&mut answers, "multi", "first", true);
        select(&mut answers, "multi", "second", true);
        select(&mut answers, "multi", "first", true);
        assert_eq!(answers["multi"], Answer::Multiple(vec!["second".into()]));
        select(&mut answers, "multi", "second", true);
        assert!(!answers.contains_key("multi"));
    }
}
