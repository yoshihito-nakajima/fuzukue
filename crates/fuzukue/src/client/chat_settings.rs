use crate::desk_ui;
use crate::sizes::{touch_button, ROW_HEIGHT};

use gpui_kit::component::scroll::ScrollableElement as _;
use std::{collections::BTreeMap, net::SocketAddr, time::Duration};

use anyhow::{bail, Result};
use fuzukue_i18n::{FluentArgs, Locale};
use fuzukue_server_protocol::{
    negotiation, AutoFastReason, AutoModelDecision, AutoModelReason, ChatDefaults,
    ConversationBackend, ConversationModelOption, ConversationModelSelection, ModelRole,
    PermissionMode, Request, Response, ACTIVE_JOB_LIMIT_RANGE, CLAUDE_IMAGE_LIMIT,
    TORYO_SLOTS_PER_WORKSPACE_RANGE,
};
use gpui_kit::{
    assets::IconName,
    base::{Disableable as _, StyledExt as _},
    component::{
        button::Button,
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
        tooltip::Tooltip,
        v_flex, ActiveTheme as _, Sizable as _,
    },
    div,
    prelude::*,
    px, Anchor, AnyElement, Context, Entity, WeakEntity, Window,
};

use super::{permission_label, unexpected, wire::Connection, Client};

#[derive(Clone, Copy)]
enum JobLimit {
    PerChat,
    PerWorkspace,
}

impl JobLimit {
    fn field(self) -> &'static str {
        match self {
            Self::PerChat => "active-job-limit",
            Self::PerWorkspace => "workspace-slots",
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::PerChat => locale.text("fuzukue-client-active-job-limit"),
            Self::PerWorkspace => locale.text("fuzukue-client-workspace-slots"),
        }
    }

    fn value_id(self, value: u32) -> String {
        let id = self.field();
        if value == 0 {
            format!("{id}-unlimited")
        } else {
            format!("{id}-{value}")
        }
    }

    fn choices(self, unlimited: bool) -> impl Iterator<Item = u32> {
        let finite = match self {
            Self::PerChat => ACTIVE_JOB_LIMIT_RANGE,
            Self::PerWorkspace => TORYO_SLOTS_PER_WORKSPACE_RANGE,
        };
        unlimited.then_some(0).into_iter().chain(finite)
    }

    fn change(self, value: u32) -> Request {
        Request::SetChatDefaults {
            default_permission_mode: None,
            max_active_jobs_per_thread: matches!(self, Self::PerChat).then_some(value),
            toryo_slots_per_workspace: matches!(self, Self::PerWorkspace).then_some(value),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ChatDefaultsCapabilities {
    workspace_slots: bool,
    unlimited: bool,
}

fn job_limit_value(locale: Locale, value: u32, unlimited: bool) -> String {
    match (value, unlimited) {
        (0, true) => locale.text("fuzukue-client-job-limit-unlimited").into(),
        (0, false) => locale.text("fuzukue-client-job-limit-unavailable").into(),
        _ => value.to_string(),
    }
}

async fn exchange_chat_defaults(
    address: SocketAddr,
    request: &Request,
) -> Result<(ChatDefaultsCapabilities, Result<ChatDefaults>)> {
    let mut connection = Connection::connect(address).await?;
    if connection.supports(negotiation::CHAT_DEFAULTS) != Some(true) {
        bail!("The server does not support chat defaults");
    }
    let capabilities = ChatDefaultsCapabilities {
        workspace_slots: connection.supports(negotiation::TORYO_WORKSPACE_SLOTS) == Some(true),
        unlimited: connection.supports(negotiation::UNLIMITED_JOB_CONCURRENCY) == Some(true),
    };
    let result = async {
        if matches!(
            request,
            Request::SetChatDefaults {
                toryo_slots_per_workspace: Some(_),
                ..
            }
        ) && !capabilities.workspace_slots
        {
            bail!("The server does not support workspace slots");
        }
        match connection.exchange(request).await? {
            Response::ChatDefaults { settings } => Ok(settings),
            response => Err(unexpected(response)),
        }
    }
    .await;
    Ok((capabilities, result))
}

pub(super) struct ChatDefaultsPanel {
    locale: Locale,
    address: SocketAddr,
    settings: Option<ChatDefaults>,
    capabilities: ChatDefaultsCapabilities,
    pending: bool,
    error: Option<&'static str>,
}

impl ChatDefaultsPanel {
    fn new(locale: Locale, address: SocketAddr) -> Self {
        Self {
            locale,
            address,
            settings: None,
            capabilities: ChatDefaultsCapabilities::default(),
            pending: false,
            error: None,
        }
    }

    pub(super) fn open(client: &Client, cx: &mut Context<Client>) -> Entity<Self> {
        cx.new(|cx| {
            let mut panel = Self::new(client.locale, client.address);
            panel.request(Request::GetChatDefaults, cx);
            panel
        })
    }

    fn request(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.error = None;
        let address = self.address;
        cx.spawn(async move |view, cx| {
            let result = exchange_chat_defaults(address, &request).await;
            let _ = view.update(cx, |panel, cx| {
                panel.finish(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish(&mut self, result: Result<(ChatDefaultsCapabilities, Result<ChatDefaults>)>) {
        self.pending = false;
        let settings = result.and_then(|(capabilities, settings)| {
            self.capabilities = capabilities;
            settings
        });
        self.error = match settings {
            Ok(settings) => {
                self.settings = Some(settings);
                None
            }
            Err(_) if self.settings.is_some() => Some("fuzukue-client-chat-defaults-save-failed"),
            Err(_) => Some("fuzukue-client-chat-defaults-unavailable"),
        };
    }

    fn job_limit_dropdown(&self, field: JobLimit, current: u32, cx: &Context<Self>) -> AnyElement {
        let locale = self.locale;
        let unlimited = self.capabilities.unlimited;
        let id = field.field();
        let label = job_limit_value(locale, current, unlimited);
        let view = cx.weak_entity();
        touch_button(id)
            .outline()
            .child(
                div()
                    .id(format!("{}-current", field.value_id(current)))
                    .child(label.clone()),
            )
            .icon(IconName::ChevronDown)
            .accessibility_label(format!("{} · {label}", field.label(locale)))
            .disabled(self.pending)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                menu = menu.scrollable(true);
                for value in field.choices(unlimited) {
                    let view = view.clone();
                    let label = job_limit_value(locale, value, unlimited);
                    let option = field.value_id(value);
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .id(option.clone())
                                .min_h(ROW_HEIGHT)
                                .flex()
                                .items_center()
                                .child(label.clone())
                        })
                        .on_click(move |_, _, cx| {
                            if value != current {
                                let _ = view.update(cx, |panel, cx| {
                                    panel.request(field.change(value), cx);
                                });
                            }
                        }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn permission_dropdown(&self, current: PermissionMode, cx: &Context<Self>) -> AnyElement {
        let locale = self.locale;
        let view = cx.weak_entity();
        touch_button("default-permission-mode")
            .outline()
            .label(permission_label(&locale, current))
            .icon(IconName::ChevronDown)
            .accessibility_label(locale.text("fuzukue-client-default-permission-mode"))
            .disabled(self.pending)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                for (index, mode) in PermissionMode::LEVELS.into_iter().enumerate() {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .id(format!("default-permission-mode-{index}"))
                                .min_h(crate::sizes::ROW_HEIGHT)
                                .flex()
                                .items_center()
                                .child(permission_label(&locale, mode))
                        })
                        .checked(mode == current)
                        .on_click(move |_, _, cx| {
                            if mode != current {
                                let _ = view.update(cx, |panel, cx| {
                                    panel.request(
                                        Request::SetChatDefaults {
                                            default_permission_mode: Some(mode),
                                            max_active_jobs_per_thread: None,
                                            toryo_slots_per_workspace: None,
                                        },
                                        cx,
                                    )
                                });
                            }
                        }),
                    );
                }
                menu
            })
            .into_any_element()
    }
}

impl Render for ChatDefaultsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = self.locale;
        let mut panel = v_flex().gap_2().text_sm().min_w_0();
        if let Some(settings) = self.settings {
            let help = |key| div().text_xs().whitespace_normal().child(locale.text(key));
            panel = panel.child(div().text_xs().text_color(cx.theme().muted_foreground)
                .child(locale.text("desktop-settings-hint")));
            panel = panel
                .child(
                    v_flex()
                        .gap_1()
                        .child(locale.text("fuzukue-client-default-permission-mode"))
                        .child(self.permission_dropdown(settings.default_permission_mode, cx)),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(JobLimit::PerChat.label(locale))
                        .child(self.job_limit_dropdown(
                            JobLimit::PerChat,
                            settings.max_active_jobs_per_thread,
                            cx,
                        )),
                )
                .children(self.capabilities.workspace_slots.then(|| {
                    v_flex()
                        .gap_1()
                        .child(JobLimit::PerWorkspace.label(locale))
                        .child(self.job_limit_dropdown(
                            JobLimit::PerWorkspace,
                            settings.toryo_slots_per_workspace,
                            cx,
                        ))
                        .child(help("fuzukue-client-workspace-slots-help"))
                }))
                .child(help(if self.capabilities.unlimited {
                    "fuzukue-client-job-limits-help"
                } else {
                    "fuzukue-client-job-limits-server-update"
                }));
        }
        panel.when(self.pending && self.settings.is_none(), |body| {
            body.child(desk_ui::status(locale.text("fuzukue-client-search-loading"), false, cx))
        }).when_some(self.error, |body, key| {
            body.child(div().id("chat-defaults-error").child(desk_ui::status(locale.text(key), true, cx)))
                .when(self.settings.is_none(), |body| body.child(desk_ui::actions().child(
                    touch_button("defaults-retry").outline().label(locale.text("fuzukue-client-refresh"))
                        .on_click(cx.listener(|panel, _, _, cx| panel.request(Request::GetChatDefaults, cx))))))
        })
    }
}

pub(super) struct RoleModels {
    locale: Locale,
    address: SocketAddr,
    thread: Option<String>,
    client: WeakEntity<Client>,
    pub(super) settings: Option<ModelSettings>,
    pub(super) pending: bool,
    pub(super) discovering: bool,
    error: Option<String>,
}

pub(super) struct ModelSettings {
    pub(super) defaults: BTreeMap<ModelRole, ConversationModelSelection>,
    pub(super) overrides: BTreeMap<ModelRole, ConversationModelSelection>,
    pub(super) catalog: Vec<ConversationModelOption>,
    supports_auto_fast: bool,
    last_auto: Option<BTreeMap<ModelRole, AutoModelDecision>>,
}

type ModelMenuItem = (String, bool, ConversationModelSelection);

struct DropdownItem {
    label: String,
    checked: bool,
    // Disabled entries carry a localized explanation instead of a value to save.
    selection: Result<ConversationModelSelection, &'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FastMode {
    Off,
    On,
    Automatic,
}

impl FastMode {
    fn label(self, locale: Locale) -> &'static str {
        locale.text(match self {
            Self::Off => "fuzukue-client-model-fast-off",
            Self::On => "fuzukue-client-model-fast-on",
            Self::Automatic => "fuzukue-client-model-fast-auto",
        })
    }
}

struct ModelMenu<'a> {
    selected: &'a ConversationModelSelection,
    supports_fast: bool,
    supports_auto_fast: bool,
    current: String,
    options: Vec<ModelMenuItem>,
    effort: Option<(String, Vec<ModelMenuItem>)>,
}

