//! The window's half of a plugin's interface.

use std::collections::VecDeque;

use indexmap::IndexMap;

use gpui::{App, AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use oxidezap_core::{PluginNode, PluginSlot, PluginSurface, PluginWidget};

use crate::ui::datetime_picker::{DateTimeState, DateTimeUpdate};

use super::WhatsAppApp;
use super::notices::Tone;

/// One date-time picker a plugin published, and its current local selection.
pub struct PluginDateTime {
    pub state: DateTimeState,
    published: String,
    committed: VecDeque<String>,
    modified: bool,
}

fn rfc3339_or_str_equal(a: Option<&str>, b: &str) -> bool {
    let Some(a) = a else {
        return false;
    };
    if a == b {
        return true;
    }
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(da), Ok(db)) => da == db,
        _ => false,
    }
}

fn acknowledge_datetime_publication(committed: &mut VecDeque<String>, value: &str) -> bool {
    let Some(pos) = committed
        .iter()
        .position(|commit| rfc3339_or_str_equal(Some(commit), value))
    else {
        return false;
    };
    committed.drain(..=pos);
    true
}

fn datetime_commit_is_redundant(last_sent: Option<&str>, published: &str, sent: &str) -> bool {
    rfc3339_or_str_equal(Some(published), sent)
        && last_sent.is_none_or(|last| rfc3339_or_str_equal(Some(last), sent))
}

/// One text field a plugin published, and what is currently typed in it.
pub struct PluginField {
    pub state: Entity<InputState>,
    published: String,
    committed: Option<String>,
    _commit: gpui::Subscription,
}

impl PluginField {
    fn given(&self) -> &str {
        self.committed.as_deref().unwrap_or(&self.published)
    }

    fn pending(&self, cx: &App) -> Option<String> {
        let typed = self.state.read(cx).value();
        (typed.as_ref() != self.given()).then(|| typed.to_string())
    }
}

const MAX_FIELD_BYTES: usize = 64 * 1024;
const MAX_INACTIVE_COMPOSER_FIELDS: usize = 64;

fn key(plugin: &str, slot: PluginSlot, chat: Option<&str>, id: &str) -> FieldKey {
    let chat = match slot {
        PluginSlot::ChatHeader | PluginSlot::Composer => chat,
        PluginSlot::Settings => None,
    };
    FieldKey {
        plugin: plugin.to_string(),
        slot,
        chat: chat.map(str::to_string),
        id: id.to_string(),
    }
}

/// Which field, as the four things that name it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FieldKey {
    plugin: String,
    slot: PluginSlot,
    chat: Option<String>,
    id: String,
}

/// Every plugin the daemon loaded, what each wants drawn, and the boxes this
/// window holds for them.
pub struct Plugins {
    surfaces: Vec<PluginSurface>,
    fields: PluginFields,
    datetimes: IndexMap<FieldKey, PluginDateTime>,
    installed: Option<Vec<String>>,
}

impl Plugins {
    pub fn new() -> Self {
        Self {
            surfaces: Vec::new(),
            fields: PluginFields::new(),
            datetimes: IndexMap::new(),
            installed: None,
        }
    }

    pub fn surfaces(&self) -> &[PluginSurface] {
        &self.surfaces
    }

    pub fn installed(&self) -> Option<&[String]> {
        self.installed.as_deref()
    }

    pub fn field(
        &self,
        plugin: &str,
        slot: PluginSlot,
        chat: Option<&str>,
        id: &str,
    ) -> Option<&Entity<InputState>> {
        self.fields
            .get(&key(plugin, slot, chat, id))
            .map(|f| &f.state)
    }

    pub fn unsaved(&self, k: &FieldKey, cx: &App) -> bool {
        self.fields.get(k).is_some_and(|f| f.pending(cx).is_some())
    }

    pub fn pending(&self, k: &FieldKey, cx: &App) -> Option<String> {
        self.fields.get(k).and_then(|f| f.pending(cx))
    }

    pub fn sent(&mut self, k: &FieldKey, value: String) {
        if let Some(field) = self.fields.get_mut(k) {
            field.committed = Some(value);
        }
    }

