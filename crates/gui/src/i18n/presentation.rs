//! Localized projections of domain facts. Stored messages and wire types stay unchanged.
use super::Language;
use oxidezap_core::{
    CallOutcome, CallRecord, ComposingKind, GroupMembership, MembershipAction, NoticeParticipant,
    QuotedKind, QuotedMessage, TypingSummary, format_duration,
};

impl Language {
    /// Faults currently carry developer-owned static prose rather than a kind.
    /// Unknown future faults retain their original text as an English fallback.
    pub fn fault_labels(self, fault: &oxidezap_core::Fault) -> (&'static str, &'static str) {
        use super::TextKey;
        match fault.headline {
            "Can't reach WhatsApp" => (
                self.text(TextKey::FaultUnreachableTitle),
                self.text(TextKey::FaultUnreachableBody),
            ),
            "Reconnecting to the background service" => (
                self.text(TextKey::FaultFellBehindTitle),
                self.text(TextKey::FaultFellBehindBody),
            ),
            "This window cannot read what the background service sent" => (
                self.text(TextKey::FaultOversizedTitle),
                self.text(TextKey::FaultOversizedBody),
            ),
            "This window and the background service disagree" => (
                self.text(TextKey::FaultMismatchedTitle),
                self.text(TextKey::FaultMismatchedBody),
            ),
            _ => (fault.headline, fault.body),
        }
    }

