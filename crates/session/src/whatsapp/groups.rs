//! Who is in a group, for the surfaces that name them.
//!
//! The membership list is not something this side can derive. A chat's
//! `participants` map fills as senders are *seen*, so it answers "who has
//! spoken here lately" and nothing else — a fifty-person group with one
//! recent sender has one entry in it, and the header that once counted them
//! said "1 members".
//!
//! The connection is what knows, and it already does: the library keeps a
//! participant list per group because the *send* path needs one, patches it
//! as membership notifications arrive, and invalidates it when the server
//! says its snapshot is stale. That list is what this asks for.

use whatsapp_rust::wacore_binary::jid::{Jid, JidExt as _};

use oxidezap_core::{GroupMember, GroupRoster};

use super::WhatsAppClient;
use super::history::own_jids;
use crate::exec::Task;

fn admin_addresses(
    participants: &[whatsapp_rust::features::GroupParticipant],
) -> std::collections::BTreeSet<String> {
    participants
        .iter()
        .filter(|p| p.is_admin())
        .flat_map(|p| [Some(&p.jid), p.lid.as_ref(), p.phone_number.as_ref()])
        .flatten()
        .map(|jid| jid.to_non_ad_string())
        .collect()
}

pub(super) fn group_settings(
    meta: &whatsapp_rust::features::GroupMetadata,
    mine: &[String],
) -> oxidezap_core::GroupSettings {
    use whatsapp_rust::features::{MemberAddMode, MemberShareHistoryMode};
    let admins = admin_addresses(&meta.participants);
    oxidezap_core::GroupSettings {
        subject: meta.subject.clone().filter(|s| !s.trim().is_empty()),
        announcement: meta.is_announcement,
        own_admin: mine.iter().any(|jid| admins.contains(jid)),
        admins,
        locked: meta.is_locked,
        add_members: meta
            .member_add_mode
            .map(|mode| mode == MemberAddMode::AllMemberAdd),
        share_history: meta
            .member_share_history_mode
            .map(|mode| mode == MemberShareHistoryMode::AllMemberShare),
        membership_approval: meta.membership_approval,
    }
}

enum RosterRead {
    CacheOnly,
    AllowNetwork,
}

impl WhatsAppClient {
    /// Everyone in `jid`, named the way every other surface names them.
    ///
    /// Through [`Groups::routing_info`], the cache-preferred participant
    /// lookup exposed by the companion upstream API PR. Repeated opens are
    /// therefore served from the existing routing cache; only cache misses
    /// reach the network.
    ///
    /// Names come from the [`NameBook`](crate::names::NameBook) like a
    /// bubble's do, so the same person is not "Ana" over their message and a
    /// number in the line above it. A member nobody has ever named is
    /// returned nameless: drawing a stranger is the renderer's job, here for
    /// the reason it is everywhere else in this crate.
    pub fn group_roster(&self, jid: String) -> Task<Result<GroupRoster, String>> {
        self.group_roster_from(jid, RosterRead::AllowNetwork)
    }

    /// Read durable membership without a routing lookup or network fallback.
    pub fn cached_group_roster(&self, jid: String) -> Task<Result<GroupRoster, String>> {
        self.group_roster_from(jid, RosterRead::CacheOnly)
    }

