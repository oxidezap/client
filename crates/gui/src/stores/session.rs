//! Pure headless daemon session state slice.
//!
//! Continuous pumps, reconnect timers, and daemon commands live under
//! `crate::hooks` so this store stays strictly focused on observable state.

use std::sync::Arc;

use gpui::Context;
use log::{info, warn};
use oxidezap_core::{AccountId, AppState};
use oxidezap_ipc::AccountIdentity;

use crate::platform::account::AccountSelection;
use crate::session::Session;

/// Encode a WhatsApp QR payload as PNG bytes once each time the code rotates.
pub fn generate_qr_png(data: &str) -> Option<Vec<u8>> {
    use image::ImageEncoder as _;
    use qrcode::QrCode;

    let code = match QrCode::with_error_correction_level(data.as_bytes(), qrcode::EcLevel::H)
        .or_else(|_| QrCode::new(data.as_bytes()))
    {
        Ok(code) => code,
        Err(e) => {
            warn!("the server's pairing payload would not fit in a QR code: {e}");
            return None;
        }
    };
    let image = code.render::<image::Luma<u8>>().build();

    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
    if let Err(e) = encoder.write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::L8,
    ) {
        warn!("could not encode the QR code: {e}");
        return None;
    }

    Some(png_bytes)
}

/// Headless GPUI entity holding observable session, account, and pairing state.
pub struct SessionStore {
    app_state: AppState,
    account: Option<AccountIdentity>,
    account_avatar_key: Option<String>,
    account_avatar_bytes: Option<Arc<Vec<u8>>>,
    account_avatar_requested: bool,
    account_selection: AccountSelection,
    client: Option<Arc<Session>>,
    control: Option<Arc<Session>>,
    shutdown_requested: bool,
    retry_in: Option<u64>,
    has_retained_history: bool,
    chat_count: usize,
    connecting: Option<u64>,
    attachment_seq: u64,
    pair_code_requesting: bool,
    pair_code_error: Option<String>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            app_state: AppState::Loading,
            account: None,
            account_avatar_key: None,
            account_avatar_bytes: None,
            account_avatar_requested: false,
            account_selection: AccountSelection::load(),
            client: None,
            control: None,
            shutdown_requested: false,
            retry_in: None,
            has_retained_history: false,
            chat_count: 0,
            connecting: None,
            attachment_seq: 0,
            pair_code_requesting: false,
            pair_code_error: None,
        }
    }

    pub fn app_state(&self) -> &AppState {
        &self.app_state
    }

    pub fn account(&self) -> Option<&AccountIdentity> {
        self.account.as_ref()
    }

    pub fn active_account(&self) -> AccountId {
        self.account_selection.active
    }

    pub fn client_arc(&self) -> Option<Arc<Session>> {
        self.client.clone()
    }

    pub fn control_arc(&self) -> Option<Arc<Session>> {
        self.control.clone()
    }

    pub fn is_connecting(&self) -> bool {
        self.connecting.is_some()
    }

    pub fn retry_in(&self) -> Option<u64> {
        self.retry_in
    }

    pub fn has_retained_history(&self) -> bool {
        self.has_retained_history
    }

    pub fn chat_count(&self) -> usize {
        self.chat_count
    }

    pub fn pair_code_requesting(&self) -> bool {
        self.pair_code_requesting
    }

    pub fn pair_code_error(&self) -> Option<&str> {
        self.pair_code_error.as_deref()
    }

    pub fn account_avatar_key(&self) -> Option<&str> {
        self.account_avatar_key.as_deref()
    }

    pub fn account_avatar_requested(&self) -> bool {
        self.account_avatar_requested
    }

    pub fn account_avatar_source(&self) -> Option<gpui::ImageSource> {
        if let Some(ref key) = self.account_avatar_key
            && let Some(source) = crate::session::get_avatar_image(key)
        {
            return Some(source);
        }
        self.account_avatar_bytes
            .as_deref()
            .and_then(|bytes| crate::utils::decode_photo_buffer(bytes))
    }

    pub fn matches_account_jid(&self, jid: &str) -> bool {
        let Some(ref account) = self.account else {
            return false;
        };
        let target = crate::stores::chats::bare_jid(jid);
        account
            .jid
            .as_deref()
            .is_some_and(|j| crate::stores::chats::bare_jid(j) == target)
            || account
                .lid
                .as_deref()
                .is_some_and(|l| crate::stores::chats::bare_jid(l) == target)
    }

    pub fn set_app_state(&mut self, state: AppState, cx: &mut Context<Self>) {
        self.app_state = state;
        cx.notify();
    }

    pub fn begin_attach(&mut self) -> u64 {
        self.attachment_seq = self.attachment_seq.wrapping_add(1);
        self.connecting = Some(self.attachment_seq);
        self.attachment_seq
    }

    pub fn finish_attach(&mut self, attempt: u64) -> bool {
        self.connecting
            .take_if(|current| *current == attempt)
            .is_some()
    }

    pub fn set_client(&mut self, client: Option<Arc<Session>>) {
        self.client = client;
    }

    pub fn set_control(&mut self, control: Option<Arc<Session>>) {
        self.control = control;
    }

    pub fn set_account(&mut self, account: Option<AccountIdentity>, cx: &mut Context<Self>) {
        self.account = account;
        cx.notify();
    }

    pub fn set_account_avatar_key(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.account_avatar_key = key;
        cx.notify();
    }

    pub fn mark_account_avatar_requested(&mut self) {
        self.account_avatar_requested = true;
    }

    pub fn reset_avatar_request(&mut self) {
        self.account_avatar_requested = false;
    }

    pub fn set_retry_in(&mut self, retry_in: Option<u64>, cx: &mut Context<Self>) {
        if self.retry_in != retry_in {
            self.retry_in = retry_in;
            cx.notify();
        }
    }

    pub fn set_pair_code_requesting(&mut self, requesting: bool, cx: &mut Context<Self>) {
        if self.pair_code_requesting != requesting {
            self.pair_code_requesting = requesting;
            cx.notify();
        }
    }

    pub fn set_pair_code_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.pair_code_error != error {
            self.pair_code_error = error;
            cx.notify();
        }
    }

    pub fn clear_pair_code_error(&mut self, cx: &mut Context<Self>) {
        self.set_pair_code_error(None, cx);
    }

    pub fn note_chat_count(&mut self, total: usize, has_history: bool, cx: &mut Context<Self>) {
        if has_history {
            self.has_retained_history = true;
        }
        self.chat_count = total;
        cx.notify();
    }

    pub fn work_offline(&mut self, cx: &mut Context<Self>) {
        self.retry_in = None;
        self.app_state = match &self.app_state {
            AppState::LoggedOut { message } => AppState::OfflineLoggedOut {
                message: message.clone(),
            },
            _ => AppState::Offline,
        };
        cx.notify();
    }

    pub fn open_retained_history(&mut self, cx: &mut Context<Self>) {
        self.app_state = AppState::Offline;
        cx.notify();
    }

    pub fn retire_account(&mut self, account: AccountId, successor: AccountId) -> bool {
        let Some(active_changed) = self.account_selection.retire(account, successor) else {
            return false;
        };
        let _ = self.account_selection.save();
        active_changed
    }

    pub fn reconcile_accounts(&mut self, available: &[AccountId]) -> Option<AccountId> {
        self.account_selection.reconcile(available)
    }

    pub fn reset_for_account_switch(&mut self, next_account: AccountId, cx: &mut Context<Self>) {
        self.account_selection.active = next_account;
        if self.account_selection.retained == Some(next_account) {
            self.account_selection.retained = None;
        }
        if let Err(err) = self.account_selection.save() {
            warn!("could not save updated account selection: {err}");
        }
        self.account = None;
        self.account_avatar_key = None;
        self.account_avatar_bytes = None;
        self.account_avatar_requested = false;
        self.chat_count = 0;
        self.has_retained_history = false;
        self.client = None;
        self.connecting = None;
        cx.notify();
    }

    pub fn stop_daemon_with_window(&mut self) {
        if crate::platform::background::stops_daemon_on_exit() {
            self.request_shutdown_once();
        }
    }

    fn request_shutdown_once(&mut self) {
        // Window close and app quit can both fire, even after the control
        // connection has been released in response to the first request.
        if std::mem::replace(&mut self.shutdown_requested, true) {
            return;
        }
        info!("the window is closing and the daemon is not meant to outlive it");
        match &self.control {
            Some(control) => control.shutdown_daemon(),
            None => crate::session::terminate_started_daemon(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_fault(&mut self, fault: oxidezap_core::Fault, cx: &mut Context<Self>) {
        self.retry_in = Some(5);
        self.app_state = AppState::Error(fault);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_test_refused(&mut self, reason: impl Into<String>, cx: &mut Context<Self>) {
        self.retry_in = None;
        self.app_state = AppState::Refused {
            reason: reason.into(),
        };
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_test_account_avatar_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.account_avatar_bytes = Some(Arc::new(bytes));
        cx.notify();
    }
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn window_close_and_app_quit_write_one_shutdown_frame() {
        use std::io::{BufRead as _, BufReader};
        let path = std::env::temp_dir().join(format!("oxi-close-{}.sock", std::process::id()));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let endpoint = oxidezap_ipc::Endpoint::connect_at(&path).unwrap();
        let (peer, _) = listener.accept().unwrap();
        std::fs::remove_file(path).unwrap();
        peer.set_nonblocking(true).unwrap();
        let (_, writer) = endpoint.split().unwrap();
        let mut session = SessionStore::new();
        session.set_control(Some(Session::with_test_writer(writer).into()));
        session.request_shutdown_once();
        session.request_shutdown_once();
        let mut reader = BufReader::new(peer);
        let mut frame = String::new();
        reader.read_line(&mut frame).unwrap();
        let request: oxidezap_ipc::Request = serde_json::from_str(&frame).unwrap();
        assert_eq!(
            request.request,
            oxidezap_ipc::ClientRequest::ShutdownUnlessOtherWindows
        );
        frame.clear();
        assert_eq!(
            reader.read_line(&mut frame).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[gpui::test]
    fn changing_accounts_releases_an_unfinished_attach(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let session = cx.new(|_| SessionStore::new());
        session.update(cx, |s, cx| {
            let old = s.begin_attach();
            s.reset_for_account_switch(AccountId::new(2).unwrap(), cx);
            assert!(!s.is_connecting());
            let current = s.begin_attach();
            assert!(!s.finish_attach(old));
            assert!(s.is_connecting());
            assert!(s.finish_attach(current));
        });
    }

    #[test]
    fn generate_qr_png_produces_valid_png_bytes() {
        let bytes = generate_qr_png("2@test-qr-payload").expect("valid qr png");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