    pub fn log_note(self, level: oxidezap_core::LogLevel) -> &'static str {
        use super::TextKey;
        use oxidezap_core::LogLevel;
        self.text(match level {
            LogLevel::Off => TextKey::LogOffNote,
            LogLevel::Error => TextKey::LogErrorNote,
            LogLevel::Warn => TextKey::LogWarnNote,
            LogLevel::Info => TextKey::LogInfoNote,
            LogLevel::Debug => TextKey::LogDebugNote,
            LogLevel::Trace => TextKey::LogTraceNote,
        })
    }

    pub fn outgoing_status(self, state: oxidezap_core::OutgoingCallState) -> &'static str {
        use super::TextKey;
        use oxidezap_core::OutgoingCallState;
        self.text(match state {
            OutgoingCallState::Initiating => TextKey::OutgoingCalling,
            OutgoingCallState::Ringing => TextKey::OutgoingRinging,
            OutgoingCallState::Connected => TextKey::OutgoingConnected,
            OutgoingCallState::Declined => TextKey::CallDeclined,
            OutgoingCallState::Timeout => TextKey::NoAnswer,
        })
    }

    pub fn quote_author(self, quoted: &QuotedMessage, sender_is_self: bool) -> &str {
        if sender_is_self {
            self.text(super::TextKey::You)
        } else if quoted.sender_name.is_empty() {
            self.text(super::TextKey::Message)
        } else {
            &quoted.sender_name
        }
    }

    pub fn typing(self, summary: &TypingSummary, is_group: bool, compact: bool) -> String {
        if self == Language::English {
            return if compact {
                summary.compact_label(is_group)
            } else {
                summary.label()
            };
        }
        let spanish = self == Language::Spanish;
        let verb = match (summary.kind, summary.total == 1) {
            (ComposingKind::Text, true) if spanish => "está escribiendo",
            (ComposingKind::Text, false) if spanish => "están escribiendo",
            (ComposingKind::Audio, true) if spanish => "está grabando audio",
            (ComposingKind::Audio, false) if spanish => "están grabando audio",
            (ComposingKind::Text, true) => "está digitando",
            (ComposingKind::Text, false) => "estão digitando",
            (ComposingKind::Audio, true) => "está gravando áudio",
            (ComposingKind::Audio, false) => "estão gravando áudio",
        };
        if !is_group {
            return format!("{verb}…");
        }
        let mut names = summary.names().collect::<Vec<_>>().join(", ");
        if summary.overflow() > 0 {
            names.push_str(&format!(" +{}", summary.overflow()));
        }
        format!("{names} {verb}{}", if compact { "…" } else { "" })
    }

    pub fn call_title(self, record: &CallRecord) -> String {
        if self == Language::English {
            return record.title();
        }
        if self == Language::Spanish {
            return match (record.is_video, record.outcome, record.is_outgoing) {
                (true, CallOutcome::Missed, false) => "Videollamada perdida",
                (false, CallOutcome::Missed, false) => "Llamada de voz perdida",
                (true, CallOutcome::Missed, true) => "Videollamada sin respuesta",
                (false, CallOutcome::Missed, true) => "Llamada de voz sin respuesta",
                (true, _, _) => "Videollamada",
                (false, _, _) => "Llamada de voz",
            }
            .to_owned();
        }
        match (record.is_video, record.outcome, record.is_outgoing) {
            (true, CallOutcome::Missed, false) => "Chamada de vídeo perdida",
            (false, CallOutcome::Missed, false) => "Chamada de voz perdida",
            (true, CallOutcome::Missed, true) => "Chamada de vídeo, sem resposta",
            (false, CallOutcome::Missed, true) => "Chamada de voz, sem resposta",
            (true, _, _) => "Chamada de vídeo",
            (false, _, _) => "Chamada de voz",
        }
        .to_owned()
    }

    pub fn call_summary(self, record: &CallRecord) -> String {
        let title = self.call_title(record);
        match record.outcome {
            CallOutcome::Completed(secs) => format!("{title} · {}", format_duration(secs)),
            _ => title,
        }
    }

    pub fn call_detail(self, record: &CallRecord) -> String {
        if self == Language::English {
            return record.detail();
        }
        if self == Language::Spanish {
            let direction = if record.is_outgoing {
                "realizada"
            } else {
                "recibida"
            };
            return match record.outcome {
                CallOutcome::Completed(secs) => format!("{direction} · {}", format_duration(secs)),
                CallOutcome::Missed if record.is_outgoing => "sin respuesta".to_owned(),
                CallOutcome::Missed => "toca para devolver la llamada".to_owned(),
                CallOutcome::Declined => format!("{direction} · rechazada"),
            };
        }
        let direction = if record.is_outgoing {
            "realizada"
        } else {
            "recebida"
        };
        match record.outcome {
            CallOutcome::Completed(secs) => format!("{direction} · {}", format_duration(secs)),
            CallOutcome::Missed => "toque para retornar a chamada".to_owned(),
            CallOutcome::Declined => format!("{direction} · recusada"),
        }
    }

    pub fn quoted_kind(self, kind: QuotedKind) -> &'static str {
        match kind {
            QuotedKind::Image => self.text(super::TextKey::Photo),
            QuotedKind::Video => self.text(super::TextKey::Video),
            QuotedKind::Audio => self.text(super::TextKey::VoiceMessage),
            QuotedKind::Document => self.text(super::TextKey::Document),
            QuotedKind::Sticker => self.text(super::TextKey::StickerText),
        }
    }

    pub fn quoted_summary(self, quoted: &QuotedMessage) -> &str {
        if !quoted.preview.is_empty() {
            return &quoted.preview;
        }
        quoted
            .kind
            .map(|kind| self.quoted_kind(kind))
            .unwrap_or_default()
    }

    fn participant(self, person: &NoticeParticipant) -> String {
        if person.is_self {
            return if self == Language::Spanish {
                "ti".to_owned()
            } else {
                "você".to_owned()
            };
        }
        if let Some(name) = person
            .label
            .as_deref()
            .or(person.offered_name.as_deref())
            .filter(|name| !name.trim().is_empty() && *name != "Unknown contact")
        {
            return name.to_owned();
        }
        let fallback = person.fallback_label();
        if fallback == "Unknown contact" {
            self.text(super::TextKey::UnknownContact).to_owned()
        } else {
            fallback
        }
    }

    pub fn membership(self, event: &GroupMembership) -> String {
        match self {
            Language::English => return event.summary(),
            Language::Spanish => return self.spanish_membership(event),
            Language::Portuguese => {}
        }
        let who = event
            .actor
            .as_ref()
            .map(|person| {
                if person.is_self {
                    "Você".to_owned()
                } else {
                    self.participant(person)
                }
            })
            .unwrap_or_else(|| "Alguém".to_owned());
        if event.action == MembershipAction::Remove
            && event.participants.len() == 1
            && event
                .actor
                .as_ref()
                .is_some_and(|actor| actor.same_person(&event.participants[0]))
        {
            return format!("{who} saiu");
        }
        let names = match event.participants.as_slice() {
            [] => "alguém".to_owned(),
            [one] => self.participant(one),
            [one, two] => format!("{} e {}", self.participant(one), self.participant(two)),
            [one, rest @ ..] => format!("{} e mais {} pessoas", self.participant(one), rest.len()),
        };
        match event.action {
            MembershipAction::Add => format!("{who} adicionou {names}"),
            MembershipAction::Remove => format!("{who} removeu {names}"),
            MembershipAction::Promote => {
                let role = if event.participants.len() > 1 {
                    "administradores"
                } else {
                    "administrador"
                };
                format!("{who} promoveu {names} a {role}")
            }
            MembershipAction::Demote => {
                format!("{who} removeu a função de administrador de {names}")
            }
        }
    }

    /// Spanish has its own shape: the viewer as actor changes the verb, and the
    /// viewer as object needs a clitic ("te añadió"), not a noun.
    fn spanish_membership(self, event: &GroupMembership) -> String {
        let actor = event.actor.as_ref();
        let by_self = actor.is_some_and(|person| person.is_self);
        let who = match actor {
            Some(person) if person.is_self => None,
            Some(person) => Some(self.participant(person)),
            None => Some("Alguien".to_owned()),
        };
        if event.action == MembershipAction::Remove
            && event.participants.len() == 1
            && actor.is_some_and(|actor| {
                let target = &event.participants[0];
                (actor.is_self && target.is_self) || actor.same_person(target)
            })
        {
            return match who {
                Some(who) => format!("{who} salió"),
                None => "Saliste".to_owned(),
            };
        }
        let object_is_self = matches!(event.participants.as_slice(), [one] if one.is_self);
        if by_self && object_is_self {
            match event.action {
                MembershipAction::Add => return "Te uniste".to_owned(),
                MembershipAction::Promote => return "Te nombraste administrador".to_owned(),
                MembershipAction::Demote => {
                    return "Te quitaste el rol de administrador".to_owned();
                }
                MembershipAction::Remove => {}
            }
        }
        let names = match event.participants.as_slice() {
            [] => "alguien".to_owned(),
            [one] => self.participant(one),
            [one, two] => {
                let second = self.participant(two);
                // A pronoun needs the preposition repeated: "a Ana y a ti".
                let joiner = if one.is_self || two.is_self {
                    "y a"
                } else {
                    spanish_and(&second)
                };
                format!("{} {joiner} {second}", self.participant(one))
            }
            [one, rest @ ..] => format!("{} y {} personas más", self.participant(one), rest.len()),
        };
        let verb = match (event.action, by_self) {
            (MembershipAction::Add, false) => "añadió",
            (MembershipAction::Add, true) => "Añadiste",
            (MembershipAction::Remove, false) => "eliminó",
            (MembershipAction::Remove, true) => "Eliminaste",
            (MembershipAction::Promote, false) => "nombró",
            (MembershipAction::Promote, true) => "Nombraste",
            (MembershipAction::Demote, false) => "quitó",
            (MembershipAction::Demote, true) => "Quitaste",
        };
        let subject = match &who {
            Some(who) if object_is_self => format!("{who} te {verb}"),
            Some(who) => format!("{who} {verb}"),
            None => verb.to_owned(),
        };
        let object = if object_is_self && who.is_some() {
            None
        } else {
            Some(names)
        };
        let plural = event.participants.len() > 1;
        match (event.action, object) {
            (MembershipAction::Add | MembershipAction::Remove, Some(names)) => {
                format!("{subject} a {names}")
            }
            (MembershipAction::Add | MembershipAction::Remove, None) => subject,
            (MembershipAction::Promote, Some(names)) => {
                let role = if plural {
                    "administradores"
                } else {
                    "administrador"
                };
                format!("{subject} {role} a {names}")
            }
            (MembershipAction::Promote, None) => format!("{subject} administrador"),
            (MembershipAction::Demote, Some(names)) => {
                format!("{subject} el rol de administrador a {names}")
            }
            (MembershipAction::Demote, None) => format!("{subject} el rol de administrador"),
        }
    }
}