    fn group_roster_from(
        &self,
        jid: String,
        source: RosterRead,
    ) -> Task<Result<GroupRoster, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = jid.parse().map_err(|_| "not a chat address".to_string())?;
            if !group.is_group() {
                return Err("not a group".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let info = match source {
                RosterRead::AllowNetwork => live
                    .client
                    .groups()
                    .routing_info(&group)
                    .await
                    .map_err(|error| error.to_string())?,
                RosterRead::CacheOnly => {
                    let bytes = live
                        .client
                        .persistence_manager()
                        .backend()
                        .get_group_metadata(&group.to_string())
                        .await
                        .map_err(|error| error.to_string())?
                        .ok_or("Group members are not cached locally; WhatsApp is offline")?;
                    std::sync::Arc::new(
                        serde_json::from_slice::<wacore::client::context::GroupRoutingInfo>(&bytes)
                            .map_err(|error| error.to_string())?,
                    )
                }
            };
            // Both of this account's addresses, because a group addresses its
            // members by LID or by number depending on how it was created,
            // and "You" has to be recognised under either.
            let mine = own_jids(&live.client);
            let mut members = Vec::with_capacity(info.participants.len());
            for participant in &info.participants {
                let is_self = mine.contains(&participant.to_non_ad_string());
                // Not looked up for this account: it is drawn as "You", and
                // asking would put the owner's own address-book entry — or
                // their number — in a line about everybody else.
                let name = if is_self {
                    None
                } else {
                    live.names.known(&live.client, participant, None).await
                };
                members.push(GroupMember {
                    jid: participant.to_string(),
                    name,
                    is_self,
                });
            }
            Ok(GroupRoster {
                jid: group.to_string(),
                members,
            })
        })
    }

    /// Every group this account participates in, by subject.
    ///
    /// The participating query always reaches the server, so there is no
    /// cached variant to opt out of and no refresh flag to honour: listing is
    /// the refresh.
    pub fn list_groups(&self) -> Task<Result<Vec<GroupListEntry>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let participating = live
                .client
                .groups()
                .list_participating()
                .await
                .map_err(|e| e.to_string())?;
            let mut groups: Vec<GroupListEntry> = participating
                .into_iter()
                .map(|meta| GroupListEntry {
                    jid: meta.id.to_string(),
                    subject: meta.subject.unwrap_or_default(),
                    participant_count: meta.participant_count.unwrap_or_default() as usize,
                })
                .collect();
            groups.sort_by(|a, b| a.subject.cmp(&b.subject));
            Ok(groups)
        })
    }

    /// Full metadata for one group: subject, description, owner, roles.
    pub fn get_group_info(&self, group_jid: String) -> Task<Result<GroupDetails, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            if !group.is_group() {
                return Err("not a group".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let meta = live
                .client
                .groups()
                .fetch_metadata(&group)
                .await
                .map_err(|e| e.to_string())?;
            let mine = own_jids(&live.client);
            let since_ms = whatsapp_rust::wacore::time::now_millis().saturating_sub(86_400_000);
            let status_counts = live
                .chat_store
                .active_status_counts(since_ms)
                .await
                .unwrap_or_default();
            let mut participants = Vec::with_capacity(meta.participants.len());
            let mut my_role = None;
            let mut admin_count = 0usize;
            for p in &meta.participants {
                let is_self = [Some(&p.jid), p.lid.as_ref(), p.phone_number.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|j| mine.contains(&j.to_non_ad_string()));
                if p.is_admin() {
                    admin_count += 1;
                }
                if is_self {
                    my_role = Some(if p.is_super_admin() {
                        "superadmin"
                    } else if p.is_admin() {
                        "admin"
                    } else {
                        "member"
                    });
                }
                let aliases: Vec<Jid> = [Some(&p.jid), p.lid.as_ref(), p.phone_number.as_ref()]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect();
                let mut is_contact = false;
                let mut name = None;
                for alias in &aliases {
                    if let Ok(Some(c)) = live.chat_store.contact(alias).await {
                        let saved = c
                            .full_name
                            .clone()
                            .or(c.first_name.clone())
                            .or(c.business_name.clone());
                        if saved.is_some() {
                            is_contact = true;
                        }
                        name = name.or(saved).or(c.push_name);
                    }
                }
                if name.is_none() && !is_self {
                    name = live.names.known(&live.client, &p.jid, None).await;
                }
                let status_count = aliases
                    .iter()
                    .filter_map(|j| status_counts.get(&j.to_non_ad_string()))
                    .copied()
                    .max()
                    .unwrap_or(0);
                participants.push(GroupParticipantView {
                    jid: p.jid.to_string(),
                    is_admin: p.is_admin(),
                    is_superadmin: p.is_super_admin(),
                    name,
                    is_self,
                    is_contact,
                    status_count,
                });
            }

            let picture_url = live
                .client
                .groups()
                .get_profile_pictures(
                    vec![group.clone()],
                    whatsapp_rust::wacore::iq::groups::PictureType::Preview,
                )
                .await
                .ok()
                .and_then(|v| v.into_iter().find_map(|p| p.url));

            let stats = live.chat_store.chat_media_stats(&group).await.ok();

            let lists = match live.client.labels().view_all().await {
                Ok(view) => {
                    let group_str = group.to_non_ad_string();
                    view.memberships
                        .iter()
                        .filter(|m| m.chat_jid.to_non_ad_string() == group_str)
                        .filter_map(|m| {
                            view.labels
                                .iter()
                                .find(|l| l.id == m.label_id)
                                .map(|l| l.name.clone())
                        })
                        .collect()
                }
                Err(_) => Vec::new(),
            };

            let member_changes = live
                .chat_store
                .messages(&group, None, 300)
                .await
                .map(|rows| {
                    rows.into_iter()
                        .rev()
                        .filter_map(|m| m.group_membership.as_ref().map(|e| e.summary()))
                        .take(15)
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();

            let participant_count = meta
                .participant_count
                .map(|c| c as usize)
                .unwrap_or(meta.participants.len());
            let (admin_count, non_admin_count) =
                role_counts(admin_count, meta.participants.len(), participant_count);
            // `member_add_mode` lives on the announcement subgroup (the
            // write path targets it); the parent's copy is stale or absent.
            let member_add_mode = if meta.is_parent_group {
                match announcement_subgroup(&live.client, &group).await {
                    Ok(announce) => live
                        .client
                        .groups()
                        .fetch_metadata(&announce)
                        .await
                        .ok()
                        .and_then(|m| m.member_add_mode)
                        .map(|m| m.as_str().to_string()),
                    Err(_) => None,
                }
            } else {
                meta.member_add_mode.map(|m| m.as_str().to_string())
            };
            Ok(GroupDetails {
                jid: meta.id.to_string(),
                subject: meta.subject.clone().unwrap_or_default(),
                description: meta.description.clone(),
                owner_jid: meta.creator.as_ref().map(|j| j.to_string()).or_else(|| {
                    meta.participants
                        .iter()
                        .find(|p| p.is_super_admin())
                        .map(|p| p.jid.to_string())
                }),
                participant_count,
                participants,
                announce_only: meta.is_announcement,
                locked: meta.is_locked,
                creation_time_secs: meta.creation_time,
                picture_url,
                my_role: my_role.map(str::to_string),
                admin_count,
                non_admin_count,
                membership_approval: meta.membership_approval,
                member_add_mode,
                member_link_mode: meta.member_link_mode.map(|m| m.as_str().to_string()),
                ephemeral_seconds: meta.ephemeral.and_then(|e| e.expiration),
                no_frequently_forwarded: meta.no_frequently_forwarded,
                is_community: meta.is_parent_group,
                parent_community_jid: meta.parent_group_jid.as_ref().map(|j| j.to_string()),
                is_announcement_group: meta.is_default_sub_group,
                is_general_chat: meta.is_general_chat,
                stats,
                lists,
                member_changes,
            })
        })
    }

    /// Edit one group property (announce, locked, approval, add-mode,
    /// link-mode, ephemeral, no-forwarded).
    pub fn set_group_setting(
        &self,
        group_jid: String,
        setting: String,
        value: String,
    ) -> Task<Result<(), String>> {
        use whatsapp_rust::wacore::iq::groups::{
            MemberAddMode, MemberLinkMode, MembershipApprovalMode,
        };

        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let on = || -> Result<bool, String> {
                match value.trim().to_ascii_lowercase().as_str() {
                    "true" | "on" | "1" | "yes" => Ok(true),
                    "false" | "off" | "0" | "no" => Ok(false),
                    other => Err(format!("expected on/off, got {other:?}")),
                }
            };
            let groups = live.client.groups();
            match setting.trim().to_ascii_lowercase().as_str() {
                "announce" | "restricted" => groups.set_announce(&group, on()?).await,
                "locked" => groups.set_locked(&group, on()?).await,
                "approval" | "membership_approval" => {
                    let mode = if on()? {
                        MembershipApprovalMode::On
                    } else {
                        MembershipApprovalMode::Off
                    };
                    groups.set_membership_approval(&group, mode).await
                }
                "add_mode" | "member_add_mode" => {
                    let mode = match value.trim() {
                        "admins" | "admin_add" => MemberAddMode::AdminAdd,
                        "all" | "all_member_add" => MemberAddMode::AllMemberAdd,
                        other => return Err(format!("expected admins|all, got {other:?}")),
                    };
                    let target =
                        resolve_community_announcement_if_parent(&live.client, &group).await?;
                    groups.set_member_add_mode(&target, mode).await
                }
                "link_mode" | "member_link_mode" => {
                    let _ = MemberLinkMode::AdminLink;
                    let mode = match value.trim() {
                        "admins" | "admin_link" => MemberLinkMode::AdminLink,
                        "all" | "all_member_link" => MemberLinkMode::AllMemberLink,
                        other => return Err(format!("expected admins|all, got {other:?}")),
                    };
                    groups.set_member_link_mode(&group, mode).await
                }
                "ephemeral" | "disappearing" => {
                    let secs: u32 = value
                        .trim()
                        .parse()
                        .map_err(|_| format!("invalid seconds: {value}"))?;
                    groups.set_ephemeral(&group, secs).await
                }
                "no_forwarded" | "no_frequently_forwarded" => {
                    groups.set_no_frequently_forwarded(&group, on()?).await
                }
                other => return Err(format!("unknown group setting {other:?}")),
            }
            .map_err(|e| e.to_string())
        })
    }

    /// Create a community (parent group).
    pub fn create_community(
        &self,
        name: String,
        description: Option<String>,
    ) -> Task<Result<String, String>> {
        use whatsapp_rust::features::CreateCommunityOptions;
        use whatsapp_rust::wacore::iq::groups::GroupDescription;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let mut options = CreateCommunityOptions::new(name).map_err(|e| e.to_string())?;
            if let Some(text) = description.filter(|d| !d.trim().is_empty()) {
                options = options
                    .with_description(GroupDescription::new(text).map_err(|e| e.to_string())?);
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let created = live
                .client
                .community()
                .create(options)
                .await
                .map_err(|e| e.to_string())?;
            Ok(created.metadata.id.to_string())
        })
    }

    /// Subgroups of a community.
    pub fn list_community_subgroups(
        &self,
        community_jid: String,
    ) -> Task<Result<Vec<CommunitySubgroupView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let subgroups = live
                .client
                .community()
                .get_subgroups(&community)
                .await
                .map_err(|e| e.to_string())?;
            Ok(subgroups
                .into_iter()
                .map(|s| CommunitySubgroupView {
                    jid: s.id.to_string(),
                    is_announcement: s.is_default_sub_group(),
                    is_general_chat: s.is_general_chat(),
                    is_hidden: s.is_hidden_group(),
                    participant_count: s.participant_count.unwrap_or_default(),
                    subject: s.subject,
                })
                .collect())
        })
    }

    /// Link (or unlink) an existing group to a community.
    pub fn link_community_group(
        &self,
        community_jid: String,
        group_jid: String,
        unlink: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let community_api = live.client.community();
            if unlink {
                let res = community_api
                    .unlink_subgroups(&community, &[group], false)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(f) = res.failed_groups.first() {
                    return Err(format!("unlink failed for {} (code {})", f.jid, f.code));
                }
            } else {
                let res = community_api
                    .link_subgroups(&community, &[group])
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(f) = res.failed_groups.first() {
                    return Err(format!("link failed for {} (code {})", f.jid, f.code));
                }
            }
            Ok(())
        })
    }

    /// Set a group or community's profile picture from a local image file.
    pub fn set_group_picture(
        &self,
        group_jid: String,
        file_path: String,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let bytes = std::fs::read(&file_path)
                .map_err(|e| format!("could not read {file_path}: {e}"))?;
            if bytes.is_empty() {
                return Err("image file is empty".to_string());
            }
            // The SDK sends these bytes as a JPEG profile picture without
            // checking; convert PNG/WebP/GIF instead of mislabeling them.
            let bytes = crate::media::jpeg_picture_bytes(bytes)?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .groups()
                .set_profile_picture(&group, bytes.into())
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Remove a group or community's profile picture.
    pub fn remove_group_picture(&self, group_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .groups()
                .remove_profile_picture(&group)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Fetch group metadata from an invite URL or code without joining.
    pub fn get_group_invite_info(&self, invite_code: String) -> Task<Result<GroupDetails, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let meta = live
                .client
                .groups()
                .get_invite_info(&invite_code)
                .await
                .map_err(|e| e.to_string())?;
            let listed_admins = meta.participants.iter().filter(|p| p.is_admin()).count();
            let participants = meta
                .participants
                .iter()
                .map(|p| GroupParticipantView {
                    jid: p.jid.to_string(),
                    is_admin: p.is_admin(),
                    is_superadmin: p.is_super_admin(),
                    name: None,
                    is_self: false,
                    is_contact: false,
                    status_count: 0,
                })
                .collect();
            let participant_count = meta
                .participant_count
                .map(|c| c as usize)
                .unwrap_or(meta.participants.len());
            let (admin_count, non_admin_count) =
                role_counts(listed_admins, meta.participants.len(), participant_count);
            Ok(GroupDetails {
                jid: meta.id.to_string(),
                subject: meta.subject.clone().unwrap_or_default(),
                description: meta.description.clone(),
                owner_jid: meta.creator.as_ref().map(|j| j.to_string()).or_else(|| {
                    meta.participants
                        .iter()
                        .find(|p| p.is_super_admin())
                        .map(|p| p.jid.to_string())
                }),
                participant_count,
                participants,
                announce_only: meta.is_announcement,
                locked: meta.is_locked,
                creation_time_secs: meta.creation_time,
                picture_url: None,
                my_role: None,
                admin_count,
                non_admin_count,
                membership_approval: meta.membership_approval,
                member_add_mode: meta.member_add_mode.map(|m| m.as_str().to_string()),
                member_link_mode: meta.member_link_mode.map(|m| m.as_str().to_string()),
                ephemeral_seconds: meta.ephemeral.and_then(|e| e.expiration),
                no_frequently_forwarded: meta.no_frequently_forwarded,
                is_community: meta.is_parent_group,
                parent_community_jid: meta.parent_group_jid.as_ref().map(|j| j.to_string()),
                is_announcement_group: meta.is_default_sub_group,
                is_general_chat: meta.is_general_chat,
                stats: None,
                lists: Vec::new(),
                member_changes: Vec::new(),
            })
        })
    }

    /// Accept a Group Invite V4 message (either from a stored `group_invite_message`
    /// identified by `(chat_jid, message_id)` or explicit V4 parameters).
    pub fn accept_group_invite_v4(
        &self,
        chat_jid: Option<String>,
        message_id: Option<String>,
        group_jid: Option<String>,
        invite_code: Option<String>,
        expiration: Option<i64>,
        admin_jid: Option<String>,
    ) -> Task<Result<JoinGroupView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            // Half a stored-message reference is a mistake, not a request
            // to ignore it and join whatever the explicit fields name.
            if chat_jid.is_some() != message_id.is_some() {
                return Err("provide both --chat and --id, or neither".to_string());
            }
            let (resolved_group, resolved_code, resolved_exp, resolved_admin) = if let (
                Some(chat_s),
                Some(msg_id),
            ) =
                (chat_jid.as_deref(), message_id.as_deref())
            {
                let chat: Jid = chat_s
                    .parse()
                    .map_err(|_| "invalid --chat JID".to_string())?;
                let stored = live
                    .chat_store
                    .message(&chat, msg_id)
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?
                    .ok_or_else(|| "invite message not found in local store".to_string())?;
                let proto = stored
                    .message
                    .as_deref()
                    .ok_or_else(|| "invite message has no protobuf payload".to_string())?;
                let base = oxidezap_chat_store::normalized_message(proto);
                let invite = base
                    .group_invite_message
                    .as_option()
                    .ok_or_else(|| "message is not a group_invite_message (v4)".to_string())?;
                let g = group_jid
                    .or_else(|| invite.group_jid.clone())
                    .ok_or_else(|| "group_invite_message is missing group_jid".to_string())?;
                let c = invite_code
                    .or_else(|| invite.invite_code.clone())
                    .ok_or_else(|| "group_invite_message is missing invite_code".to_string())?;
                let exp = expiration.or(invite.invite_expiration).unwrap_or(0);
                let admin = match admin_jid {
                    Some(a) => parse_participant(&a)?,
                    None => stored.sender_jid,
                };
                (
                    g.parse::<Jid>()
                        .map_err(|_| "invalid group_jid".to_string())?,
                    c,
                    exp,
                    admin,
                )
            } else {
                let g = group_jid
                    .ok_or_else(|| "provide --chat + --id or --group/--code/--admin".to_string())?
                    .parse::<Jid>()
                    .map_err(|_| "invalid --group JID".to_string())?;
                let c = invite_code.ok_or_else(|| "missing --code".to_string())?;
                let exp = expiration.unwrap_or(0);
                let admin = parse_participant(
                    admin_jid
                        .as_deref()
                        .ok_or_else(|| "missing --admin".to_string())?,
                )?;
                (g, c, exp, admin)
            };

            match live
                .client
                .groups()
                .join_with_invite_v4(
                    &resolved_group,
                    &resolved_code,
                    resolved_exp,
                    &resolved_admin,
                )
                .await
                .map_err(|e| e.to_string())?
            {
                whatsapp_rust::JoinGroupResult::Joined(jid) => Ok(JoinGroupView {
                    jid: jid.to_string(),
                    pending_approval: false,
                }),
                whatsapp_rust::JoinGroupResult::PendingApproval(jid) => Ok(JoinGroupView {
                    jid: jid.to_string(),
                    pending_approval: true,
                }),
            }
        })
    }

    /// Allow or disallow non-admin members from suggesting new subgroups in a community.
    pub fn set_community_allow_suggestions(
        &self,
        community_jid: String,
        enabled: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .community()
                .set_allow_subgroup_suggestions(&community, enabled)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Transfer community ownership (superadmin role) to another participant.
    pub fn transfer_community_ownership(
        &self,
        community_jid: String,
        new_owner_jid: String,
    ) -> Task<Result<(), String>> {
        use whatsapp_rust::features::MexRequest;
        use whatsapp_rust::wacore::iq::mex::MexDoc;
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            let new_owner = parse_participant(&new_owner_jid)?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let doc = MexDoc {
                name: whatsapp_rust::wacore::iq::mex_operations::transfer_community_ownership::NAME,
                id: whatsapp_rust::wacore::iq::mex_operations::transfer_community_ownership::DOC_ID,
            };
            let req = MexRequest::new_raw(
                doc,
                &[],
                serde_json::json!({
                    "input": {
                        "group_id": community.to_string(),
                        "users": [
                            {
                                "id": new_owner.to_string(),
                                "role": "SUPERADMIN"
                            }
                        ]
                    }
                }),
            );
            let resp = live
                .client
                .mex()
                .execute(req)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(errors) = resp.errors.filter(|e| !e.is_empty()) {
                return Err(format!("transfer ownership rejected: {:?}", errors));
            }
            Ok(())
        })
    }

    /// Leave (exit) a community.
    pub fn leave_community(&self, community_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .community()
                .leave(&community)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Deactivate (delete) a community. Subgroups are unlinked but not deleted.
    pub fn deactivate_community(&self, community_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .community()
                .deactivate(&community)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Post text to a community's announcement group.
    pub fn send_community_announcement(
        &self,
        community_jid: String,
        text: String,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let community: Jid = community_jid
                .parse()
                .map_err(|_| "not a community address".to_string())?;
            if text.trim().is_empty() {
                return Err("announcement text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let subgroups = live
                .client
                .community()
                .get_subgroups(&community)
                .await
                .map_err(|e| e.to_string())?;
            let announce = subgroups
                .into_iter()
                .find(|s| s.is_default_sub_group())
                .map(|s| s.id)
                .ok_or_else(|| "community has no announcement group".to_string())?;
            let result = live
                .client
                .send_text(announce.clone(), text)
                .await
                .map_err(|e| e.to_string())?;
            let now = oxidezap_core::time::now_utc();
            let _ = live.chat_store.record_outgoing(
                &announce,
                result.message_id.as_str(),
                &result.message,
                now,
            );
            Ok((result.message_id.to_string(), now.timestamp_millis()))
        })
    }

    /// Create a group with phone numbers or JIDs as initial participants.
    ///
    /// Returns the new group's JID. Bare digit strings are read as phone
    /// numbers, like the CLI documents them.
    pub fn create_group(
        &self,
        subject: String,
        participants: Vec<String>,
    ) -> Task<Result<String, String>> {
        use whatsapp_rust::wacore::iq::groups::{GroupCreateOptions, GroupParticipantOptions};

        let session = self.session.clone();
        self.exec.spawn(async move {
            if subject.is_empty() {
                return Err("group subject must not be empty".to_string());
            }
            let mut options = Vec::with_capacity(participants.len());
            for raw in &participants {
                let jid = parse_participant(raw)?;
                options.push(GroupParticipantOptions::new(jid));
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let created = live
                .client
                .groups()
                .create_group(GroupCreateOptions::new(subject).with_participants(options))
                .await
                .map_err(|e| e.to_string())?;
            Ok(created.metadata.id.to_string())
        })
    }

    /// Rename a group (its subject/topic).
    pub fn set_group_topic(&self, group_jid: String, topic: String) -> Task<Result<(), String>> {
        use whatsapp_rust::wacore::iq::groups::GroupSubject;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let subject = GroupSubject::new(topic).map_err(|e| e.to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .groups()
                .set_subject(&group, subject)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Replace a group's description. An empty description clears it.
    pub fn set_group_description(
        &self,
        group_jid: String,
        description: String,
    ) -> Task<Result<(), String>> {
        use whatsapp_rust::features::PreviousDescription;
        use whatsapp_rust::wacore::iq::groups::GroupDescription;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let description = if description.is_empty() {
                None
            } else {
                Some(GroupDescription::new(description).map_err(|e| e.to_string())?)
            };
            live.client
                .groups()
                .set_description(&group, description, PreviousDescription::Resolve)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Add, remove, promote or demote one participant.
    ///
    /// Returns how many of the server's per-participant answers succeeded:
    /// membership changes are partial by nature, and a bare unit would hide
    /// the half that did not apply.
    ///
    /// One participant per call, so no success at all is a failure, not an
    /// empty success: the server accepted the stanza and refused the change,
    /// and the refusal reason is what the caller needs. The daemon's answer
    /// used to discard the count and reply `Ack`, which told the CLI that
    /// adding somebody worked when the group had refused them.
    pub fn manage_group_participant(
        &self,
        group_jid: String,
        participant_jid: String,
        action: ParticipantChange,
    ) -> Task<Result<usize, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let participant = parse_participant(&participant_jid)?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let groups = live.client.groups();
            let answers = match action {
                ParticipantChange::Add => {
                    let target =
                        resolve_community_announcement_if_parent(&live.client, &group).await?;
                    groups
                        .add_participants(&target, &[participant])
                        .await
                        .map_err(|e| e.to_string())?
                }
                ParticipantChange::Remove => groups
                    .remove_participants(&group, &[participant])
                    .await
                    .map_err(|e| e.to_string())?,
                ParticipantChange::Promote => groups
                    .promote_participants(&group, &[participant])
                    .await
                    .map_err(|e| e.to_string())?,
                ParticipantChange::Demote => groups
                    .demote_participants(&group, &[participant])
                    .await
                    .map_err(|e| e.to_string())?,
            };
            let applied = answers.iter().filter(|a| a.is_ok()).count();
            if applied == 0 {
                // Each field is the server's own word for why, and any of them
                // is more useful than the bare "did not work". `add_request`
                // is a V4 invite the phone has to approve, which is a refusal
                // with a next step rather than a dead end.
                let reason = answers
                    .first()
                    .map(|a| {
                        let code = a
                            .error
                            .as_deref()
                            .or(a.status.as_deref())
                            .unwrap_or("refused");
                        match &a.add_request {
                            Some(request) => format!(
                                "the group refused the change ({code}); it needs an invite approval ({})",
                                request.code
                            ),
                            None => format!("the group refused the change ({code})"),
                        }
                    })
                    .unwrap_or_else(|| "the group refused the change".to_string());
                return Err(reason);
            }
            Ok(applied)
        })
    }

    /// Fetch (and optionally reset) a group's invite link.
    pub fn get_group_invite_link(
        &self,
        group_jid: String,
        reset: bool,
    ) -> Task<Result<String, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .groups()
                .get_invite_link(&group, reset)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Join a group through its invite code.
    pub fn join_group(&self, invite_code: String) -> Task<Result<JoinGroupView, String>> {
        use whatsapp_rust::wacore::iq::groups::JoinGroupResult;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            match live
                .client
                .groups()
                .join_with_invite_code(&invite_code)
                .await
                .map_err(|e| e.to_string())?
            {
                JoinGroupResult::Joined(jid) => Ok(JoinGroupView {
                    jid: jid.to_string(),
                    pending_approval: false,
                }),
                JoinGroupResult::PendingApproval(jid) => Ok(JoinGroupView {
                    jid: jid.to_string(),
                    pending_approval: true,
                }),
            }
        })
    }

    /// Leave a group.
    pub fn leave_group(&self, group_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .groups()
                .leave(group)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Set announce-only (admins send) and locked (admins edit info) modes.
    pub fn set_group_permissions(
        &self,
        group_jid: String,
        announce_only: bool,
        locked: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let groups = live.client.groups();
            groups
                .set_announce(&group, announce_only)
                .await
                .map_err(|e| e.to_string())?;
            groups
                .set_locked(&group, locked)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Pending membership requests for a group.
    pub fn list_group_join_requests(
        &self,
        group_jid: String,
    ) -> Task<Result<Vec<JoinRequestView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let requests = live
                .client
                .groups()
                .get_membership_requests(&group)
                .await
                .map_err(|e| e.to_string())?;
            Ok(requests
                .into_iter()
                .map(|r| JoinRequestView {
                    jid: r.jid.to_string(),
                    request_time_secs: r.request_time,
                })
                .collect())
        })
    }

    /// Approve or reject one pending membership request.
    pub fn manage_group_join_request(
        &self,
        group_jid: String,
        participant_jid: String,
        approve: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "not a group address".to_string())?;
            let participant = parse_participant(&participant_jid)?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let groups = live.client.groups();
            if approve {
                groups
                    .approve_membership_requests(&group, &[participant])
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                groups
                    .reject_membership_requests(&group, &[participant])
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }
}

