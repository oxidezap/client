//! Carrying one client command out.
//!
//! Everything between taking an [`Action`] off the channel and the answer the
//! asking connection gets: what may run at all, what runs here, what is handed
//! to a task of its own, and how many of those may be in flight at once.

use std::sync::Arc;

use oxidezap_core::CallOutcome;
use oxidezap_ipc::{
    CallAction, ChatSummary, DaemonEvent, DaemonMessage, PageCursor, ProtocolError, RequestId,
};
use oxidezap_session::{ReadBoundary, WhatsAppClient};
use tokio::sync::OwnedSemaphorePermit;
use wacore_binary::jid::observe_str;

use super::externalize::{externalize_messages, externalize_shared_media};
use super::read_tracker::{ReadRecord, ReadTracker};
use super::translate::chat_updated;
use super::wire_events::{chat_message_to_dto, chat_to_dto};
use super::{Action, Bridge, CommandOutcome, Outbox, SessionCommand};
use crate::state::Change;
use oxidezap_wire::dto::{
    ChannelDto, ChatDto, ContactDto, GroupDto, GroupJoinRequestDto,
    GroupParticipantAction as WireParticipantAction, GroupParticipantDto, MessageDto, PollDto,
    PollOptionDto, PresenceState,
};
use oxidezap_wire::envelope::ResponseEnvelope;
use oxidezap_wire::error::ApiError;
use oxidezap_wire::request::ClientRequest as WireRequest;
use oxidezap_wire::response::DaemonResponse;

/// How many commands may still be working inside the session at once.
///
/// The command channel bounds admission to this loop, not the network work it
/// starts: every session call spawns and returns, so without this a client
/// that reads its acknowledgements as fast as it sends could keep queueing
/// sends until the machine gave out. A permit is held until the work it paid
/// for finishes, and a command that cannot get one is refused rather than
/// queued — a front end told to retry is in a better position than one whose
/// request is sitting in a queue it cannot see.
pub(super) const MAX_IN_FLIGHT: usize = 64;

fn reaction_dto(r: oxidezap_session::ReactionView) -> oxidezap_wire::dto::ReactionDto {
    oxidezap_wire::dto::ReactionDto {
        target_author: r.target_author,
        sender_jid: r.sender_jid,
        sender_name: r.sender_name,
        is_contact: r.is_contact,
        emoji: r.emoji,
        timestamp_ms: r.timestamp_ms,
    }
}

// Only detached command replies share this task. The bridge still awaits
// session handles that own permits or participate in shutdown.
fn spawn_reply(future: impl Future<Output = ()> + oxidezap_platform::MaybeSend + 'static) {
    let reply: wacore::runtime::BoxFuture<'static, ()> = Box::pin(future);
    oxidezap_platform::spawn(reply);
}

impl Bridge {
    /// Act on one client command, and answer the connection that asked.
    ///
    /// Async because one action is finished when its answer is: recording a
    /// status view writes a row and nothing else, and a client told
    /// `Accepted` before that row exists could see it lost to the very
    /// teardown the answer outran. Everything else still hands work to the
    /// session and returns.
    pub(super) async fn execute(&mut self, client: &WhatsAppClient, command: SessionCommand) {
        let SessionCommand { action, reply } = command;
        let ended_pairing = self.hub.is_logged_out()
            && matches!(
                &action,
                Action::Wire {
                    request: WireRequest::RequestPairCode { .. },
                    ..
                } | Action::RequestPairCode { .. }
            );
        if ended_pairing || (action.needs_network() && !self.hub.connection().is_connected()) {
            if let Action::Call(CallAction::Start { placeholder_id, .. }) = &action {
                self.hub
                    .calls(|calls| calls.mark_unrecorded(placeholder_id));
                self.hub.republish_calls();
            }
            let _ = reply.send(CommandOutcome::NoSession(
                "WhatsApp is offline; only local data is available".into(),
            ));
            return;
        }
        // The store reads answer from tasks of their own; what comes back here
        // is everything else.
        let Some((action, reply)) = self.begin_slow(client, action, reply) else {
            return;
        };
        let outcome = self.act(client, action).await;
        // A refusal nobody is listening for is not worth logging: the client
        // hung up, which is its right.
        let _ = reply.send(outcome);
    }