impl ModelMenu<'_> {
    fn fast_menu(&self, locale: Locale, discovering: bool) -> (&'static str, Vec<DropdownItem>) {
        let current = if self.selected.auto_fast {
            FastMode::Automatic
        } else if self.selected.fast {
            FastMode::On
        } else {
            FastMode::Off
        };
        let options = [FastMode::Off, FastMode::On, FastMode::Automatic]
            .into_iter()
            .map(|mode| {
                // Opting out must remain possible while the catalog is unavailable.
                let disabled = match mode {
                    FastMode::Off => None,
                    FastMode::Automatic if !self.supports_auto_fast => {
                        Some(locale.text("fuzukue-client-model-fast-auto-unavailable"))
                    }
                    FastMode::Automatic if !self.selected.automatic => {
                        Some(locale.text("fuzukue-client-model-fast-requires-auto"))
                    }
                    _ if discovering => Some(locale.text("fuzukue-client-models-loading")),
                    _ if !self.supports_fast => {
                        Some(locale.text("fuzukue-client-model-fast-unavailable"))
                    }
                    _ => None,
                };
                DropdownItem {
                    label: mode.label(locale).to_owned(),
                    checked: mode == current,
                    selection: match disabled {
                        Some(reason) => Err(reason),
                        None => Ok(ConversationModelSelection {
                            fast: mode == FastMode::On,
                            auto_fast: mode == FastMode::Automatic,
                            ..self.selected.clone()
                        }),
                    },
                }
            })
            .collect();
        (current.label(locale), options)
    }
}