/// One group in the participating set.
#[derive(Debug, Clone)]
pub struct GroupListEntry {
    pub jid: String,
    pub subject: String,
    pub participant_count: usize,
}

/// Full metadata for one group.
#[derive(Debug, Clone)]
pub struct GroupDetails {
    pub jid: String,
    pub subject: String,
    pub description: Option<String>,
    pub owner_jid: Option<String>,
    pub participant_count: usize,
    pub participants: Vec<GroupParticipantView>,
    pub announce_only: bool,
    pub locked: bool,
    pub creation_time_secs: Option<u64>,
    pub picture_url: Option<String>,
    pub my_role: Option<String>,
    /// `None` when the participant list is partial: a count derived from
    /// it would present the listed subset as the whole roster.
    pub admin_count: Option<usize>,
    pub non_admin_count: Option<usize>,
    pub membership_approval: bool,
    pub member_add_mode: Option<String>,
    pub member_link_mode: Option<String>,
    pub ephemeral_seconds: Option<u32>,
    pub no_frequently_forwarded: bool,
    pub is_community: bool,
    pub parent_community_jid: Option<String>,
    pub is_announcement_group: bool,
    pub is_general_chat: bool,
    pub stats: Option<oxidezap_chat_store::ChatMediaStats>,
    pub lists: Vec<String>,
    pub member_changes: Vec<String>,
}