    /// Start the actions whose work is a store round trip, and answer from a
    /// task of their own. Gives the command back when it is not one of them.
    ///
    /// Awaited in the run loop, one of these stops the loop for as long as
    /// SQLite takes: a signal is not observed while it runs, and the video
    /// channel — four frames deep, with this loop its only consumer —
    /// overflows into dropped frames and keyframe requests for the length of
    /// a local query. What the fold needs is shared rather than borrowed, so
    /// what the daemon learns from a page it serves is learned wherever the
    /// page lands.
    ///
    /// A page read takes a permit like every other slow action: the command
    /// channel has no bound of its own, and a front end that reads its
    /// acknowledgements would otherwise keep queueing SQLite reads, each
    /// holding its page and that page's externalized media until it answers.
    fn begin_slow(
        &mut self,
        client: &WhatsAppClient,
        action: Action,
        reply: tokio::sync::oneshot::Sender<CommandOutcome>,
    ) -> Option<(Action, tokio::sync::oneshot::Sender<CommandOutcome>)> {
        match action {
            Action::MarkVisibleRead { jid, messages } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.mark_visible_read(jid, messages));
                None
            }
            Action::MarkAudioPlayed(request) => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let hub = self.hub.clone();
                let lifecycle = self.lifecycle.clone();
                let task = client.mark_audio_played(request.jid, request.message_id, move || {
                    hub.connection().is_connected()
                        && !hub.is_logged_out()
                        && !lifecycle.is_stopping()
                });
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::Refused(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::CheckContact {
                id,
                phone,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.check_contact(phone);
                // Accepted now, answered later, like the status mutes beside
                // it: the answer waits on the server, and the connection that
                // asked is held in `handle_request` until this reply, so
                // waiting for it stopped that window's events and later
                // requests.
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(checked)) => Ok(DaemonMessage::ContactCheck {
                            id,
                            phone: checked.phone,
                            is_registered: checked.is_registered,
                            jid: checked.jid,
                        }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::RequestPairCode {
                id,
                phone,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.request_pair_code(phone);
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(pair)) => {
                            let now_ms = oxidezap_core::time::now_utc().timestamp_millis();
                            let timeout_secs =
                                pair.expires_at_ms.saturating_sub(now_ms).max(0) as u64 / 1000;
                            Ok(DaemonMessage::PairCode {
                                id,
                                code: pair.code,
                                timeout_secs: timeout_secs.max(1),
                            })
                        }
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::StatusMutes { id, answer_to } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.status_mutes();
                // Accepted now, answered later: the first answer waits on a
                // snapshot from the server, and the connection that asked is
                // held in `handle_request` until this reply, so waiting for
                // the snapshot stopped its events and later requests.
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(jids)) => Ok(DaemonMessage::StatusMutes { id, jids }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::GetStatusPrivacy { id, answer_to } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.get_status_privacy();
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(privacy)) => Ok(DaemonMessage::StatusPrivacy { id, privacy }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::SetStatusPrivacy { mode, user_jids } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.set_status_privacy(mode, user_jids));
                None
            }
            Action::ListSavedStickerPacks { id, answer_to } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.saved_sticker_packs();
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(packs)) => Ok(DaemonMessage::SavedStickerPacks { id, packs }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::LoadSavedStickerPack {
                id,
                hash,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let media = crate::media::AccountMedia::new(self.hub.account_id());
                let epoch = media.epoch();
                let task = client.saved_sticker_pack(hash);
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(bytes)) => {
                            let cached = oxidezap_session::unblock(move || {
                                let key = crate::media::download_key(&hash).expect("SHA-256");
                                media.put_owned_since(epoch, &key, bytes)
                            })
                            .await;
                            match cached {
                                Ok(Ok(key)) if media.claim(&key) => {
                                    Ok(DaemonMessage::Downloaded { id, key })
                                }
                                _ => Err(ProtocolError::Refused {
                                    detail: "could not cache the sticker pack".into(),
                                }),
                            }
                        }
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::SaveStickerPack { pack, upload } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let media = crate::media::AccountMedia::new(self.hub.account_id());
                run_command_ack(
                    reply,
                    permit,
                    client.save_sticker_pack(*pack, move || media.take_staged(&upload)),
                );
                None
            }
            Action::SendStickerBytes { chat_jid, upload } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let media = crate::media::AccountMedia::new(self.hub.account_id());
                run_command_ack(
                    reply,
                    permit,
                    client.send_sticker_bytes(chat_jid, move || media.take_staged(&upload)),
                );
                None
            }
            Action::SyncedStickers {
                id,
                favorites,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.sticker_library(favorites);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(items)) => Ok(DaemonMessage::SyncedStickers { id, items }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::ReuseComposerMedia {
                id,
                media,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.send_composer_media(*media);
                spawn_reply(async move {
                    let result = mutation_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::ForwardMessages {
                id,
                source,
                message_ids,
                target,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.forward_messages(source, message_ids, target);
                spawn_reply(async move {
                    let result = forward_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::PublishStatus {
                id,
                text,
                recipients,
                background_argb,
                font,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.send_status(text, recipients, background_argb, font);
                spawn_reply(async move {
                    let result = mutation_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::ReshareStatus {
                id,
                origin_jid,
                status_id,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.reshare_status(origin_jid, status_id);
                spawn_reply(async move {
                    let result = mutation_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::GetMessageReceipts {
                id,
                chat_jid,
                message_id,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.message_receipts(chat_jid, message_id);
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(view)) => Ok(DaemonMessage::MessageReceipts {
                            id,
                            receipts: view
                                .receipts
                                .into_iter()
                                .map(|r| oxidezap_wire::dto::MessageReceiptDto {
                                    user_jid: r.user_jid,
                                    name: r.name,
                                    status: r.status,
                                    timestamp_ms: r.timestamp_ms,
                                })
                                .collect(),
                            reactions: view.reactions.into_iter().map(reaction_dto).collect(),
                        }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::PublishStatusMedia {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let oxidezap_ipc::PublishStatusMedia {
                    upload,
                    kind,
                    mime_type,
                    file_name,
                    caption,
                    recipients,
                } = request;
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                // Taken, not read: nothing else will ever remove what the
                // client staged. See `Action::SendMedia`.
                let task = client.send_status_media(
                    move || account_media.take_staged(&upload),
                    kind,
                    mime_type,
                    file_name,
                    caption,
                    recipients,
                );
                spawn_reply(async move {
                    let result = mutation_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::EditMessage {
                id,
                request,
                answer_to,
            } => {
                let connection = self.hub.connection();
                if !connection.is_connected() {
                    answer_now(
                        &answer_to,
                        answered(
                            id,
                            Err(ProtocolError::NoSession {
                                detail: format!("not connected: {connection:?}"),
                            }),
                        ),
                    );
                    let _ = reply.send(CommandOutcome::Accepted);
                    return None;
                }
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.edit_message(request.jid, request.message_id, request.new_text);
                spawn_reply(async move {
                    let result = mutation_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::RevokeMessage {
                id,
                request,
                answer_to,
            } => {
                let connection = self.hub.connection();
                if !connection.is_connected() {
                    answer_now(
                        &answer_to,
                        answered(
                            id,
                            Err(ProtocolError::NoSession {
                                detail: format!("not connected: {connection:?}"),
                            }),
                        ),
                    );
                    let _ = reply.send(CommandOutcome::Accepted);
                    return None;
                }
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task =
                    client.revoke_message(request.jid, request.message_id, request.for_everyone);
                spawn_reply(async move {
                    let result = mutation_answer(id, task.await);
                    answer_now(&answer_to, answered(id, result));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::ScheduleMessage {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.schedule_message(request.jid, request.text, request.send_at_secs);
                // Accepted now, answered later: the connection that asked
                // is held in `handle_request` until this reply, and the
                // correlated answer below is the one the picker waits on.
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok((msg_id, reveal_key_id, _scheduled_at, acknowledgement))) => {
                            // Only an accepted schedule is a success; the
                            // ids ride in the refusal because an
                            // indeterminate publish may still deliver, and
                            // its reveal key is the cancel handle.
                            match scheduled_ack_protocol_error(
                                &acknowledgement,
                                &format!("scheduled message {msg_id} (reveal key {reveal_key_id})"),
                            ) {
                                Some(error) => Err(error),
                                None => Ok(DaemonMessage::Accepted { id: Some(id) }),
                            }
                        }
                        Ok(Err(oxidezap_session::ScheduleFailure::Refused(detail))) => {
                            Err(ProtocolError::Refused { detail })
                        }
                        Ok(Err(oxidezap_session::ScheduleFailure::Unknown(detail))) => {
                            Err(ProtocolError::Failed {
                                detail,
                                retryable: false,
                            })
                        }
                        // Not NoSession: the publish may already have
                        // reached WhatsApp, so the outcome is unknown and
                        // asking again could schedule a second copy.
                        Err(error) => Err(ProtocolError::Failed {
                            detail: format!(
                                "session stopped before the schedule finished: {error}; \
                                 it may still take effect"
                            ),
                            retryable: false,
                        }),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::UnscheduleMessage {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.unschedule_message(
                    request.jid,
                    request.message_id,
                    request.reveal_key_id,
                );
                let _ = reply.send(CommandOutcome::Accepted);
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok((sent_id, acknowledgement))) => {
                            match scheduled_ack_protocol_error(
                                &acknowledgement,
                                &format!("unschedule {sent_id}"),
                            ) {
                                Some(error) => Err(error),
                                None => Ok(DaemonMessage::Accepted { id: Some(id) }),
                            }
                        }
                        Ok(Err(detail)) => Err(ProtocolError::Refused { detail }),
                        Err(error) => Err(ProtocolError::NoSession {
                            detail: format!(
                                "session stopped before the unschedule finished: {error}"
                            ),
                        }),
                    };
                    answer_now(&answer_to, answered(id, result));
                    drop(permit);
                });
                None
            }
            Action::MarkStatusWatched(oxidezap_ipc::MarkStatusWatched { message_ids }) => {
                // The other actions are finished when the session has taken
                // them and what the network makes of them arrives later; this
                // one *is* the write, there is no retry, and the answer is the
                // only thing that can tell a window its ring is coming back.
                let written = client.mark_status_watched(message_ids);
                spawn_reply(async move {
                    let outcome = match written.await {
                        Ok(true) => CommandOutcome::Accepted,
                        Ok(false) => CommandOutcome::Refused(
                            "the status view could not be recorded".to_string(),
                        ),
                        Err(e) => CommandOutcome::Refused(format!(
                            "the status view could not be recorded: {e}"
                        )),
                    };
                    let _ = reply.send(outcome);
                });
                None
            }
            Action::LoadMessages {
                id,
                request: oxidezap_ipc::LoadMessages { jid, before, limit },
                answer_to,
            } => {
                // Before the call, not after it: `load_messages` spawns the
                // query as it returns, so taking the permit afterwards refused
                // the request and ran it anyway.
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let page = client.load_messages(
                    jid.clone(),
                    before.map(|cursor| cursor.as_str().to_string()),
                    limit.map_or(WhatsAppClient::MESSAGE_PAGE, i64::from),
                );
                let reads = Arc::clone(&self.reads);
                // The cache epoch as it is *now*, not as it will be when the
                // page lands. A `ForgetSession` in between retires this one,
                // and `put_since` then refuses the write rather than putting
                // the departed account's thumbnails back into a directory the
                // wipe has already emptied. This account's own epoch.
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                let epoch = account_media.epoch();
                // Which account asked. A page of the old one's history
                // landing after it left would be folded into a tracker that
                // had just forgotten it, and the next account would carry the
                // previous one's boundaries. See [`StateHub::forget_account`].
                let asked_as = self.hub.account_generation();
                let hub = Arc::clone(&self.hub);
                spawn_reply(async move {
                    let answer = match page.await {
                        Ok(Ok(mut page)) => {
                            // The bytes travel the way they do everywhere
                            // else: written to the media directory, named by
                            // a key.
                            externalize_messages(&account_media, epoch, &mut page.items);
                            // What this side served, it now knows. A read is
                            // bounded by the messages the daemon has observed,
                            // and the page a front end asked for is the
                            // history it is about to read: without this, a
                            // window naming a message from a page nobody told
                            // the daemon about is refused, and the badge comes
                            // back on the next hydration.
                            //
                            // Asked with the tracker's own lock held, which
                            // is what makes the answer good enough: a logout
                            // clears the tracker *after* it bumps the
                            // generation, so either this reads the bump and
                            // folds nothing, or it folds and the clear that
                            // follows takes it.
                            {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                if hub.account_generation() == asked_as {
                                    for message in &page.items {
                                        reads.observe_message(&jid, message);
                                    }
                                }
                            }
                            Ok(DaemonMessage::Messages {
                                id,
                                jid,
                                messages: page.items,
                                next: page.next.map(PageCursor::new),
                            })
                        }
                        // The store read failed, which is not the client's
                        // frame and not something it could ask differently:
                        // a page it asks for again is a query that could well
                        // answer. See `finish_download`.
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before the page arrived".to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::LoadChats {
                id,
                request:
                    oxidezap_ipc::LoadChats {
                        after,
                        limit,
                        archived,
                    },
                answer_to,
            } => {
                // As above: the permit is what decides whether the query
                // runs, so it is taken before the call that starts one.
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let page = client.load_chats(
                    after.map(|cursor| cursor.as_str().to_string()),
                    limit.map_or(WhatsAppClient::CHAT_PAGE, i64::from),
                    archived,
                );
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                // As above: taken now, so a wipe between the ask and the
                // answer refuses the write rather than repopulating the cache.
                let account_media = crate::media::AccountMedia::new(hub.account_id());
                let epoch = account_media.epoch();
                // As above: a page of the departed account's chats must not
                // be put back into a hub that has just been emptied of it.
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let answer = match page.await {
                        Ok(Ok(mut page)) => {
                            // The same rule. A chat past the attach window is
                            // in no snapshot, and a read for one is refused
                            // with "no such chat" until this side has been
                            // told it exists. Its rows are learned as well as
                            // its summary: a window opening such a chat names
                            // the message it can see, and a read naming a
                            // message this side has never observed is refused
                            // for having no boundary — a badge that clears
                            // locally, sends no receipt and comes straight
                            // back on the next hydration.
                            for chat in &mut page.items {
                                externalize_messages(&account_media, epoch, &mut chat.messages);
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                for message in &chat.messages {
                                    reads.observe_message(&chat.jid, message);
                                }
                                // The hub is the active-list snapshot handed
                                // to newly attached windows. An explicit
                                // include-archived page belongs only to the
                                // requesting window; publishing its archived
                                // rows here would resurrect them as ordinary
                                // placeholder chats on the next attach.
                                if chat.archived {
                                    hub.apply_for(
                                        asked_as,
                                        Change::from_store(DaemonEvent::ChatRemoved {
                                            jid: chat.jid.clone(),
                                        }),
                                    );
                                    // An archived row has no active read
                                    // boundary, even if this generation's
                                    // removal was accepted by the hub.
                                    reads.forget(&chat.jid);
                                    continue;
                                }
                                // Asked and written under one lock, so a
                                // logout cannot land between the question and
                                // the answer. What it refuses is folded back
                                // out of the tracker: an entry for a departed
                                // account's chat is a boundary the next one
                                // would inherit.
                                let summary = chat_updated(chat, &mut reads);
                                if !hub.apply_for(asked_as, summary) {
                                    reads.forget(&chat.jid);
                                }
                            }
                            Ok(DaemonMessage::Chats {
                                id,
                                chats: page.items,
                                next: page.next.map(PageCursor::new),
                            })
                        }
                        // The store read failed, which is not the client's
                        // frame and not something it could ask differently:
                        // a page it asks for again is a query that could well
                        // answer. See `finish_download`.
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before the page arrived".to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::GroupMembers {
                id,
                request: oxidezap_ipc::GroupMembers { jid },
                answer_to,
            } => {
                // A permit before the call, as above: `group_roster` spawns
                // its work as it returns, so one taken afterwards would
                // refuse the request and run it anyway.
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let roster = if self.hub.connection().is_connected() {
                    client.group_roster(jid)
                } else {
                    client.cached_group_roster(jid)
                };
                spawn_reply(async move {
                    let answer = match roster.await {
                        Ok(Ok(roster)) => Ok(DaemonMessage::GroupMembers { id, roster }),
                        // Not the client's frame: the address it named is a
                        // group it is in, and what failed is a query behind
                        // it. A group whose list has to be fetched is one
                        // whose fetch can well answer next time.
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before the members arrived".to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::Wire {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                self.begin_slow_wire(client, id, request, answer_to, reply, permit);
                None
            }
            Action::DiscoverChannels {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.discover_channels(
                    request.query,
                    request.view,
                    request.country_code,
                    Some(request.limit),
                );
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(views)) => {
                            let channels = views
                                .into_iter()
                                .map(oxidezap_session::channel_view_to_chat)
                                .collect();
                            Ok(DaemonMessage::Channels(Box::new(
                                oxidezap_ipc::ChannelListResult { id, channels },
                            )))
                        }
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before channel discovery finished"
                                .to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::GetChannelByInvite {
                id,
                invite_code,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.get_channel_by_invite(invite_code);
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(view)) => Ok(DaemonMessage::Channel {
                            id,
                            channel: Box::new(oxidezap_session::channel_view_to_chat(view)),
                        }),
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::CreateChannel {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let picture = request
                    .picture
                    .as_deref()
                    .and_then(oxidezap_core::base64::decode);
                let task = client.create_channel(request.name, request.description, picture);
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(view)) => {
                            let existing = hub.chat(&view.jid);
                            let change = {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                channel_metadata_change(existing, &view, &mut reads)
                            };
                            hub.apply_for(asked_as, change);
                            let chat = oxidezap_session::channel_view_to_chat(view);
                            Ok(DaemonMessage::Channel {
                                id,
                                channel: Box::new(chat),
                            })
                        }
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::UpdateChannel {
                id,
                jid,
                name,
                description,
                reaction_codes,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.update_channel(jid, name, description, reaction_codes);
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(view)) => {
                            let existing = hub.chat(&view.jid);
                            let change = {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                channel_metadata_change(existing, &view, &mut reads)
                            };
                            hub.apply_for(asked_as, change);
                            let chat = oxidezap_session::channel_view_to_chat(view);
                            Ok(DaemonMessage::Channel {
                                id,
                                channel: Box::new(chat),
                            })
                        }
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::InviteChannelAdmin {
                channel_jid,
                user_jid,
                caption,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.invite_channel_admin(channel_jid, user_jid, caption);
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(_)) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::RevokeChannelAdminInvite {
                channel_jid,
                user_jid,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.revoke_channel_admin_invite(channel_jid, user_jid);
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::GetChannelAdminInfo {
                id,
                channel_jid,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.get_channel_admin_info(channel_jid.clone());
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok((admin_count, admin_profiles_enabled, admins, pending_invites))) => {
                            Ok(DaemonMessage::ChannelAdminInfo {
                                id,
                                channel_jid,
                                admin_count,
                                admin_profiles_enabled,
                                admins,
                                pending_invites,
                            })
                        }
                        other => mutation_answer(id, other),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::DeleteChannel { jid } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.delete_channel(jid.clone());
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => {
                            if hub.apply_for(
                                asked_as,
                                Change::live(DaemonEvent::ChatRemoved { jid: jid.clone() }),
                            ) {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                reads.forget(&jid);
                            }
                            CommandOutcome::Accepted
                        }
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::JoinChannel { jid } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.join_channel(jid);
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(view)) => {
                            let existing = hub.chat(&view.jid);
                            let change = {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                channel_metadata_change(existing, &view, &mut reads)
                            };
                            hub.apply_for(asked_as, change);
                            CommandOutcome::Accepted
                        }
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::LeaveChannel { jid } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.leave_channel(jid.clone());
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => {
                            if hub.apply_for(
                                asked_as,
                                Change::live(DaemonEvent::ChatRemoved { jid: jid.clone() }),
                            ) {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                reads.forget(&jid);
                            }
                            CommandOutcome::Accepted
                        }
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::SetChannelMute { jid, muted } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.set_channel_mute(jid.clone(), muted);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => {
                            if let Some(mut summary) = hub.chat(&jid) {
                                summary.muted_until_ms = muted.then_some(i64::MAX);
                                hub.apply_for(
                                    asked_as,
                                    Change::live(DaemonEvent::ChatUpdated(summary)),
                                );
                            }
                            CommandOutcome::Accepted
                        }
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::LoadChannelMessages {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let clamped = request.count.clamp(1, 50) as usize;
                let channel_jid = request.channel_jid.clone();
                let meta_jid = channel_jid.clone();
                let meta_task = client.get_channel(meta_jid.clone());
                let meta_hub = Arc::clone(&self.hub);
                let asked_as = meta_hub.account_generation();
                spawn_reply(async move {
                    if let Ok(Ok(view)) = meta_task.await
                        && let Some(mut summary) = meta_hub.chat(&meta_jid)
                        && merge_channel_metadata(&mut summary, &view)
                    {
                        meta_hub
                            .apply_for(asked_as, Change::live(DaemonEvent::ChatUpdated(summary)));
                    }
                });
                let task = client.fetch_channel_messages(
                    request.channel_jid,
                    request.count,
                    request.before_server_id,
                );
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                let epoch = account_media.epoch();
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(mut messages)) => {
                            externalize_messages(&account_media, epoch, &mut messages);
                            let oldest_server_id =
                                messages.iter().filter_map(|m| m.channel_server_id).min();
                            let has_more = messages.len() >= clamped;
                            Ok(DaemonMessage::ChannelMessages(Box::new(
                                oxidezap_ipc::ChannelMessagesResult {
                                    id,
                                    channel_jid,
                                    messages,
                                    oldest_server_id,
                                    has_more,
                                },
                            )))
                        }
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before channel messages arrived"
                                .to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::PinChat { jid, pin } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.pin_chat(jid, pin));
                None
            }
            Action::MuteChat { jid, duration_secs } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.mute_chat(jid, duration_secs));
                None
            }
            Action::ArchiveChat { jid, archive } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.archive_chat(jid, archive));
                None
            }
            Action::MarkUnread { jid } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.mark_chat_unread(jid));
                None
            }
            Action::PinMessage(request) => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(
                    reply,
                    permit,
                    client.pin_message(request.chat_jid, request.message_id, request.duration),
                );
                None
            }
            Action::UnpinMessage(request) => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(
                    reply,
                    permit,
                    client.unpin_message(request.chat_jid, request.message_id),
                );
                None
            }
            Action::StarMessage(request) => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(
                    reply,
                    permit,
                    client.star_message(request.chat_jid, request.message_id, request.starred),
                );
                None
            }
            Action::LoadPinnedMessages {
                id,
                chat_jid,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.get_pinned_messages(chat_jid.clone());
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(pins)) => Ok(DaemonMessage::PinnedMessages(Box::new(
                            oxidezap_ipc::PinnedMessagesResult { id, chat_jid, pins },
                        ))),
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before pinned messages arrived"
                                .to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::LoadStarredMessages {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.get_starred_messages(
                    request.chat_jid,
                    request.before.map(|cursor| cursor.as_str().to_owned()),
                    request.limit,
                );
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                let epoch = account_media.epoch();
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(page)) => {
                            let next = page.next.map(PageCursor::new);
                            let (jids, mut messages): (Vec<_>, Vec<_>) =
                                page.items.into_iter().unzip();
                            externalize_messages(&account_media, epoch, &mut messages);
                            let starred = jids
                                .into_iter()
                                .zip(messages)
                                .map(|(chat_jid, message)| oxidezap_ipc::StarredMessage {
                                    chat_jid,
                                    message,
                                })
                                .collect();
                            Ok(DaemonMessage::StarredMessages(Box::new(
                                oxidezap_ipc::StarredMessagesResult {
                                    id,
                                    messages: starred,
                                    next,
                                },
                            )))
                        }
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before starred messages arrived"
                                .to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::LoadSharedMedia {
                id,
                request,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let chat_jid = request.chat_jid.clone();
                let tab = request.tab;
                let task = if request.all_chats {
                    client.get_all_shared_media(
                        request.tab,
                        request.before_ms,
                        request.before_seq,
                        request.limit,
                    )
                } else {
                    client.get_shared_media(
                        request.chat_jid,
                        request.tab,
                        request.before_ms,
                        request.before_id,
                        request.before_seq,
                        request.limit,
                    )
                };
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                let epoch = account_media.epoch();
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok((mut items, has_more))) => {
                            externalize_shared_media(&account_media, epoch, &mut items);
                            Ok(DaemonMessage::SharedMedia(Box::new(
                                oxidezap_ipc::SharedMediaResult {
                                    id,
                                    chat_jid,
                                    tab,
                                    items,
                                    has_more,
                                },
                            )))
                        }
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before shared media arrived".to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::LoadChatInfo {
                id,
                chat_jid,
                answer_to,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.get_chat_info(chat_jid);
                spawn_reply(async move {
                    let answer = match task.await {
                        Ok(Ok(info)) => Ok(DaemonMessage::ChatInfo {
                            id,
                            info: Box::new(info),
                        }),
                        Ok(Err(detail)) => Err(ProtocolError::Failed {
                            detail,
                            retryable: true,
                        }),
                        Err(_) => Err(ProtocolError::NoSession {
                            detail: "the session stopped before chat info arrived".to_string(),
                        }),
                    };
                    answer_now(&answer_to, answered(id, answer));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
                None
            }
            Action::LeaveGroup { chat_jid } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.leave_group(chat_jid.clone());
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => {
                            if hub.apply_for(
                                asked_as,
                                Change::live(DaemonEvent::ChatRemoved {
                                    jid: chat_jid.clone(),
                                }),
                            ) {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                reads.forget(&chat_jid);
                            }
                            CommandOutcome::Accepted
                        }
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::CreateCommunity { name, description } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.create_community(name, description);
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(_jid)) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::ClearChat {
                chat_jid,
                delete_starred,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(reply, permit, client.clear_chat(chat_jid, delete_starred));
                None
            }
            Action::DeleteChat { chat_jid } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                // Recorded before the session is asked: the delete is
                // ranged at the newest stored message, so a message
                // arriving while it is in flight survives it in the
                // store, and the acknowledgement alone must not take
                // that surviving chat out of the hub or forget its read
                // state. The hub decides on the answer, against
                // everything the chat did in between.
                let flight = self.hub.begin_delete_chat(&chat_jid);
                let task = client.delete_chat(chat_jid.clone());
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(())) => {
                            if hub.finish_delete_chat(&chat_jid, flight, asked_as) {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                reads.forget(&chat_jid);
                            }
                            CommandOutcome::Accepted
                        }
                        Ok(Err(error)) => {
                            hub.abandon_delete_chat(&chat_jid, flight);
                            CommandOutcome::Refused(error)
                        }
                        Err(error) => {
                            hub.abandon_delete_chat(&chat_jid, flight);
                            CommandOutcome::NoSession(error.to_string())
                        }
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::SendStickerReaction {
                chat_jid,
                message_id,
                payload,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let media = crate::media::AccountMedia::new(self.hub.account_id());
                let task =
                    client.send_sticker_reaction_with(
                        chat_jid,
                        message_id,
                        move || match payload {
                            oxidezap_ipc::StickerReactionPayload::Staged { upload } => media
                                .take_staged(&upload)
                                .ok_or_else(|| "no sticker data staged for this account".into()),
                            oxidezap_ipc::StickerReactionPayload::Inline { webp_base64 } => {
                                oxidezap_core::base64::decode(&webp_base64)
                                    .ok_or_else(|| "sticker reaction payload is not base64".into())
                            }
                        },
                    );
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(_)) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::RespondEvent {
                chat_jid,
                event_id,
                response,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let kind = match response {
                    oxidezap_core::EventRsvpStatus::Going => "going",
                    oxidezap_core::EventRsvpStatus::NotGoing => "not-going",
                    oxidezap_core::EventRsvpStatus::Maybe => "maybe",
                    oxidezap_core::EventRsvpStatus::Unknown => {
                        let _ =
                            reply.send(CommandOutcome::Refused("unknown event response".into()));
                        return None;
                    }
                };
                let task = client.respond_event(chat_jid, event_id, kind.into(), None);
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(_)) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::BusinessReply {
                chat_jid,
                message_id,
                response,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.send_business_reply(chat_jid, message_id, response);
                run_command_ack(reply, permit, async move {
                    task.await.map(|result| result.map(|_| ()))
                });
                None
            }
            Action::CreateChatList { name, color } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                let task = client.create_chat_list(name, color);
                spawn_reply(async move {
                    let outcome = match task.await {
                        Ok(Ok(_)) => CommandOutcome::Accepted,
                        Ok(Err(error)) => CommandOutcome::Refused(error),
                        Err(error) => CommandOutcome::NoSession(error.to_string()),
                    };
                    let _ = reply.send(outcome);
                    drop(permit);
                });
                None
            }
            Action::SetChatListMember {
                label_id,
                chat_jid,
                member,
            } => {
                let Some(permit) = self.permit() else {
                    let _ = reply.send(too_busy());
                    return None;
                };
                run_command_ack(
                    reply,
                    permit,
                    client.set_chat_list_member(label_id, chat_jid, member),
                );
                None
            }
            action => Some((action, reply)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_slow_wire(
        &mut self,
        client: &WhatsAppClient,
        id: u64,
        request: oxidezap_wire::request::ClientRequest,
        answer_to: Outbox,
        reply: tokio::sync::oneshot::Sender<CommandOutcome>,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) {
        match request {
            WireRequest::ListMessages {
                chat_jid,
                limit,
                before,
                after,
            } => {
                // One cursor or the other, never both: `after` walks forward
                // from a row the caller holds, `before` walks back from the
                // newest. A request carrying both is answered as the forward
                // page, because that is the one whose position the caller
                // cannot infer.
                let page = match after {
                    Some(after) => {
                        client.load_messages_after(chat_jid.clone(), after, limit as i64)
                    }
                    None => client.load_messages(chat_jid.clone(), before, limit as i64),
                };
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match page.await {
                        Ok(Ok(page)) => {
                            let messages: Vec<MessageDto> = page
                                .items
                                .into_iter()
                                .map(|m| chat_message_to_dto(&chat_jid, m))
                                .collect();
                            let next_cursor =
                                page.next.map(oxidezap_wire::envelope::PageCursor::new);
                            Ok(DaemonResponse::Messages {
                                messages,
                                next_cursor,
                            })
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::GetMessage {
                chat_jid,
                message_id,
            } => {
                let task = client.get_message(chat_jid.clone(), message_id);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(Some(msg))) => Ok(DaemonResponse::Message(Box::new(
                            chat_message_to_dto(&chat_jid, msg),
                        ))),
                        Ok(Ok(None)) => Err(ApiError::not_found("message not found")),
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::GetMessageContext {
                chat_jid,
                message_id,
                limit,
            } => {
                let task = client.get_message_context(chat_jid.clone(), message_id, limit);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(msgs)) => {
                            let messages: Vec<MessageDto> = msgs
                                .into_iter()
                                .map(|m| chat_message_to_dto(&chat_jid, m))
                                .collect();
                            Ok(DaemonResponse::Messages {
                                messages,
                                next_cursor: None,
                            })
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::SearchMessages {
                query,
                chat_jid,
                has_media,
                limit,
            } => {
                let task = client.search_messages(query, chat_jid.clone(), has_media, limit as i64);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(msgs)) => {
                            let messages: Vec<MessageDto> = msgs
                                .into_iter()
                                .map(|m| {
                                    let c_jid =
                                        chat_jid.as_deref().unwrap_or(&m.sender).to_string();
                                    chat_message_to_dto(&c_jid, m)
                                })
                                .collect();
                            Ok(DaemonResponse::Messages {
                                messages,
                                next_cursor: None,
                            })
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::ListContacts { query, limit } => {
                let task = client.list_contact_views(query, limit as i64);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(contacts)) => {
                            let contacts: Vec<ContactDto> =
                                contacts.into_iter().map(contact_to_dto).collect();
                            Ok(DaemonResponse::Contacts { contacts })
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::ListChats {
                limit,
                offset,
                query,
                archived,
            } => {
                let task = client.load_chats(offset, limit as i64, archived);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(page)) => {
                            let chats: Vec<ChatDto> = page
                                .items
                                .into_iter()
                                .filter(|chat| {
                                    !chat.jid.ends_with("@newsletter")
                                        && chat.jid != oxidezap_core::STATUS_BROADCAST_JID
                                })
                                .filter(|chat| match &query {
                                    None => true,
                                    Some(q) => {
                                        chat.jid.contains(q.as_str())
                                            || chat.name.to_lowercase().contains(&q.to_lowercase())
                                    }
                                })
                                .map(chat_to_dto)
                                .collect();
                            let next_cursor =
                                page.next.map(oxidezap_wire::envelope::PageCursor::new);
                            Ok(DaemonResponse::Chats { chats, next_cursor })
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::GetChat { jid } => {
                let task = client.get_chat(jid);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(Some(chat))) => Ok(DaemonResponse::Chat(chat_to_dto(chat))),
                        Ok(Ok(None)) => Err(ApiError::not_found("no such chat")),
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::SendText {
                view_once,
                to,
                message,
                reply_to,
                mentions,
                enqueue_only,
            } => {
                if enqueue_only {
                    // Dispatched, not awaited: the GUI's own acknowledgement
                    // semantics. The id is announced by the send itself, so
                    // the id the client is answered with is the same one the
                    // store records and WhatsApp is told. Waited for through a
                    // timeout: a session that dies before it picks the id must
                    // answer, not hang. The task is created here, so what the
                    // spawned future owns is the `Task` rather than the
                    // borrowed client.
                    let (announce, announced) = tokio::sync::oneshot::channel();
                    let pending = client.send_text_wire(
                        to,
                        message,
                        reply_to,
                        mentions,
                        view_once,
                        Some(announce),
                    );
                    let answer_to = answer_to.clone();
                    spawn_reply(async move {
                        let announced = oxidezap_session::with_timeout(
                            announced,
                            std::time::Duration::from_secs(10),
                        )
                        .await;
                        match announced {
                            Some(Ok(local_id)) => {
                                let answer = DaemonResponse::MessageSent {
                                    id: local_id,
                                    timestamp_ms: wacore::time::now_millis(),
                                    enqueued: true,
                                };
                                send_wire_result(&answer_to, id, Ok(answer));
                                let _ = reply.send(CommandOutcome::Accepted);
                                if let Ok(Err(e)) = pending.await {
                                    log::warn!("an enqueued send failed after its answer: {e}");
                                }
                            }
                            _ => {
                                // No id arrived. A send that refuses before
                                // it starts — a bad JID, empty text — reports
                                // a request error; a session that stopped, a
                                // task that died before announcing, or a wait
                                // that expired did not, and folding the two
                                // together told a client its request was
                                // wrong when the session was gone.
                                let settled = oxidezap_session::with_timeout(
                                    pending,
                                    std::time::Duration::from_secs(5),
                                )
                                .await;
                                let result = match settled {
                                    Some(Ok(Err(e))) => Err(ApiError::invalid_argument(e)),
                                    // The send finished in the gap between
                                    // the announcement's deadline and this
                                    // await: it succeeded, so answer with
                                    // what it produced rather than an error.
                                    Some(Ok(Ok((sent_id, ts)))) => {
                                        Ok(DaemonResponse::MessageSent {
                                            id: sent_id,
                                            timestamp_ms: ts,
                                            enqueued: true,
                                        })
                                    }
                                    _ => Err(ApiError::not_connected(
                                        "the session stopped before the send started",
                                    )),
                                };
                                send_wire_result(&answer_to, id, result);
                                let _ = reply.send(CommandOutcome::Accepted);
                            }
                        }
                        drop(permit);
                    });
                } else {
                    let task =
                        client.send_text_wire(to, message, reply_to, mentions, view_once, None);
                    run_wire(
                        answer_to.clone(),
                        id,
                        reply,
                        permit,
                        task,
                        |(sent_id, ts)| DaemonResponse::MessageSent {
                            id: sent_id,
                            timestamp_ms: ts,
                            enqueued: false,
                        },
                    );
                }
            }
            WireRequest::SendReaction {
                chat_jid,
                message_id,
                emoji,
            } => {
                let task = client.send_reaction(chat_jid, message_id, emoji);
                run_wire(answer_to.clone(), id, reply, permit, task, |sent_id| {
                    DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: wacore::time::now_millis(),
                        enqueued: false,
                    }
                });
            }
            WireRequest::SendMedia {
                view_once,
                to,
                file_path,
                caption,
                mime_type,
                as_document,
            } => {
                let task = client.send_media_from_path(
                    to,
                    file_path,
                    caption,
                    mime_type,
                    as_document,
                    view_once,
                );
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendAudio {
                to,
                file_path,
                ptt,
                view_once,
            } => {
                let task = client.send_audio_from_path(to, file_path, ptt, view_once);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::MarkRead {
                chat_jid,
                through_message_id,
            } => {
                // Answered here, not from a task: the read is bounded and
                // applied synchronously, and the receipts leave on their own.
                let outcome =
                    self.mark_read(client, &chat_jid, through_message_id.as_deref(), None);
                let result = match outcome {
                    CommandOutcome::Accepted => Ok(DaemonResponse::Ack),
                    CommandOutcome::NoSession(detail) => Err(ApiError::not_connected(detail)),
                    CommandOutcome::Refused(detail) => Err(ApiError::invalid_argument(detail)),
                    CommandOutcome::Busy(_) => Err(ApiError::too_busy()),
                };
                send_wire_result(&answer_to, id, result);
                let _ = reply.send(CommandOutcome::Accepted);
                drop(permit);
            }
            WireRequest::MarkUnread { chat_jid } => {
                let task = client.mark_chat_unread(chat_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::PinChat { chat_jid, pin } => {
                let task = client.pin_chat(chat_jid, pin);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::MuteChat {
                chat_jid,
                mute_duration_seconds,
            } => {
                let task = client.mute_chat(chat_jid, mute_duration_seconds);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ArchiveChat { chat_jid, archive } => {
                let task = client.archive_chat(chat_jid, archive);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetPresence { chat_jid, state } => match state {
                PresenceState::Composing => {
                    if let Some(chat) = chat_jid {
                        client.send_composing(&chat);
                    }
                    send_wire_result(&answer_to, id, Ok(DaemonResponse::Ack));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                }
                PresenceState::Paused => {
                    if let Some(chat) = chat_jid {
                        client.send_paused(&chat);
                    }
                    send_wire_result(&answer_to, id, Ok(DaemonResponse::Ack));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                }
                PresenceState::Recording => {
                    if let Some(chat) = chat_jid {
                        client.send_recording(&chat);
                    }
                    send_wire_result(&answer_to, id, Ok(DaemonResponse::Ack));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                }
                PresenceState::Available => {
                    let task = client.set_available();
                    run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                        DaemonResponse::Ack
                    });
                }
                PresenceState::Unavailable => {
                    let task = client.set_unavailable();
                    run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                        DaemonResponse::Ack
                    });
                }
            },
            WireRequest::ListCalls { limit } => {
                let calls = self.calls.list(limit);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    send_wire_result(&answer_to, id, Ok(DaemonResponse::Calls { calls }));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::GetCallStatus => {
                let call_state = self.hub.call_state();
                let (stage, call_id, peer_jid, is_video, muted) = match call_state.stage() {
                    Some(oxidezap_core::Stage::Incoming(c)) => (
                        "incoming".to_string(),
                        Some(c.call_id.clone()),
                        Some(c.caller_jid.clone()),
                        c.is_video,
                        false,
                    ),
                    Some(oxidezap_core::Stage::Outgoing(c)) => (
                        "outgoing".to_string(),
                        Some(c.call_id.clone()),
                        Some(c.recipient_jid.clone()),
                        c.is_video,
                        false,
                    ),
                    Some(oxidezap_core::Stage::Active(c)) => (
                        "active".to_string(),
                        Some(c.call_id.clone()),
                        Some(c.peer_jid.clone()),
                        // Live, not the offer: a camera turned on after an
                        // audio offer is video now.
                        c.shows_video(),
                        c.muted,
                    ),
                    None => ("idle".to_string(), None, None, false, false),
                };
                let is_group = peer_jid
                    .as_deref()
                    .is_some_and(|jid| jid.ends_with("@g.us"));
                let dto = oxidezap_wire::dto::ActiveCallDto {
                    stage,
                    call_id,
                    peer_jid,
                    is_video,
                    is_group,
                    muted,
                    on_hold: false,
                    waiting_call_id: call_state.waiting().map(|w| w.call_id().to_string()),
                };
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    send_wire_result(&answer_to, id, Ok(DaemonResponse::CallStatus(dto)));
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::EditMessage {
                chat_jid,
                message_id,
                new_text,
            } => {
                let task = client.edit_message(chat_jid, message_id, new_text);
                run_wire(answer_to.clone(), id, reply, permit, task, |sent_id| {
                    DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: wacore::time::now_millis(),
                        enqueued: false,
                    }
                });
            }
            WireRequest::RevokeMessage {
                chat_jid,
                message_id,
                for_everyone,
            } => {
                let task = client.revoke_message(chat_jid, message_id, for_everyone);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ForwardMessage {
                source_chat_jid,
                message_id,
                target_chat_jid,
            } => {
                let task = client.forward_message(source_chat_jid, message_id, target_chat_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |sent_id| {
                    DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: wacore::time::now_millis(),
                        enqueued: false,
                    }
                });
            }
            WireRequest::SendButtons { to, body, buttons } => {
                let task = client.send_buttons(to, body, buttons);
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendList { to, body, sections } => {
                let task = client.send_list(to, body, sections);
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendInteractive { to, body, content } => {
                let task = client.send_interactive(to, body, content);
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendForm { to, body, form } => {
                let task = client.send_form(to, body, form);
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendQuestion { to, question } => {
                let task = client.send_question(to, question);
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendButtonReply {
                chat_jid,
                message_id,
                id: button_id,
            } => {
                let task = client.send_business_reply(
                    chat_jid,
                    message_id,
                    oxidezap_core::BusinessReply::Button { id: button_id },
                );
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendInteractiveResponse {
                chat_jid,
                message_id,
                response,
            } => {
                let task = client.send_business_reply(
                    chat_jid,
                    message_id,
                    oxidezap_core::BusinessReply::Native(response),
                );
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendQuestionResponse {
                chat_jid,
                message_id,
                text,
            } => {
                let task = client.send_business_reply(
                    chat_jid,
                    message_id,
                    oxidezap_core::BusinessReply::Question { text },
                );
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::SendPoll {
                to,
                question,
                options,
                selectable_count,
                correct_index,
            } => {
                let task =
                    client.create_poll(to, question, options, selectable_count, correct_index);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendChannelQuestion {
                channel_jid,
                question,
            } => {
                let task = client.send_channel_question(channel_jid, question);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendStickerReaction {
                chat_jid,
                message_id,
                file_path,
            } => {
                let task = client.send_sticker_reaction(chat_jid, message_id, file_path);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::VotePoll {
                chat_jid,
                poll_id,
                selected_option_indices,
            } => {
                let task = client.vote_poll(chat_jid, poll_id, selected_option_indices);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ListPolls { chat_jid, limit } => {
                let task = client.list_polls(chat_jid, limit as i64);
                run_wire(answer_to.clone(), id, reply, permit, task, |polls| {
                    DaemonResponse::Polls {
                        polls: polls.into_iter().map(poll_view_to_dto).collect(),
                    }
                });
            }
            WireRequest::GetPoll { chat_jid, poll_id } => {
                let task = client.get_poll(chat_jid, poll_id);
                run_wire_opt(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |poll| DaemonResponse::Poll(poll_view_to_dto(poll)),
                    "no such poll",
                );
            }
            WireRequest::SendLocation {
                to,
                latitude,
                longitude,
                name,
            } => {
                let task = client.send_location(to, latitude, longitude, name);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendContact {
                to,
                name,
                phone,
                org,
            } => {
                let task = client.send_contact(to, name, phone, org);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendEvent {
                to,
                name,
                description,
                start_time,
                end_time,
                join_link,
                extra_guests_allowed,
            } => {
                let task = client.send_event(
                    to,
                    name,
                    description,
                    start_time,
                    end_time,
                    join_link,
                    extra_guests_allowed,
                );
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::RespondEvent {
                chat_jid,
                event_id,
                response,
                extra_guests,
            } => {
                let task = client.respond_event(chat_jid, event_id, response, extra_guests);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::ScheduleMessage { to, text, send_at } => {
                let chat_jid = to.clone();
                let task = client.schedule_message(to, text, send_at);
                // An unknown outcome is a timeout, not an internal error:
                // the publish may still deliver, and a caller told
                // otherwise could schedule a second copy.
                let task = async move {
                    match task.await {
                        Ok(Ok(value)) => Ok(Ok(value)),
                        Ok(Err(oxidezap_session::ScheduleFailure::Unknown(detail))) => {
                            Ok(Err(ApiError::timeout(detail)))
                        }
                        Ok(Err(oxidezap_session::ScheduleFailure::Refused(detail))) => {
                            Ok(Err(ApiError::invalid_argument(detail)))
                        }
                        Err(error) => Err(error),
                    }
                };
                run_wire_checked(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    move |(msg_id, reveal_key_id, scheduled_at, acknowledgement)| {
                        // Only an accepted schedule is a success. The ids
                        // ride in the refusal: an indeterminate publish may
                        // still deliver, and its reveal key is the only
                        // handle a caller has to cancel it.
                        if let Some(error) = scheduled_ack_error(
                            &acknowledgement,
                            &format!("scheduled message {msg_id} (reveal key {reveal_key_id})"),
                        ) {
                            return Err(error);
                        }
                        Ok(DaemonResponse::ScheduledMessage {
                            id: msg_id,
                            chat_jid,
                            scheduled_at,
                            reveal_key_id,
                            acknowledgement,
                        })
                    },
                    |error| error,
                );
            }
            WireRequest::UnscheduleMessage {
                chat_jid,
                message_id,
                reveal_key_id,
            } => {
                let task = client.unschedule_message(chat_jid, message_id, reveal_key_id);
                run_wire_checked(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, acknowledgement)| {
                        if let Some(error) =
                            scheduled_ack_error(&acknowledgement, &format!("unschedule {sent_id}"))
                        {
                            return Err(error);
                        }
                        Ok(DaemonResponse::MessageSent {
                            id: sent_id,
                            timestamp_ms: wacore::time::now_millis(),
                            enqueued: false,
                        })
                    },
                    ApiError::internal,
                );
            }
            WireRequest::SendStatus {
                text,
                group_jid,
                media_path,
                mentions,
            } => {
                if let Some(error) = status_request_error(
                    &text,
                    group_jid.as_deref(),
                    media_path.as_deref(),
                    &mentions,
                ) {
                    refuse_wire(&answer_to, id, reply, permit, error);
                    return;
                }
                let task = if let Some(path) = media_path {
                    let caption = (!text.trim().is_empty()).then_some(text);
                    client.send_media_status_from_path(path, caption, group_jid)
                } else if !mentions.is_empty() {
                    client.send_status_with_mentions(text, mentions)
                } else {
                    match group_jid {
                        Some(target) if target.ends_with("@newsletter") => {
                            client.send_channel_status(target, text)
                        }
                        Some(group) => client.send_group_status(group, text),
                        None => client.send_status(text, Vec::new(), None, None),
                    }
                };
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::ListStatuses {
                origin_jid,
                reshared_only,
            } => {
                let task = client.list_statuses(origin_jid, reshared_only);
                run_wire(answer_to.clone(), id, reply, permit, task, |items| {
                    DaemonResponse::Statuses {
                        statuses: items
                            .into_iter()
                            .map(|s| oxidezap_wire::dto::StatusItemDto {
                                id: s.id,
                                origin_jid: s.origin_jid,
                                sender_jid: s.sender_jid,
                                sender_name: s.sender_name,
                                from_me: s.from_me,
                                timestamp_ms: s.timestamp_ms,
                                kind: s.kind,
                                text: s.text,
                                is_reshared: s.is_reshared,
                                music: s.music.map(|m| oxidezap_wire::dto::StatusMusicDto {
                                    title: m.title,
                                    artist: m.artist,
                                    artist_attribution: m.artist_attribution,
                                    song_id: m.song_id,
                                }),
                                mentioned_jids: s.mentioned_jids,
                                reaction_count: s.reaction_count,
                                viewer_count: s.viewer_count,
                                viewed: s.viewed,
                            })
                            .collect(),
                    }
                });
            }
            WireRequest::ReshareStatus {
                origin_jid,
                status_id,
            } => {
                let task = client.reshare_status(origin_jid, status_id);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::DeleteStatus { status_id } => {
                let task = client.delete_status(status_id);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ViewStatus {
                origin_jid,
                status_id,
            } => {
                let task = client.view_status(origin_jid, status_id);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SendSticker {
                to,
                file_path,
                audio_path,
            } => {
                let task = client.send_sticker_from_path(to, file_path, audio_path);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendChannelForward {
                to,
                channel_jid,
                channel_name,
                server_message_id,
                message,
            } => {
                let task = client.send_channel_forward(
                    to,
                    channel_jid,
                    channel_name,
                    server_message_id,
                    message,
                );
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendAlbum {
                to,
                file_paths,
                caption,
            } => {
                let task = client.send_album(to, file_paths, caption);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendStickerPack {
                to,
                name,
                publisher,
                files,
                description,
                caption,
            } => {
                let task =
                    client.send_sticker_pack(to, name, publisher, files, description, caption);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::SendListResponse {
                to,
                title,
                row_id,
                reply_to,
            } => {
                let task = client.send_list_response(to, title, row_id, reply_to);
                run_wire(answer_to.clone(), id, reply, permit, task, sent_message);
            }
            WireRequest::ListStarredMessages { limit, before } => {
                let task = client.list_starred(limit as i64, before);
                run_wire(answer_to.clone(), id, reply, permit, task, |page| {
                    DaemonResponse::Messages {
                        messages: page
                            .items
                            .into_iter()
                            .map(|(chat_jid, message)| chat_message_to_dto(&chat_jid, message))
                            .collect(),
                        next_cursor: page.next.map(oxidezap_wire::envelope::PageCursor::new),
                    }
                });
            }
            WireRequest::StarMessage {
                chat_jid,
                message_id,
                starred,
            } => {
                let task = client.star_message(chat_jid, message_id, starred);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ClearChat {
                chat_jid,
                delete_starred,
            } => {
                let task = client.clear_chat(chat_jid, delete_starred);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::DeleteChat { chat_jid } => {
                // The same flight the addressed action takes: one ranged
                // delete, one decision about the hub on its answer,
                // whichever surface asked. This path used to leave the
                // chat in the hub for a store reload to prune, which a
                // reload that stops at the first page never does.
                let flight = self.hub.begin_delete_chat(&chat_jid);
                let task = client.delete_chat(chat_jid.clone());
                let reads = Arc::clone(&self.reads);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(())) => {
                            if hub.finish_delete_chat(&chat_jid, flight, asked_as) {
                                let mut reads =
                                    reads.lock().unwrap_or_else(|held| held.into_inner());
                                reads.forget(&chat_jid);
                            }
                            Ok(DaemonResponse::Ack)
                        }
                        Ok(Err(error)) => {
                            hub.abandon_delete_chat(&chat_jid, flight);
                            Err(ApiError::internal(error))
                        }
                        Err(error) => {
                            hub.abandon_delete_chat(&chat_jid, flight);
                            Err(ApiError::not_connected(error.to_string()))
                        }
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::GetMessageReceipts {
                chat_jid,
                message_id,
            } => {
                let task = client.message_receipts(chat_jid, message_id);
                run_wire(answer_to.clone(), id, reply, permit, task, |view| {
                    DaemonResponse::MessageReceipts {
                        receipts: view
                            .receipts
                            .into_iter()
                            .map(|r| oxidezap_wire::dto::MessageReceiptDto {
                                user_jid: r.user_jid,
                                name: r.name,
                                status: r.status,
                                timestamp_ms: r.timestamp_ms,
                            })
                            .collect(),
                        reactions: view.reactions.into_iter().map(reaction_dto).collect(),
                    }
                });
            }
            WireRequest::PinMessage {
                chat_jid,
                message_id,
                pin,
                duration_seconds,
            } => {
                let task = match wire_pin_duration(pin, duration_seconds) {
                    Ok(Some(duration)) => client.pin_message(chat_jid, message_id, duration),
                    Ok(None) => client.unpin_message(chat_jid, message_id),
                    Err(error) => {
                        refuse_wire(&answer_to, id, reply, permit, error);
                        return;
                    }
                };
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetChatDisappearing {
                chat_jid,
                duration_seconds,
            } => {
                let task = client.set_chat_disappearing(chat_jid, duration_seconds);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ListBots => {
                let task = client.list_bots();
                run_wire(answer_to.clone(), id, reply, permit, task, |bots| {
                    DaemonResponse::Bots {
                        bots: bots
                            .into_iter()
                            .map(|b| oxidezap_wire::dto::BotEntryDto {
                                jid: b.jid,
                                persona_id: b.persona_id,
                                card_title: b.card_title,
                                is_default: b.is_default,
                            })
                            .collect(),
                    }
                });
            }
            WireRequest::ListChatLists => {
                let task = client.list_chat_lists();
                run_wire(answer_to.clone(), id, reply, permit, task, |lists| {
                    DaemonResponse::ChatLists {
                        lists: lists
                            .into_iter()
                            .map(|l| oxidezap_wire::dto::ChatListLabelDto {
                                id: l.id,
                                name: l.name,
                                list_type: l.list_type,
                                is_custom: l.is_custom,
                                color: l.color,
                                order_index: l.order_index,
                                chat_jids: l.chat_jids,
                            })
                            .collect(),
                    }
                });
            }
            WireRequest::CreateChatList { name, color } => {
                let task = client.create_chat_list(name, color);
                run_wire(answer_to.clone(), id, reply, permit, task, |l| {
                    DaemonResponse::ChatList(oxidezap_wire::dto::ChatListLabelDto {
                        id: l.id,
                        name: l.name,
                        list_type: l.list_type,
                        is_custom: l.is_custom,
                        color: l.color,
                        order_index: l.order_index,
                        chat_jids: l.chat_jids,
                    })
                });
            }
            WireRequest::DeleteChatList { label_id } => {
                let task = client.delete_chat_list(label_id);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetChatListMember {
                label_id,
                chat_jid,
                member,
            } => {
                let task = client.set_chat_list_member(label_id, chat_jid, member);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::GetPrivacySettings => {
                let task = client.get_privacy_settings();
                run_wire(answer_to.clone(), id, reply, permit, task, |p| {
                    DaemonResponse::PrivacySettings(oxidezap_wire::dto::PrivacySettingsDto {
                        last_seen: p.last_seen,
                        online: p.online,
                        profile_photo: p.profile_photo,
                        about: p.about,
                        groups: p.groups,
                        read_receipts: p.read_receipts,
                        call_add: p.call_add,
                        messages: p.messages,
                        defense: p.defense,
                        disable_link_previews: p.disable_link_previews,
                    })
                });
            }
            WireRequest::SetPrivacySetting { category, value } => {
                let task = client.set_privacy_setting(category, value);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::GetStatusPrivacy => {
                let task = client.get_status_privacy();
                run_wire(answer_to.clone(), id, reply, permit, task, |p| {
                    DaemonResponse::StatusPrivacy(p)
                });
            }
            WireRequest::SetStatusPrivacy { mode, user_jids } => {
                let task = client.set_status_privacy(mode, user_jids);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ListGroups => {
                let task = client.list_groups();
                run_wire(answer_to.clone(), id, reply, permit, task, |groups| {
                    DaemonResponse::Groups {
                        groups: groups.into_iter().map(group_entry_to_dto).collect(),
                    }
                });
            }
            WireRequest::GetGroupInfo { group_jid } => {
                let task = client.get_group_info(group_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |info| {
                    DaemonResponse::Group(group_details_to_dto(info))
                });
            }
            WireRequest::CreateGroup {
                subject,
                participants,
            } => {
                let task = client.create_group(subject, participants);
                run_wire(answer_to.clone(), id, reply, permit, task, |jid| {
                    DaemonResponse::GroupCreated { jid }
                });
            }
            WireRequest::SetGroupTopic { group_jid, topic } => {
                let task = client.set_group_topic(group_jid, topic);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetGroupDescription {
                group_jid,
                description,
            } => {
                let task = client.set_group_description(group_jid, description);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ManageGroupParticipant {
                group_jid,
                participant_jid,
                action,
            } => {
                let action = match action {
                    WireParticipantAction::Add => oxidezap_session::ParticipantChange::Add,
                    WireParticipantAction::Remove => oxidezap_session::ParticipantChange::Remove,
                    WireParticipantAction::Promote => oxidezap_session::ParticipantChange::Promote,
                    WireParticipantAction::Demote => oxidezap_session::ParticipantChange::Demote,
                };
                let task = client.manage_group_participant(group_jid, participant_jid, action);
                run_wire(answer_to.clone(), id, reply, permit, task, |_| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::GetGroupInviteLink { group_jid, reset } => {
                let task = client.get_group_invite_link(group_jid, reset);
                run_wire(answer_to.clone(), id, reply, permit, task, |link| {
                    DaemonResponse::GroupInviteLink { link }
                });
            }
            WireRequest::JoinGroup { invite_code } => {
                let task = client.join_group(invite_code);
                run_wire(answer_to.clone(), id, reply, permit, task, |joined| {
                    DaemonResponse::GroupJoined {
                        jid: joined.jid,
                        pending_approval: joined.pending_approval,
                    }
                });
            }
            WireRequest::LeaveGroup { group_jid } => {
                let task = client.leave_group(group_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetGroupPermissions {
                group_jid,
                announce_only,
                locked,
            } => {
                let task = client.set_group_permissions(group_jid, announce_only, locked);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetGroupSetting {
                group_jid,
                setting,
                value,
            } => {
                let task = client.set_group_setting(group_jid, setting, value);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::CreateCommunity { name, description } => {
                let task = client.create_community(name, description);
                run_wire(answer_to.clone(), id, reply, permit, task, |jid| {
                    DaemonResponse::GroupCreated { jid }
                });
            }
            WireRequest::ListCommunitySubgroups { community_jid } => {
                let task = client.list_community_subgroups(community_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |subgroups| {
                    DaemonResponse::CommunitySubgroups {
                        subgroups: subgroups
                            .into_iter()
                            .map(|s| oxidezap_wire::dto::CommunitySubgroupDto {
                                jid: s.jid,
                                subject: s.subject,
                                participant_count: s.participant_count,
                                is_announcement: s.is_announcement,
                                is_general_chat: s.is_general_chat,
                                is_hidden: s.is_hidden,
                            })
                            .collect(),
                    }
                });
            }
            WireRequest::SetGroupPicture {
                group_jid,
                file_path,
            } => {
                let task = client.set_group_picture(group_jid, file_path);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::RemoveGroupPicture { group_jid } => {
                let task = client.remove_group_picture(group_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::GetGroupInviteInfo { invite_code } => {
                let task = client.get_group_invite_info(invite_code);
                run_wire(answer_to.clone(), id, reply, permit, task, |group| {
                    DaemonResponse::Group(group_details_to_dto(group))
                });
            }
            WireRequest::AcceptGroupInviteV4 {
                chat_jid,
                message_id,
                group_jid,
                invite_code,
                expiration,
                admin_jid,
            } => {
                let task = client.accept_group_invite_v4(
                    chat_jid,
                    message_id,
                    group_jid,
                    invite_code,
                    expiration,
                    admin_jid,
                );
                run_wire(answer_to.clone(), id, reply, permit, task, |joined| {
                    DaemonResponse::GroupJoined {
                        jid: joined.jid,
                        pending_approval: joined.pending_approval,
                    }
                });
            }
            WireRequest::SetCommunityAllowSuggestions {
                community_jid,
                enabled,
            } => {
                let task = client.set_community_allow_suggestions(community_jid, enabled);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::TransferCommunityOwnership {
                community_jid,
                new_owner_jid,
            } => {
                let task = client.transfer_community_ownership(community_jid, new_owner_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::LeaveCommunity { community_jid } => {
                let task = client.leave_community(community_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::DeactivateCommunity { community_jid } => {
                let task = client.deactivate_community(community_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::LinkCommunityGroup {
                community_jid,
                group_jid,
                unlink,
            } => {
                let task = client.link_community_group(community_jid, group_jid, unlink);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SendCommunityAnnouncement {
                community_jid,
                text,
            } => {
                let task = client.send_community_announcement(community_jid, text);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |(sent_id, ts)| DaemonResponse::MessageSent {
                        id: sent_id,
                        timestamp_ms: ts,
                        enqueued: false,
                    },
                );
            }
            WireRequest::ListGroupJoinRequests { group_jid } => {
                let task = client.list_group_join_requests(group_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |requests| {
                    DaemonResponse::GroupJoinRequests {
                        requests: requests
                            .into_iter()
                            .map(|r| GroupJoinRequestDto {
                                jid: r.jid,
                                request_time_secs: r.request_time_secs,
                            })
                            .collect(),
                    }
                });
            }
            WireRequest::ManageGroupJoinRequest {
                group_jid,
                participant_jid,
                approve,
            } => {
                let task = client.manage_group_join_request(group_jid, participant_jid, approve);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::ListChannels => {
                let task = client.list_channels();
                run_wire(answer_to.clone(), id, reply, permit, task, |channels| {
                    DaemonResponse::Channels {
                        channels: channels.into_iter().map(channel_view_to_dto).collect(),
                    }
                });
            }
            WireRequest::GetChannelInfo { channel_jid } => {
                let task = client.get_channel(channel_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |channel| {
                    DaemonResponse::Channel(channel_view_to_dto(channel))
                });
            }
            WireRequest::JoinChannel { channel_jid } => {
                let task = client.join_channel(channel_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |channel| {
                    DaemonResponse::Channel(channel_view_to_dto(channel))
                });
            }
            WireRequest::LeaveChannel { channel_jid } => {
                let task = client.leave_channel(channel_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::DiscoverChannels { query, view, limit } => {
                let task = client.discover_channels(query, view, None, limit);
                run_wire(answer_to.clone(), id, reply, permit, task, |channels| {
                    DaemonResponse::Channels {
                        channels: channels.into_iter().map(channel_view_to_dto).collect(),
                    }
                });
            }
            WireRequest::GetChannelByInvite { invite_code } => {
                let task = client.get_channel_by_invite(invite_code);
                run_wire(answer_to.clone(), id, reply, permit, task, |channel| {
                    DaemonResponse::Channel(channel_view_to_dto(channel))
                });
            }
            WireRequest::CreateChannel {
                name,
                description,
                picture,
            } => {
                let picture = picture.as_deref().and_then(oxidezap_core::base64::decode);
                let task = client.create_channel(name, description, picture);
                run_wire(answer_to.clone(), id, reply, permit, task, |channel| {
                    DaemonResponse::Channel(channel_view_to_dto(channel))
                });
            }
            WireRequest::UpdateChannel {
                channel_jid,
                name,
                description,
                reaction_codes,
            } => {
                let task = client.update_channel(channel_jid, name, description, reaction_codes);
                run_wire(answer_to.clone(), id, reply, permit, task, |channel| {
                    DaemonResponse::Channel(channel_view_to_dto(channel))
                });
            }
            WireRequest::DeleteChannel { channel_jid } => {
                let task = client.delete_channel(channel_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::InviteChannelAdmin {
                channel_jid,
                user_jid,
                caption,
            } => {
                let ch = channel_jid.clone();
                let u = user_jid.clone();
                let task = client.invite_channel_admin(channel_jid, user_jid, caption);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    move |(message_id, invite_expiration)| DaemonResponse::ChannelAdminInvite {
                        channel_jid: ch,
                        user_jid: u,
                        message_id,
                        invite_expiration,
                    },
                );
            }
            WireRequest::RevokeChannelAdminInvite {
                channel_jid,
                user_jid,
            } => {
                let task = client.revoke_channel_admin_invite(channel_jid, user_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::GetChannelAdminInfo { channel_jid } => {
                let ch = channel_jid.clone();
                let task = client.get_channel_admin_info(channel_jid);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    move |(admin_count, admin_profiles_enabled, admins, pending_invites)| {
                        DaemonResponse::ChannelAdminInfo {
                            channel_jid: ch,
                            admin_count,
                            admin_profiles_enabled,
                            admins,
                            pending_invites,
                        }
                    },
                );
            }
            WireRequest::SetChannelMute { channel_jid, muted } => {
                let task = client.set_channel_mute(channel_jid.clone(), muted);
                let hub = Arc::clone(&self.hub);
                let asked_as = hub.account_generation();
                let wrapped = async move {
                    match task.await {
                        Ok(Ok(())) => {
                            if let Some(mut summary) = hub.chat(&channel_jid) {
                                summary.muted_until_ms = muted.then_some(i64::MAX);
                                hub.apply_for(
                                    asked_as,
                                    Change::live(DaemonEvent::ChatUpdated(summary)),
                                );
                            }
                            Ok::<_, String>(Ok::<_, String>(()))
                        }
                        other => other.map_err(|e| e.to_string()),
                    }
                };
                run_wire(answer_to.clone(), id, reply, permit, wrapped, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::LoadChannelMessages {
                channel_jid,
                count,
                before_server_id,
            } => {
                let jid = channel_jid.clone();
                let clamped = count.clamp(1, 50) as usize;
                let task = client.fetch_channel_messages(channel_jid, count, before_server_id);
                run_wire(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    move |messages| {
                        let next_cursor = (messages.len() >= clamped)
                            .then(|| {
                                messages
                                    .iter()
                                    .filter_map(|m| m.channel_server_id)
                                    .min()
                                    .map(|sid| oxidezap_wire::PageCursor(sid.to_string()))
                            })
                            .flatten();
                        DaemonResponse::Messages {
                            messages: messages
                                .into_iter()
                                .map(|m| chat_message_to_dto(&jid, m))
                                .collect(),
                            next_cursor,
                        }
                    },
                );
            }
            WireRequest::GetProfile { jid } => {
                let task = client.get_profile(jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |profile| {
                    DaemonResponse::Profile(profile_view_to_dto(profile))
                });
            }
            WireRequest::GetBusinessProfile { jid } => {
                let task = client.get_business_profile(jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |profile| {
                    DaemonResponse::Profile(profile_view_to_dto(profile))
                });
            }
            WireRequest::SetProfileAbout { about } => {
                let task = client.set_profile_about(about);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetProfileName { name } => {
                let task = client.set_profile_name(name);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::SetProfilePicture { file_path } => {
                let task = client.set_profile_picture_from_path(file_path);
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::RemoveProfilePicture => {
                let task = client.remove_profile_picture();
                run_wire(answer_to.clone(), id, reply, permit, task, |()| {
                    DaemonResponse::Ack
                });
            }
            WireRequest::CheckContact { phone } => {
                let task = client.check_contact(phone);
                run_wire(answer_to.clone(), id, reply, permit, task, |checked| {
                    DaemonResponse::ContactCheck {
                        phone: checked.phone,
                        is_registered: checked.is_registered,
                        jid: checked.jid,
                    }
                });
            }
            WireRequest::GetContact { jid } => {
                let task = client.get_contact(jid);
                run_wire_opt(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |contact| DaemonResponse::Contact(contact_to_dto(contact)),
                    "no such contact",
                );
            }
            WireRequest::RefreshContacts { jid } => {
                let task = client.refresh_contacts_and_read(jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |contacts| {
                    DaemonResponse::Contacts {
                        contacts: contacts.into_iter().map(contact_to_dto).collect(),
                    }
                });
            }
            WireRequest::SetContactAlias { jid, alias } => {
                let task = client.set_contact_alias(jid, alias);
                run_wire_opt(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |contact| DaemonResponse::Contact(contact_to_dto(contact)),
                    "no such contact",
                );
            }
            WireRequest::TagContact { jid, tag } => {
                let task = client.tag_contact(jid, tag);
                run_wire_opt(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |contact| DaemonResponse::Contact(contact_to_dto(contact)),
                    "no such contact",
                );
            }
            WireRequest::UntagContact { jid, tag } => {
                let task = client.untag_contact(jid, tag);
                run_wire_opt(
                    answer_to.clone(),
                    id,
                    reply,
                    permit,
                    task,
                    |contact| DaemonResponse::Contact(contact_to_dto(contact)),
                    "no such contact",
                );
            }
            WireRequest::DownloadMedia {
                chat_jid,
                message_id,
                destination,
            } => {
                let task = client.download_media_by_id(chat_jid, message_id.clone());
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(bytes)) => {
                            let path =
                                destination
                                    .map(std::path::PathBuf::from)
                                    .unwrap_or_else(|| {
                                        std::env::temp_dir().join(format!("oxidezap-{message_id}"))
                                    });
                            let size = bytes.len() as u64;
                            match oxidezap_session::unblock(move || {
                                std::fs::write(&path, &bytes).map(|()| path)
                            })
                            .await
                            {
                                Ok(Ok(path)) => Ok(DaemonResponse::MediaDownloaded {
                                    message_id,
                                    local_path: path.to_string_lossy().into_owned(),
                                    size_bytes: size,
                                }),
                                Ok(Err(e)) => {
                                    Err(ApiError::internal(format!("could not write file: {e}")))
                                }
                                Err(e) => Err(ApiError::internal(e.to_string())),
                            }
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::RetryMedia {
                chat_jid,
                message_id,
            } => {
                let task = client.retry_media(chat_jid, message_id.clone());
                run_wire(answer_to.clone(), id, reply, permit, task, |_| {
                    DaemonResponse::MediaRetryRequested { message_id }
                });
            }
            WireRequest::HistoryCoverage { chat_jid } => {
                let resume = chat_jid.clone().unwrap_or_default();
                let task = client.history_coverage(chat_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |coverage| {
                    DaemonResponse::HistoryCoverage {
                        chat_jid: resume,
                        oldest_ts: coverage.oldest_ms,
                        newest_ts: coverage.newest_ms,
                        stored_count: coverage.stored_count,
                    }
                });
            }
            WireRequest::HistoryBackfill { chat_jid, count } => {
                let resume = chat_jid.clone();
                let task = client.history_backfill(chat_jid, i64::from(count));
                run_wire(answer_to.clone(), id, reply, permit, task, |coverage| {
                    DaemonResponse::HistoryCoverage {
                        chat_jid: resume,
                        oldest_ts: coverage.oldest_ms,
                        newest_ts: coverage.newest_ms,
                        stored_count: coverage.stored_count,
                    }
                });
            }
            WireRequest::RequestPairCode { phone } => {
                // The session publishes the `PairCode` event and hands the
                // code back here, so a script that asked synchronously gets
                // the code rather than having to subscribe for it.
                let task = client.request_pair_code(phone);
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(pair)) => Ok(DaemonResponse::PairCode {
                            code: pair.code,
                            expires_at_ms: pair.expires_at_ms,
                        }),
                        Ok(Err(e)) => Err(ApiError::invalid_argument(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::BackfillMedia { chat_jid, limit } => {
                let task = client.backfill_media(chat_jid, limit.clamp(1, 200) as i64);
                let answer_to = answer_to.clone();
                // Account-scoped, like every other durable key: an unscoped
                // write would let this account's backfilled bytes be served as
                // another's and would survive this account's wipe.
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                spawn_reply(async move {
                    let result = match task.await {
                        Ok(Ok(report)) => {
                            let mut downloaded = 0u64;
                            for file in &report.files {
                                // `download_key` is the local, content-addressed
                                // name; `AccountMedia` applies the account
                                // prefix on the way in and expects it stripped
                                // on the way to `has`.
                                let Some(local) = crate::media::download_key(&file.content_hash)
                                else {
                                    continue;
                                };
                                if account_media.has(&account_media.key(&local)) {
                                    continue;
                                }
                                if account_media.put_owned(&local, file.bytes.clone()).is_ok() {
                                    downloaded += 1;
                                }
                            }
                            Ok(DaemonResponse::MediaBackfilled {
                                requested: report.requested,
                                downloaded,
                            })
                        }
                        Ok(Err(e)) => Err(ApiError::internal(e)),
                        Err(e) => Err(ApiError::not_connected(e.to_string())),
                    };
                    send_wire_result(&answer_to, id, result);
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
            WireRequest::CleanupChats => {
                let task = client.cleanup_chats();
                run_wire(answer_to.clone(), id, reply, permit, task, |removed| {
                    DaemonResponse::ChatsCleaned { removed }
                });
            }
            WireRequest::PurgeMessages { chat_jid } => {
                let task = client.purge_messages(chat_jid);
                run_wire(answer_to.clone(), id, reply, permit, task, |purged| {
                    DaemonResponse::MessagesPurged { purged }
                });
            }
            _ => {
                let answer_to = answer_to.clone();
                spawn_reply(async move {
                    send_wire_result(
                        &answer_to,
                        id,
                        Err(ApiError::unsupported("wire action not supported in bridge")),
                    );
                    let _ = reply.send(CommandOutcome::Accepted);
                    drop(permit);
                });
            }
        }
    }

    async fn act(&mut self, client: &WhatsAppClient, action: Action) -> CommandOutcome {
        // Checked again here, not only where the request arrived. The account
        // can drop in the window between the two, and the session's own answer
        // to a command it cannot carry out is a log line the requester never
        // sees.
        let connection = self.hub.connection();
        if action.needs_network() && !connection.is_connected() {
            // The same un-drawing the server does one layer up, because this
            // check exists for the window between the two: a call the asking
            // window has already drawn must not be left to disappear on the
            // next snapshot, which is what a front end writes down as an
            // attempt nobody answered.
            if let Action::Call(CallAction::Start { placeholder_id, .. }) = &action {
                self.hub
                    .calls(|calls| calls.mark_unrecorded(placeholder_id));
                self.hub.republish_calls();
            }
            return CommandOutcome::NoSession(format!("not connected: {connection:?}"));
        }

        match action {
            Action::Wire { .. }
            | Action::EditMessage { .. }
            | Action::RevokeMessage { .. }
            | Action::ScheduleMessage { .. }
            | Action::UnscheduleMessage { .. }
            | Action::ForwardMessages { .. }
            | Action::PublishStatus { .. }
            | Action::ReshareStatus { .. }
            | Action::GetMessageReceipts { .. }
            | Action::PublishStatusMedia { .. }
            | Action::CheckContact { .. }
            | Action::RequestPairCode { .. }
            | Action::StatusMutes { .. }
            | Action::GetStatusPrivacy { .. }
            | Action::SetStatusPrivacy { .. }
            | Action::ListSavedStickerPacks { .. }
            | Action::LoadSavedStickerPack { .. }
            | Action::SaveStickerPack { .. }
            | Action::SendStickerBytes { .. }
            | Action::SyncedStickers { .. }
            | Action::ReuseComposerMedia { .. }
            | Action::DiscoverChannels { .. }
            | Action::GetChannelByInvite { .. }
            | Action::CreateChannel { .. }
            | Action::DeleteChannel { .. }
            | Action::UpdateChannel { .. }
            | Action::InviteChannelAdmin { .. }
            | Action::RevokeChannelAdminInvite { .. }
            | Action::GetChannelAdminInfo { .. }
            | Action::JoinChannel { .. }
            | Action::LeaveChannel { .. }
            | Action::SetChannelMute { .. }
            | Action::LoadChannelMessages { .. }
            | Action::PinChat { .. }
            | Action::MuteChat { .. }
            | Action::ArchiveChat { .. }
            | Action::MarkUnread { .. }
            | Action::PinMessage(_)
            | Action::UnpinMessage(_)
            | Action::StarMessage(_)
            | Action::LoadPinnedMessages { .. }
            | Action::LoadStarredMessages { .. }
            | Action::LoadSharedMedia { .. }
            | Action::LoadChatInfo { .. }
            | Action::LeaveGroup { .. }
            | Action::CreateCommunity { .. }
            | Action::ClearChat { .. }
            | Action::DeleteChat { .. }
            | Action::SendStickerReaction { .. }
            | Action::RespondEvent { .. }
            | Action::BusinessReply { .. }
            | Action::CreateChatList { .. }
            | Action::SetChatListMember { .. } => {
                unreachable!("addressed actions are handled in begin_slow")
            }
            Action::SendText(oxidezap_ipc::SendText {
                view_once,
                jid,
                text,
                local_id,
                quoted,
            }) => {
                let Some(permit) = self.permit() else {
                    return too_busy();
                };
                // The id is the client's when it has one: it drew the message
                // before it was sent and cannot match the rename otherwise.
                // The daemon makes one up for a client that draws nothing — it
                // still has to be unique, because a collision would rename the
                // wrong send.
                hold(
                    permit,
                    [client.send_text_options(
                        &jid,
                        &text,
                        local_id.unwrap_or_else(next_local_id),
                        quoted,
                        view_once,
                    )],
                );
                CommandOutcome::Accepted
            }
            Action::SendReaction(oxidezap_ipc::SendReaction {
                chat_jid,
                message_id,
                emoji,
            }) => {
                let Some(permit) = self.permit() else {
                    return too_busy();
                };
                // Nothing to draw ahead of the send: the front end paints
                // its own reaction optimistically and the network echo
                // confirms it, so the task's answer is dropped like a send's
                // own delivery is — `hold` only keeps the permit for it.
                let task = client.send_reaction(chat_jid, message_id, emoji);
                hold(
                    permit,
                    [oxidezap_session::spawn(async move {
                        let _ = task.await;
                    })],
                );
                CommandOutcome::Accepted
            }
            Action::SendAudio(oxidezap_ipc::SendAudio {
                jid,
                upload,
                duration_secs,
                waveform,
                local_id,
                quoted,
                view_once,
            }) => {
                // The permit first, and the payload only once it is held.
                // See `too_busy`: taking the bytes first made a refusal
                // destructive, and the retry it asks for could then only be
                // refused again for having nothing to send.
                let Some(permit) = self.permit() else {
                    return too_busy();
                };
                // Through the cache, not the socket: a voice note is the one
                // thing a client sends that is too big for a frame. Taken
                // rather than read: the client wrote it directly, so its bytes
                // never counted toward the cache's own sweep and nothing else
                // would ever remove it. Account-scoped, so a send can only
                // ever consume a payload this same account staged.
                let Some(audio) =
                    crate::media::AccountMedia::new(self.hub.account_id()).take_staged(&upload)
                else {
                    return CommandOutcome::Refused(format!(
                        "no audio cached for this account under {upload}; write it before sending"
                    ));
                };
                hold(
                    permit,
                    [client.send_audio_message(
                        &jid,
                        audio,
                        duration_secs,
                        waveform,
                        local_id.unwrap_or_else(next_local_id),
                        quoted,
                        view_once,
                    )],
                );
                CommandOutcome::Accepted
            }
            Action::SendMedia(oxidezap_ipc::SendMedia {
                view_once,
                jid,
                upload,
                kind,
                mime_type,
                file_name,
                caption,
                local_id,
                quoted,
            }) => {
                // Through the cache, exactly as a voice note is, and taken
                // rather than read for the same reason: the client wrote it
                // directly, so its bytes never counted toward the cache's own
                // sweep and nothing else would ever remove it.
                //
                // Off this thread, unlike a voice note, and the difference is
                // the size: natively this is a `read` and a `remove_file` of
                // whatever was staged, up to the protocol's whole ceiling, and
                // a blocking read of sixty-four megabytes on a runtime worker
                // stops far more than this loop. `unblock` is the seam that
                // answers for both platforms — a thread pool on the desktop,
                // and a call in a page, where the cache is a map in memory and
                // there is neither a file to read nor anywhere to hand it.
                //
                // The permit is taken first, before anything is consumed:
                // see `too_busy`.
                let Some(permit) = self.permit() else {
                    return too_busy();
                };
                let account_media = crate::media::AccountMedia::new(self.hub.account_id());
                let taken = {
                    let upload = upload.clone();
                    oxidezap_session::unblock(move || account_media.take_staged(&upload)).await
                };
                // Two answers, not one. A read that never ran — the worker
                // panicked, or the runtime is going down — is not a payload
                // nobody staged, and folding the two told a client that had
                // just staged a file to stage it before sending.
                let data = match taken {
                    Ok(Some(data)) => data,
                    Ok(None) => {
                        return CommandOutcome::Refused(format!(
                            "nothing cached under {upload}; stage it before sending"
                        ));
                    }
                    Err(e) => {
                        return CommandOutcome::Refused(format!(
                            "the payload staged under {upload} could not be read: {e}"
                        ));
                    }
                };
                hold(
                    permit,
                    [client.send_media_message(
                        &jid,
                        oxidezap_session::OutgoingFile {
                            view_once,
                            data,
                            kind,
                            mime_type,
                            file_name,
                            caption,
                        },
                        local_id.unwrap_or_else(next_local_id),
                        quoted,
                    )],
                );
                CommandOutcome::Accepted
            }
            Action::MarkRead(oxidezap_ipc::MarkRead {
                jid,
                through_message_id,
                expected_unread,
            }) => self.mark_read(client, &jid, through_message_id.as_deref(), expected_unread),
            // Answered from a task of its own. See `begin_slow`.
            Action::MarkAudioPlayed(_)
            | Action::MarkVisibleRead { .. }
            | Action::MarkStatusWatched(_)
            | Action::LoadMessages { .. }
            | Action::LoadChats { .. }
            | Action::GroupMembers { .. } => {
                CommandOutcome::Refused("a store read reached the wrong path".to_string())
            }
            Action::Typing(oxidezap_ipc::Typing { jid, composing }) => {
                if composing {
                    client.send_composing(&jid);
                } else {
                    client.send_paused(&jid);
                }
                CommandOutcome::Accepted
            }
            Action::VotePoll(oxidezap_ipc::VotePoll {
                chat_jid,
                poll_id,
                selected_option_indices,
            }) => {
                // Off this loop like a wire vote: the ballot encrypts to
                // the creation's secret and the network round trip is not
                // this loop's work. A failure is a log line — the bubble
                // draws the options, not the outcome, and there is no
                // staged send to un-draw.
                let Some(permit) = self.permit() else {
                    return too_busy();
                };
                let task =
                    client.vote_poll(chat_jid.clone(), poll_id.clone(), selected_option_indices);
                hold(
                    permit,
                    [oxidezap_session::spawn(async move {
                        if let Err(detail) = task.await {
                            log::warn!("poll vote for {poll_id} failed: {detail}");
                        }
                    })],
                );
                CommandOutcome::Accepted
            }
            // The daemon mirrors what the caller just did to its own call
            // state, because a call placed here is not an event anybody could
            // replay: `OutgoingCallStarted` only renames one that already
            // exists. A window that attaches mid-call is served this.
            Action::Call(action) => {
                let _camera_admission = if matches!(
                    &action,
                    CallAction::Start { video: true, .. }
                        | CallAction::Accept { .. }
                        | CallAction::SetVideo { enabled: true, .. }
                ) {
                    match self.devices.release_for_call() {
                        Ok(admission) => Some(admission),
                        Err(error) => {
                            if let CallAction::Start { placeholder_id, .. } = &action {
                                self.hub
                                    .calls(|calls| calls.mark_unrecorded(placeholder_id));
                            }
                            self.hub.republish_calls();
                            return CommandOutcome::Refused(error);
                        }
                    }
                } else {
                    None
                };
                match action {
                    CallAction::Start {
                        jid,
                        video,
                        placeholder_id,
                    } => {
                        // Refused here, not merely in the window that asked.
                        // Two front ends can both pass their own `is_busy`
                        // check before either has seen the other's state, and
                        // `set_outgoing` replaces the stage — which left the
                        // first call running with no UI anywhere and no way to
                        // hang it up. The daemon owns the session and the
                        // audio devices, so its state is the one that decides.
                        if self.hub.call_state().is_busy() {
                            // Refusing is not enough on its own. The window
                            // that asked drew its own outgoing call before
                            // asking — it passed its copy of the state before
                            // this one moved — and the refusal rides no
                            // request id, so nothing on that side connects it
                            // back to the stage it drew. Marking the call
                            // unrecorded stops it being written into the
                            // conversation as an attempt that was never made,
                            // and republishing is what clears it from screen.
                            self.hub
                                .calls(|calls| calls.mark_unrecorded(&placeholder_id));
                            self.hub.republish_calls();
                            return CommandOutcome::Refused(
                                "a call is already up; end it before placing another".to_string(),
                            );
                        }
                        // The name off the chat list, the same place a front
                        // end would look.
                        let name = self
                            .hub
                            .chat(&jid)
                            .map_or_else(|| jid.clone(), |chat| chat.name);
                        self.hub.calls(|calls| {
                            calls.set_outgoing(oxidezap_core::OutgoingCall::new(
                                placeholder_id.clone(),
                                jid.clone(),
                                name,
                                video,
                            ));
                        });
                        client.start_call(&jid, video, placeholder_id);
                    }
                    // Answering brings the media up here, so the call is live
                    // from this moment: waiting for an event that only fires
                    // for the *other* direction left the daemon publishing a
                    // ringing offer over a connected call.
                    CallAction::Accept { call_id } => {
                        // Answering a video call answers it with video: the
                        // offer said what kind of call this is, and the
                        // camera has to be attached before the accept goes
                        // out. A window that wants to answer with the camera
                        // off turns it off once the call is up, which is what
                        // a phone does too.
                        //
                        // One question and not two: read separately, a front
                        // end whose frame is older than this state accepted a
                        // call the stage no longer holds, so nothing here
                        // changed, no window was told anything, and the audio
                        // came up anyway — as voice, since the kind was read
                        // off a stage that had moved on.
                        let mut with_video = None;
                        self.hub.calls(|calls| {
                            with_video = calls.accept(&call_id);
                        });
                        let Some(with_video) = with_video else {
                            return CommandOutcome::Refused(format!(
                                "no call is ringing under {call_id}"
                            ));
                        };
                        client.accept_call(&call_id, with_video);
                    }
                    // A decline is the one ending only the declining side
                    // knows about. Every other window watches the same stage
                    // disappear and, with nothing said, writes it down as
                    // missed — an unread badge and a "call back" prompt for a
                    // call its owner had just refused. Said in the state
                    // frame, so it cannot arrive after the record it prevents.
                    CallAction::Decline { call_id } => {
                        self.hub.calls(|calls| {
                            calls.end(&call_id);
                            calls.mark_ended_as(&call_id, CallOutcome::Declined);
                        });
                        client.decline_call(&call_id);
                    }
                    // `end`, not `dismiss_outgoing`: hanging up is the same
                    // gesture whatever stage the call is in, and matching only
                    // the outgoing stage left a *connected* call in the
                    // daemon's state — which it then published straight back
                    // to the front end that had just ended it.
                    CallAction::Cancel { call_id } => {
                        self.hub.calls(|calls| {
                            calls.end(&call_id);
                        });
                        client.cancel_call(&call_id);
                    }
                    CallAction::SetMuted { call_id, muted } => {
                        self.hub.calls(|calls| {
                            calls.set_muted(&call_id, muted);
                        });
                        client.set_call_muted(&call_id, muted);
                    }
                    // Not mirrored optimistically, unlike mute: opening a
                    // camera can fail and takes long enough to notice, and a
                    // state that said the camera was on before the device
                    // agreed would be published to every other window too.
                    // The session announces what the device actually did.
                    CallAction::SetVideo { call_id, enabled } => {
                        client.set_call_video(&call_id, enabled);
                    }
                    CallAction::RequestVideoKeyframe { call_id, stream } => {
                        client.request_call_video_keyframe(&call_id, stream);
                    }
                }
                CommandOutcome::Accepted
            }
            Action::CallDevices {
                id,
                request,
                answer_to,
            } => {
                self.devices.request(id, request, answer_to);
                CommandOutcome::Accepted
            }
            Action::Download {
                id,
                request:
                    oxidezap_ipc::Download {
                        media,
                        rejected_cache_key,
                    },
                answer_to,
            } => self.download(client, id, *media, rejected_cache_key.as_deref(), answer_to),
            Action::ReloadHistory => {
                client.reload_history();
                CommandOutcome::Accepted
            }
            Action::ReconnectSession => {
                if matches!(
                    self.hub.connection(),
                    oxidezap_ipc::ConnectionState::LoggedOut { .. }
                ) {
                    return CommandOutcome::Refused(
                        "this account must be paired again".to_string(),
                    );
                }
                match client.retry_connection().await {
                    Ok(Ok(())) => CommandOutcome::Accepted,
                    Ok(Err(detail)) => CommandOutcome::NoSession(detail),
                    Err(_) => CommandOutcome::NoSession(
                        "the session stopped during reconnection".to_string(),
                    ),
                }
            }
            Action::RefreshAvatars => {
                client.reset_avatar_cache();
                CommandOutcome::Accepted
            }
            Action::EnsureAvatars(items) => {
                client.ensure_avatars(items);
                CommandOutcome::Accepted
            }
            Action::ResolvePhones { jids, answer_to } => {
                let mappings = client.resolve_phones(jids).await;
                if !mappings.is_empty()
                    && let Ok(line) =
                        serde_json::to_string(&oxidezap_ipc::DaemonMessage::PhonesResolved {
                            mappings,
                        })
                {
                    answer_now(&answer_to, line);
                }
                CommandOutcome::Accepted
            }
            Action::RefreshVideo => {
                // A window is drawing again — or for the first time. The gate
                // opens before the keyframe is asked for, so the frame that
                // answers the ask has somewhere to go.
                client.set_video_publishing(true);
                client.request_video_keyframe();
                CommandOutcome::Accepted
            }
            // Deferred rather than done here, because the file to purge is
            // the one the session still has open. The event loop already ends
            // by disconnecting and closing SQLite; the storage call belongs
            // after that, and reusing that path is what makes the ordering
            // hold for both a reset and a removal.
            Action::ForgetSession(disposition) => {
                // Said out loud, because somebody else has to hear it: on a
                // page a front end reconnects the instant it sends this, and
                // whatever answers must not be the session that is leaving.
                // `set_disposition` marks stopping itself; the first call
                // wins, and its answer is what says whether this one is that
                // call or one the runtime is already committed against.
                match self.lifecycle.set_disposition(disposition) {
                    super::DispositionOutcome::Recorded
                    | super::DispositionOutcome::AlreadySame => CommandOutcome::Accepted,
                    // Not `Busy`: nothing about timing will change this, and a
                    // retry is answered the same way. Refused, with the reason
                    // the caller needs to understand it lost to a different
                    // operation that is already under way.
                    super::DispositionOutcome::Conflict => CommandOutcome::Refused(format!(
                        "this account is already stopping for a different reason than {disposition:?}"
                    )),
                }
            }
        }
    }

    /// Fetch media and answer the connection that asked.
    ///
    /// Answered out of band because it takes seconds: holding the command's
    /// own reply open would stop that connection reading anything else, and a
    /// front end scrolling a chat asks for several at once.
    fn download(
        &self,
        client: &WhatsAppClient,
        id: RequestId,
        media: oxidezap_core::DownloadableMedia,
        rejected_key: Option<&str>,
        answer_to: Outbox,
    ) -> CommandOutcome {
        // No content to address by. Refused rather than filed under a key
        // every such request would share, which answered one message's
        // download with another's bytes.
        let account_media = crate::media::AccountMedia::new(self.hub.account_id());
        let Some(local_key) = crate::media::download_key(media.content_hash()) else {
            answer_now(
                &answer_to,
                downloaded(
                    id,
                    // Refused rather than failed: this one *is* about the
                    // request. The media named in it carries nothing to fetch
                    // it by, and asking again with the same media asks the
                    // same impossible question.
                    Err(ProtocolError::Refused {
                        detail: "that media carries no content hash to fetch it by".to_string(),
                    }),
                ),
            );
            return CommandOutcome::Accepted;
        };
        // Already here: the same media shared into two chats, or a front end
        // that restarted. No network, no permit, no wait.
        //
        // Claimed rather than asked about, because the next line promises it:
        // an entry nothing is holding can be swept between this answer and
        // the front end reading it. See `media::claim`.
        let key = account_media.key(&local_key);
        if rejected_key != Some(key.as_str()) && account_media.claim(&key) {
            answer_now(&answer_to, downloaded(id, Ok(key)));
            return CommandOutcome::Accepted;
        }

        if !self.hub.connection().is_connected() {
            answer_now(&answer_to, downloaded(id, Err(ProtocolError::NoSession {
                detail: "This media is not cached locally. WhatsApp downloads are unavailable offline.".into(),
            })));
            return CommandOutcome::Accepted;
        }

        let Some(permit) = self.permit() else {
            return too_busy();
        };
        let epoch = account_media.epoch();
        let Some((received, owner)) = self.downloads.subscribe(key, epoch) else {
            return too_busy();
        };
        if let Some(owner) = owner {
            let bytes = client.download_downloadable_media(media);
            spawn_reply(async move {
                let result = finish_download(bytes.await, |bytes| {
                    account_media.put_owned_since(epoch, &local_key, bytes)
                });
                owner.finish(result);
            });
        }
        spawn_reply(async move {
            let result = received
                .await
                .unwrap_or_else(|_| {
                    Err(ProtocolError::NoSession {
                        detail: "the shared download stopped".into(),
                    })
                })
                .and_then(|key| {
                    account_media
                        .claim(&key)
                        .then_some(key)
                        .ok_or_else(|| ProtocolError::Failed {
                            detail: "cached media was cleared before delivery".into(),
                            retryable: true,
                        })
                });
            answer_now(&answer_to, downloaded(id, result));
            drop(permit);
        });
        CommandOutcome::Accepted
    }

    /// Mark a chat read, no further than the requester has actually seen.
    fn mark_read(
        &mut self,
        client: &WhatsAppClient,
        jid: &str,
        through_message_id: Option<&str>,
        expected_unread: Option<u32>,
    ) -> CommandOutcome {
        let (boundary, read) = match self.read_plan(jid, through_message_id, expected_unread) {
            Ok(plan) => plan,
            Err(reason) => return CommandOutcome::Refused(reason),
        };

        let Some(permit) = self.permit() else {
            return too_busy();
        };
        // Receipts turn the sender's ticks blue; the bounded chat action
        // persists the read across devices without swallowing anything newer.
        hold(
            permit,
            [
                client.send_read_receipts(jid, self.reads().take_receipts(jid)),
                client.mark_chat_read(jid, boundary),
            ],
        );

        // Locally, now. The store's reloader debounces on a quiet window, so
        // waiting for it would leave the badge up for as long as the account
        // stays busy — exactly when a user is most likely to be clearing it.
        // And remembered, so the reload that is already in flight for the
        // message that raised the badge cannot put it straight back.
        self.reads().record_read(jid, read);
        if let Some(mut summary) = self.hub.chat(jid).filter(ChatSummary::has_unread) {
            summary.unread = 0;
            summary.manually_unread = false;
            self.hub
                .apply(Change::live(DaemonEvent::ChatUpdated(summary)));
        }
        CommandOutcome::Accepted
    }

    /// How far a read for `jid` may go, or why it may not run at all.
    ///
    /// Returns the boundary to hand the session and what to remember as read.
    /// Separate from carrying it out because every way this can go wrong ends
    /// in a message a person has to be able to act on.
    pub(super) fn read_plan(
        &self,
        jid: &str,
        through_message_id: Option<&str>,
        expected_unread: Option<u32>,
    ) -> Result<(Option<ReadBoundary>, ReadRecord), String> {
        let Some(summary) = self.hub.chat(jid) else {
            return Err(format!("no such chat: {}", observe_str(jid)));
        };

        if expected_unread.is_some_and(|expected| expected != summary.unread) {
            return Err("the unread count changed while the timeline was loading".to_owned());
        }
        match self.reads().boundary(jid) {
            Some((secs, ids)) => {
                // What the requester says it is looking at, against the second
                // this read would clear. A read is irreversible and clears
                // *whole seconds*, so a client that has fallen behind — because
                // a message arrived, or because another client is further along
                // — must catch up rather than have the daemon consume arrivals
                // on its behalf. Naming a message from an older second fails
                // here, which is the guard.
                //
                // Membership, not equality with the daemon's own newest.
                // WhatsApp stamps to the second, so a burst arrives with
                // identical timestamps and the two sides order those siblings
                // by whatever their storage did — the store's row order here,
                // `(timestamp, id)` in a front end. Demanding the *same* last
                // message meant a chat that had ever received two messages in
                // one second could never be marked read again by anyone: every
                // request was refused, the badge came back on the next
                // hydration, and the advice in the refusal ("take a snapshot
                // and ask again") could not be followed, because asking again
                // produced the same id. Every id at `secs` is one this read
                // covers, so any of them is an honest claim to have seen it.
                let seen =
                    through_message_id.is_some_and(|id| ids.iter().any(|(known, ..)| known == id));
                if !seen {
                    return Err(format!(
                        "{} holds messages the preview you saw does not cover; \
                         take a snapshot and ask again",
                        observe_str(jid)
                    ));
                }
                let read = ReadRecord::through(secs, &ids);
                Ok((Some((secs, ids)), read))
            }
            // Nothing to bound, because there is nothing behind it. Refusing
            // this would make a chat marked unread by hand impossible to
            // clear.
            None if summary.last_message.is_none() => Ok((None, ReadRecord::nothing_behind_it())),
            None => Err(format!(
                "no message boundary known for {}; let its history load before marking it read",
                observe_str(jid)
            )),
        }
    }

    pub(super) fn permit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.in_flight).try_acquire_owned().ok()
    }
}

/// Keep a permit until the work it paid for is over.
///
/// The session's calls spawn and return, so the permit cannot be released
/// where it was taken; a task that outlives this one holds it until every
/// handle has resolved. `JoinHandle` errors are the session's runtime going
/// away, which is a shutdown, not something to report.
fn hold<const N: usize>(permit: OwnedSemaphorePermit, work: [oxidezap_session::Task<()>; N]) {
    spawn_reply(async move {
        for handle in work {
            let _ = handle.await;
        }
        drop(permit);
    });
}

/// The answer a command gets when there is no permit for it.
///
/// It asks the client to try again, which is a promise about the state this
/// refusal leaves behind: nothing the retry would need may have been consumed
/// on the way to it. A send used to take its staged payload out of the cache
/// *before* asking for a permit — `media::take` removes the only copy — so a
/// front end told "retry shortly" retried a send whose bytes no longer
/// existed and was answered "stage it before sending", for a file it had
/// staged. Every caller therefore takes the permit before it takes anything
/// else.
fn too_busy() -> CommandOutcome {
    CommandOutcome::Busy(format!(
        "{MAX_IN_FLIGHT} operations are already in flight; retry shortly"
    ))
}

/// Hand one answer to the connection that asked for it, without dropping it
/// and without parking this task.
///
/// A connection's outbox is bounded, and a request answered into a full one
/// is a request that is never answered at all: the front end keeps it in
/// `pending` and the view that asked keeps waiting, so a page nobody delivered
/// is a list that never asks again. Nothing here may block on that queue
/// either — the caller is the bridge, and the whole session waits on it — so a
/// full outbox is handed to a task that waits on the connection's own writer.
/// The frame is dropped only when the connection itself is gone, which is the
/// one case where there is nobody left to tell.
///
/// Delivery is therefore by id and not by order: a frame parked here can be
/// overtaken by the next one if that one fits, so two pages of one paged
/// `LoadMessages` can arrive the wrong way round. Every answer names its
/// `RequestId` and a front end matches on it, so nothing is lost. Serializing
/// would mean a spill queue per connection, which buys an ordering nothing
/// reads at the cost of a second buffer per client.
fn answer_now(answer_to: &Outbox, frame: String) {
    use tokio::sync::mpsc::error::TrySendError;
    if let Err(TrySendError::Full(frame)) = answer_to.try_send(frame) {
        let outbox = answer_to.clone();
        spawn_reply(async move {
            let _ = outbox.send(frame).await;
        });
    }
}

/// What a finished download is worth to whoever asked: the key its bytes were
/// cached under, or why not — in terms that side can act on.
///
/// Three failures that were one string. A front end can do nothing with
/// "refused" but show it, and the only question it actually has is whether
/// asking again could work: over the network, yes; against a full disk, no,
/// and the second download would fail exactly as the first did. The session
/// going away is neither — there is nothing to retry against until it comes
/// back — and that is what [`ProtocolError::NoSession`] already means
/// everywhere else in this daemon.
///
/// `store` is the write rather than a call to it, so the one failure that
/// cannot be provoked from a test — a disk with nothing left on it — is still
/// the failure this classifies.
fn finish_download(
    fetched: Result<
        Result<Vec<u8>, oxidezap_session::DownloadFailure>,
        tokio::sync::oneshot::error::RecvError,
    >,
    store: impl FnOnce(Vec<u8>) -> anyhow::Result<String>,
) -> Result<String, ProtocolError> {
    match fetched {
        // The bytes arrived and the cache would not take them. Nothing about
        // that is the network's, and nothing about it is the client's: a full
        // disk, a directory this process may not write into, a cache path
        // that does not resolve. None of them is answered by downloading the
        // same media again. `{e:#}` rather than `{e}` because the context
        // chain is where the actual reason is — the bare error is "renaming
        // into /…/d-ab12", and its source is the one that says why.
        Ok(Ok(bytes)) => store(bytes).map_err(|e| ProtocolError::Failed {
            detail: format!("the download could not be cached: {e:#}"),
            retryable: false,
        }),
        Ok(Err(oxidezap_session::DownloadFailure::Permanent(detail))) => {
            Err(ProtocolError::Failed {
                detail,
                retryable: false,
            })
        }
        Ok(Err(oxidezap_session::DownloadFailure::Transient(detail))) => {
            Err(ProtocolError::Failed {
                detail,
                retryable: true,
            })
        }
        // The session went away mid-download: its sender was dropped with it.
        Err(_) => Err(ProtocolError::NoSession {
            detail: "the session stopped before the download finished".to_string(),
        }),
    }
}

/// The answer to a download, whichever way it went.
///
/// Success names the cache key; failure is the same error frame every other
/// request gets, under the same id.
fn downloaded(id: RequestId, result: Result<String, ProtocolError>) -> String {
    let frame = match result {
        Ok(key) => DaemonMessage::Downloaded { id, key },
        Err(error) => DaemonMessage::Error {
            id: Some(id),
            error,
        },
    };
    // Neither shape can fail to serialize; spelling the fallback out beats an
    // unwrap in a spawned task.
    serde_json::to_string(&frame)
        .unwrap_or_else(|e| format!(r#"{{"type":"error","error":"malformed","detail":"{e}"}}"#))
}

/// One answer to a request that carried its own result.
///
/// Success is the frame; failure is the error frame every other request gets,
/// under the same id. Neither shape can fail to serialize; spelling the
/// fallback out beats an unwrap in a spawned task.
fn answered(id: RequestId, result: Result<DaemonMessage, ProtocolError>) -> String {
    let frame = result.unwrap_or_else(|error| DaemonMessage::Error {
        id: Some(id),
        error,
    });
    serde_json::to_string(&frame)
        .unwrap_or_else(|e| format!(r#"{{"type":"error","error":"malformed","detail":"{e}"}}"#))
}

/// Unique optimistic-send id.
///
/// A millisecond timestamp alone collides on fast double-sends, and the
/// session renames the bubble by this id when the server assigns the real
/// one, so a collision would rename the wrong message.
fn next_local_id() -> String {
    use portable_atomic::AtomicU64;
    use std::sync::atomic::Ordering;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "daemon_{}_{}",
        wacore::time::now_millis(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn sent_message((id, timestamp_ms): (String, i64)) -> DaemonResponse {
    DaemonResponse::MessageSent {
        id,
        timestamp_ms,
        enqueued: false,
    }
}

/// Answer a wire request from the session task that ran it.
///
/// One shape for every awaited mutation: the session's string failure becomes
/// an internal error, a dead executor a dropped connection, and the value the
/// response the caller maps it to. The permit is held until the work it paid
/// for is over, like every other slow action.
fn run_wire<T>(
    answer_to: Outbox,
    id: u64,
    reply: tokio::sync::oneshot::Sender<CommandOutcome>,
    permit: OwnedSemaphorePermit,
    task: impl std::future::Future<Output = Result<Result<T, String>, impl std::fmt::Display>>
    + Send
    + 'static,
    ok: impl FnOnce(T) -> DaemonResponse + Send + 'static,
) {
    run_wire_checked(
        answer_to,
        id,
        reply,
        permit,
        task,
        |value| Ok(ok(value)),
        ApiError::internal,
    );
}

/// [`run_wire`], for answers the value itself can refuse: a session call
/// that returns `Ok` carrying a rejection is not a success to report.
fn run_wire_checked<T, E>(
    answer_to: Outbox,
    id: u64,
    reply: tokio::sync::oneshot::Sender<CommandOutcome>,
    permit: OwnedSemaphorePermit,
    task: impl std::future::Future<Output = Result<Result<T, E>, impl std::fmt::Display>>
    + Send
    + 'static,
    ok: impl FnOnce(T) -> Result<DaemonResponse, ApiError> + Send + 'static,
    err: impl FnOnce(E) -> ApiError + Send + 'static,
) {
    spawn_reply(async move {
        let result = match task.await {
            Ok(Ok(value)) => ok(value),
            Ok(Err(e)) => Err(err(e)),
            Err(e) => Err(ApiError::not_connected(e.to_string())),
        };
        send_wire_result(&answer_to, id, result);
        let _ = reply.send(CommandOutcome::Accepted);
        drop(permit);
    });
}

/// Answer a wire request with a refusal decided here, before any session
/// work starts.
fn refuse_wire(
    answer_to: &Outbox,
    id: u64,
    reply: tokio::sync::oneshot::Sender<CommandOutcome>,
    permit: OwnedSemaphorePermit,
    error: ApiError,
) {
    send_wire_result(answer_to, id, Err(error));
    let _ = reply.send(CommandOutcome::Accepted);
    drop(permit);
}

/// A scheduled publish/cancel acknowledgement as a refusal, or `None` when
/// WhatsApp accepted it. The session hands the SDK enum over as its `Debug`
/// spelling; anything that is not plainly `Accepted` — a rejection, an
/// indeterminate publish, or a spelling this side does not know — must not
/// be reported as success.
enum ScheduledAckRefusal {
    Indeterminate(String),
    Rejected(String),
    Unrecognised(String),
}

fn scheduled_ack_refusal(acknowledgement: &str, what: &str) -> Option<ScheduledAckRefusal> {
    match acknowledgement {
        "Accepted" => None,
        "Indeterminate" => Some(ScheduledAckRefusal::Indeterminate(format!(
            "{what}: WhatsApp gave no conclusive acknowledgement; it may still take effect"
        ))),
        rejected if rejected.starts_with("Rejected") => Some(ScheduledAckRefusal::Rejected(
            format!("{what}: WhatsApp rejected it ({rejected})"),
        )),
        other => Some(ScheduledAckRefusal::Unrecognised(format!(
            "{what}: unrecognised acknowledgement {other:?}"
        ))),
    }
}

fn scheduled_ack_error(acknowledgement: &str, what: &str) -> Option<ApiError> {
    match scheduled_ack_refusal(acknowledgement, what)? {
        ScheduledAckRefusal::Indeterminate(detail) => Some(ApiError::timeout(detail)),
        ScheduledAckRefusal::Rejected(detail) => Some(ApiError::invalid_argument(detail)),
        ScheduledAckRefusal::Unrecognised(detail) => Some(ApiError::internal(detail)),
    }
}

/// The same refusal on the front-end protocol: a rejection is the client's
/// to fix, an indeterminate publish may still take effect (retrying would
/// schedule a second copy, so it is not retryable), and an unrecognised
/// spelling is neither.
fn scheduled_ack_protocol_error(acknowledgement: &str, what: &str) -> Option<ProtocolError> {
    match scheduled_ack_refusal(acknowledgement, what)? {
        ScheduledAckRefusal::Rejected(detail) => Some(ProtocolError::Refused { detail }),
        ScheduledAckRefusal::Indeterminate(detail) | ScheduledAckRefusal::Unrecognised(detail) => {
            Some(ProtocolError::Failed {
                detail,
                retryable: false,
            })
        }
    }
}

/// Combinations of a status request the session has no way to honour.
/// Refused here rather than silently rerouted: mentions only exist on the
/// personal feed, a media post carries no mentions, an audio post ignores
/// both its destination and its caption in the session, and a destination
/// that is neither a group nor a channel would fall through to the
/// personal feed.
fn status_request_error(
    text: &str,
    group_jid: Option<&str>,
    media_path: Option<&str>,
    mentions: &[String],
) -> Option<ApiError> {
    if let Some(target) = group_jid
        && !target.ends_with("@g.us")
        && !target.ends_with("@newsletter")
    {
        return Some(ApiError::invalid_argument(format!(
            "status destination {target} is neither a group (@g.us) nor a channel (@newsletter)"
        )));
    }
    if !mentions.is_empty() && group_jid.is_some() {
        return Some(ApiError::unsupported(
            "status mentions cannot be combined with a group or channel destination",
        ));
    }
    if !mentions.is_empty() && media_path.is_some() {
        return Some(ApiError::unsupported(
            "status mentions cannot be combined with a media post",
        ));
    }
    if let Some(path) = media_path {
        let extension = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "ogg" | "opus" | "m4a" | "mp3") {
            if group_jid.is_some() {
                return Some(ApiError::unsupported(
                    "an audio status cannot be posted to a group or channel",
                ));
            }
            if !text.trim().is_empty() {
                return Some(ApiError::unsupported(
                    "an audio status cannot carry a caption",
                ));
            }
        }
    }
    None
}

/// An omitted duration pins for seven days. Only an unpin produces `None`.
fn wire_pin_duration(
    pin: bool,
    seconds: Option<u32>,
) -> Result<Option<oxidezap_core::PinDuration>, ApiError> {
    use oxidezap_core::PinDuration;
    if !pin {
        return Ok(None);
    }
    let duration = match seconds {
        None | Some(604_800) => PinDuration::Days7,
        Some(0) => PinDuration::Always,
        Some(86_400) => PinDuration::Hours24,
        Some(2_592_000) => PinDuration::Days30,
        Some(other) => {
            return Err(ApiError::invalid_argument(format!(
                "unsupported pin duration {other}s. Use 86400 (24h), 604800 (7d), 2592000 (30d) or 0 (always)"
            )));
        }
    };
    Ok(Some(duration))
}

/// [`run_wire`], for lookups that can miss: `None` is a not-found error,
// not an empty answer.
#[allow(clippy::too_many_arguments)]
fn run_wire_opt<T>(
    answer_to: Outbox,
    id: u64,
    reply: tokio::sync::oneshot::Sender<CommandOutcome>,
    permit: OwnedSemaphorePermit,
    task: impl std::future::Future<Output = Result<Result<Option<T>, String>, impl std::fmt::Display>>
    + Send
    + 'static,
    ok: impl FnOnce(T) -> DaemonResponse + Send + 'static,
    missing: &'static str,
) {
    run_wire_checked(
        answer_to,
        id,
        reply,
        permit,
        task,
        move |value| value.map(ok).ok_or_else(|| ApiError::not_found(missing)),
        ApiError::internal,
    );
}

/// A session contact view as the protocol's contact.
fn contact_to_dto(contact: oxidezap_session::ContactView) -> ContactDto {
    ContactDto {
        canonical_jid: contact.canonical_jid,
        jid: contact.jid,
        name: contact.name,
        push_name: contact.push_name,
        phone: contact.phone,
        is_business: contact.is_business,
        alias: contact.alias,
        tags: contact.tags,
    }
}

/// A group-list row as the protocol's group.
fn group_entry_to_dto(group: oxidezap_session::GroupListEntry) -> GroupDto {
    GroupDto {
        jid: group.jid,
        subject: group.subject,
        description: None,
        owner_jid: None,
        participant_count: group.participant_count,
        announce_only: false,
        locked: false,
        participants: Vec::new(),
        ..Default::default()
    }
}

/// Full group metadata as the protocol's group.
fn group_details_to_dto(group: oxidezap_session::GroupDetails) -> GroupDto {
    GroupDto {
        jid: group.jid,
        subject: group.subject,
        description: group.description,
        owner_jid: group.owner_jid,
        participant_count: group.participant_count,
        announce_only: group.announce_only,
        locked: group.locked,
        participants: group
            .participants
            .into_iter()
            .map(|p| GroupParticipantDto {
                jid: p.jid,
                is_admin: p.is_admin,
                is_superadmin: p.is_superadmin,
                name: p.name,
                is_self: p.is_self,
                is_contact: p.is_contact,
                status_count: p.status_count,
            })
            .collect(),
        creation_time_secs: group.creation_time_secs,
        picture_url: group.picture_url,
        my_role: group.my_role,
        admin_count: group.admin_count,
        non_admin_count: group.non_admin_count,
        membership_approval: group.membership_approval,
        member_add_mode: group.member_add_mode,
        member_link_mode: group.member_link_mode,
        ephemeral_seconds: group.ephemeral_seconds,
        no_frequently_forwarded: group.no_frequently_forwarded,
        is_community: group.is_community,
        parent_community_jid: group.parent_community_jid,
        is_announcement_group: group.is_announcement_group,
        is_general_chat: group.is_general_chat,
        stats: group.stats.map(|s| oxidezap_wire::dto::GroupStatsDto {
            media: s.media,
            docs: s.docs,
            links: s.links,
            audio: s.audio,
            starred: s.starred,
        }),
        lists: group.lists,
        member_changes: group.member_changes,
    }
}

/// A stored poll as the protocol's poll, including decrypted vote tallies.
fn poll_view_to_dto(poll: oxidezap_session::PollView) -> PollDto {
    let mut tallies = poll.tallies.map(Vec::into_iter);
    PollDto {
        id: poll.id,
        chat_jid: poll.chat_jid,
        question: poll.question,
        options: poll
            .options
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                // A missing tally stays unknown; only a present tally
                // carries a count, voters and an anonymous remainder.
                let tally = tallies.as_mut().and_then(Iterator::next);
                PollOptionDto {
                    index: index as u32,
                    name,
                    vote_count: tally.as_ref().map(|t| t.count),
                    voters: tally.as_ref().map_or_else(Vec::new, |t| t.voters.clone()),
                    anonymous_votes: tally.and_then(|t| t.anonymous),
                }
            })
            .collect(),
        selectable_count: poll.selectable_count,
        is_quiz: poll.is_quiz,
    }
}

/// Merge one channel metadata response onto the summary already held.
///
/// The response is partial, so a field it does not carry must not erase
/// state the daemon already knows: `muted` is tri-state — absent means
/// unknown, not an explicit unmute, which is why the session only writes
/// mute metadata when the field is present — and an empty name says
/// nothing either. Everything else the summary holds (preview, unread,
/// pin, archive, preferences) is not the response's to reset, so it is
/// left untouched. The descriptive [`oxidezap_core::ChannelInfo`] fields
/// are the response's own and replace wholesale, as they do in the store.
/// Returns whether anything changed.
fn merge_channel_metadata(summary: &mut ChatSummary, view: &oxidezap_session::ChannelView) -> bool {
    let mut changed = false;
    if let Some(muted) = view.muted {
        let target = muted.then_some(i64::MAX);
        if summary.muted_until_ms != target {
            summary.muted_until_ms = target;
            changed = true;
        }
    }
    if !view.name.is_empty() && summary.name != view.name {
        summary.name = view.name.clone();
        changed = true;
    }
    let prev = summary.channel_info.as_ref();
    let new_info = oxidezap_core::ChannelInfo {
        description: view
            .description
            .clone()
            .or_else(|| prev.and_then(|p| p.description.clone())),
        subscriber_count: prev
            .map_or(0, |p| p.subscriber_count)
            .max(view.subscriber_count),
        role: view.role,
        verified: view.verified || prev.is_some_and(|p| p.verified),
        invite_code: view
            .invite_code
            .clone()
            .or_else(|| prev.and_then(|p| p.invite_code.clone())),
        picture_url: view
            .picture_url
            .clone()
            .or_else(|| prev.and_then(|p| p.picture_url.clone())),
        following: view.following,
        category: view
            .category
            .clone()
            .or_else(|| prev.and_then(|p| p.category.clone())),
    };
    if summary.channel_info.as_ref() != Some(&new_info) {
        summary.channel_info = Some(new_info);
        changed = true;
    }
    changed
}

/// The live change one channel metadata response publishes: merged onto
/// the summary already held when there is one, so joining or creating a
/// channel the hub already knows cannot reset its mute, pin, unread or
/// preview to a fresh summary's defaults; a channel new to the hub is
/// inserted as the response describes it.
fn channel_metadata_change(
    existing: Option<ChatSummary>,
    view: &oxidezap_session::ChannelView,
    reads: &mut ReadTracker,
) -> Change {
    match existing {
        Some(mut summary) => {
            merge_channel_metadata(&mut summary, view);
            Change::live(DaemonEvent::ChatUpdated(summary))
        }
        None => Change::live(chat_updated(&view.clone().into_chat(), reads).event),
    }
}

/// A subscribed channel as the protocol's channel.
fn channel_view_to_dto(channel: oxidezap_session::ChannelView) -> ChannelDto {
    let role = match channel.role {
        oxidezap_core::ChannelRole::Owner => "owner",
        oxidezap_core::ChannelRole::Admin => "admin",
        oxidezap_core::ChannelRole::Subscriber => "subscriber",
        oxidezap_core::ChannelRole::Guest => "guest",
    };
    ChannelDto {
        is_muted: channel.muted,
        jid: channel.jid,
        name: channel.name,
        description: channel.description,
        subscriber_count: channel.subscriber_count,
        picture_url: channel.picture_url,
        role: Some(role.to_string()),
        verified: channel.verified,
        invite_code: channel.invite_code,
        following: channel.following,
        category: channel.category,
        reaction_codes: channel.reaction_codes,
    }
}

/// A profile as the protocol's profile.
fn profile_view_to_dto(profile: oxidezap_session::ProfileView) -> oxidezap_wire::dto::ProfileDto {
    oxidezap_wire::dto::ProfileDto {
        jid: profile.jid,
        name: profile.name,
        about: profile.about,
        picture_url: profile.picture_url,
        picture_status: Some(profile.picture_status.to_owned()),
        pn_jid: profile.pn_jid,
        lid: profile.lid,
        pn_source: profile.pn_source.map(str::to_owned),
        lid_source: profile.lid_source.map(str::to_owned),
        username: profile.username,
        verified_name: profile.verified_name,
        is_business: profile.is_business,
    }
}

fn run_command_ack(
    reply: tokio::sync::oneshot::Sender<CommandOutcome>,
    permit: OwnedSemaphorePermit,
    task: impl std::future::Future<Output = Result<Result<(), String>, impl std::fmt::Display>>
    + Send
    + 'static,
) {
    spawn_reply(async move {
        let outcome = match task.await {
            Ok(Ok(())) => CommandOutcome::Accepted,
            Ok(Err(error)) => CommandOutcome::Refused(error),
            Err(error) => CommandOutcome::NoSession(error.to_string()),
        };
        let _ = reply.send(outcome);
        drop(permit);
    });
}

fn send_wire_result(answer_to: &Outbox, id: u64, result: Result<DaemonResponse, ApiError>) {
    let envelope = match result {
        Ok(data) => ResponseEnvelope::success(id, data),
        Err(err) => ResponseEnvelope::error(Some(id), err),
    };
    if let Ok(line) = serde_json::to_string(&envelope) {
        answer_now(answer_to, line);
    }
}

fn mutation_answer<T, E: std::fmt::Display>(
    id: RequestId,
    result: Result<Result<T, String>, E>,
) -> Result<DaemonMessage, ProtocolError> {
    match result {
        Ok(Ok(_)) => Ok(DaemonMessage::Accepted { id: Some(id) }),
        Ok(Err(detail)) => Err(ProtocolError::Refused { detail }),
        Err(error) => Err(ProtocolError::NoSession {
            detail: format!("session stopped before the message action finished: {error}"),
        }),
    }
}

fn forward_answer<E: std::fmt::Display>(
    id: RequestId,
    result: Result<Result<(), oxidezap_session::ForwardFailure>, E>,
) -> Result<DaemonMessage, ProtocolError> {
    match result {
        Ok(Ok(())) => Ok(DaemonMessage::Accepted { id: Some(id) }),
        Ok(Err(error)) if error.sent > 0 => Err(ProtocolError::PartialForward {
            sent: error.sent,
            detail: error.detail,
        }),
        Ok(Err(error)) => Err(ProtocolError::Refused {
            detail: error.detail,
        }),
        Err(error) => Err(ProtocolError::NoSession {
            detail: format!("session stopped before the forward finished: {error}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oxidezap_core::{OutgoingMedia, UiEvent, fixtures};
    use oxidezap_ipc::{DaemonMessage, ProtocolError};
    use oxidezap_session::WhatsAppClient;

    use super::super::tests::{bridge, loaded, message, received, saturate, stored_chat};
    use super::*;

    #[test]
    fn receipt_reaction_keeps_target_separate_from_sender() {
        let dto = reaction_dto(oxidezap_session::ReactionView {
            target_author: Some(fixtures::PEER.into()),
            sender_jid: "10002@lid".into(),
            sender_name: None,
            is_contact: false,
            emoji: "👍".into(),
            timestamp_ms: None,
        });
        assert_eq!(dto.target_author.as_deref(), Some(fixtures::PEER));
        assert_eq!(dto.sender_jid, "10002@lid");
    }

    #[test]
    fn partial_forward_answer_keeps_the_delivered_prefix_as_data() {
        assert_eq!(
            forward_answer(
                41,
                Ok::<_, std::convert::Infallible>(Err(oxidezap_session::ForwardFailure {
                    sent: 3,
                    detail: "network error".into(),
                })),
            ),
            Err(ProtocolError::PartialForward {
                sent: 3,
                detail: "network error".into(),
            })
        );
    }

    #[test]
    fn only_an_accepted_schedule_acknowledgement_is_a_success() {
        assert!(scheduled_ack_error("Accepted", "scheduled message m1").is_none());
        for ack in [
            "Rejected { code: \"479\" }",
            "Indeterminate",
            "SomethingNew",
        ] {
            let error = scheduled_ack_error(ack, "scheduled message m1 (reveal key k1)")
                .unwrap_or_else(|| panic!("{ack} reported as success"));
            assert!(
                error.message.contains("m1") && error.message.contains("k1"),
                "{ack}: ids lost in {error:?}"
            );
        }
    }

    #[test]
    fn status_combinations_the_session_cannot_honour_are_refused() {
        let group = Some("120363000000000099@g.us");
        let channel = Some("120363000000000099@newsletter");
        let mention = vec!["559900000001@s.whatsapp.net".to_string()];
        // Honoured combinations stay allowed.
        assert!(status_request_error("oi", None, None, &mention).is_none());
        assert!(status_request_error("oi", group, None, &[]).is_none());
        assert!(status_request_error("oi", channel, Some("a.jpg"), &[]).is_none());
        assert!(status_request_error("", None, Some("a.ogg"), &[]).is_none());
        // Each silent reroute/drop is refused instead.
        assert!(status_request_error("oi", group, None, &mention).is_some());
        assert!(status_request_error("oi", channel, None, &mention).is_some());
        assert!(status_request_error("oi", None, Some("a.jpg"), &mention).is_some());
        assert!(status_request_error("", group, Some("a.MP3"), &[]).is_some());
        assert!(status_request_error("caption", None, Some("a.ogg"), &[]).is_some());
        assert!(
            status_request_error(
                "oi",
                Some("559900000001@s.whatsapp.net"),
                Some("a.jpg"),
                &[]
            )
            .is_some()
        );
    }

    #[test]
    fn unsupported_pin_durations_are_refused_not_rounded_to_seven_days() {
        for seconds in [None, Some(0), Some(86_400), Some(604_800), Some(2_592_000)] {
            let pin = wire_pin_duration(true, seconds).unwrap().unwrap();
            assert_eq!(pin.as_secs(), seconds.unwrap_or(604_800));
        }
        for bad in [Some(1), Some(86_401), Some(1_209_600)] {
            assert!(wire_pin_duration(true, bad).is_err(), "{bad:?}");
        }
        assert_eq!(wire_pin_duration(false, Some(1)).unwrap(), None);
    }

    #[test]
    fn profile_mapping_preserves_identity_provenance_and_picture_outcome() {
        let dto = profile_view_to_dto(oxidezap_session::ProfileView {
            jid: "100000001@lid".into(),
            pn_jid: Some("15550001111@s.whatsapp.net".into()),
            lid: Some("100000001@lid".into()),
            pn_source: Some("protocol"),
            lid_source: Some("request"),
            picture_status: "not_authorized",
            username: Some("synthetic_user".into()),
            is_business: Some(true),
            ..Default::default()
        });
        assert_eq!(dto.pn_source.as_deref(), Some("protocol"));
        assert_eq!(dto.lid_source.as_deref(), Some("request"));
        assert_eq!(dto.pn_jid.as_deref(), Some("15550001111@s.whatsapp.net"));
        assert_eq!(dto.picture_status.as_deref(), Some("not_authorized"));
        assert_eq!(dto.username.as_deref(), Some("synthetic_user"));
        assert_eq!(dto.is_business, Some(true));
    }

    #[tokio::test]
    async fn offline_media_reads_hit_only_the_account_cache_and_refuse_misses() {
        let bridge = bridge();
        let client = client();
        let cache = crate::media::AccountMedia::new(bridge.hub.account_id());
        let mut hash = vec![0x71; 32];
        hash[..4].copy_from_slice(&std::process::id().to_be_bytes());
        let mut media = oxidezap_core::DownloadableMedia {
            direct_path: "/synthetic-never-fetch".into(),
            media_key: vec![0; 32],
            file_enc_sha256: hash,
            file_sha256: Vec::new(),
            static_url: None,
            is_thumbnail: false,
            file_length: 3,
            mime_type: "image/png".into(),
            duration_secs: None,
            download_type: wacore::download::MediaType::Image,
        };
        let local = crate::media::download_key(media.content_hash()).unwrap();
        let key = cache.put_owned(&local, vec![1, 2, 3]).unwrap();
        assert!(
            !crate::media::AccountMedia::new(oxidezap_core::AccountId::new(2).unwrap()).claim(&key)
        );
        let (outbox, mut answers) = tokio::sync::mpsc::channel(4);
        assert_eq!(
            bridge.download(&client, 1, media.clone(), Some("unrelated"), outbox.clone()),
            CommandOutcome::Accepted
        );
        assert!(matches!(
            serde_json::from_str::<DaemonMessage>(&answers.try_recv().unwrap()).unwrap(),
            DaemonMessage::Downloaded { id: 1, .. }
        ));
        assert_eq!(
            bridge.download(&client, 3, media.clone(), Some(&key), outbox.clone()),
            CommandOutcome::Accepted
        );
        assert!(matches!(
            serde_json::from_str::<DaemonMessage>(&answers.try_recv().unwrap()).unwrap(),
            DaemonMessage::Error {
                id: Some(3),
                error: ProtocolError::NoSession { .. }
            }
        ));
        assert_eq!(crate::media::take(&key), Some(vec![1, 2, 3]));
        media.file_enc_sha256[31] ^= 1;
        assert_eq!(
            bridge.download(&client, 2, media, None, outbox),
            CommandOutcome::Accepted
        );
        assert!(matches!(
            serde_json::from_str::<DaemonMessage>(&answers.try_recv().unwrap()).unwrap(),
            DaemonMessage::Error {
                id: Some(2),
                error: ProtocolError::NoSession { .. }
            }
        ));
        client.close(Duration::from_secs(1)).await;
    }

    /// A session that has never been started.
    ///
    /// [`WhatsAppClient::new`] builds the executor and nothing else — it opens
    /// no store and reaches no network — so it is exactly what these tests
    /// need: the thing `act` hands work to, with no account behind it. It has
    /// to be let go of through [`WhatsAppClient::close`] rather than dropped,
    /// because it owns a Tokio runtime and tokio refuses to drop one inside an
    /// async context.
    fn client() -> WhatsAppClient {
        WhatsAppClient::new().expect("an executor")
    }

    /// A bridge that believes it is connected.
    ///
    /// Everything that takes a permit also needs the network, and `act`
    /// refuses those outright when the hub says the account is unreachable —
    /// so without this every test below would be answered `NoSession` before
    /// it reached the line it is about.
    fn connected() -> Bridge {
        let mut bridge = bridge();
        bridge.observe(UiEvent::Connected);
        bridge
    }

    /// A key nothing else in this process is using.
    ///
    /// The media cache is one directory shared by everything running as this
    /// user, tests in other crates included, so a fixed key would have two
    /// tests writing over each other's payload.
    fn staged_key(what: &str) -> String {
        use portable_atomic::AtomicU64;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        // Under the account the test bridge serves (`StateHub::new` is the
        // legacy one): a send consumes only a payload its own account staged.
        oxidezap_ipc::account_staged_key(
            oxidezap_core::AccountId::LEGACY,
            &format!(
                "act-test-{what}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
        )
    }

    fn send_media(upload: &str) -> Action {
        Action::SendMedia(oxidezap_ipc::SendMedia {
            view_once: false,
            jid: fixtures::PEER.to_string(),
            upload: upload.to_string(),
            kind: OutgoingMedia::Image,
            mime_type: "image/jpeg".to_string(),
            file_name: "foto.jpg".to_string(),
            caption: None,
            local_id: Some("local-1".to_string()),
            quoted: None,
        })
    }

    fn send_audio(upload: &str) -> Action {
        Action::SendAudio(oxidezap_ipc::SendAudio {
            jid: fixtures::PEER.to_string(),
            upload: upload.to_string(),
            duration_secs: 3,
            waveform: vec![1, 2, 3],
            local_id: Some("local-2".to_string()),
            quoted: None,
            view_once: false,
        })
    }

    fn send_text() -> Action {
        Action::SendText(oxidezap_ipc::SendText {
            view_once: false,
            jid: fixtures::PEER.to_string(),
            text: "oi".to_string(),
            local_id: None,
            quoted: None,
        })
    }

    fn send_reaction() -> Action {
        Action::SendReaction(oxidezap_ipc::SendReaction {
            chat_jid: fixtures::PEER.to_string(),
            message_id: "3EB0A".to_string(),
            emoji: "👍".to_string(),
        })
    }

    /// The refusal for being busy asks the client to retry, so it must not
    /// have spent what the retry would need. `media::take` removes the only
    /// copy of a staged payload: taking it before the permit meant "retry
    /// shortly" destroyed the file, and the retry was answered "stage it
    /// before sending" for a file that had just been staged.
    #[tokio::test]
    async fn a_busy_daemon_refuses_a_file_send_without_eating_the_file() {
        let key = staged_key("media");
        crate::media::put(&key, b"os bytes que alguem quer enviar").expect("a staged payload");

        let mut bridge = connected();
        let client = client();
        let held = saturate(&bridge);

        let outcome = bridge.act(&client, send_media(&key)).await;
        assert!(
            matches!(&outcome, CommandOutcome::Busy(detail) if detail.contains("in flight")),
            "expected a busy answer, got {outcome:?}"
        );
        assert!(
            crate::media::has(&key),
            "the busy answer ate the payload it asked the client to send again"
        );

        // And the retry the refusal asked for goes through, which is the
        // whole of what the promise is worth.
        drop(held);
        assert_eq!(
            bridge.act(&client, send_media(&key)).await,
            CommandOutcome::Accepted
        );
        assert!(
            !crate::media::has(&key),
            "an accepted send takes the payload with it"
        );
        client.close(Duration::from_secs(1)).await;
    }

    /// The same rule for a voice note, which takes its payload on this very
    /// thread rather than off it.
    #[tokio::test]
    async fn a_busy_daemon_refuses_a_voice_note_without_eating_the_recording() {
        let key = staged_key("audio");
        crate::media::put(&key, b"uma gravacao").expect("a staged payload");

        let mut bridge = connected();
        let client = client();
        let held = saturate(&bridge);

        let outcome = bridge.act(&client, send_audio(&key)).await;
        assert!(
            matches!(&outcome, CommandOutcome::Busy(detail) if detail.contains("in flight")),
            "expected a busy answer, got {outcome:?}"
        );
        assert!(crate::media::has(&key), "the busy answer ate the recording");

        drop(held);
        assert_eq!(
            bridge.act(&client, send_audio(&key)).await,
            CommandOutcome::Accepted
        );
        client.close(Duration::from_secs(1)).await;
    }

    /// A send naming a key nothing was staged under is a different answer
    /// from a busy daemon, and it says what to do about it.
    #[tokio::test]
    async fn a_send_naming_nothing_staged_is_told_to_stage_it() {
        let mut bridge = connected();
        let client = client();
        let key = staged_key("absent");

        let outcome = bridge.act(&client, send_media(&key)).await;
        assert!(
            matches!(&outcome, CommandOutcome::Refused(detail) if detail.contains("stage it")),
            "got {outcome:?}"
        );
        client.close(Duration::from_secs(1)).await;
    }

    /// The permit decides whether the work runs at all, so a command that
    /// cannot get one is refused rather than queued behind work nobody can
    /// see.
    #[tokio::test]
    async fn a_command_that_cannot_get_a_permit_is_refused() {
        let mut bridge = connected();
        let client = client();
        let _held = saturate(&bridge);

        assert_eq!(bridge.act(&client, send_text()).await, too_busy());
        client.close(Duration::from_secs(1)).await;
    }

    /// A reaction holds a permit like a send does: a busy refusal — not a
    /// queued send — when none is free, and accepted once one is.
    #[tokio::test]
    async fn a_reaction_without_a_free_permit_is_refused() {
        let mut bridge = connected();
        let client = client();
        let held = saturate(&bridge);

        assert_eq!(bridge.act(&client, send_reaction()).await, too_busy());

        drop(held);
        assert_eq!(
            bridge.act(&client, send_reaction()).await,
            CommandOutcome::Accepted
        );
        client.close(Duration::from_secs(1)).await;
    }

    /// A vote is taken, not staged: there is no bubble to un-draw on
    /// refusal, so the session takes it and a ballot it cannot cast is a
    /// log line rather than an outcome. Here there is no session at all,
    /// and the answer is still acceptance — the failure has nowhere to go
    /// that the voter could act on.
    #[tokio::test]
    async fn a_vote_is_accepted_and_cast_off_the_command_path() {
        let mut bridge = connected();
        let client = client();

        let outcome = bridge
            .act(
                &client,
                Action::VotePoll(oxidezap_ipc::VotePoll {
                    chat_jid: fixtures::PEER.to_string(),
                    poll_id: "3EB0C".to_string(),
                    selected_option_indices: vec![0],
                }),
            )
            .await;
        assert_eq!(outcome, CommandOutcome::Accepted);
        client.close(Duration::from_secs(1)).await;
    }

    /// Everything that touches the account is refused while there is none,
    /// and the answer says which of the two kinds of "no" this is.
    #[tokio::test]
    async fn a_send_without_a_connection_is_no_session() {
        let mut bridge = bridge();
        let client = client();

        let outcome = bridge.act(&client, send_text()).await;
        assert!(
            matches!(outcome, CommandOutcome::NoSession(_)),
            "got {outcome:?}"
        );
        client.close(Duration::from_secs(1)).await;
    }

    #[tokio::test]
    async fn the_early_offline_gate_marks_rejected_call_placeholders_unrecorded() {
        let mut bridge = bridge();
        let client = client();
        let mut updates = bridge.hub.subscribe();
        let (reply, answered) = tokio::sync::oneshot::channel();
        bridge
            .execute(
                &client,
                SessionCommand {
                    action: Action::Call(CallAction::Start {
                        jid: fixtures::PEER.to_owned(),
                        video: false,
                        placeholder_id: "ui-refused".into(),
                    }),
                    reply,
                },
            )
            .await;
        assert!(matches!(
            answered.await.unwrap(),
            CommandOutcome::NoSession(_)
        ));
        assert!(bridge.hub.call_state().is_unrecorded("ui-refused"));
        assert!(updates.try_recv().is_ok());
        client.close(Duration::from_secs(1)).await;
    }

    #[tokio::test]
    async fn mutations_after_disconnect_answer_without_starting_work() {
        let mut bridge = bridge();
        let client = client();
        let (answer_to, mut answers) = tokio::sync::mpsc::channel(2);
        for action in [
            Action::EditMessage {
                id: 42,
                request: oxidezap_ipc::EditMessage {
                    jid: fixtures::PEER.to_string(),
                    message_id: "EDIT".into(),
                    new_text: "replacement".into(),
                },
                answer_to: answer_to.clone(),
            },
            Action::RevokeMessage {
                id: 42,
                request: oxidezap_ipc::RevokeMessage {
                    jid: fixtures::PEER.to_string(),
                    message_id: "DELETE".into(),
                    for_everyone: true,
                },
                answer_to: answer_to.clone(),
            },
        ] {
            let (reply, completed) = tokio::sync::oneshot::channel();
            assert!(bridge.begin_slow(&client, action, reply).is_none());
            let frame: DaemonMessage =
                serde_json::from_str(&answers.try_recv().expect("correlated answer")).unwrap();
            assert!(matches!(
                frame,
                DaemonMessage::Error {
                    id: Some(42),
                    error: ProtocolError::NoSession { .. }
                }
            ));
            assert_eq!(completed.await.unwrap(), CommandOutcome::Accepted);
        }
        client.close(Duration::from_secs(1)).await;
    }

    /// A store read is answered from a task of its own, so reaching this arm
    /// at all is a routing mistake rather than something a client did.
    #[tokio::test]
    async fn a_store_read_that_reaches_the_command_path_is_refused() {
        let mut bridge = connected();
        let client = client();

        let outcome = bridge
            .act(
                &client,
                Action::MarkStatusWatched(oxidezap_ipc::MarkStatusWatched {
                    message_ids: vec!["3EB0".to_string()],
                }),
            )
            .await;
        assert!(
            matches!(&outcome, CommandOutcome::Refused(detail) if detail.contains("wrong path")),
            "got {outcome:?}"
        );
        client.close(Duration::from_secs(1)).await;
    }

    /// A read is bounded by what the requester saw, and a chat this side has
    /// never heard of bounds nothing.
    #[test]
    fn a_read_for_an_unknown_chat_is_refused() {
        let bridge = bridge();
        let refusal = bridge
            .read_plan(fixtures::PEER, Some("3EB0"), None)
            .expect_err("no such chat");
        assert!(refusal.contains("no such chat"), "{refusal}");
    }

    #[test]
    fn deferred_read_refuses_a_new_same_second_sibling_before_receipts_leave() {
        let mut bridge = bridge();
        for id in ["first", "later"] {
            bridge.observe(received(
                fixtures::PEER,
                message(id, fixtures::PEER, 10, false, false),
                None,
            ));
        }
        for id in ["first", "later"] {
            assert!(bridge.read_plan(fixtures::PEER, Some(id), Some(1)).is_err());
        }
        assert_eq!(bridge.reads().take_receipts(fixtures::PEER).len(), 2);
        assert!(
            bridge
                .read_plan(fixtures::PEER, Some("first"), Some(2))
                .is_ok()
        );
    }

    /// Naming a message from an older second is a requester that has fallen
    /// behind, and clearing a whole second on its word would consume the
    /// arrivals it has not seen.
    #[test]
    fn a_read_naming_a_message_the_requester_did_not_see_is_refused() {
        let mut bridge = bridge();
        bridge.observe(received(
            fixtures::PEER,
            message("m1", fixtures::PEER, 10, false, false),
            None,
        ));
        bridge.observe(received(
            fixtures::PEER,
            message("m2", fixtures::PEER, 20, false, false),
            None,
        ));

        let refusal = bridge
            .read_plan(fixtures::PEER, Some("m1"), None)
            .expect_err("the preview is behind");
        assert!(
            refusal.contains("take a snapshot and ask again"),
            "{refusal}"
        );

        // The newest second is an honest claim, and it is what bounds the
        // read.
        let (boundary, _) = bridge
            .read_plan(fixtures::PEER, Some("m2"), None)
            .expect("a plan");
        assert_eq!(boundary.expect("a boundary").0, 20);
    }

    /// A chat marked unread by hand has nothing behind it, and refusing that
    /// would leave the badge impossible to clear.
    #[test]
    fn a_chat_with_nothing_behind_it_can_still_be_cleared() {
        let mut bridge = bridge();
        bridge.observe(loaded(vec![stored_chat(fixtures::PEER, 0, vec![])]));

        let (boundary, _) = bridge
            .read_plan(fixtures::PEER, None, None)
            .expect("a plan");
        assert!(boundary.is_none(), "there is nothing to bound");
    }

    /// The bytes arrived and the cache would not take them. Nothing about
    /// that is worth a second download: the disk is as full as it was.
    #[test]
    fn a_download_that_could_not_be_cached_is_not_worth_asking_again() {
        let answer = finish_download(Ok(Ok(vec![1, 2, 3])), |_| {
            Err(anyhow::anyhow!("No space left on device")
                .context("writing /run/oxidezap/media/w-1.0"))
        });
        match answer {
            Err(ProtocolError::Failed { detail, retryable }) => {
                assert!(!retryable, "a full disk is not fixed by downloading again");
                assert!(
                    detail.contains("No space left on device"),
                    "the reason is buried in the context chain: {detail}"
                );
            }
            other => panic!("expected a failure that cannot be retried, got {other:?}"),
        }
    }

    #[test]
    fn expired_media_is_not_a_reconnect_retry() {
        let answer = finish_download(
            Ok(Err(oxidezap_session::DownloadFailure::Permanent(
                "expired".into(),
            ))),
            |_| panic!("no bytes"),
        );
        assert!(matches!(
            answer,
            Err(ProtocolError::Failed {
                retryable: false,
                ..
            })
        ));
    }

    /// The network, on the other hand, is worth another go — and this is the
    /// distinction the front end had no way to make.
    #[test]
    fn a_download_that_failed_on_the_network_is_worth_asking_again() {
        let answer = finish_download(
            Ok(Err(oxidezap_session::DownloadFailure::Transient(
                "connection reset by peer".to_string(),
            ))),
            |_| panic!("nothing was downloaded, so nothing is written"),
        );
        assert_eq!(
            answer,
            Err(ProtocolError::Failed {
                detail: "connection reset by peer".to_string(),
                retryable: true,
            })
        );
    }

    /// And the third is neither: there is nothing to retry against until the
    /// account is back, which is what `NoSession` says everywhere else.
    #[test]
    fn a_session_that_went_away_mid_download_is_no_session() {
        let (tx, rx) =
            tokio::sync::oneshot::channel::<Result<Vec<u8>, oxidezap_session::DownloadFailure>>();
        drop(tx);
        let answer = finish_download(rx.blocking_recv(), |_| panic!("nothing to write"));
        assert!(
            matches!(answer, Err(ProtocolError::NoSession { .. })),
            "got {answer:?}"
        );
    }

    /// The happy path still answers with the key the bytes were filed under,
    /// which is how the asker fetches them.
    #[test]
    fn a_download_that_landed_answers_with_its_key() {
        let answer = finish_download(Ok(Ok(vec![7])), |bytes| {
            assert_eq!(bytes, vec![7]);
            Ok("d-abc".to_string())
        });
        assert_eq!(answer, Ok("d-abc".to_string()));
    }

    /// The bit has to survive the wire, or the daemon is the only side that
    /// knows it. This is the frame a front end actually reads.
    #[test]
    fn the_frame_a_client_reads_carries_whether_to_retry() {
        let parse = |frame: &str| match serde_json::from_str::<DaemonMessage>(frame) {
            Ok(DaemonMessage::Error { error, .. }) => error,
            other => panic!("expected an error frame, got {other:?}"),
        };

        let network = parse(&downloaded(
            7,
            Err(ProtocolError::Failed {
                detail: "connection reset by peer".to_string(),
                retryable: true,
            }),
        ));
        let disk = parse(&downloaded(
            8,
            Err(ProtocolError::Failed {
                detail: "the download could not be cached: No space left on device".to_string(),
                retryable: false,
            }),
        ));

        assert_ne!(
            network, disk,
            "the two failures a client has to tell apart read identically"
        );
        assert!(matches!(
            network,
            ProtocolError::Failed {
                retryable: true,
                ..
            }
        ));
        assert!(matches!(
            disk,
            ProtocolError::Failed {
                retryable: false,
                ..
            }
        ));
    }
    #[test]
    fn channel_wire_preserves_known_mute_and_unknown_settings() {
        for muted in [Some(true), Some(false), None] {
            let dto = super::channel_view_to_dto(oxidezap_session::ChannelView {
                jid: "120363000000000002@newsletter".into(),
                name: "Example".into(),
                muted,
                description: None,
                subscriber_count: 1,
                picture_url: None,
                role: oxidezap_core::ChannelRole::Subscriber,
                verified: false,
                invite_code: None,
                following: true,
                category: None,
                reaction_codes: None,
            });
            assert_eq!(dto.is_muted, muted);
            let value = serde_json::to_value(dto).unwrap();
            if let Some(muted) = muted {
                assert_eq!(value["is_muted"], muted);
            } else {
                assert!(value.get("is_muted").is_none());
            }
        }
        let older: oxidezap_wire::dto::ChannelDto = serde_json::from_str(
            r#"{"jid":"120363000000000002@newsletter","name":"Example","description":null,"subscriber_count":1,"picture_url":null}"#,
        ).unwrap();
        assert_eq!(older.is_muted, None);
    }

    fn channel_view(muted: Option<bool>, name: &str) -> oxidezap_session::ChannelView {
        oxidezap_session::ChannelView {
            jid: "120363000000000002@newsletter".into(),
            name: name.into(),
            muted,
            description: Some("News".into()),
            subscriber_count: 42,
            picture_url: None,
            role: oxidezap_core::ChannelRole::Subscriber,
            verified: true,
            invite_code: Some("abc".into()),
            following: true,
            category: Some("Tech".into()),
            reaction_codes: None,
        }
    }

    /// A muted, pinned channel with unread posts and no preview yet: the
    /// summary a partial metadata response must not reset.
    fn known_channel() -> ChatSummary {
        ChatSummary {
            jid: "120363000000000002@newsletter".into(),
            name: "Known".into(),
            unread: 3,
            manually_unread: true,
            last_message: None,
            pinned_at_ms: Some(1_700_000_000_000),
            muted_until_ms: Some(i64::MAX),
            group_hierarchy: None,
            archived: true,
            is_saved_contact: false,
            is_favorite: true,
            label_ids: vec!["lbl-1".into()],
            ephemeral_expiration: None,
            channel_info: None,
        }
    }

    #[test]
    fn channel_metadata_without_a_mute_field_keeps_the_known_mute() {
        let mut summary = known_channel();
        assert!(merge_channel_metadata(
            &mut summary,
            &channel_view(None, "")
        ));
        assert_eq!(summary.muted_until_ms, Some(i64::MAX), "absent is unknown");
        assert_eq!(summary.name, "Known", "an empty name says nothing");
        assert_eq!(summary.unread, 3);
        assert!(summary.manually_unread);
        assert_eq!(summary.pinned_at_ms, Some(1_700_000_000_000));
        assert!(summary.archived);
        assert!(summary.is_favorite);
        assert_eq!(summary.label_ids, vec!["lbl-1"]);
        let info = summary
            .channel_info
            .as_ref()
            .expect("descriptive fields land");
        assert_eq!(info.subscriber_count, 42);
        assert_eq!(info.description.as_deref(), Some("News"));

        // The same response again changes nothing.
        assert!(!merge_channel_metadata(
            &mut summary,
            &channel_view(None, "")
        ));
        assert_eq!(summary.muted_until_ms, Some(i64::MAX));
    }

    #[test]
    fn channel_metadata_with_a_mute_field_applies_it() {
        let mut summary = known_channel();
        assert!(merge_channel_metadata(
            &mut summary,
            &channel_view(Some(false), "Renamed")
        ));
        assert_eq!(summary.muted_until_ms, None, "explicit unmute clears");
        assert_eq!(summary.name, "Renamed");

        assert!(merge_channel_metadata(
            &mut summary,
            &channel_view(Some(true), "Renamed")
        ));
        assert_eq!(summary.muted_until_ms, Some(i64::MAX));
    }

    #[test]
    fn joining_a_known_channel_merges_instead_of_resetting_it() {
        let mut reads = ReadTracker::default();
        let change = channel_metadata_change(
            Some(known_channel()),
            &channel_view(None, "Known"),
            &mut reads,
        );
        let DaemonEvent::ChatUpdated(summary) = change.event else {
            panic!("a channel merge publishes a summary");
        };
        assert_eq!(summary.muted_until_ms, Some(i64::MAX));
        assert_eq!(summary.unread, 3);
        assert_eq!(summary.pinned_at_ms, Some(1_700_000_000_000));
        assert!(summary.archived);

        // A channel new to the hub is inserted as described, mute included
        // only when the response actually carries it.
        for (muted, expected) in [(Some(true), true), (None, false)] {
            let change = channel_metadata_change(None, &channel_view(muted, "New"), &mut reads);
            let DaemonEvent::ChatUpdated(summary) = change.event else {
                panic!("a new channel publishes a summary");
            };
            assert_eq!(
                summary
                    .muted_until_ms
                    .is_some_and(|until| until > 1_700_000_000_000),
                expected
            );
            assert_eq!(summary.name, "New");
        }
    }
}