impl ModelSettings {
    fn fast_help(&self, locale: Locale) -> &'static str {
        locale.text(if self.supports_auto_fast {
            "fuzukue-client-model-fast-auto-help"
        } else {
            "fuzukue-client-model-fast-help"
        })
    }

    fn model_menu(&self, locale: Locale, role: ModelRole, chat: bool) -> ModelMenu<'_> {
        let default = &self.defaults[&role];
        let selection = if chat {
            self.overrides.get(&role)
        } else {
            Some(default)
        };
        let choice = selection.unwrap_or(default);
        let automatic = locale.text("fuzukue-client-model-automatic");
        let auto = self.last_auto.is_some() && choice.automatic;
        let supports_auto_fast = self.last_auto.is_some()
            && self.supports_auto_fast
            && choice.backend == Some(ConversationBackend::Codex);
        let fast_provider = self
            .catalog
            .iter()
            .any(|option| Some(option.backend) == choice.backend && option.supports_fast);
        let mut options = Vec::new();
        // Older servers silently ignore the automatic flag.
        if self.last_auto.is_some() {
            options.push((
                automatic.to_owned(),
                auto,
                ConversationModelSelection {
                    automatic: true,
                    auto_fast: auto && supports_auto_fast && choice.auto_fast,
                    ..choice.clone()
                },
            ));
        }

        let mut model = None;
        for option in &self.catalog {
            let same = Some(option.backend) == choice.backend && option.model == choice.model;
            if same {
                model = Some(option);
            }
            options.push((
                model_label(Some(option.backend), &option.label),
                !auto && same,
                ConversationModelSelection {
                    automatic: false,
                    auto_fast: false,
                    fast: choice.fast && option.supports_fast,
                    backend: Some(option.backend),
                    model: option.model.clone(),
                    effort: choice
                        .effort
                        .clone()
                        .filter(|e| same || option.efforts.contains(e)),
                },
            ));
        }
        let label = model_label(
            choice.backend,
            model.map_or(choice.model.as_str(), |option| &option.label),
        );
        // No catalog entry yet is not evidence that Fast is unsupported.
        // Keep the current tier until the user chooses a known incompatible model.
        if model.is_none() && choice.backend.is_some() {
            options.push((
                label.clone(),
                !auto,
                ConversationModelSelection {
                    automatic: false,
                    auto_fast: false,
                    ..choice.clone()
                },
            ));
        }
        let current = if auto { automatic.to_owned() } else { label };
        let supports_fast = if auto {
            fast_provider
        } else {
            model.is_some_and(|option| option.supports_fast)
        };
        let effort = (!auto).then(|| {
            let choices = std::iter::once(None)
                .chain(
                    model
                        .into_iter()
                        .flat_map(|option| option.efforts.iter().cloned().map(Some)),
                )
                .map(|effort| {
                    (
                        effort_label(&locale, effort.as_deref()),
                        choice.effort == effort,
                        ConversationModelSelection {
                            effort,
                            auto_fast: false,
                            ..choice.clone()
                        },
                    )
                })
                .collect();
            (effort_label(&locale, choice.effort.as_deref()), choices)
        });
        ModelMenu {
            selected: choice,
            supports_fast,
            supports_auto_fast,
            current,
            options,
            effort,
        }
    }
}

impl RoleModels {
    pub(super) fn open(
        client: &Client,
        thread: Option<String>,
        cx: &mut Context<Client>,
    ) -> Entity<Self> {
        let address = client.address;
        let locale = client.locale;
        let owner = cx.weak_entity();
        cx.new(|cx: &mut Context<Self>| {
            let scope = thread.clone();
            cx.spawn(async move |view, cx| {
                let result = load_models(address, scope, |frame| {
                    view.update(cx, |this, cx| {
                        if let Response::RoleModelCatalog { models, .. } = frame {
                            if let Some(settings) = this.settings.as_mut() {
                                // A save may already have changed the selection.
                                settings.catalog.extend(models);
                                settings.catalog.sort_by_key(|m| m.backend == ConversationBackend::Claude);
                                cx.notify();
                            }
                        } else {
                            this.discovering = matches!(frame, Response::RoleModelSettings { catalog: None, .. });
                            this.receive(Ok(frame), cx);
                        }
                    })?;
                    Ok(())
                }).await;
                let _ = view.update(cx, |this, cx| {
                    this.discovering = false;
                    if result.is_err() {
                        if this.settings.is_none() {
                            this.pending = false;
                        }
                        this.error = Some(this.locale.text("fuzukue-client-models-unavailable").into());
                    }
                    cx.notify();
                });
            })
            .detach();
            Self {
                locale,
                address,
                thread,
                client: owner,
                settings: None,
                pending: true,
                discovering: false,
                error: None,
            }
        })
    }

    fn receive(&mut self, result: Result<Response>, cx: &mut Context<Self>) {
        self.pending = false;
        self.error = None;
        match result {
            Ok(Response::RoleModelSettings {
                defaults,
                overrides,
                catalog,
                supports_auto_fast,
                last_auto,
            }) if ModelRole::ALL
                .iter()
                .all(|role| defaults.contains_key(role)) =>
            {
                let catalog = catalog
                    .or_else(|| self.settings.take().map(|settings| settings.catalog))
                    .unwrap_or_default();
                self.settings = Some(ModelSettings {
                    defaults,
                    overrides,
                    catalog,
                    supports_auto_fast,
                    last_auto,
                });
            }
            result => {
                let key = match result {
                    Ok(Response::Error { code, .. }) if code == "conversation_model" => {
                        "fuzukue-client-model-selection-failed"
                    }
                    _ if self.settings.is_some() => "fuzukue-client-model-selection-failed",
                    _ => "fuzukue-client-models-unavailable",
                };
                self.error = Some(self.locale.text(key).into());
            }
        }
        cx.notify();
    }