    pub fn publish(&mut self, surfaces: Vec<PluginSurface>, cx: &mut Context<Self>) -> bool {
        let moved = self.membership_moved(&surfaces);
        self.surfaces = surfaces;
        cx.notify();
        moved
    }

    fn membership_moved(&self, surfaces: &[PluginSurface]) -> bool {
        self.surfaces.len() != surfaces.len()
            || self
                .surfaces
                .iter()
                .zip(surfaces)
                .any(|(had, now)| had.id != now.id)
    }

    pub fn set_installed(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.installed = Some(ids);
        cx.notify();
    }

    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.surfaces.clear();
        self.fields.clear();
        self.datetimes.clear();
        cx.notify();
    }

    pub fn sync_fields(
        &mut self,
        chat: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Field> {
        let mut wanted: Vec<Field> = Vec::new();
        let mut wanted_dt: Vec<Field> = Vec::new();
        for surface in &self.surfaces {
            for root in &surface.roots {
                collect_fields(&surface.id, root.slot, &root.node, &mut wanted);
                collect_datetimes(&surface.id, root.slot, &root.node, &mut wanted_dt);
            }
        }
        let live_dt: std::collections::HashSet<FieldKey> = wanted_dt
            .iter()
            .map(|f| key(&f.plugin, f.slot, chat, &f.id))
            .collect();
        let composers_dt: std::collections::HashSet<_> = wanted_dt
            .iter()
            .filter(|f| f.slot == PluginSlot::Composer)
            .map(|f| (f.plugin.as_str(), f.id.as_str()))
            .collect();
        let mut inactive_dt = 0;
        self.datetimes.retain(|k, dt| {
            if live_dt.contains(k) {
                return true;
            }
            let keep = k.slot == PluginSlot::Composer
                && composers_dt.contains(&(k.plugin.as_str(), k.id.as_str()))
                && dt.modified;
            inactive_dt += usize::from(keep);
            keep
        });
        let mut excess_dt = inactive_dt.saturating_sub(MAX_INACTIVE_COMPOSER_FIELDS);
        self.datetimes.retain(|k, _| {
            if excess_dt == 0 || live_dt.contains(k) {
                true
            } else {
                excess_dt -= 1;
                false
            }
        });
        for dt in wanted_dt {
            let k = key(&dt.plugin, dt.slot, chat, &dt.id);
            match self.datetimes.get_mut(&k) {
                Some(held) if held.published != dt.value => {
                    held.published.clone_from(&dt.value);
                    if !acknowledge_datetime_publication(&mut held.committed, &dt.value) {
                        held.committed.clear();
                        held.state = DateTimeState::from_rfc3339_or_default(&dt.value);
                        held.modified = false;
                    }
                }
                Some(_) => {}
                None => {
                    self.datetimes.insert(
                        k,
                        PluginDateTime {
                            state: DateTimeState::from_rfc3339_or_default(&dt.value),
                            published: dt.value,
                            committed: VecDeque::new(),
                            modified: false,
                        },
                    );
                }
            }
        }

        let live: std::collections::HashSet<FieldKey> = wanted
            .iter()
            .map(|f| key(&f.plugin, f.slot, chat, &f.id))
            .collect();
        let composers: std::collections::HashSet<_> = wanted
            .iter()
            .filter(|f| f.slot == PluginSlot::Composer)
            .map(|f| (f.plugin.as_str(), f.id.as_str()))
            .collect();
        let mut inactive = 0;
        self.fields.retain(|key, field| {
            if live.contains(key) {
                return true;
            }
            if key.slot != PluginSlot::Composer
                || !composers.contains(&(key.plugin.as_str(), key.id.as_str()))
            {
                return false;
            }
            let typed = field.state.read(cx).value();
            let keep = typed.len() <= MAX_FIELD_BYTES && typed.as_ref() != field.published;
            inactive += usize::from(keep);
            keep
        });
        let mut excess = inactive.saturating_sub(MAX_INACTIVE_COMPOSER_FIELDS);
        self.fields.retain(|key, _| {
            if excess == 0 || live.contains(key) {
                true
            } else {
                excess -= 1;
                false
            }
        });

        wanted.retain(|field| {
            let Some(held) = self
                .fields
                .get_mut(&key(&field.plugin, field.slot, chat, &field.id))
            else {
                return true;
            };
            if held.published != field.value {
                held.published.clone_from(&field.value);
                held.committed = None;
                let value = field.value.clone();
                held.state
                    .update(cx, |state, cx| state.set_value(&value, window, cx));
            }
            false
        });
        wanted
    }

    pub fn adopt_field(
        &mut self,
        chat: Option<&str>,
        field: Field,
        state: Entity<InputState>,
        commit: gpui::Subscription,
    ) {
        let k = key(&field.plugin, field.slot, chat, &field.id);
        self.fields.insert(
            k,
            PluginField {
                state,
                published: field.value,
                committed: None,
                _commit: commit,
            },
        );
    }
}