/// "y" becomes "e" before an /i/ sound. "ia", "ie" and "io" (with or without
/// "h") start with a /y/ sound instead, as in "y Iago" or "y hielo".
fn spanish_and(next: &str) -> &'static str {
    let next = next.trim_start().to_lowercase();
    let rest = next.strip_prefix('h').unwrap_or(&next);
    let diphthong = ["ia", "ie", "io"]
        .iter()
        .any(|start| rest.starts_with(start));
    if rest.starts_with(['i', 'í']) && !diphthong {
        "e"
    } else {
        "y"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::Typist;

    #[test]
    fn every_outgoing_call_state_uses_the_selected_language() {
        use oxidezap_core::OutgoingCallState::*;
        for (state, english, portuguese) in [
            (Initiating, "calling", "chamando"),
            (Ringing, "ringing", "tocando"),
            (Connected, "connected", "conectada"),
            (Declined, "call declined", "chamada recusada"),
            (Timeout, "no answer", "sem resposta"),
        ] {
            assert_eq!(Language::English.outgoing_status(state), english);
            assert_eq!(Language::Portuguese.outgoing_status(state), portuguese);
        }
    }

    #[test]
    fn quote_authorship_is_localized_from_identity_not_a_saved_label() {
        let mut quote = QuotedMessage {
            remote_jid: None,
            message_id: "synthetic".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: "Account owner".into(),
            preview: String::new(),
            kind: None,
            ..Default::default()
        };
        assert_eq!(Language::Portuguese.quote_author(&quote, true), "Você");
        assert_eq!(Language::English.quote_author(&quote, true), "You");
        assert_eq!(quote.sender_name, "Account owner");
        quote.sender_name = "Você".into();
        assert_eq!(Language::English.quote_author(&quote, false), "Você");
        assert_eq!(Language::Portuguese.quote_author(&quote, false), "Você");
    }

    #[test]
    fn translated_faults_follow_the_domain_constructors() {
        use oxidezap_core::Fault;
        for fault in [
            Fault::unreachable("synthetic"),
            Fault::fell_behind("synthetic"),
            Fault::oversized("synthetic"),
            Fault::mismatched("synthetic"),
        ] {
            assert_eq!(
                Language::English.fault_labels(&fault),
                (fault.headline, fault.body)
            );
            for language in [Language::Portuguese, Language::Spanish] {
                let (headline, body) = language.fault_labels(&fault);
                assert_ne!(headline, fault.headline);
                assert_ne!(body, fault.body);
            }
        }
        let unknown = Fault {
            headline: "A future failure",
            body: "Keep this fallback",
            detail: String::new(),
            recovery: oxidezap_core::Recovery::Nothing,
        };
        assert_eq!(
            Language::Portuguese.fault_labels(&unknown),
            (unknown.headline, unknown.body)
        );
    }

    #[test]
    fn spanish_membership_agrees_with_the_viewer() {
        let person = |name: &str, number: u32, is_self: bool| NoticeParticipant {
            jid: format!("{number}@s.whatsapp.net"),
            phone_jid: None,
            lid: None,
            label: Some(name.into()),
            offered_name: None,
            canonical_jid: None,
            is_self,
        };
        let line = |action, actor, participants| {
            Language::Spanish.membership(&GroupMembership {
                action,
                actor: Some(actor),
                participants,
            })
        };
        let me = person("me", 1, true);
        let ana = person("Ana", 2, false);
        let beto = person("Beto", 3, false);
        use MembershipAction::{Add, Demote, Promote, Remove};
        assert_eq!(line(Add, ana.clone(), vec![me.clone()]), "Ana te añadió");
        assert_eq!(line(Add, me.clone(), vec![ana.clone()]), "Añadiste a Ana");
        assert_eq!(line(Remove, me.clone(), vec![me.clone()]), "Saliste");
        assert_eq!(line(Remove, ana.clone(), vec![ana.clone()]), "Ana salió");
        assert_eq!(
            line(Add, ana.clone(), vec![beto.clone(), me.clone()]),
            "Ana añadió a Beto y a ti"
        );
        assert_eq!(
            line(Promote, ana.clone(), vec![me.clone()]),
            "Ana te nombró administrador"
        );
        assert_eq!(
            line(Demote, ana.clone(), vec![beto]),
            "Ana quitó el rol de administrador a Beto"
        );
        // The viewer under another address: nothing matches but `is_self`.
        let me_by_lid = person("me", 9, true);
        assert_eq!(line(Remove, me.clone(), vec![me_by_lid]), "Saliste");
        assert_eq!(line(Add, me.clone(), vec![me.clone()]), "Te uniste");
        assert_eq!(
            line(Promote, me.clone(), vec![me.clone()]),
            "Te nombraste administrador"
        );
        assert_eq!(
            line(Demote, me.clone(), vec![me]),
            "Te quitaste el rol de administrador"
        );
        let unknown = person("Unknown contact", 4, false);
        assert_eq!(
            line(Add, ana.clone(), vec![unknown]),
            "Ana añadió a Contacto desconocido"
        );
        for (name, joiner) in [
            ("Isabel", "e"),
            ("Hilda", "e"),
            ("Hielo", "y"),
            ("Iago", "y"),
            (" Isabel", "e"),
        ] {
            let other = person(name, 5, false);
            assert_eq!(
                line(Add, ana.clone(), vec![person("Beto", 3, false), other]),
                format!("Ana añadió a Beto {joiner} {name}")
            );
        }
    }

    #[test]
    fn spanish_offers_a_call_back_only_for_incoming_calls() {
        let detail = |is_outgoing| {
            Language::Spanish.call_detail(&CallRecord {
                is_video: false,
                is_outgoing,
                outcome: CallOutcome::Missed,
            })
        };
        assert_eq!(detail(true), "sin respuesta");
        assert_eq!(detail(false), "toca para devolver la llamada");
    }

    #[test]
    fn diagnostic_guidance_tracks_every_log_level() {
        for level in oxidezap_core::LogLevel::ALL {
            assert_eq!(Language::English.log_note(level), level.note());
            assert_ne!(Language::Portuguese.log_note(level), level.note());
            assert_ne!(Language::Spanish.log_note(level), level.note());
        }
    }

    #[test]
    fn typing_covers_audio_plural_and_overflow_without_changing_names() {
        let mut summary = TypingSummary {
            typists: vec![Typist {
                jid: "peer@example.invalid".into(),
                name: "Photo".into(),
            }],
            total: 1,
            kind: ComposingKind::Text,
        };
        assert_eq!(Language::English.typing(&summary, false, true), "typing…");
        assert_eq!(
            Language::Portuguese.typing(&summary, false, true),
            "está digitando…"
        );
        assert_eq!(
            Language::Portuguese.typing(&summary, true, false),
            "Photo está digitando"
        );
        summary.kind = ComposingKind::Audio;
        summary.total = 2;
        assert_eq!(
            Language::Portuguese.typing(&summary, true, true),
            "Photo +1 estão gravando áudio…"
        );
    }

    #[test]
    fn call_records_cover_outcomes_and_direction() {
        let mut record = CallRecord {
            is_video: false,
            is_outgoing: false,
            outcome: CallOutcome::Missed,
        };
        assert_eq!(Language::English.call_title(&record), record.title());
        assert_eq!(
            Language::Portuguese.call_summary(&record),
            "Chamada de voz perdida"
        );
        record.is_outgoing = true;
        record.is_video = true;
        assert_eq!(
            Language::Portuguese.call_title(&record),
            "Chamada de vídeo, sem resposta"
        );
        record.outcome = CallOutcome::Completed(65);
        assert_eq!(
            Language::Portuguese.call_summary(&record),
            "Chamada de vídeo · 1:05"
        );
        assert_eq!(
            Language::Portuguese.call_detail(&record),
            "realizada · 1:05"
        );
        record.outcome = CallOutcome::Declined;
        assert_eq!(
            Language::Portuguese.call_detail(&record),
            "realizada · recusada"
        );
    }

    #[test]
    fn captions_and_contact_names_are_never_used_as_translation_keys() {
        let mut quote = QuotedMessage {
            remote_jid: None,
            message_id: "synthetic".into(),
            sender: "peer@example.invalid".into(),
            sender_name: "You".into(),
            preview: "Photo".into(),
            kind: Some(QuotedKind::Image),
            ..Default::default()
        };
        assert_eq!(Language::Portuguese.quoted_summary(&quote), "Photo");
        quote.preview.clear();
        assert_eq!(Language::Portuguese.quoted_summary(&quote), "Foto");
        assert_eq!(Language::English.quoted_summary(&quote), "Photo");
        let person = NoticeParticipant {
            jid: "peer@example.invalid".into(),
            phone_jid: None,
            lid: None,
            offered_name: None,
            label: Some("You".into()),
            is_self: false,
            canonical_jid: None,
        };
        let mut event = GroupMembership {
            action: MembershipAction::Add,
            actor: Some(person.clone()),
            participants: vec![person],
        };
        assert_eq!(Language::Portuguese.membership(&event), "You adicionou You");
        event.actor.as_mut().unwrap().is_self = true;
        event.participants[0].label = None;
        assert_eq!(
            Language::Portuguese.membership(&event),
            "Você adicionou Contato desconhecido"
        );
    }
}