    fn save(
        &mut self,
        role: ModelRole,
        selection: Option<ConversationModelSelection>,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.error = None;
        let address = self.address;
        let thread = self.thread.clone();
        let client = self.client.clone();
        cx.spawn(async move |view, cx| {
            let request = Request::SetRoleModel {
                thread_id: thread.clone(),
                role,
                selection,
            };
            let result = role_command(address, &request).await;
            if let Ok(Response::RoleModelSettings { defaults, .. }) = &result {
                let _ = client.update(cx, |client, cx| {
                    if let Some(panel) = client
                        .chat_role_models
                        .as_ref()
                        .filter(|_| thread.is_none())
                    {
                        panel.update(cx, |panel, cx| {
                            if let Some(settings) = panel.settings.as_mut() {
                                settings.defaults.clone_from(defaults);
                                cx.notify();
                            }
                        });
                    }
                    if role == ModelRole::Front
                        && thread
                            .as_ref()
                            .is_none_or(|thread| client.selected.as_ref() == Some(thread))
                    {
                        client.load_chat_image_limit(cx);
                    }
                });
            }
            let _ = view.update(cx, |this, cx| this.receive(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn role_row(
        &self,
        role: ModelRole,
        settings: &ModelSettings,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let locale = &self.locale;
        let prefix = if self.thread.is_some() {
            "chat"
        } else {
            "global"
        };
        let id = format!("{prefix}-model-{}", role.as_str());
        let label = locale.text(match role {
            ModelRole::Front => "fuzukue-client-model-role-front",
            ModelRole::Light => "fuzukue-client-model-role-light",
            ModelRole::Heavy => "fuzukue-client-model-role-heavy",
            ModelRole::Consult => "fuzukue-client-model-role-consult",
            ModelRole::Bulk => "fuzukue-client-model-role-bulk",
        });
        let menu = settings.model_menu(*locale, role, self.thread.is_some());
        let fast_id = format!("{id}-fast");
        let fast_help = if menu.selected.fast
            || menu.selected.auto_fast
            || (menu.supports_fast && !self.discovering)
        {
            settings.fast_help(*locale)
        } else if self.discovering {
            locale.text("fuzukue-client-models-loading")
        } else {
            locale.text("fuzukue-client-model-fast-unavailable")
        };
        let (current, options) = menu.fast_menu(*locale, self.discovering);
        let button = Button::new(fast_id.clone())
            .small()
            .outline()
            .flex_shrink_0()
            .label(current)
            .icon(IconName::ChevronDown)
            .accessibility_label(format!("{label} · {current}"))
            .tooltip(fast_help);
        let fast = self.dropdown_items(button, fast_id, role, options, cx);
        let last = self
            .thread
            .as_ref()
            .and_then(|_| settings.last_auto.as_ref()?.get(&role));
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .id(format!("{id}-label"))
                                    .min_w_0()
                                    .whitespace_normal()
                                    .font_semibold()
                                    .child(label),
                            )
                            .child(fast),
                    )
                    .when(
                        self.thread.is_some() && settings.overrides.contains_key(&role),
                        |row| {
                            row.child(
                                touch_button(format!("{id}-reset"))
                                    .label(locale.text("fuzukue-client-model-reset"))
                                    .disabled(self.pending)
                                    .on_click(cx.listener(move |panel, _, _, cx| {
                                        panel.save(role, None, cx)
                                    })),
                            )
                        },
                    ),
            )
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(v_flex().flex_1().min_w_0().child(self.dropdown(
                        format!("{id}-model"),
                        locale.text("fuzukue-client-model-field"),
                        menu.current,
                        role,
                        menu.options,
                        cx,
                    )))
                    .children(menu.effort.map(|(current, options)| {
                        let field = locale.text("fuzukue-client-model-effort");
                        v_flex()
                            .gap_1()
                            .child(div().text_xs().child(field))
                            .child(self.dropdown(
                                format!("{id}-effort"),
                                field,
                                current,
                                role,
                                options,
                                cx,
                            ))
                    })),
            )
            .children(last.map(|decision| {
                div()
                    .id(format!("{id}-last-auto"))
                    .text_xs()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .child(auto_summary(*locale, decision))
            }))
    }

    fn dropdown(
        &self,
        id: String,
        field: &str,
        current: String,
        role: ModelRole,
        options: Vec<ModelMenuItem>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let button = touch_button(id.clone())
            .outline()
            .w_full()
            .justify_start()
            .label(current.clone())
            .icon(IconName::ChevronDown)
            .tooltip(current)
            .accessibility_label(field.to_owned());
        let options = options
            .into_iter()
            .map(|(label, checked, selection)| DropdownItem {
                label,
                checked,
                selection: Ok(selection),
            })
            .collect();
        self.dropdown_items(button, id, role, options, cx)
    }

    fn dropdown_items(
        &self,
        button: Button,
        id: String,
        role: ModelRole,
        options: Vec<DropdownItem>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.weak_entity();
        let using_global = self.thread.is_some()
            && self
                .settings
                .as_ref()
                .is_some_and(|s| !s.overrides.contains_key(&role));
        button
            .disabled(self.pending || options.iter().all(|item| item.checked))
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                menu = menu.scrollable(true);
                for (index, item) in options.iter().enumerate() {
                    let option_id = format!("{id}-option-{index}");
                    let label = item.label.clone();
                    let checked = item.checked;
                    let hint = item.selection.as_ref().err().copied();
                    let entry = PopupMenuItem::element(move |_, _| {
                        h_flex()
                            .id(option_id.clone())
                            .min_h(crate::sizes::ROW_HEIGHT)
                            .child(label.clone())
                            .when_some(hint, |row, hint| {
                                row.flex_grow(1.0).tooltip(move |window, cx| {
                                    Tooltip::new(hint).max_w(px(280.)).build(window, cx)
                                })
                            })
                    })
                    .checked(checked);
                    menu = menu.item(match &item.selection {
                        Err(_) => entry.disabled(true),
                        Ok(selection) => {
                            let selection = selection.clone();
                            let view = view.clone();
                            entry.on_click(move |_, _, cx| {
                                // Selecting the same value explicitly pins it to this chat.
                                if !checked || using_global {
                                    let _ = view.update(cx, |this, cx| {
                                        this.save(role, Some(selection.clone()), cx)
                                    });
                                }
                            })
                        }
                    });
                }
                menu
            })
            .into_any_element()
    }
}

impl Render for RoleModels {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut help = Vec::new();
        if let Some(settings) = &self.settings {
            if settings.last_auto.is_some() {
                help.push(self.locale.text("fuzukue-client-model-automatic-help"));
            }
            if settings.catalog.iter().any(|o| o.supports_fast)
                || settings
                    .defaults
                    .values()
                    .chain(settings.overrides.values())
                    .any(|s| s.fast || s.auto_fast)
            {
                help.push(settings.fast_help(self.locale));
            }
        }
        v_flex()
            .gap_3()
            .text_sm()
            .children((!help.is_empty()).then(|| {
                v_flex()
                    .gap_1()
                    .text_xs()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .children(help)
            }))
            .children(
                self.settings.as_ref().into_iter().flat_map(|settings| {
                    ModelRole::ALL.map(|role| self.role_row(role, settings, cx))
                }),
            )
            .when(
                (self.settings.is_none() && self.pending) || self.discovering,
                |panel| panel.child(self.locale.text("fuzukue-client-models-loading")),
            )
            .children(
                self.error
                    .as_ref()
                    .map(|error| desk_ui::status(error.clone(), true, cx)),
            )
    }
}

fn auto_summary(locale: Locale, decision: &AutoModelDecision) -> String {
    let choice = &decision.selection;
    let reason = locale.text(match decision.reason {
        AutoModelReason::Quick => "fuzukue-client-model-auto-quick",
        AutoModelReason::Complex => "fuzukue-client-model-auto-complex",
        AutoModelReason::Standard => "fuzukue-client-model-auto-standard",
        AutoModelReason::Delegated => "fuzukue-client-model-auto-delegated",
        AutoModelReason::Fallback => "fuzukue-client-model-auto-fallback",
    });
    let mut args = FluentArgs::new();
    let mut model = model_label(choice.backend, &choice.model);
    if choice.fast && decision.fast_reason.is_none() {
        model.push_str(" · ");
        model.push_str(locale.text("fuzukue-client-model-fast"));
    }
    args.set("model", model);
    args.set("effort", effort_label(&locale, choice.effort.as_deref()));
    args.set("reason", reason);
    let mut summary = locale.format("fuzukue-client-model-last-auto", &args);
    if let Some(reason) = decision.fast_reason {
        let speed = locale.text(if choice.fast {
            "fuzukue-client-model-fast"
        } else {
            "fuzukue-client-model-normal"
        });
        let cause = locale.text(match reason {
            AutoFastReason::Urgent => "fuzukue-client-model-fast-urgent",
            AutoFastReason::Standard => "fuzukue-client-model-fast-standard",
            AutoFastReason::Economy => "fuzukue-client-model-fast-economy",
            AutoFastReason::Delegated => "fuzukue-client-model-fast-delegated",
            AutoFastReason::Unsupported => "fuzukue-client-model-fast-unsupported",
        });
        let mut speed_args = FluentArgs::new();
        speed_args.set("speed", speed);
        speed_args.set("reason", cause);
        summary.push_str(" · ");
        summary.push_str(&locale.format("fuzukue-client-model-last-speed", &speed_args));
    }
    summary
}

fn model_label(backend: Option<ConversationBackend>, label: &str) -> String {
    match backend {
        Some(ConversationBackend::Claude) => format!("Claude · {label}"),
        Some(ConversationBackend::Codex) => format!("Codex · {label}"),
        None => label.to_owned(),
    }
}

fn effort_label(locale: &Locale, effort: Option<&str>) -> String {
    let key = match effort {
        None => "fuzukue-client-model-effort-default",
        Some("none") => "fuzukue-client-model-effort-none",
        Some("minimal") => "fuzukue-client-model-effort-minimal",
        Some("low") => "fuzukue-client-model-effort-low",
        Some("medium") => "fuzukue-client-model-effort-medium",
        Some("high") => "fuzukue-client-model-effort-high",
        Some("xhigh") => "fuzukue-client-model-effort-xhigh",
        Some("max") => "fuzukue-client-model-effort-max",
        Some(effort) => return effort.to_owned(),
    };
    locale.text(key).into()
}