impl Default for Plugins {
    fn default() -> Self {
        Self::new()
    }
}

impl WhatsAppApp {
    pub fn sync_plugin_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.selected_chat_jid();
        let wanted = self.plugins.update(cx, |plugins, cx| {
            plugins.sync_fields(chat.as_deref(), window, cx)
        });
        for field in wanted {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(field.value.clone()));
            let commit_plugin = field.plugin.clone();
            let commit_id = field.id.clone();
            let commit_slot = field.slot;
            let commit = cx.subscribe(&state, move |this, _state, event, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } | InputEvent::Blur
                    if commit_slot != PluginSlot::Composer =>
                {
                    this.commit_plugin_field(&commit_plugin, commit_slot, &commit_id, cx);
                }
                _ => {}
            });
            let chat = chat.clone();
            self.plugins.update(cx, |plugins, _| {
                plugins.adopt_field(chat.as_deref(), field, state, commit);
            });
        }
    }

    pub fn commit_plugin_field(
        &mut self,
        plugin: &str,
        slot: PluginSlot,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let chat = self.selected_chat_jid();
        let k = key(plugin, slot, chat.as_deref(), id);
        let Some(value) = self.plugins.read(cx).pending(&k, cx) else {
            return;
        };
        if value.len() > MAX_FIELD_BYTES {
            log::warn!(
                "plugin {plugin}: refusing a {} byte value for `{id}`; the limit is \
                 {MAX_FIELD_BYTES}",
                value.len()
            );
            return;
        }
        if self.client.is_none() {
            log::debug!("plugin {plugin}: holding `{id}` until this window is attached");
            return;
        }
        self.send_plugin_action(
            plugin,
            id,
            Some(value.clone()),
            slot,
            PluginWidget::TextField,
            cx,
        );
        self.plugins
            .update(cx, |plugins, _| plugins.sent(&k, value));
    }

    #[must_use]
    pub fn plugin_field_unsaved(&self, plugin: &str, slot: PluginSlot, id: &str, cx: &App) -> bool {
        let chat = self.selected_chat_jid();
        let k = key(plugin, slot, chat.as_deref(), id);
        self.plugins.read(cx).unsaved(&k, cx)
    }

    #[must_use]
    pub fn plugin_field<'a>(
        &self,
        plugin: &str,
        slot: PluginSlot,
        id: &str,
        cx: &'a App,
    ) -> Option<&'a Entity<InputState>> {
        let chat = self.selected_chat_jid();
        self.plugins
            .read(cx)
            .field(plugin, slot, chat.as_deref(), id)
    }

    #[must_use]
    pub fn plugin_datetime(
        &self,
        plugin: &str,
        slot: PluginSlot,
        id: &str,
        cx: &App,
    ) -> Option<DateTimeState> {
        let chat = self.selected_chat_jid();
        let k = key(plugin, slot, chat.as_deref(), id);
        self.plugins
            .read(cx)
            .datetimes
            .get(&k)
            .map(|dt| dt.state.clone())
    }

    pub fn update_plugin_datetime(
        &mut self,
        plugin: &str,
        slot: PluginSlot,
        id: &str,
        update: DateTimeUpdate,
        cx: &mut Context<Self>,
    ) {
        let chat = self.selected_chat_jid();
        let k = key(plugin, slot, chat.as_deref(), id);
        let changes_value = !matches!(
            update,
            DateTimeUpdate::PrevMonth | DateTimeUpdate::NextMonth
        );
        let can_dispatch = changes_value && slot != PluginSlot::Composer && self.client.is_some();
        let dispatched = self.plugins.update(cx, |plugins, cx| {
            let entry = plugins
                .datetimes
                .entry(k)
                .or_insert_with(|| PluginDateTime {
                    state: DateTimeState::from_rfc3339_or_default(""),
                    published: String::new(),
                    committed: VecDeque::new(),
                    modified: false,
                });
            entry.state.apply(update);
            if changes_value {
                entry.modified = true;
            }
            let sent = entry.state.to_rfc3339().unwrap_or_default();
            let last_sent = entry.committed.back().map(String::as_str);
            let redundant = datetime_commit_is_redundant(last_sent, &entry.published, &sent);
            let out = if can_dispatch && !redundant {
                entry.committed.push_back(sent.clone());
                Some(sent)
            } else {
                None
            };
            cx.notify();
            out
        });
        if let Some(value) = dispatched {
            self.send_plugin_action(plugin, id, Some(value), slot, PluginWidget::DateTime, cx);
        }
        cx.notify();
    }

    #[must_use]
    pub fn plugins<'a>(&self, cx: &'a App) -> &'a [PluginSurface] {
        self.plugins.read(cx).surfaces()
    }

    pub(super) fn adopt_plugins(&mut self, surfaces: Vec<PluginSurface>, cx: &mut Context<Self>) {
        let moved = self
            .plugins
            .update(cx, |plugins, cx| plugins.publish(surfaces, cx));
        if moved {
            self.refresh_installed_plugins(cx);
        }
    }

    #[must_use]
    pub fn installed_plugins<'a>(&self, cx: &'a App) -> Option<&'a [String]> {
        self.plugins.read(cx).installed()
    }

    pub fn refresh_installed_plugins(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = self.control().map(|client| client.installed_plugins()) else {
            return;
        };
        let plugins = self.plugins.clone();
        cx.spawn(async move |_: gpui::WeakEntity<Self>, cx| {
            let Ok(ids) = asked.await else {
                return;
            };
            plugins.update(cx, |plugins, cx| plugins.set_installed(ids, cx));
        })
        .detach();
    }

    pub fn install_plugin(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
            let outcome = cx.update(|cx| crate::platform::plugins::choose(cx)).await;
            let module = match outcome {
                Ok(None) => return,
                Ok(Some(module)) => module,
                Err(e) => {
                    let _ = entity.update(cx, |app, cx| {
                        log::warn!("cannot install a plugin: {e}");
                        app.notify_user(crate::tr!(plugin_install_failed, e), Tone::Problem, cx);
                    });
                    return;
                }
            };
            let asked = entity.update(cx, |app, cx| {
                let Some(client) = app.control() else {
                    app.notify_user(
                        crate::tr!(ThereIsNoDaemonToInstallIntoRightNow).to_string(),
                        Tone::Problem,
                        cx,
                    );
                    return None;
                };
                Some(client.install_plugin(module.file_name, module.bytes))
            });
            let Ok(Some(asked)) = asked else {
                return;
            };
            let Ok(answer) = asked.await else {
                return;
            };
            let _ = entity.update(cx, |app, cx| match answer {
                Ok(id) => {
                    app.refresh_installed_plugins(cx);
                    app.reload_plugins(cx);
                    app.notify_user(crate::tr!(plugin_installed, id), Tone::Info, cx);
                }
                Err(e) => {
                    log::warn!("cannot install a plugin: {e}");
                    app.notify_user(crate::tr!(plugin_install_failed, e), Tone::Problem, cx);
                }
            });
        })
        .detach();
    }

    pub fn remove_plugin(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(asked) = self
            .control()
            .map(|client| client.remove_plugin(id.clone()))
        else {
            self.notify_user(crate::tr!(plugin_not_attached, id), Tone::Problem, cx);
            return;
        };
        cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
            let Ok(outcome) = asked.await else {
                return;
            };
            let _ = entity.update(cx, |app, cx| match outcome {
                Ok(()) => {
                    app.refresh_installed_plugins(cx);
                    app.reload_plugins(cx);
                    app.notify_user(crate::tr!(plugin_removed, id), Tone::Info, cx);
                }
                Err(e) => {
                    log::warn!("cannot remove the plugin {id}: {e}");
                    app.notify_user(crate::tr!(plugin_remove_failed, id, e), Tone::Problem, cx);
                }
            });
        })
        .detach();
    }

    pub fn reload_plugins(&mut self, cx: &mut Context<Self>) {
        if let Some(client) = self.control() {
            client.reload_plugins();
        }
        cx.notify();
    }

    pub fn approve_plugin(&mut self, plugin: &str, approved: bool, cx: &mut Context<Self>) {
        if let Some(client) = self.client.as_ref() {
            client.plugin_approval(plugin, approved);
        }
        cx.notify();
    }

    fn composer_form(&self, plugin: &str, chat: &str, cx: &App) -> Option<String> {
        let surface = self
            .plugins(cx)
            .iter()
            .find(|surface| surface.id == plugin)?;
        let mut fields = Vec::new();
        let mut datetimes = Vec::new();
        for node in surface.roots_in(PluginSlot::Composer) {
            collect_fields(plugin, PluginSlot::Composer, node, &mut fields);
            collect_datetimes(plugin, PluginSlot::Composer, node, &mut datetimes);
        }
        let mut values = std::collections::BTreeMap::new();
        let limit = MAX_FIELD_BYTES.checked_sub(chat.len())?;
        let mut remaining = limit;
        for field in fields {
            let value = self
                .plugin_field(plugin, PluginSlot::Composer, &field.id, cx)?
                .read(cx)
                .value();
            remaining = remaining.checked_sub(field.id.len() + value.len())?;
            values.insert(field.id, value.to_string());
        }
        for dt in datetimes {
            let value = self
                .plugin_datetime(plugin, PluginSlot::Composer, &dt.id, cx)
                .and_then(|state| state.to_rfc3339())
                .unwrap_or_default();
            remaining = remaining.checked_sub(dt.id.len() + value.len())?;
            values.insert(dt.id, value);
        }
        serde_json::to_string(&values)
            .ok()
            .filter(|value| value.len() <= limit)
    }

    pub fn send_plugin_action(
        &mut self,
        plugin: &str,
        action: &str,
        value: Option<String>,
        slot: PluginSlot,
        widget: PluginWidget,
        cx: &mut Context<Self>,
    ) {
        let chat = match slot {
            PluginSlot::ChatHeader | PluginSlot::Composer => self.selected_chat_jid(),
            PluginSlot::Settings => None,
        };
        let value = if slot == PluginSlot::Composer && widget == PluginWidget::Button {
            let Some(form) = chat
                .as_deref()
                .and_then(|chat| self.composer_form(plugin, chat, cx))
            else {
                self.notify_user(crate::tr!(ComposerPluginFormUnavailable), Tone::Problem, cx);
                return;
            };
            Some(form)
        } else {
            value
        };
        if let Some(client) = self.client.as_ref() {
            client.plugin_action(plugin, action, value, chat, slot, widget);
        }
        cx.notify();
    }
}

pub struct Field {
    plugin: String,
    slot: PluginSlot,
    id: String,
    value: String,
}

fn collect_fields(plugin: &str, slot: PluginSlot, node: &PluginNode, out: &mut Vec<Field>) {
    if node.widget == PluginWidget::TextField && !node.id.is_empty() {
        out.push(Field {
            plugin: plugin.to_owned(),
            slot,
            id: node.id.clone(),
            value: node.value.clone(),
        });
    }
    for child in &node.children {
        collect_fields(plugin, slot, child, out);
    }
}

fn collect_datetimes(plugin: &str, slot: PluginSlot, node: &PluginNode, out: &mut Vec<Field>) {
    if node.widget == PluginWidget::DateTime && !node.id.is_empty() {
        out.push(Field {
            plugin: plugin.to_owned(),
            slot,
            id: node.id.clone(),
            value: node.value.clone(),
        });
    }
    for child in &node.children {
        collect_datetimes(plugin, slot, child, out);
    }
}

type PluginFields = IndexMap<FieldKey, PluginField>;
