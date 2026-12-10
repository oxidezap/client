use super::*;
use oxidezap_session::{StoredAccount, same_account_identity};

/// An account the store no longer holds, and where its front end can go.
///
/// `successor` follows the durable retirement record when one names an
/// account still in the store. `available` is every persisted account id,
/// oldest first, for the case with no successor to follow.
pub(crate) struct PermanentAbsence {
    pub successor: Option<AccountId>,
    pub available: Vec<AccountId>,
}

impl AccountRegistry {
    pub fn has_retirement(&self, id: AccountId) -> bool {
        self.retired_ids
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&id)
    }

    pub fn retirement_target(&self, id: AccountId) -> Option<AccountId> {
        let records = self.retirements.borrow().clone();
        let target = final_target(id, &records)?;
        let runtime = self.get(target)?;
        if runtime.is_stopping() {
            return None;
        }
        let proof = self
            .retirement_proofs
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(&id)?
            .clone();
        live_identity_matches(&runtime, &proof).then_some(target)
    }

    pub(crate) fn watch_retirements(&self) -> watch::Receiver<Vec<(AccountId, AccountId)>> {
        self.retirements.subscribe()
    }

    /// Whether `account` is absent from the store for good, and what a
    /// front end stuck on it can attach to instead.
    ///
    /// Asked only when the registry holds no runtime for the id, which is
    /// where a reset between its removal and its respawn under the same id
    /// also lands. The store separates the two cases the runtime map
    /// cannot: a reset keeps its device row, so an id still listed here is
    /// transient and this answers `None`, while a removed account and an
    /// account left behind by a deleted database file are listed nowhere
    /// and this answers with the accounts that remain.
    ///
    /// A retirement record whose successor is still in the store is
    /// reported as the successor, provided the successor's durable
    /// identity still matches the identity the record froze. That check
    /// is the same one [`Self::retirement_target`] makes against its
    /// proof, minus the live runtime. Without it, a successor that was
    /// reset and paired with a different WhatsApp account after the
    /// retirement completed would inherit front ends saved against the
    /// old account, which is the one outcome a redirect must never
    /// produce. Attaching to a verified successor may still be refused
    /// as transient while it starts, which the ordinary retry absorbs.
    ///
    /// A successor whose durable identity cannot be read, or who has
    /// none yet because a pairing is still in flight, makes the whole
    /// answer unknown rather than absent. Unknown is not proven
    /// different. Answering with the remaining accounts then would move
    /// a front end onto a retained or older account and save that choice,
    /// losing a redirect that a later retry would have made correctly.
    ///
    /// `None` also when no store is attached or the store cannot be read.
    /// Both mean the question has no authoritative answer, and the caller
    /// keeps the refusal it sent before this existed rather than guessing
    /// in the one direction that abandons a live account.
    pub(crate) async fn permanent_absence(&self, account: AccountId) -> Option<PermanentAbsence> {
        let stores = self.attached_stores()?;
        let available: Vec<AccountId> = stores
            .accounts()
            .await
            .ok()?
            .into_iter()
            .map(|stored| stored.id)
            .collect();
        if available.contains(&account) {
            return None;
        }
        let records = match stores.retirements().await {
            Ok(records) => records,
            Err(error) => {
                log::warn!(
                    "could not read account retirements while refusing account {account}: {error}"
                );
                return None;
            }
        };
        // The record for this account froze the successor identity at
        // retirement time. Its pn and lid are compared with the
        // successor's durable device exactly as
        // `restore_retirements_with` builds its proof, so a successor
        // slot that has since been reset and paired with someone else is
        // not reported as the successor. A successor with no durable
        // identity yet, or one whose read failed, proves nothing either
        // way, so the whole answer is unknown and this returns `None`.
        let recorded = records.iter().find(|record| record.old_id == account.get());
        let target = recorded.and_then(|_| {
            let pairs: Vec<(AccountId, AccountId)> = records
                .iter()
                .filter_map(|record| {
                    Some((
                        AccountId::new(record.old_id).ok()?,
                        AccountId::new(record.successor).ok()?,
                    ))
                })
                .collect();
            final_target(account, &pairs).filter(|target| available.contains(target))
        });
        let successor = match (recorded, target) {
            (Some(record), Some(target)) => {
                let stored = match stores.durable_pairing(target).await {
                    Ok(Some(stored)) => stored,
                    Ok(None) => return None,
                    Err(error) => {
                        log::warn!(
                            "could not read the successor pairing while refusing account \
                             {account}: {error}"
                        );
                        return None;
                    }
                };
                let proof = StoredAccount {
                    id: account,
                    jid: Some(record.pn.clone()),
                    lid: Some(record.lid.clone()),
                    push_name: String::new(),
                    linked: true,
                };
                same_account_identity(&proof, &stored).then_some(target)
            }
            _ => None,
        };
        Some(PermanentAbsence {
            successor,
            available,
        })
    }

    pub async fn restore_retirements(&self, stores: &StoreRegistry) -> Result<()> {
        self.restore_retirements_with(stores, |target| async move {
            Ok(stores.durable_pairing(target).await?)
        })
        .await
    }

    async fn restore_retirements_with<F, Fut>(
        &self,
        stores: &StoreRegistry,
        pairing: F,
    ) -> Result<()>
    where
        F: Fn(AccountId) -> Fut,
        Fut: std::future::Future<Output = Result<Option<StoredAccount>>>,
    {
        let records = stores.retirements().await?;
        let all: Vec<_> = records
            .iter()
            .filter_map(|record| {
                Some((
                    AccountId::new(record.old_id).ok()?,
                    AccountId::new(record.successor).ok()?,
                ))
            })
            .collect();
        let retired_ids = all.iter().map(|(old, _)| *old).collect();
        let mut redirects = Vec::new();
        let mut proofs = HashMap::new();
        let mut pending = std::collections::HashSet::new();
        for record in records {
            let old = AccountId::new(record.old_id)?;
            let Some(target) = final_target(old, &all) else {
                continue;
            };
            if !record.complete {
                pending.insert(target);
            }
            // A failed read must leave the previous protection snapshot intact.
            let Some(stored) = pairing(target).await? else {
                continue;
            };
            let proof = StoredAccount {
                id: old,
                jid: Some(record.pn),
                lid: Some(record.lid),
                push_name: String::new(),
                linked: true,
            };
            if !same_account_identity(&proof, &stored) {
                continue;
            }
            redirects.push((old, target));
            proofs.insert(old, proof);
        }
        *self
            .retired_ids
            .write()
            .unwrap_or_else(|error| error.into_inner()) = retired_ids;
        *self
            .retirement_proofs
            .write()
            .unwrap_or_else(|error| error.into_inner()) = proofs;
        *self
            .retirement_pending
            .write()
            .unwrap_or_else(|error| error.into_inner()) = pending.clone();
        for runtime in self.runtimes() {
            runtime
                .lifecycle()
                .reserve_retirement_successor(pending.contains(&runtime.id()));
        }
        self.retirements.send_if_modified(|previous| {
            if *previous == redirects {
                false
            } else {
                *previous = redirects;
                true
            }
        });
        let current = self.retirements.borrow().clone();
        let ready: std::collections::HashSet<_> = current
            .iter()
            .filter_map(|(old, _)| self.retirement_target(*old).map(|_| *old))
            .collect();
        let changed = {
            let mut previous = self
                .retirement_ready
                .write()
                .unwrap_or_else(|error| error.into_inner());
            if *previous == ready {
                false
            } else {
                *previous = ready;
                true
            }
        };
        // Account identity can become available after the registry was restored.
        // Wake control consumers once that changes, without polling their UI.
        if changed {
            self.retirements.send_modify(|_| {});
        }

        Ok(())
    }

    pub async fn follow_relinks(self: Arc<Self>, stores: Arc<StoreRegistry>) {
        loop {
            tokio::select! {
                () = crate::shutdown::requested() => return,
                () = oxidezap_session::sleep(std::time::Duration::from_secs(1)) => {},
            }
            if let Err(error) = self.consolidate_relinks(&stores).await {
                log::warn!("relink consolidation will retry: {error}");
            }
        }
    }

    /// No cleanup can run until an isolated successor has a complete device
    /// load from durable storage and agrees in both identity namespaces.
    pub(crate) async fn consolidate_relinks(&self, stores: &Arc<StoreRegistry>) -> Result<()> {
        self.consolidate_relinks_with(stores, |old, hub| {
            let stores = Arc::clone(stores);
            async move {
                session_bridge::finish_forget(old, &stores, &hub, AccountDisposition::Remove).await
            }
        })
        .await
    }

    async fn consolidate_relinks_with<F, Fut>(
        &self,
        stores: &Arc<StoreRegistry>,
        cleanup: F,
    ) -> Result<()>
    where
        F: Fn(AccountId, Arc<StateHub>) -> Fut,
        Fut: std::future::Future<Output = session_bridge::AccountExit>,
    {
        if !oxidezap_session::store_is_durable() {
            return Ok(());
        }
        let _relink = self.relink.lock().await;
        self.restore_retirements(stores).await?;
        let stored = stores.accounts().await?;
        let records = stores.retirements().await?;
        for old in &stored {
            if records.iter().any(|record| record.old_id == old.id.get()) {
                continue;
            }
            let Some(runtime) = self.get(old.id) else {
                continue;
            };
            if !runtime.hub().is_logged_out() {
                continue;
            }
            let Some(next) = stores.existing_pairing_successor(old.id).await? else {
                continue;
            };
            let Some(successor) = self.get(next) else {
                continue;
            };
            if !successor.hub().connection().is_connected() {
                continue;
            }
            let lifecycle = successor.lifecycle();
            let Some(_pin) = lifecycle.pin() else {
                continue;
            };
            if !successor.hub().connection().is_connected() {
                continue;
            }
            let Ok(Some(new)) = stores.durable_pairing(next).await else {
                continue;
            };
            if !live_identity_matches(&successor, &new) || !same_account_identity(old, &new) {
                continue;
            }
            let old_lifecycle = runtime.lifecycle();
            if !old_lifecycle.start_retirement() {
                continue;
            }
            match stores.begin_retirement(old, &new).await {
                Ok(true) => {
                    // Protect both sides immediately after commit, including
                    // when refreshing the full journal encounters a read error.
                    self.retired_ids
                        .write()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(old.id);
                    self.retirement_pending
                        .write()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(next);
                    lifecycle.reserve_retirement_successor(true);
                    old_lifecycle.request_retirement_stop();
                    self.restore_retirements(stores).await?;
                }
                Ok(false) => old_lifecycle.cancel_retirement_reservation(),
                Err(error) => {
                    old_lifecycle.cancel_retirement_reservation();
                    return Err(error.into());
                }
            }
        }

        // A crash after intent, row removal, or external cleanup always reaches
        // this same idempotent path. Never construct a session for a retired id.
        for record in stores
            .retirements()
            .await?
            .into_iter()
            .filter(|record| !record.complete)
        {
            let old = AccountId::new(record.old_id)?;
            let recorded_next = AccountId::new(record.successor)?;
            let next = self
                .retirement_target(recorded_next)
                .unwrap_or(recorded_next);
            let Some(successor) = self.get(next) else {
                continue;
            };
            if !successor.hub().connection().is_connected() {
                continue;
            }
            let lifecycle = successor.lifecycle();
            let Some(_pin) = lifecycle.pin() else {
                continue;
            };
            let Ok(Some(new)) = stores.durable_pairing(next).await else {
                continue;
            };
            let proof = StoredAccount {
                id: old,
                jid: Some(record.pn),
                lid: Some(record.lid),
                push_name: String::new(),
                linked: true,
            };
            if !live_identity_matches(&successor, &new) || !same_account_identity(&proof, &new) {
                continue;
            }
            let old_lifecycle = self.get(old).map(|runtime| runtime.lifecycle());
            let hub = if let Some(runtime) = self.get(old) {
                runtime.lifecycle().request_retirement_stop();
                if !runtime.lifecycle().is_quiesced()
                    || !matches!(
                        runtime.status(),
                        AccountStatus::Error | AccountStatus::Stopped
                    )
                {
                    continue;
                }
                #[cfg(not(target_family = "wasm"))]
                if self
                    .supervisor()
                    .is_some_and(|supervisor| supervisor.active_runs.borrow().contains(&old))
                {
                    continue;
                }
                if !runtime.lifecycle().claim_retirement_cleanup() {
                    continue;
                }
                runtime.hub()
            } else {
                StateHub::for_account(old)
            };
            let _media = if let Some(lifecycle) = old_lifecycle {
                Some(lifecycle.drain_media().await)
            } else {
                None
            };
            if cleanup(old, hub).await == session_bridge::AccountExit::RemoveCompleted {
                self.remove(old);
                stores.finish_retirement(old).await?;
                self.restore_retirements(stores).await?;
            }
        }
        Ok(())
    }
}

