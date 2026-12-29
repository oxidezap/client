use std::collections::VecDeque;

use oxidezap_core::{AccountId, CallDevicePreferences, CallState, IncomingCall};

pub(super) async fn current_ringtone_preferences(
    request: impl FnOnce() -> tokio::sync::oneshot::Receiver<
        Result<oxidezap_ipc::CallDeviceReply, String>,
    >,
) -> Result<CallDevicePreferences, String> {
    use oxidezap_ipc::CallDeviceReply;
    match crate::platform::with_timeout(request(), std::time::Duration::from_secs(15)).await {
        Some(Ok(Ok(CallDeviceReply::Preferences { preferences }))) => Ok(preferences),
        Some(Ok(Ok(_))) => Err("the daemon returned a different device reply".into()),
        Some(Ok(Err(reason))) => Err(reason),
        Some(Err(_)) => Err("the connection ended before ringtone settings arrived".into()),
        None => Err("loading ringtone settings timed out".into()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AlertKey {
    pub account: AccountId,
    pub call_id: String,
}

impl AlertKey {
    pub fn tag(&self) -> String {
        let mut hash = 14_695_981_039_346_656_037u64;
        for byte in self.call_id.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(1_099_511_628_211);
        }
        format!("oxidezap-call-{}-{hash:016x}", self.account)
    }
}

#[derive(Default)]
pub(super) struct CallAlerts {
    pub target: Option<(AlertKey, IncomingCall)>,
    retired: VecDeque<AlertKey>,
}

impl CallAlerts {
    pub fn follow(&mut self, account: Option<AccountId>, calls: &CallState) -> bool {
        let incoming = calls
            .incoming()
            .cloned()
            .or_else(|| calls.waiting().cloned().map(|waiting| waiting.into_call()));
        let target = account.zip(incoming).and_then(|(account, call)| {
            let key = AlertKey {
                account,
                call_id: call.call_id.clone(),
            };
            (!call.is_offline && !self.retired.contains(&key)).then_some((key, call))
        });
        if self.target.as_ref().map(|(key, _)| key) == target.as_ref().map(|(key, _)| key) {
            return false;
        }
        if let Some((key, _)) = self.target.take()
            && Some(key.account) == account
        {
            self.retire(key);
        }
        self.target = target;
        true
    }

    pub fn dismiss(&mut self, account: AccountId, call_id: &str) {
        self.retire(AlertKey {
            account,
            call_id: call_id.to_owned(),
        });
    }

    fn retire(&mut self, key: AlertKey) {
        if !self.retired.contains(&key) {
            self.retired.push_back(key);
        }
        while self.retired.len() > 128 {
            self.retired.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::IncomingCall;

    fn account(id: i32) -> AccountId {
        AccountId::new(id).expect("valid test account id")
    }

    fn incoming(call_id: &str, offline: bool) -> IncomingCall {
        IncomingCall {
            call_id: call_id.to_string(),
            caller_jid: "559900000001@s.whatsapp.net".to_string(),
            caller_name: "Peer".to_string(),
            is_video: false,
            is_offline: offline,
            received_at: oxidezap_core::time::now_utc(),
        }
    }

    #[test]
    fn alert_key_tag_is_deterministic_and_scoped_to_account() {
        let k1 = AlertKey {
            account: account(1),
            call_id: "call-1".into(),
        };
        let k2 = AlertKey {
            account: account(2),
            call_id: "call-1".into(),
        };
        assert!(k1.tag().starts_with("oxidezap-call-1-"));
        assert_eq!(k1.tag(), k1.clone().tag());
        assert_ne!(k1.tag(), k2.tag());
    }

    #[test]
    fn call_alerts_ignores_offline_retires_previous_and_respects_dismiss() {
        let acct = account(1);
        let mut alerts = CallAlerts::default();

        let mut offline_state = CallState::new();
        offline_state.set_incoming(incoming("call-off", true));
        assert!(!alerts.follow(Some(acct), &offline_state));
        assert!(alerts.target.is_none());

        let mut state1 = CallState::new();
        state1.set_incoming(incoming("call-1", false));
        assert!(alerts.follow(Some(acct), &state1));
        assert_eq!(
            alerts.target.as_ref().map(|(k, _)| k.call_id.as_str()),
            Some("call-1")
        );
        // Repeating with unchanged incoming call does not re-trigger.
        assert!(!alerts.follow(Some(acct), &state1));

        // Dismissing retires call-1 so it won't re-alert.
        alerts.dismiss(acct, "call-1");
        let mut empty = CallState::new();
        assert!(alerts.follow(Some(acct), &empty));
        assert!(alerts.target.is_none());
        assert!(!alerts.follow(Some(acct), &state1));

        empty.set_incoming(incoming("call-2", false));
        assert!(alerts.follow(Some(acct), &empty));
        assert_eq!(
            alerts.target.as_ref().map(|(k, _)| k.call_id.as_str()),
            Some("call-2")
        );
    }
}