async fn load_models(
    address: SocketAddr,
    thread_id: Option<String>,
    mut receive: impl FnMut(Response) -> Result<()>,
) -> Result<()> {
    // Only retry a stale read before publishing the first frame.
    let mut idle = super::wire::take_models(address);
    let (mut connection, first) = loop {
        let reused = idle.is_some();
        let mut connection = match idle.take() {
            Some(connection) => connection,
            None => Connection::connect(address).await?,
        };
        let request = if connection.supports(negotiation::ROLE_MODEL_STREAM) == Some(true) {
            Request::StreamRoleModelSettings { thread_id: thread_id.clone() }
        } else {
            Request::GetRoleModelSettings { thread_id: thread_id.clone(), discover: true }
        };
        match role_exchange(&mut connection, &request).await {
            Ok(response) => break (connection, response),
            Err(err) if reused && super::wire::transient(&err) => continue,
            Err(err) => return Err(err),
        }
    };
    let partial = matches!(first, Response::RoleModelSettings { catalog: None, .. })
        && connection.supports(negotiation::ROLE_MODEL_STREAM) == Some(true);
    receive(first)?;
    if partial {
        let mut previous = None;
        for _ in 0..2 {
            let page = model_reply(&mut connection).await?;
            match &page {
                Response::RoleModelCatalog { backend, models }
                    if Some(*backend) != previous && models.iter().all(|m| m.backend == *backend) => {
                        previous = Some(*backend);
                    }
                _ => bail!("Invalid model catalog response"),
            }
            receive(page)?;
        }
    }
    super::wire::put_models(address, connection);
    Ok(())
}

async fn role_command(address: SocketAddr, request: &Request) -> Result<Response> {
    let mut connection = Connection::connect(address).await?;
    let reply = role_exchange(&mut connection, request).await?;
    super::wire::put_models(address, connection);
    Ok(reply)
}

async fn role_exchange(connection: &mut Connection, request: &Request) -> Result<Response> {
    if connection.supports(negotiation::ROLE_MODEL_SETTINGS) != Some(true) {
        bail!("The server does not support role model settings");
    }
    connection.send(request).await?;
    model_reply(connection).await
}

async fn model_reply(connection: &mut Connection) -> Result<Response> {
    // Discovery may take up to eight seconds on the server.
    smol::future::race(connection.receive(), async {
        smol::Timer::after(Duration::from_secs(12)).await;
        bail!("The server did not respond to the model settings request in time")
    })
    .await
}

async fn chat_image_limit(address: SocketAddr, thread_id: String) -> Result<Option<u64>> {
    let mut connection = Connection::connect(address).await?;
    let Some(request) = image_limit_request(&connection, thread_id) else {
        return Ok(None);
    };
    image_limit(connection.exchange(&request).await?)
}

pub(super) fn image_limit_request(connection: &Connection, thread_id: String) -> Option<Request> {
    if connection.supports(negotiation::CONVERSATION_MODEL_SETTINGS) == Some(true) {
        Some(Request::GetConversationModelSettings { thread_id, discover: false })
    } else if connection.supports(negotiation::CONVERSATION_MODEL_CHOICES) == Some(true) {
        Some(Request::GetConversationModelChoices { thread_id })
    } else {
        None
    }
}

pub(super) fn image_limit(response: Response) -> Result<Option<u64>> {
    match response {
        Response::ConversationModelSettings { next, .. } => {
            Ok((next.backend == Some(ConversationBackend::Claude)).then_some(CLAUDE_IMAGE_LIMIT))
        }
        Response::ConversationModelChoices {
            claude_image_limit, ..
        } => Ok(claude_image_limit),
        response => Err(unexpected(response)),
    }
}

impl Client {
    pub(super) fn chat_settings_panel(
        &self, height: gpui_kit::Pixels, popup: WeakEntity<gpui_kit::component::popover::PopoverState>,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let id = self.selected.as_ref()?;
        let locale = self.locale;
        let title = self.desk_chats().remove(id)
            .unwrap_or_else(|| locale.text("desk-untitled").into());
        Some(v_flex().max_h(height).min_h_0().min_w_0()
            .child(h_flex().w_full().justify_between().flex_none().px_2()
                .child(desk_ui::heading(desk_ui::SETTINGS,
                    div().min_w_0().font_semibold().child(locale.text("chat-settings-title")), cx))
                .child(desk_ui::back("chat-settings-back", locale, cx)
                    .on_click(move |_, w, cx| {
                        let _ = popup.update(cx, |menu, cx| menu.dismiss(w, cx));
                    })))
            .child(v_flex().id("chat-settings-content")
                .flex_1().min_h_0()
                .overflow_y_scrollbar().id("chat-settings-content")
                .p_2().gap_2()
                .child(desk_ui::context(desk_ui::CHAT, title, None, locale.text("desktop-chat-scope").into(), cx))
                .child(desk_ui::section(locale.text("desktop-permissions"), cx)
                    .children(self.permission_menu(id, cx)))
                .child(desk_ui::section(locale.text("desktop-models"), cx)
                    .children(self.chat_role_models.clone()))
                .children(self.drafts[id].error.as_ref()
                    .map(|error| desk_ui::status(error.clone(), true, cx)))))
    }

    pub(super) fn load_chat_image_limit(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = self.selected.clone() {
            let address = self.address;
            self.install_image_limit(thread.clone(), async move {
                chat_image_limit(address, thread).await.ok().flatten()
            }, cx);
        }
    }