/// One subgroup of a community.
#[derive(Debug, Clone)]
pub struct CommunitySubgroupView {
    pub jid: String,
    pub subject: String,
    pub participant_count: u32,
    pub is_announcement: bool,
    pub is_general_chat: bool,
    pub is_hidden: bool,
}

/// One member with its role.
#[derive(Debug, Clone)]
pub struct GroupParticipantView {
    pub jid: String,
    pub is_admin: bool,
    pub is_superadmin: bool,
    pub name: Option<String>,
    pub is_self: bool,
    pub is_contact: bool,
    pub status_count: u32,
}

/// What to do to a group participant.
#[derive(Debug, Clone, Copy)]
pub enum ParticipantChange {
    Add,
    Remove,
    Promote,
    Demote,
}

/// One pending membership request.
#[derive(Debug, Clone)]
pub struct JoinRequestView {
    pub jid: String,
    pub request_time_secs: Option<u64>,
}

/// What joining through an invite code produced.
#[derive(Debug, Clone)]
pub struct JoinGroupView {
    pub jid: String,
    pub pending_approval: bool,
}

/// In WhatsApp Communities, `member_add_mode` and adding new members live on
/// the community's announcement subgroup rather than the parent group JID.
async fn announcement_subgroup(
    client: &whatsapp_rust::Client,
    community: &Jid,
) -> Result<Jid, String> {
    let subgroups = client
        .community()
        .get_subgroups(community)
        .await
        .map_err(|e| format!("could not list community subgroups: {e}"))?;
    subgroups
        .into_iter()
        .find(|s| s.is_default_sub_group())
        .map(|s| s.id)
        .ok_or_else(|| "community has no announcement group".to_string())
}