fn final_target(id: AccountId, records: &[(AccountId, AccountId)]) -> Option<AccountId> {
    let mut target = id;
    for _ in 0..records.len() {
        let Some((_, next)) = records.iter().find(|(old, _)| *old == target) else {
            break;
        };
        if next.get() <= target.get() {
            return None;
        }
        target = *next;
    }
    (target != id).then_some(target)
}

fn live_identity_matches(runtime: &AccountRuntime, stored: &StoredAccount) -> bool {
    let Some(identity) = runtime.hub().snapshot().account else {
        return false;
    };
    let live = StoredAccount {
        id: runtime.id(),
        jid: identity.jid,
        lid: identity.lid,
        push_name: String::new(),
        linked: true,
    };
    same_account_identity(&live, stored)
}
#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use oxidezap_ipc::{AccountIdentity, ConnectionState, DaemonEvent};
    use wacore::store::{Device, traits::DeviceStore as _};

    struct Fixture {
        stores: Arc<StoreRegistry>,
        registry: Arc<AccountRegistry>,
        old: AccountId,
        new: AccountId,
        database: TempDb,
    }

    struct TempDb(std::path::PathBuf);
    impl TempDb {
        fn new(tag: &str) -> Self {
            static SEQUENCE: portable_atomic::AtomicU64 = portable_atomic::AtomicU64::new(0);
            loop {
                let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "oxidezap-relink-{tag}-{}-{sequence}.db",
                    std::process::id()
                ));
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(_) => return Self(path),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("could not create synthetic database: {error}"),
                }
            }
        }
        fn url(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }
    impl Drop for TempDb {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let mut path = self.0.clone().into_os_string();
                path.push(suffix);
                let _ = std::fs::remove_file(path);
            }
        }
    }

    impl Fixture {
        async fn new(tag: &str, new_pn: &str, new_lid: Option<&str>) -> Self {
            let database = TempDb::new(tag);
            let stores = Arc::new(StoreRegistry::new(database.url()));
            let old = stores.create_account().await.unwrap();
            let backend = stores.store(old).await.unwrap();
            stores.prepare_chat_schema(&backend).await.unwrap();
            let history = oxidezap_chat_store::ChatStore::new_prepared(&backend)
                .await
                .unwrap();
            let peer: wacore_binary::Jid = "900001@s.whatsapp.net".parse().unwrap();
            history
                .record_outgoing(
                    &peer,
                    "RETAINED",
                    &Default::default(),
                    oxidezap_core::time::now_utc(),
                )
                .unwrap();
            history.flush().await.unwrap();
            history
                .record_logout("Synthetic unlink".into())
                .await
                .unwrap();
            let new = stores.pairing_successor(old).await.unwrap();
            history.close().await.unwrap();
            let mut device = Device::new();
            device.pn = Some("100001:1@s.whatsapp.net".parse().unwrap());
            device.lid = Some("200001:1@lid".parse().unwrap());
            Fixture::pair(&mut device);
            backend.save(&device).await.unwrap();
            let mut next_device = Device::new();
            next_device.pn = Some(new_pn.parse().unwrap());
            next_device.lid = new_lid.map(|value| value.parse().unwrap());
            Fixture::pair(&mut next_device);
            stores
                .store(new)
                .await
                .unwrap()
                .save(&next_device)
                .await
                .unwrap();
            let registry = AccountRegistry::new();
            let old_runtime = Self::runtime(old, Arc::clone(&stores));
            old_runtime
                .hub()
                .apply(crate::state::Change::live(DaemonEvent::ConnectionChanged(
                    ConnectionState::LoggedOut {
                        message: "Synthetic unlink".into(),
                    },
                )));
            old_runtime.lifecycle().mark_quiesced();
            old_runtime.set_status(AccountStatus::Error);
            registry.insert(old_runtime);
            let new_runtime = Self::connected(new, Arc::clone(&stores), new_pn, new_lid);
            registry.insert(new_runtime);
            Self {
                stores,
                registry,
                old,
                new,
                database,
            }
        }

        async fn retains_history(&self) -> bool {
            let backend = self.stores.store(self.old).await.unwrap();
            let history = oxidezap_chat_store::ChatStore::new_prepared(&backend)
                .await
                .unwrap();
            let peer: wacore_binary::Jid = "900001@s.whatsapp.net".parse().unwrap();
            let retained = history.message(&peer, "RETAINED").await.unwrap().is_some();
            history.close().await.unwrap();
            retained
        }

        async fn relink_new(&self, pn: &str, lid: &str) -> AccountId {
            let backend = self.stores.store(self.new).await.unwrap();
            let history = oxidezap_chat_store::ChatStore::new_prepared(&backend)
                .await
                .unwrap();
            history
                .record_logout("Synthetic second unlink".into())
                .await
                .unwrap();
            let final_id = self.stores.pairing_successor(self.new).await.unwrap();
            history.close().await.unwrap();
            let mut device = Device::new();
            device.pn = Some(pn.parse().unwrap());
            device.lid = Some(lid.parse().unwrap());
            Self::pair(&mut device);
            self.stores
                .store(final_id)
                .await
                .unwrap()
                .save(&device)
                .await
                .unwrap();
            let intermediate = self.registry.get(self.new).unwrap();
            intermediate
                .hub()
                .apply(crate::state::Change::live(DaemonEvent::ConnectionChanged(
                    ConnectionState::LoggedOut {
                        message: "Synthetic second unlink".into(),
                    },
                )));
            intermediate.lifecycle().mark_quiesced();
            intermediate.set_status(AccountStatus::Error);
            self.registry.insert(Self::connected(
                final_id,
                Arc::clone(&self.stores),
                pn,
                Some(lid),
            ));
            final_id
        }

        fn pair(device: &mut Device) {
            let account = device
                .account
                .get_or_insert_with(|| Arc::new(Default::default()));
            let account = Arc::make_mut(account);
            // Synthetic protobuf ADVDeviceIdentity { key_index: 1 } and
            // structurally complete signatures. No real identity or keys.
            account.details = Some(vec![0x18, 0x01]);
            account.account_signature_key = Some(vec![1; 32]);
            account.account_signature = Some(vec![2; 64]);
            account.device_signature = Some(vec![3; 64]);
        }

        fn runtime(id: AccountId, stores: Arc<StoreRegistry>) -> Arc<AccountRuntime> {
            let (commands, _receiver) = mpsc::channel(1);
            Arc::new(AccountRuntime::new_with_registry(
                id,
                StateHub::for_account(id),
                Arc::new(oxidezap_plugin_host::Plugins::nothing_loaded(Arc::new(
                    |_| {},
                ))),
                commands,
                stores,
            ))
        }

        fn connected(
            id: AccountId,
            stores: Arc<StoreRegistry>,
            pn: &str,
            lid: Option<&str>,
        ) -> Arc<AccountRuntime> {
            let runtime = Self::runtime(id, stores);
            runtime.hub().set_account(AccountIdentity {
                name: None,
                jid: Some(pn.into()),
                lid: lid.map(str::to_owned),
            });
            runtime
                .hub()
                .apply(crate::state::Change::live(DaemonEvent::ConnectionChanged(
                    ConnectionState::Connected,
                )));
            runtime
        }
    }

    #[tokio::test]
    async fn cleanup_failure_restarts_from_durable_intent_without_removing_the_new_session() {
        let f = Fixture::new("resume", "100001:9@s.whatsapp.net", Some("200001:9@lid")).await;
        f.registry
            .consolidate_relinks_with(&f.stores, |_, _| async {
                session_bridge::AccountExit::RemoveIncomplete
            })
            .await
            .unwrap();
        assert_eq!(f.registry.retirement_target(f.old), Some(f.new));
        let intent = f.stores.retirements().await.unwrap();
        assert_eq!(intent.len(), 1);
        assert!(!intent[0].complete);
        assert!(f.stores.durable_pairing(f.new).await.unwrap().is_some());
        assert_eq!(f.stores.accounts().await.unwrap().len(), 2);

        // A fresh daemon restores redirects before constructing old runtimes.
        let restarted_stores = Arc::new(StoreRegistry::new(f.database.url()));
        let restarted = AccountRegistry::new();
        restarted
            .restore_retirements(&restarted_stores)
            .await
            .unwrap();
        restarted.insert(Fixture::connected(
            f.new,
            Arc::clone(&restarted_stores),
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        ));
        restarted
            .consolidate_relinks_with(&restarted_stores, |old, _| {
                let stores = Arc::clone(&restarted_stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    session_bridge::AccountExit::RemoveCompleted
                }
            })
            .await
            .unwrap();
        assert_eq!(
            f.stores
                .accounts()
                .await
                .unwrap()
                .iter()
                .map(|account| account.id)
                .collect::<Vec<_>>(),
            vec![f.new]
        );
        assert!(f.stores.retirements().await.unwrap()[0].complete);
        restarted
            .consolidate_relinks_with(&restarted_stores, |_, _| async {
                panic!("completed cleanup must not run twice")
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn partial_retirement_retries_on_the_same_runtime_without_daemon_restart() {
        let f = Fixture::new(
            "same-runtime-retry",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        f.registry
            .consolidate_relinks_with(&f.stores, |_, _| async {
                session_bridge::AccountExit::RemoveIncomplete
            })
            .await
            .unwrap();
        assert!(f.registry.get(f.old).unwrap().is_stopping());
        f.registry
            .consolidate_relinks_with(&f.stores, |old, _| {
                let stores = Arc::clone(&f.stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    session_bridge::AccountExit::RemoveCompleted
                }
            })
            .await
            .unwrap();
        assert!(f.registry.get(f.old).is_none());
        assert!(f.stores.retirements().await.unwrap()[0].complete);
        assert!(f.stores.durable_pairing(f.new).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn conflicting_or_incomplete_identity_never_commits_retirement() {
        for (tag, pn, lid) in [
            ("different", "100002@s.whatsapp.net", Some("200002@lid")),
            ("conflict", "100001@s.whatsapp.net", Some("200002@lid")),
            ("incomplete", "100001@s.whatsapp.net", None),
        ] {
            let f = Fixture::new(tag, pn, lid).await;
            f.registry
                .consolidate_relinks_with(&f.stores, |_, _| async {
                    panic!("identity did not authorize cleanup")
                })
                .await
                .unwrap();
            assert!(f.stores.retirements().await.unwrap().is_empty());
            assert_eq!(f.stores.accounts().await.unwrap().len(), 2);
            assert!(f.retains_history().await);
            assert!(!f.registry.get(f.old).unwrap().is_stopping());
        }
    }

    #[tokio::test]
    async fn missing_device_commit_and_live_old_writers_preserve_retained_history() {
        let f = Fixture::new("unsigned", "100001:9@s.whatsapp.net", Some("200001:9@lid")).await;
        let store = f.stores.store(f.new).await.unwrap();
        let mut device = store.load().await.unwrap().unwrap();
        device.account = None;
        store.save(&device).await.unwrap();
        f.registry
            .consolidate_relinks_with(&f.stores, |_, _| async {
                panic!("device is not completely paired")
            })
            .await
            .unwrap();
        assert!(f.stores.retirements().await.unwrap().is_empty());

        Fixture::pair(&mut device);
        store.save(&device).await.unwrap();
        let not_joined = Fixture::runtime(f.old, Arc::clone(&f.stores));
        not_joined
            .hub()
            .apply(crate::state::Change::live(DaemonEvent::ConnectionChanged(
                ConnectionState::LoggedOut {
                    message: "Synthetic unlink".into(),
                },
            )));
        not_joined.set_status(AccountStatus::Running);
        f.registry.remove(f.old);
        f.registry.insert(Arc::clone(&not_joined));
        f.registry
            .consolidate_relinks_with(&f.stores, |_, _| async {
                panic!("old tasks have not joined")
            })
            .await
            .unwrap();
        let records = f.stores.retirements().await.unwrap();
        assert_eq!(records.len(), 1);
        assert!(!records[0].complete);
        assert!(f.retains_history().await);
        assert_eq!(not_joined.lifecycle().disposition(), None);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            not_joined.lifecycle().retirement_stop_requested(),
        )
        .await
        .expect("a verified relink must stop its retained predecessor");

        let supervisor = AccountSupervisor::with_shutdown(
            Arc::clone(&f.registry),
            Arc::clone(&f.stores),
            4,
            RestartPolicy::production(),
            || std::future::ready(()),
        );
        supervisor.active_runs.send_modify(|active| {
            active.insert(f.old);
        });
        not_joined.lifecycle().mark_quiesced();
        not_joined.set_status(AccountStatus::Stopped);
        f.registry
            .consolidate_relinks_with(&f.stores, |_, _| async {
                panic!("quiescence alone does not authorize cleanup before the task is joined")
            })
            .await
            .unwrap();
        assert!(f.retains_history().await);
        supervisor.active_runs.send_modify(|active| {
            active.remove(&f.old);
        });
        f.registry
            .consolidate_relinks_with(&f.stores, |old, _| {
                let stores = Arc::clone(&f.stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    session_bridge::AccountExit::RemoveCompleted
                }
            })
            .await
            .unwrap();
        assert!(f.registry.get(f.old).is_none());
        assert!(f.stores.retirements().await.unwrap()[0].complete);
        assert!(f.stores.durable_pairing(f.new).await.unwrap().is_some());
        supervisor.join_all().await;
    }

    #[tokio::test]
    async fn changed_persisted_identity_cannot_commit_a_stale_decision() {
        let f = Fixture::new(
            "stale-proof",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        let snapshot = f.stores.accounts().await.unwrap();
        let old = snapshot.iter().find(|account| account.id == f.old).unwrap();
        let new = snapshot.iter().find(|account| account.id == f.new).unwrap();
        let store = f.stores.store(f.new).await.unwrap();
        let mut replacement = store.load().await.unwrap().unwrap();
        replacement.pn = Some("100002@s.whatsapp.net".parse().unwrap());
        replacement.lid = Some("200002@lid".parse().unwrap());
        store.save(&replacement).await.unwrap();
        assert!(!f.stores.begin_retirement(old, new).await.unwrap());
        assert!(f.stores.retirements().await.unwrap().is_empty());
        assert_eq!(
            f.stores.existing_pairing_successor(f.old).await.unwrap(),
            Some(f.new)
        );
        assert_eq!(f.stores.accounts().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn restart_after_row_purge_before_completion_is_idempotent() {
        let f = Fixture::new("purged", "100001:9@s.whatsapp.net", Some("200001:9@lid")).await;
        f.registry
            .consolidate_relinks_with(&f.stores, |old, _| {
                let stores = Arc::clone(&f.stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    // The process died before marking completion.
                    session_bridge::AccountExit::RemoveIncomplete
                }
            })
            .await
            .unwrap();
        assert!(!f.stores.retirements().await.unwrap()[0].complete);
        let restarted_stores = Arc::new(StoreRegistry::new(f.database.url()));
        let restarted = AccountRegistry::new();
        restarted
            .restore_retirements(&restarted_stores)
            .await
            .unwrap();
        restarted.insert(Fixture::connected(
            f.new,
            Arc::clone(&restarted_stores),
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        ));
        restarted
            .consolidate_relinks_with(&restarted_stores, |old, _| {
                let stores = Arc::clone(&restarted_stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    session_bridge::AccountExit::RemoveCompleted
                }
            })
            .await
            .unwrap();
        assert!(f.stores.retirements().await.unwrap()[0].complete);
        assert!(f.stores.durable_pairing(f.new).await.unwrap().is_some());
        assert_eq!(restarted.retirement_target(f.old), Some(f.new));
    }

    #[tokio::test]
    async fn successor_chains_survive_removing_the_intermediate_account() {
        let f = Fixture::new("chain", "100001:9@s.whatsapp.net", Some("200001:9@lid")).await;
        let final_id = f
            .relink_new("100001:13@s.whatsapp.net", "200001:13@lid")
            .await;
        for _ in 0..2 {
            f.registry
                .consolidate_relinks_with(&f.stores, |old, _| {
                    let stores = Arc::clone(&f.stores);
                    async move {
                        stores.remove_account(old).await.unwrap();
                        session_bridge::AccountExit::RemoveCompleted
                    }
                })
                .await
                .unwrap();
        }
        assert_eq!(
            f.stores
                .accounts()
                .await
                .unwrap()
                .iter()
                .map(|account| account.id)
                .collect::<Vec<_>>(),
            vec![final_id]
        );
        assert_eq!(f.registry.retirement_target(f.old), Some(final_id));
        assert_eq!(f.registry.retirement_target(f.new), Some(final_id));
        assert!(
            f.stores
                .retirements()
                .await
                .unwrap()
                .iter()
                .all(|record| record.complete)
        );
    }

    #[tokio::test]
    async fn concurrent_passes_cleanup_once_and_pin_successor_through_completion() {
        let f = Fixture::new(
            "concurrent",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let cleanup = |old, _hub| {
            let calls = &calls;
            let stores = Arc::clone(&f.stores);
            let successor = f.registry.get(f.new).unwrap();
            async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                assert_eq!(
                    successor
                        .lifecycle()
                        .set_disposition(AccountDisposition::Reset),
                    session_bridge::DispositionOutcome::Conflict
                );
                assert!(!successor.is_stopping());
                stores.remove_account(old).await.unwrap();
                session_bridge::AccountExit::RemoveCompleted
            }
        };
        let (first, second) = tokio::join!(
            f.registry.consolidate_relinks_with(&f.stores, cleanup),
            f.registry.consolidate_relinks_with(&f.stores, cleanup),
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(f.stores.durable_pairing(f.new).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn collapsing_a_successor_chain_keeps_an_earlier_different_accounts_history() {
        let f = Fixture::new(
            "different-parent",
            "100002:9@s.whatsapp.net",
            Some("200002:9@lid"),
        )
        .await;
        let final_id = f
            .relink_new("100002:13@s.whatsapp.net", "200002:13@lid")
            .await;
        for _ in 0..2 {
            f.registry
                .consolidate_relinks_with(&f.stores, |old, _| {
                    let stores = Arc::clone(&f.stores);
                    async move {
                        stores.remove_account(old).await.unwrap();
                        session_bridge::AccountExit::RemoveCompleted
                    }
                })
                .await
                .unwrap();
        }
        assert_eq!(
            f.stores
                .accounts()
                .await
                .unwrap()
                .iter()
                .map(|account| account.id)
                .collect::<Vec<_>>(),
            vec![f.old, final_id]
        );
        assert_eq!(f.registry.retirement_target(f.old), None);
        assert_eq!(f.registry.retirement_target(f.new), Some(final_id));
        assert!(f.retains_history().await);
    }

    #[tokio::test]
    async fn a_completed_redirect_cannot_select_a_replaced_whatsapp_identity() {
        let f = Fixture::new(
            "replaced-target",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        f.registry
            .consolidate_relinks_with(&f.stores, |old, _| {
                let stores = Arc::clone(&f.stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    session_bridge::AccountExit::RemoveCompleted
                }
            })
            .await
            .unwrap();
        assert_eq!(f.registry.retirement_target(f.old), Some(f.new));
        let store = f.stores.store(f.new).await.unwrap();
        let mut replacement = store.load().await.unwrap().unwrap();
        replacement.pn = Some("100002@s.whatsapp.net".parse().unwrap());
        replacement.lid = Some("200002@lid".parse().unwrap());
        store.save(&replacement).await.unwrap();
        f.registry
            .get(f.new)
            .unwrap()
            .hub()
            .set_account(AccountIdentity {
                name: None,
                jid: Some("100002@s.whatsapp.net".into()),
                lid: Some("200002@lid".into()),
            });
        assert_eq!(f.registry.retirement_target(f.old), None);
        f.registry.restore_retirements(&f.stores).await.unwrap();
        assert!(f.registry.has_retirement(f.old));
        assert!(f.stores.durable_pairing(f.new).await.unwrap().is_some());
        assert_eq!(f.stores.accounts().await.unwrap().len(), 1);
    }

    /// The refusal path follows the same identity proof as
    /// `retirement_target`. A successor still holding the frozen identity
    /// is reported, and the same successor slot reset and paired with a
    /// different account is not, even though the retirement record and
    /// the successor id are unchanged. Reporting it would send a window
    /// saved against the old account to a different person's account.
    #[tokio::test]
    async fn a_replaced_successor_identity_is_not_the_retirement_successor() {
        let f = Fixture::new(
            "absence-replaced-target",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        f.registry
            .consolidate_relinks_with(&f.stores, |old, _| {
                let stores = Arc::clone(&f.stores);
                async move {
                    stores.remove_account(old).await.unwrap();
                    session_bridge::AccountExit::RemoveCompleted
                }
            })
            .await
            .unwrap();
        f.registry.attach_stores(Arc::clone(&f.stores));

        let verified = f.registry.permanent_absence(f.old).await.unwrap();
        assert_eq!(verified.successor, Some(f.new));
        assert_eq!(verified.available, vec![f.new]);

        // A reset successor with no durable pairing yet is unknown, not
        // proven different. The whole answer is `None`, so the saved
        // choice survives until the pairing settles either way.
        f.stores.reset_account(f.new).await.unwrap();
        assert!(f.registry.permanent_absence(f.old).await.is_none());
        let mut device = Device::new();
        device.pn = Some("100001:9@s.whatsapp.net".parse().unwrap());
        device.lid = Some("200001:9@lid".parse().unwrap());
        Fixture::pair(&mut device);
        f.stores
            .store(f.new)
            .await
            .unwrap()
            .save(&device)
            .await
            .unwrap();
        let verified = f.registry.permanent_absence(f.old).await.unwrap();
        assert_eq!(verified.successor, Some(f.new));

        let store = f.stores.store(f.new).await.unwrap();
        let mut replacement = store.load().await.unwrap().unwrap();
        replacement.pn = Some("100002@s.whatsapp.net".parse().unwrap());
        replacement.lid = Some("200002@lid".parse().unwrap());
        store.save(&replacement).await.unwrap();
        f.registry
            .get(f.new)
            .unwrap()
            .hub()
            .set_account(AccountIdentity {
                name: None,
                jid: Some("100002@s.whatsapp.net".into()),
                lid: Some("200002@lid".into()),
            });

        assert_eq!(f.registry.retirement_target(f.old), None);
        let replaced = f.registry.permanent_absence(f.old).await.unwrap();
        assert_eq!(replaced.successor, None);
        assert_eq!(replaced.available, vec![f.new]);
    }

    #[tokio::test]
    async fn unreadable_or_incomplete_successors_keep_retirement_protections() {
        let f = Fixture::new(
            "protection-read-error",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        let accounts = f.stores.accounts().await.unwrap();
        assert!(
            f.stores
                .begin_retirement(&accounts[0], &accounts[1])
                .await
                .unwrap()
        );
        f.registry.restore_retirements(&f.stores).await.unwrap();
        let result = f
            .registry
            .restore_retirements_with(&f.stores, |_| async {
                anyhow::bail!("synthetic storage read failure")
            })
            .await;
        assert!(result.is_err());
        assert!(f.registry.has_retirement(f.old));
        assert_eq!(f.registry.retirement_target(f.old), Some(f.new));
        assert!(f.registry.get(f.new).unwrap().lifecycle().pin().is_some());
        f.registry
            .restore_retirements_with(&f.stores, |_| async { Ok(None) })
            .await
            .unwrap();
        assert!(f.registry.has_retirement(f.old));
        assert_eq!(f.registry.retirement_target(f.old), None);
        assert!(
            f.registry
                .retirement_pending
                .read()
                .unwrap()
                .contains(&f.new)
        );
        assert_eq!(
            f.registry
                .get(f.new)
                .unwrap()
                .lifecycle()
                .set_disposition(AccountDisposition::Remove),
            session_bridge::DispositionOutcome::Conflict
        );
    }

    #[tokio::test]
    async fn open_native_consumers_receive_a_redirect_and_wire_consumers_close_without_rebinding() {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        let f = Fixture::new(
            "open-consumers",
            "100001:9@s.whatsapp.net",
            Some("200001:9@lid"),
        )
        .await;
        let old = f.registry.remove(f.old).unwrap();
        let (commands, _idle_commands) = mpsc::channel(1);
        let offline = Arc::new(AccountRuntime::new_with_registry(
            f.old,
            old.hub(),
            old.plugins(),
            commands,
            Arc::clone(&f.stores),
        ));
        offline.set_status(AccountStatus::Error);
        offline.lifecycle().mark_quiesced();
        f.registry.insert(offline);
        let (mut native, native_server) = tokio::io::duplex(64 * 1024);
        let native_task = tokio::spawn(crate::server::serve_client_with_registry(
            Box::new(native_server),
            Arc::clone(&f.registry),
        ));
        let hello = oxidezap_ipc::Request::bare(oxidezap_ipc::ClientRequest::Hello {
            protocol: oxidezap_ipc::PROTOCOL_VERSION,
            scope: oxidezap_ipc::ClientScope::Account { account: f.old },
            session_events: false,
            owns_window: false,
            call_video: false,
        });
        native
            .write_all(format!("{}\n", serde_json::to_string(&hello).unwrap()).as_bytes())
            .await
            .unwrap();
        let mut native = BufReader::new(native);
        let mut line = String::new();
        native.read_line(&mut line).await.unwrap();
        assert!(matches!(
            serde_json::from_str::<oxidezap_ipc::DaemonMessage>(&line).unwrap(),
            oxidezap_ipc::DaemonMessage::Hello { .. }
        ));

        let (mut wire, wire_server) = tokio::io::duplex(64 * 1024);
        let wire_task = tokio::spawn(crate::server::serve_client_with_registry(
            Box::new(wire_server),
            Arc::clone(&f.registry),
        ));
        let hello = oxidezap_wire::envelope::RequestEnvelope {
            id: 1,
            request: oxidezap_wire::request::ClientRequest::Hello {
                protocol: oxidezap_wire::envelope::CURRENT_PROTOCOL_VERSION,
                client_name: "synthetic".into(),
                local_account: Some(f.old.get()),
                account_selection: true,
                read_only: true,
                session_events: false,
            },
        };
        wire.write_all(format!("{}\n", serde_json::to_string(&hello).unwrap()).as_bytes())
            .await
            .unwrap();
        let mut wire = BufReader::new(wire);
        line.clear();
        wire.read_line(&mut line).await.unwrap();
        let selected: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(selected["data"]["local_account"], f.old.get());

        let snapshot = f.stores.accounts().await.unwrap();
        assert!(
            f.stores
                .begin_retirement(&snapshot[0], &snapshot[1])
                .await
                .unwrap()
        );
        f.registry.restore_retirements(&f.stores).await.unwrap();
        line.clear();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            native.read_line(&mut line),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            matches!(serde_json::from_str::<oxidezap_ipc::DaemonMessage>(&line).unwrap(),
            oxidezap_ipc::DaemonMessage::AccountRetired { account, successor } if account == f.old && successor == f.new)
        );
        line.clear();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), wire.read_line(&mut line))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        assert!(f.registry.get(f.new).is_some());
        native_task.await.unwrap().unwrap();
        wire_task.await.unwrap().unwrap();
    }
}