    pub(super) fn install_image_limit(
        &mut self, thread: String, limit: impl std::future::Future<Output = Option<u64>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.chat_image_limit_task = Some(cx.spawn(async move |view, cx| {
            let limit = limit.await;
            let _ = view.update(cx, |this, cx| {
                if this.selected.as_ref() == Some(&thread) {
                    this.chat_image_limit = limit;
                    this.chat_image_limit_task = None;
                    cx.notify();
                }
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_limit_choices_keep_fixed_ranges_and_localize_unlimited() {
        for (field, finite) in [(JobLimit::PerChat, 1..=16), (JobLimit::PerWorkspace, 1..=8)] {
            assert!(field.choices(false).eq(finite.clone()));
            assert!(field.choices(true).eq(std::iter::once(0).chain(finite)));
        }
        let en = Locale::supported("en").unwrap();
        assert_eq!(job_limit_value(en, 0, true), "Unlimited");
        assert_eq!(job_limit_value(Locale::JAPANESE, 0, true), "上限なし");
        assert_eq!(job_limit_value(en, 0, false), "Unavailable");
        assert_eq!(job_limit_value(en, 5, true), "5");
    }

    #[cfg(unix)]
    #[test]
    fn job_limits_negotiate_save_independently_recover_and_reopen() {
        use smol::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        use std::{cell::RefCell, rc::Rc};

        let address = "127.0.0.2:1".parse().unwrap();
        let exchange = |request,
                        unlimited: bool,
                        expected: Option<(Option<u32>, Option<u32>)>,
                        response| {
            let server_task = Rc::new(RefCell::new(None));
            let task = server_task.clone();
            let result = crate::wire::socket_fixture::run(
                address,
                move |stream| {
                    let response = serde_json::to_string(&response).unwrap();
                    *task.borrow_mut() = Some(smol::spawn(async move {
                        let mut peer = BufReader::new(stream);
                        let mut line = String::new();
                        peer.read_line(&mut line).await.unwrap();
                        let Request::Hello { offer } = serde_json::from_str(&line).unwrap() else {
                            panic!("Expected the client's capability offer");
                        };
                        assert!(offer
                            .capabilities
                            .iter()
                            .any(|cap| cap == negotiation::UNLIMITED_JOB_CONCURRENCY));
                        let mut capabilities = vec![
                            negotiation::CHAT_DEFAULTS,
                            negotiation::TORYO_WORKSPACE_SLOTS,
                        ];
                        capabilities
                            .extend(unlimited.then_some(negotiation::UNLIMITED_JOB_CONCURRENCY));
                        let ack = negotiation::Hello::local(&capabilities)
                            .negotiate(&offer)
                            .unwrap();
                        let frame = serde_json::to_string(&Response::HelloAck { ack }).unwrap();
                        peer.get_mut()
                            .write_all(format!("{frame}\n").as_bytes())
                            .await
                            .unwrap();
                        line.clear();
                        let bytes = peer.read_line(&mut line).await.unwrap();
                        if !unlimited && expected == Some((None, None)) {
                            assert_eq!(bytes, 0, "A zero limit reached an unsupported peer");
                            return;
                        }
                        match (serde_json::from_str(&line).unwrap(), expected) {
                            (Request::GetChatDefaults, None) => {}
                            (
                                Request::SetChatDefaults {
                                    default_permission_mode,
                                    max_active_jobs_per_thread,
                                    toryo_slots_per_workspace,
                                },
                                Some(limits),
                            ) => {
                                assert_eq!(default_permission_mode, None);
                                assert_eq!(
                                    (max_active_jobs_per_thread, toryo_slots_per_workspace),
                                    limits
                                );
                            }
                            _ => panic!("Unexpected chat defaults request"),
                        }
                        peer.get_mut()
                            .write_all(format!("{response}\n").as_bytes())
                            .await
                            .unwrap();
                    }));
                },
                || smol::block_on(exchange_chat_defaults(address, &request)),
            );
            smol::block_on(server_task.borrow_mut().take().unwrap());
            result
        };

        let mut panel = ChatDefaultsPanel::new(Locale::JAPANESE, address);
        let fixed = ChatDefaults {
            default_permission_mode: PermissionMode::Plan,
            max_active_jobs_per_thread: 9,
            toryo_slots_per_workspace: 5,
        };
        let loaded = |settings| Response::ChatDefaults { settings };
        panel.finish(exchange(
            Request::GetChatDefaults,
            true,
            None,
            loaded(fixed),
        ));
        assert!(panel.capabilities.unlimited && panel.capabilities.workspace_slots);
        assert_eq!(panel.settings, Some(fixed));

        let chat_unlimited = ChatDefaults {
            max_active_jobs_per_thread: 0,
            ..fixed
        };
        panel.finish(exchange(
            JobLimit::PerChat.change(0),
            true,
            Some((Some(0), None)),
            loaded(chat_unlimited),
        ));
        assert_eq!(panel.settings, Some(chat_unlimited));

        panel.pending = true;
        panel.finish(exchange(
            JobLimit::PerWorkspace.change(0),
            true,
            Some((None, Some(0))),
            Response::Error {
                code: "save_failed".into(),
                message: "Fixture refused the save".into(),
            },
        ));
        assert!(!panel.pending);
        assert_eq!(panel.settings, Some(chat_unlimited));
        assert_eq!(
            panel.error,
            Some("fuzukue-client-chat-defaults-save-failed")
        );

        let both_unlimited = ChatDefaults {
            toryo_slots_per_workspace: 0,
            ..chat_unlimited
        };
        panel.finish(exchange(
            JobLimit::PerWorkspace.change(0),
            true,
            Some((None, Some(0))),
            loaded(both_unlimited),
        ));
        assert_eq!(panel.error, None);
        assert_eq!(panel.settings, Some(both_unlimited));

        let mut reopened = ChatDefaultsPanel::new(Locale::JAPANESE, address);
        reopened.finish(exchange(
            Request::GetChatDefaults,
            true,
            None,
            loaded(both_unlimited),
        ));
        assert_eq!(reopened.settings, Some(both_unlimited));

        let workspace_unlimited = ChatDefaults {
            toryo_slots_per_workspace: 0,
            ..fixed
        };
        reopened.finish(exchange(
            JobLimit::PerChat.change(9),
            true,
            Some((Some(9), None)),
            loaded(workspace_unlimited),
        ));
        assert_eq!(reopened.settings, Some(workspace_unlimited));

        // The server can change between opening the dialog and choosing a value.
        for field in [JobLimit::PerChat, JobLimit::PerWorkspace] {
            reopened.finish(exchange(
                field.change(0),
                false,
                Some((None, None)),
                loaded(workspace_unlimited),
            ));
            assert!(!reopened.capabilities.unlimited);
            assert_eq!(reopened.settings, Some(workspace_unlimited));
            assert_eq!(
                reopened.error,
                Some("fuzukue-client-chat-defaults-save-failed")
            );
        }
        reopened.finish(exchange(
            JobLimit::PerWorkspace.change(5),
            false,
            Some((None, Some(5))),
            loaded(fixed),
        ));
        assert_eq!(reopened.settings, Some(fixed));
        assert_eq!(reopened.error, None);
    }

    fn saved_auto() -> ConversationModelSelection {
        ConversationModelSelection {
            automatic: true,
            auto_fast: false,
            fast: false,
            backend: Some(ConversationBackend::Codex),
            model: "fixture-front".into(),
            effort: Some("high".into()),
        }
    }

    fn settings() -> ModelSettings {
        ModelSettings {
            defaults: BTreeMap::from([(ModelRole::Front, saved_auto())]),
            overrides: BTreeMap::new(),
            catalog: vec![
                ConversationModelOption {
                    backend: ConversationBackend::Codex,
                    supports_fast: true,
                    model: "fixture-front".into(),
                    label: "Astra".into(),
                    efforts: vec!["high".into()],
                },
                ConversationModelOption {
                    backend: ConversationBackend::Claude,
                    supports_fast: false,
                    model: "fixture-other".into(),
                    label: "Other".into(),
                    efforts: vec!["low".into()],
                },
            ],
            supports_auto_fast: true,
            last_auto: Some(BTreeMap::new()),
        }
    }

    #[test]
    fn both_model_menus_start_with_automatic_followed_by_model_names() {
        let role = ModelRole::Front;
        let locale = Locale::JAPANESE;
        let mut settings = settings();
        let global = settings.model_menu(locale, role, false);
        assert_eq!(global.current, "自動");
        assert_eq!(global.options[0], ("自動".into(), true, saved_auto()));
        assert!(global.effort.is_none());

        let chat = settings.model_menu(locale, role, true);
        assert_eq!(chat.current, "自動");
        assert_eq!(chat.options, global.options);
        let fixed = ConversationModelSelection {
            automatic: false,
            ..saved_auto()
        };
        assert_eq!(
            chat.options[1],
            ("Codex · Astra".into(), false, fixed.clone())
        );
        let other = &chat.options[2].2;
        assert!(!other.automatic && other.effort.is_none());

        settings.overrides.insert(role, fixed);
        let explicit = settings.model_menu(locale, role, true);
        assert_eq!(explicit.current, "Codex · Astra");
        assert!(explicit.options[1].1);
        assert_eq!(explicit.effort.unwrap().0, "高");
        assert_eq!(explicit.options[0].2, saved_auto());
    }

    #[test]
    fn automatic_never_marks_the_saved_model_or_effort_as_selected() {
        let mut settings = settings();
        for (model, effort) in [("fixture-front", "high"), ("fixture-other", "low")] {
            let saved = settings.defaults.get_mut(&ModelRole::Front).unwrap();
            saved.model = model.into();
            saved.effort = Some(effort.into());
            saved.backend = Some(
                settings
                    .catalog
                    .iter()
                    .find(|m| m.model == model)
                    .unwrap()
                    .backend,
            );
            for chat in [false, true] {
                let menu = settings.model_menu(Locale::JAPANESE, ModelRole::Front, chat);
                assert_eq!(menu.current, "自動");
                assert!(menu.effort.is_none());
                assert!(menu.options[0].1);
                assert!(menu.options[1..].iter().all(|(_, checked, _)| !checked));
            }
        }
    }

    #[test]
    fn every_role_has_its_own_automatic_choice_in_both_menus() {
        let mut settings = settings();
        let fixed = ConversationModelSelection {
            automatic: false,
            ..saved_auto()
        };
        settings.defaults = ModelRole::ALL
            .into_iter()
            .map(|role| (role, fixed.clone()))
            .collect();
        for selected in ModelRole::ALL {
            for chat in [false, true] {
                let menu = settings.model_menu(Locale::JAPANESE, selected, chat);
                assert_eq!(menu.options[0], ("自動".into(), false, saved_auto()));
                assert_eq!(
                    menu.options[1],
                    ("Codex · Astra".into(), true, fixed.clone())
                );
                if chat {
                    settings
                        .overrides
                        .insert(selected, menu.options[0].2.clone());
                } else {
                    settings
                        .defaults
                        .insert(selected, menu.options[0].2.clone());
                }
                for role in ModelRole::ALL {
                    let current = settings.model_menu(Locale::JAPANESE, role, chat);
                    assert_eq!(current.options[0].1, role == selected);
                    assert_eq!(current.effort.is_some(), role != selected);
                }
                settings.overrides.clear();
                settings.defaults.insert(selected, fixed.clone());
            }
        }
    }

    #[test]
    fn missing_catalog_keeps_a_path_back_to_the_fixed_model() {
        let mut settings = settings();
        settings.catalog.clear();
        let fixed = ConversationModelSelection {
            automatic: false,
            ..saved_auto()
        };
        for chat in [false, true] {
            let menu = settings.model_menu(Locale::JAPANESE, ModelRole::Front, chat);
            let last = menu.options.last().unwrap();
            assert_eq!(last.0, "Codex · fixture-front");
            assert_eq!(last.2, fixed);
        }
    }

    #[test]
    fn fast_requires_a_matching_model_or_an_eligible_provider_in_automatic() {
        let mut settings = settings();
        let role = ModelRole::Front;
        let locale = Locale::JAPANESE;
        settings.catalog.push(ConversationModelOption {
            backend: ConversationBackend::Codex,
            model: "fixture-other".into(),
            label: "Other".into(),
            efforts: vec!["high".into()],
            supports_fast: false,
        });
        let mut choice = saved_auto();
        choice.model = "fixture-other".into();
        choice.automatic = false;
        settings.overrides.insert(role, choice.clone());
        let fixed = settings.model_menu(locale, role, true);
        assert!(fixed.fast_menu(locale, false).1[1].selection.is_err());
        choice.automatic = true;
        settings.overrides.insert(role, choice.clone());
        let auto = settings.model_menu(locale, role, true);
        assert!(auto.fast_menu(locale, true).1[1].selection.is_err());
        let enabled = auto.fast_menu(locale, false).1[1]
            .selection
            .clone()
            .unwrap();
        assert_eq!(
            enabled,
            ConversationModelSelection {
                fast: true,
                ..choice.clone()
            }
        );

        // A Fast-capable Codex model does not enable Fast on Claude.
        choice.backend = Some(ConversationBackend::Claude);
        settings.overrides.insert(role, choice);
        assert!(settings
            .model_menu(locale, role, true)
            .fast_menu(locale, false)
            .1[1]
            .selection
            .is_err());
        assert!(settings
            .model_menu(locale, role, false)
            .fast_menu(locale, false)
            .1[1]
            .selection
            .is_ok());
    }

    #[test]
    fn fast_survives_supported_changes_and_is_cleared_for_unsupported_models() {
        let mut settings = settings();
        let role = ModelRole::Front;
        let locale = Locale::JAPANESE;
        let fixed = ConversationModelSelection {
            automatic: false,
            ..saved_auto()
        };
        settings.defaults.insert(role, fixed.clone());
        let menu = settings.model_menu(locale, role, false);
        assert!(menu.fast_menu(locale, true).1[1].selection.is_err());
        let enabled = menu.fast_menu(locale, false).1[1]
            .selection
            .clone()
            .unwrap();
        assert_eq!(
            enabled,
            ConversationModelSelection {
                fast: true,
                ..fixed.clone()
            }
        );
        settings.defaults.insert(role, enabled);
        let menu = settings.model_menu(locale, role, false);
        assert!(menu
            .effort
            .unwrap()
            .1
            .iter()
            .all(|(_, _, option)| option.fast));
        let automatic = menu.options[0].2.clone();
        assert!(automatic.automatic && automatic.fast);
        assert!(!menu.options[2].2.fast);
        settings.defaults.insert(role, automatic);
        let auto = settings.model_menu(locale, role, false);
        assert!(auto.options[1].2.fast);
        assert!(!auto.options[2].2.fast);

        // Discovery failure must not prevent opting out of an existing setting.
        settings.catalog.clear();
        let stale = settings.model_menu(locale, role, false);
        assert!(stale.options[1].2.fast);
        assert_eq!(
            stale.fast_menu(locale, true).1[0].selection,
            Ok(saved_auto())
        );
        assert_eq!(
            stale.fast_menu(locale, false).1[0].selection,
            Ok(saved_auto())
        );
        let fast_fixed = stale.options[1].2.clone();
        settings.defaults.insert(role, fast_fixed);
        let pending = settings.model_menu(locale, role, false);
        assert!(pending.options[0].2.fast);
        assert!(pending
            .effort
            .unwrap()
            .1
            .iter()
            .all(|(_, _, option)| option.fast));
        settings.defaults.insert(role, fixed);
        assert!(settings
            .model_menu(locale, role, false)
            .fast_menu(locale, false)
            .1[1]
            .selection
            .is_err());
    }

    #[test]
    fn every_role_has_the_same_speed_menu_in_both_scopes_and_model_modes() {
        let mut settings = settings();
        let locale = Locale::JAPANESE;
        for role in ModelRole::ALL {
            for chat in [false, true] {
                let fixed = ConversationModelSelection {
                    automatic: false,
                    ..saved_auto()
                };
                settings
                    .defaults
                    .insert(role, if chat { saved_auto() } else { fixed.clone() });
                if chat {
                    settings.overrides.insert(role, fixed.clone());
                }
                let menu = settings.model_menu(locale, role, chat);
                let (current, items) = menu.fast_menu(locale, false);
                assert_eq!(current, "Fast オフ");
                let labels = |options: &[DropdownItem]| {
                    options
                        .iter()
                        .map(|item| item.label.clone())
                        .collect::<Vec<_>>()
                };
                assert_eq!(labels(&items), ["Fast オフ", "Fast オン", "Fast 自動"]);
                assert!(items[0].checked && !items[1].checked && !items[2].checked);
                assert_eq!(items[0].selection, Ok(fixed.clone()));
                assert_eq!(
                    items[1].selection,
                    Ok(ConversationModelSelection {
                        fast: true,
                        ..fixed
                    })
                );
                assert_eq!(
                    items[2].selection,
                    Err("モデルを「自動」にすると選択できます。")
                );

                let automatic = menu.options[0].2.clone();
                if chat {
                    settings.overrides.insert(role, automatic);
                } else {
                    settings.defaults.insert(role, automatic);
                }
                let auto = settings.model_menu(locale, role, chat);
                let (current, enabled) = auto.fast_menu(locale, false);
                assert_eq!(current, "Fast オフ");
                assert_eq!(labels(&items), labels(&enabled));
                assert_eq!(enabled[0].selection, Ok(saved_auto()));
                assert_eq!(
                    enabled[1].selection,
                    Ok(ConversationModelSelection {
                        fast: true,
                        ..saved_auto()
                    })
                );
                assert_eq!(
                    enabled[2].selection,
                    Ok(ConversationModelSelection {
                        auto_fast: true,
                        ..saved_auto()
                    })
                );
                settings.overrides.clear();
            }
        }
    }

    #[test]
    fn automatic_speed_is_opt_in_and_cleared_on_return_to_a_fixed_model() {
        let mut settings = settings();
        let role = ModelRole::Front;
        let locale = Locale::JAPANESE;
        let mut enabled = saved_auto();
        enabled.auto_fast = true;
        settings.overrides.insert(role, enabled);
        let menu = settings.model_menu(locale, role, true);
        let (label, items) = menu.fast_menu(locale, false);
        assert_eq!(label, "Fast 自動");
        assert!(items[2].checked);
        assert_eq!(items[0].selection, Ok(saved_auto()));
        assert_eq!(
            items[1].selection,
            Ok(ConversationModelSelection {
                fast: true,
                ..saved_auto()
            })
        );
        assert!(menu.options[0].2.auto_fast);
        assert!(menu.options[1..]
            .iter()
            .all(|(_, _, choice)| !choice.fast && !choice.auto_fast));
        let selection = menu.options[1].2.clone();
        settings.overrides.insert(role, selection);
        let fixed = settings.model_menu(locale, role, true);
        let (label, items) = fixed.fast_menu(locale, false);
        assert_eq!(label, "Fast オフ");
        assert!(items[0].checked && items[2].selection.is_err());
    }

    #[test]
    fn automatic_speed_requires_a_capable_server_and_provider_but_always_allows_opt_out() {
        let mut settings = settings();
        let role = ModelRole::Front;
        let locale = Locale::JAPANESE;
        settings.supports_auto_fast = false;
        let legacy = settings.model_menu(locale, role, false);
        let (_, items) = legacy.fast_menu(locale, false);
        assert!(items[1].selection.is_ok());
        assert_eq!(
            items[2].selection,
            Err("この環境では Fast 自動を利用できません。")
        );
        settings.supports_auto_fast = true;
        let mut choice = saved_auto();
        choice.auto_fast = true;
        settings.defaults.insert(role, choice);
        for discovering in [true, false] {
            if !discovering {
                settings.catalog.clear();
            }
            let menu = settings.model_menu(locale, role, false);
            let (current, items) = menu.fast_menu(locale, discovering);
            assert_eq!(current, "Fast 自動");
            assert_eq!(items[0].selection, Ok(saved_auto()));
            assert!(items[2].checked);
            assert!(items[1].selection.is_err() && items[2].selection.is_err());
            assert!(!menu.options[1].2.auto_fast && !menu.options[1].2.fast);
        }
        settings.defaults.insert(role, saved_auto());
        let disabled = settings.model_menu(locale, role, false);
        let (_, items) = disabled.fast_menu(locale, false);
        assert!(items[0].checked);
        assert!(items[1].selection.is_err() && items[2].selection.is_err());
    }

    #[test]
    fn older_servers_do_not_allow_automatic_models_or_speed() {
        let mut settings = settings();
        settings.supports_auto_fast = false;
        settings.last_auto = None;
        settings.catalog[0].supports_fast = false;
        settings
            .defaults
            .get_mut(&ModelRole::Front)
            .unwrap()
            .automatic = false;
        let global = settings.model_menu(Locale::JAPANESE, ModelRole::Front, false);
        assert_eq!(global.options.len(), 2);
        assert_eq!(global.options[0].0, "Codex · Astra");
        let (_, items) = global.fast_menu(Locale::JAPANESE, false);
        assert!(items[1].selection.is_err() && items[2].selection.is_err());
        let chat = settings.model_menu(Locale::JAPANESE, ModelRole::Front, true);
        assert_eq!(chat.options, global.options);
    }

    #[test]
    fn automatic_speed_history_reports_the_actual_speed_and_reason() {
        for (reason, fast, cause) in [
            (AutoFastReason::Urgent, true, "急ぎの依頼"),
            (AutoFastReason::Standard, false, "急ぎの指定なし"),
            (AutoFastReason::Economy, false, "消費を抑えるため"),
            (AutoFastReason::Delegated, true, "応対役が速度を指定"),
            (AutoFastReason::Unsupported, false, "Fast 非対応"),
        ] {
            let decision = AutoModelDecision {
                selection: ConversationModelSelection {
                    automatic: false,
                    fast,
                    ..saved_auto()
                },
                reason: AutoModelReason::Quick,
                fast_reason: Some(reason),
            };
            let summary = auto_summary(Locale::JAPANESE, &decision);
            let speed = if fast { "Fast" } else { "通常" };
            assert!(
                summary.contains(&format!("{speed}（{cause}）")),
                "{summary}"
            );
            assert!(summary.contains("軽い作業"));
        }
    }

    #[test]
    fn last_automatic_choice_includes_model_effort_and_localized_reason() {
        let english = Locale::supported("en").unwrap();
        for (reason, ja, en) in [
            (
                AutoModelReason::Delegated,
                "応対役が選択",
                "Chosen by the front desk",
            ),
            (AutoModelReason::Standard, "通常の依頼", "Standard request"),
            (
                AutoModelReason::Fallback,
                "候補を確認できなかったため",
                "Available models could not be verified",
            ),
        ] {
            let mut decision = AutoModelDecision {
                selection: ConversationModelSelection {
                    automatic: false,
                    auto_fast: false,
                    fast: true,
                    backend: Some(ConversationBackend::Codex),
                    model: "fixture-actual".into(),
                    effort: Some("low".into()),
                },
                reason,
                fast_reason: None,
            };
            for (locale, effort, cause) in [(Locale::JAPANESE, "低", ja), (english, "Low", en)] {
                let summary = auto_summary(locale, &decision);
                assert!(summary.contains("Codex · fixture-actual · Fast"));
                assert!(summary.contains(effort));
                assert!(summary.contains(cause));
            }
            decision.selection.fast = false;
            assert!(!auto_summary(english, &decision).contains("Fast"));
        }
    }
}