/// The group a community operation actually targets. Once metadata says
/// `group` is a community parent, falling back to it sends the request to
/// a group that does not carry the setting; that is an error, not a target.
async fn resolve_community_announcement_if_parent(
    client: &whatsapp_rust::Client,
    group: &Jid,
) -> Result<Jid, String> {
    if let Ok(meta) = client.groups().fetch_metadata(group).await
        && meta.is_parent_group
    {
        return announcement_subgroup(client, group).await;
    }
    Ok(group.clone())
}

/// Role counts only when the listed participants are the whole roster.
fn role_counts(
    listed_admins: usize,
    listed: usize,
    participant_count: usize,
) -> (Option<usize>, Option<usize>) {
    if listed >= participant_count {
        (
            Some(listed_admins),
            Some(listed.saturating_sub(listed_admins)),
        )
    } else {
        (None, None)
    }
}

/// A JID or a phone number, the way a script passes people.
///
/// The phone branch accepts only phone punctuation, not any string that
/// happens to contain enough digits. Stripping to digits from arbitrary text
/// made `user5511999999999` and `contato:5511999999999` resolve to a real
/// number, and a group mutation aimed at a typo would then act on whichever
/// person that number belongs to. What is allowed is a valid JID, or a string
/// built from `+`, digits, spaces, `-`, `(` and `)` with at least eight
/// digits, which is what a phone number looks like however it is written.
pub(super) fn parse_participant(raw: &str) -> Result<Jid, String> {
    if let Ok(jid) = raw.parse::<Jid>() {
        return Ok(jid);
    }
    let looks_like_a_phone_number = raw
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'));
    if looks_like_a_phone_number {
        let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
        if digits.len() >= 8 {
            return Ok(Jid::pn(&digits));
        }
    }
    Err(format!("not a JID or phone number: {raw}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A partial participant list must not present its subset as the
    /// roster's role counts.
    #[test]
    fn group_admin_identity_includes_both_address_families_and_ignores_devices() {
        use whatsapp_rust::features::{GroupParticipant, ParticipantType};
        let mut admin = GroupParticipant::new("123@lid".parse().unwrap());
        admin.phone_number = Some("456:8@s.whatsapp.net".parse().unwrap());
        admin.participant_type = ParticipantType::SuperAdmin;
        let mut member = GroupParticipant::new("789@lid".parse().unwrap());
        member.participant_type = ParticipantType::Member;
        let admins = admin_addresses(&[admin, member]);
        assert!(admins.contains("456@s.whatsapp.net"));
        assert!(admins.contains("123@lid"));
        assert!(!admins.contains("789@lid"));
    }

    #[test]
    fn role_counts_are_unknown_for_a_partial_roster() {
        assert_eq!(role_counts(2, 10, 10), (Some(2), Some(8)));
        assert_eq!(role_counts(0, 0, 300), (None, None));
        assert_eq!(role_counts(1, 5, 300), (None, None));
    }

    #[test]
    fn a_jid_is_read_as_itself() {
        let jid = parse_participant("559900000001@s.whatsapp.net").expect("a JID");
        assert_eq!(jid.user, "559900000001");
    }

    /// Every way a phone number is written, with the punctuation dropped.
    #[test]
    fn a_phone_number_is_read_from_its_punctuation() {
        for raw in [
            "559900000001",
            "+55 99 0000-0001",
            "(55) 990000-0001",
            "+559900000001",
        ] {
            let jid = parse_participant(raw).expect(raw);
            assert_eq!(jid.user, "559900000001", "{raw}");
        }
    }

    /// Text is not a phone number: without this, a label with enough digits
    /// in it resolved to whoever that number belongs to, and a group change
    /// aimed at a typo landed on a stranger.
    #[test]
    fn text_with_digits_in_it_is_not_a_phone_number() {
        for raw in [
            "user5511999999999",
            "contato:5511999999999",
            "5511999999999x",
            "abc12345678",
            "5511999999999@s.whatsapp.net extra",
        ] {
            assert!(parse_participant(raw).is_err(), "{raw} was accepted");
        }
    }

    /// A number too short to be one is refused rather than sent to the
    /// server, which would answer a change for nobody.
    #[test]
    fn too_few_digits_is_not_a_phone_number() {
        for raw in ["", "123", "+1 (99) 9"] {
            assert!(parse_participant(raw).is_err(), "{raw} was accepted");
        }
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod local_roster_tests {
    use super::*;

    #[tokio::test]
    async fn cached_members_and_misses_never_run_the_bot() {
        let stores = std::sync::Arc::new(crate::StoreRegistry::new(format!(
            "file:cached-roster-{}?mode=memory&cache=shared",
            std::process::id()
        )));
        let account = stores.create_account().await.unwrap();
        let mut client =
            WhatsAppClient::new_for_account_with_registry(account, stores.clone()).unwrap();
        let _events = client.take_events().unwrap();
        let (bot, live, _) = WhatsAppClient::open_session(
            &stores,
            account,
            &client.ui_sender,
            &client.session,
            super::super::chat_names::ChatNameResolveSignal::new(),
        )
        .await
        .unwrap();
        let group = "999000@g.us";
        let member: Jid = "999000000001@s.whatsapp.net".parse().unwrap();
        let info = wacore::client::context::GroupRoutingInfo::new(
            vec![member.clone()],
            wacore::types::message::AddressingMode::Pn,
        );
        live.client
            .persistence_manager()
            .backend()
            .put_group_metadata(group, &serde_json::to_vec(&info).unwrap())
            .await
            .unwrap();
        let roster = client
            .cached_group_roster(group.into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(roster.members.len(), 1);
        assert_eq!(roster.members[0].jid, member.to_string());
        let missing = client
            .cached_group_roster("999001@g.us".into())
            .await
            .unwrap()
            .unwrap_err();
        assert!(missing.contains("not cached locally"));
        crate::whatsapp::completion::report_shutdown(&bot.client().shutdown().await);
        client.close(std::time::Duration::from_secs(1)).await;
    }
}
