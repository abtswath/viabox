use crate::i18n::tr;
use crate::notifications::{Failure, NOTIFICATIONS, Validation};
use std::rc::Rc;

use crate::{
    state::{
        Outbound, ProfileState, Rule, RuleCondition, RuleMode, RuleSet, RuleSetDownload, change,
        model, try_change,
    },
    ui::{
        ChoiceState, DragPreview, EDIT_DIALOG_WIDTH, Field, FormError, action, cell, choice_state,
        column, combobox_check, confirm_action, detail_field, edit_dialog_with_submit, empty,
        header, header_filter, page, panel, pill, reorder, row, tabs,
    },
};
use gpui_kit::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, Render, StatefulInteractiveElement, Styled, Subscription, Window,
    assets::IconName,
    base::StyledExt,
    component::{
        ActiveTheme, Icon, IndexPath, Theme, WindowExt,
        button::{Button, ButtonVariants},
        combobox::{Combobox, ComboboxEvent, ComboboxState},
        dialog::DialogFooter,
        form::Field as FormField,
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
        scroll::ScrollableElement,
        select::{SearchableVec, Select, SelectEvent},
        switch::Switch,
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use serde_json::Value;
use viabox_core::{DEFAULT_RULE_SET_INTERVAL_MINUTES, Id, Location};

fn kinds() -> [(&'static str, &'static str); 10] {
    [
        (tr("routing.domain_exact"), "domain"),
        (tr("routing.domain_suffix"), "domain_suffix"),
        (tr("routing.domain_keyword"), "domain_keyword"),
        (tr("routing.domain_regex"), "domain_regex"),
        ("IP/CIDR", "ip_cidr"),
        (tr("routing.private_ip"), "ip_is_private"),
        (tr("routing.process_name"), "process_name"),
        (tr("nodes.port"), "port"),
        (tr("routing.network"), "network"),
        (tr("routing.set"), "rule_set"),
    ]
}

struct RuleDrag(Id, String);

pub struct RoutingPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    tab: usize,
    rule_type_filter: usize,
}

impl RoutingPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            tab: 0,
            rule_type_filter: 0,
        }
    }
}

impl Render for RoutingPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.subscriptions
                .push(cx.observe(&crate::state::refresh(cx), |_, _, cx| cx.notify()));
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
        }

        let theme = cx.theme();
        let handle = model(cx);
        let state = handle.read(cx);
        let tab = self.tab;
        let owner = cx.weak_entity();
        let rulesets = tab == 1;
        let toolbar = h_flex()
            .justify_between()
            .gap_2()
            .child(tabs(
                "routing-tabs",
                [
                    (IconName::Route, tr("layout.routing")),
                    (IconName::Layers, tr("routing.set")),
                ],
                tab,
                theme,
                move |index, _, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        view.tab = index;
                        cx.notify();
                    });
                },
            ))
            .child(
                h_flex()
                    .gap_2()
                    .children((!rulesets).then(|| {
                        action(
                            "import-rules",
                            IconName::Upload,
                            tr("routing.import"),
                            false,
                            theme,
                        )
                        .on_click(|_, window, cx| import_rules(window, cx))
                    }))
                    .child(
                        action(
                            "add-rule",
                            IconName::Plus,
                            if rulesets {
                                tr("routing.add_set")
                            } else {
                                tr("routing.add")
                            },
                            true,
                            theme,
                        )
                        .on_click(move |_, window, cx| {
                            if rulesets {
                                ruleset_form(None, window, cx);
                            } else {
                                rule_form(None, window, cx);
                            }
                        }),
                    ),
            );

        let table = if rulesets {
            panel(theme, v_flex().p_2().gap_0())
                .flex_1()
                .child(
                    header(theme)
                        .pr_5()
                        .child(column(1., tr("routing.set")))
                        .child(column(2., tr("routing.location")))
                        .child(cell(105., tr("routing.type")))
                        .child(cell(100., tr("routing.interval")))
                        .child(cell(164., tr("routing.status")))
                        .child(cell(118., tr("routing.last_success"))),
                )
                .child(
                    v_flex()
                        .id("rule-sets")
                        .flex_1()
                        .min_h_0()
                        .pr_2()
                        .overflow_y_scrollbar()
                        .children(state.rule_sets.iter().map(|set| {
                            ruleset_row(
                                set,
                                crate::state::refresh(cx).read(cx).progress.get(&set.id),
                                theme,
                            )
                        }))
                        .children(
                            state
                                .rule_sets
                                .is_empty()
                                .then(|| empty(tr("routing.empty_sets"), theme)),
                        ),
                )
        } else {
            let filter = self.rule_type_filter;
            let filter_owner = cx.weak_entity();
            let type_filter = header_filter(
                "rule-type-filter",
                tr("routing.type"),
                [
                    tr("common.all"),
                    tr("routing.domain"),
                    "IP/CIDR",
                    tr("connections.process"),
                    tr("nodes.port"),
                    tr("routing.set"),
                    tr("routing.logical"),
                    tr("routing.network"),
                ],
                filter,
                theme,
                move |index, cx| {
                    let _ = filter_owner.update(cx, |view, cx| {
                        view.rule_type_filter = index;
                        cx.notify();
                    });
                },
            );
            let rows: Vec<_> = state
                .rules
                .iter()
                .filter(|rule| match filter {
                    0 => true,
                    6 => rule.conditions.len() > 1,
                    _ => rule
                        .conditions
                        .iter()
                        .any(|condition| rule_kind(&condition.kind, theme).0 == filter),
                })
                .collect();
            panel(theme, v_flex().p_2().gap_0())
                .flex_1()
                .child(
                    header(theme)
                        .pr_5()
                        .child(cell(44., div()))
                        .child(column(1.5, tr("routing.name")))
                        .child(column(1., type_filter))
                        .child(column(2., tr("routing.value")))
                        .child(column(1.45, tr("routing.action")))
                        .child(cell(94., tr("routing.enabled"))),
                )
                .child(
                    v_flex()
                        .id("rules-table")
                        .flex_1()
                        .min_h_0()
                        .pr_2()
                        .overflow_y_scrollbar()
                        .children(
                            rows.iter()
                                .map(|rule| rule_row(rule, state, theme, filter == 0)),
                        )
                        .children(rows.is_empty().then(|| {
                            let message = if filter == 0 {
                                tr("routing.empty")
                            } else {
                                tr("routing.empty_filtered")
                            };
                            empty(message, theme)
                        })),
                )
        };

        page().child(toolbar).child(table)
    }
}

fn rule_kind(kind: &str, theme: &Theme) -> (usize, &'static str, IconName, gpui_kit::Hsla) {
    match kind {
        "domain" => (1, tr("routing.domain"), IconName::Globe, theme.primary),
        "domain_suffix" => (
            1,
            tr("routing.domain_suffix"),
            IconName::Globe,
            theme.primary,
        ),
        "domain_keyword" => (
            1,
            tr("routing.domain_keyword"),
            IconName::Globe,
            theme.primary,
        ),
        "domain_regex" => (
            1,
            tr("routing.domain_regex"),
            IconName::Globe,
            theme.primary,
        ),
        "ip_cidr" => (2, "IP/CIDR", IconName::Monitor, theme.blue),
        "ip_is_private" => (2, tr("routing.private_ip"), IconName::Monitor, theme.blue),
        "process_name" => (3, tr("connections.process"), IconName::Layers, theme.green),
        "port" => (4, tr("nodes.port"), IconName::Waypoints, theme.yellow),
        "network" => (7, tr("routing.network"), IconName::Waypoints, theme.yellow),
        _ => (
            5,
            tr("routing.set"),
            IconName::Layers,
            theme.muted_foreground,
        ),
    }
}

fn rule_row(
    rule: &Rule,
    state: &ProfileState,
    theme: &Theme,
    reorderable: bool,
) -> impl IntoElement {
    let id = rule.id;
    let first = &rule.conditions[0];
    let (_, label, icon, color) = if rule.conditions.len() > 1 {
        (
            6,
            rule_mode_label(rule.mode),
            IconName::Layers,
            theme.primary,
        )
    } else {
        rule_kind(&first.kind, theme)
    };
    let pattern = if first.kind == "ip_is_private" {
        tr("routing.private").into()
    } else {
        first.patterns.first().cloned().unwrap_or_default()
    };
    let extra = if rule.conditions.len() > 1 {
        Some(rust_i18n::t!("routing.more", count = rule.conditions.len() - 1).into_owned())
    } else if first.patterns.len() > 1 {
        Some(format!("+{}", first.patterns.len() - 1))
    } else {
        None
    };
    let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
        menu.item(
            PopupMenuItem::new(tr("routing.edit"))
                .icon(IconName::Pencil)
                .on_click(move |_, window, cx| rule_form(Some(id), window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr("routing.delete"))
                .icon(IconName::Trash)
                .danger()
                .on_click(move |_, window, cx| remove_rule(id, window, cx)),
        )
    };

    let grip = h_flex()
        .id("rule-grip")
        .w_full()
        .h(px(34.))
        .child(
            Icon::new(IconName::GripVertical)
                .size(px(17.))
                .text_color(theme.muted_foreground.opacity(0.67)),
        )
        .when(reorderable, |grip| {
            grip.cursor_grab()
                .on_drag(RuleDrag(id, pattern.clone()), |drag, _, _, cx| {
                    DragPreview::new(drag.1.clone(), cx)
                })
        });
    row(theme, ("rule", id), 43.)
        .tab_index(0)
        .aria_label(rule.name.clone())
        .when(reorderable, |row| {
            row.on_drop(move |drag: &RuleDrag, _, cx| {
                change(cx, |model| {
                    reorder(&mut model.rules, drag.0, id, |rule| rule.id);
                });
            })
        })
        .child(cell(44., grip))
        .child(column(
            1.5,
            crate::ui::truncated_text(rule.name.clone()).font_semibold(),
        ))
        .child(column(1., pill(label, Some(icon), color)))
        .child(column(
            2.,
            h_flex()
                .gap_2()
                .font_semibold()
                .child(crate::ui::truncated_text(pattern))
                .children(extra.map(|extra| pill(extra, None, theme.muted_foreground))),
        ))
        .child(column(1.45, rule_action_badge(rule, state, theme)))
        .child(cell(
            94.,
            Switch::new("rule-enabled")
                .checked(rule.enabled)
                .accessibility_label(tr("routing.enable"))
                .on_change(move |enabled, _, cx| {
                    cx.stop_propagation();
                    change(cx, |model| {
                        if let Some(rule) = model.rules.iter_mut().find(|rule| rule.id == id) {
                            rule.enabled = *enabled;
                        }
                    });
                }),
        ))
        .context_menu(menu)
}

fn ruleset_row(
    set: &RuleSet,
    progress: Option<&crate::state::RuleProgress>,
    theme: &Theme,
) -> impl IntoElement {
    let id = set.id;
    let focus = theme.primary.opacity(0.12);
    let can_download = !set.location.is_local()
        && !matches!(
            progress
                .map(|p| &p.download)
                .unwrap_or(&RuleSetDownload::Pending),
            RuleSetDownload::Updating
        );
    let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
        let menu = if can_download {
            menu.item(
                PopupMenuItem::new(tr("routing.download"))
                    .icon(IconName::Download)
                    .on_click(move |_, window, cx| download_ruleset(id, window, cx)),
            )
        } else {
            menu
        };
        menu.item(
            PopupMenuItem::new(tr("routing.edit_set"))
                .icon(IconName::Pencil)
                .on_click(move |_, window, cx| ruleset_form(Some(id), window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr("routing.delete_set"))
                .icon(IconName::Trash)
                .danger()
                .on_click(move |_, window, cx| remove_ruleset(id, window, cx)),
        )
    };
    row(theme, ("ruleset", id), 42.)
        .tab_index(0)
        .aria_label(set.name.clone())
        .focus_visible(move |style| style.bg(focus))
        .child(column(
            1.,
            crate::ui::truncated_text(set.name.clone()).font_semibold(),
        ))
        .child(column(
            2.,
            crate::ui::truncated_text(set.location.text()).text_color(theme.muted_foreground),
        ))
        .child(cell(
            105.,
            if set.location.is_local() {
                tr("routing.local")
            } else {
                tr("routing.remote")
            },
        ))
        .child(cell(
            100.,
            if set.location.is_local() {
                "—".into()
            } else if set.update_interval_minutes == 0 {
                tr("routing.manual").into()
            } else {
                rust_i18n::t!("routing.minutes", count = set.update_interval_minutes).into_owned()
            },
        ))
        .child(cell(164., ruleset_status(set, progress, theme)))
        .child(cell(
            118.,
            div().text_sm().text_color(theme.muted_foreground).child(
                progress
                    .and_then(|p| p.last_download.clone())
                    .unwrap_or_else(|| "—".into()),
            ),
        ))
        .context_menu(menu)
}

fn ruleset_status(
    set: &RuleSet,
    progress: Option<&crate::state::RuleProgress>,
    theme: &Theme,
) -> Div {
    if set.location.is_local() {
        return div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child("—");
    }
    let (label, color) = match progress
        .map(|p| &p.download)
        .unwrap_or(&RuleSetDownload::Pending)
    {
        RuleSetDownload::Pending => (tr("routing.pending").into(), theme.muted_foreground),
        RuleSetDownload::Updating => (tr("routing.downloading").into(), theme.primary),
        RuleSetDownload::Ready => (tr("routing.downloaded").into(), theme.green),
        RuleSetDownload::Failed(reason) => (
            rust_i18n::t!("routing.failed", reason = reason).into_owned(),
            theme.red,
        ),
    };
    pill(label, None, color)
}

fn download_ruleset(id: Id, window: &mut Window, cx: &mut App) {
    crate::backend::refresh_rule(cx, id, window.window_handle());
}

fn remove_rule(id: Id, window: &mut Window, cx: &mut App) {
    confirm_action(
        tr("routing.delete"),
        tr("routing.confirm_delete"),
        window,
        cx,
        move |cx| {
            change(cx, |model| {
                model.rules.retain(|rule| rule.id != id);
            });
            Ok(())
        },
    );
}

fn outbound_badge(target: Outbound, label: String, theme: &Theme) -> impl IntoElement {
    let (icon, color) = match target {
        Outbound::Block => (IconName::Ban, theme.red),
        Outbound::Direct => (IconName::Zap, theme.muted_foreground),
        Outbound::Node(_) => (IconName::Waypoints, theme.blue),
        Outbound::Group(_) => (IconName::Layers, theme.primary),
    };
    pill(label, Some(icon), color)
}

fn import_rules(window: &mut Window, cx: &mut App) {
    let window = window.window_handle();
    let selection = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr("routing.choose_file").into()),
    });
    cx.spawn(async move |cx| {
        let path = match selection.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            Ok(Ok(None)) => return,
            failure => {
                let _ = window.update(cx, |_, window, cx| {
                    NOTIFICATIONS.notify(Failure {
                        cx,
                        window: Some(window.window_handle()),
                        error: crate::error::AppError::cause(
                            "routing.choose_failed",
                            format!("{failure:?}"),
                        ),
                    });
                });
                return;
            }
        };
        let Some(path) = path else { return };
        let data = cx
            .background_executor()
            .spawn(async move {
                let contents = std::fs::read_to_string(path).map_err(|error| {
                    crate::error::AppError::from(error).context("routing.read_failed")
                })?;
                serde_json::from_str::<Value>(contents.trim_start_matches('\u{feff}')).map_err(
                    |error| crate::error::AppError::from(error).context("routing.invalid_json"),
                )
            })
            .await;
        let _ = window.update(cx, |_, window, cx| match data {
            Ok(data) => {
                let result = try_change(cx, |model| append_rules(model, &data));
                if let Err(error) = result {
                    NOTIFICATIONS.notify(Validation {
                        cx,
                        window: window.window_handle(),
                        text: error,
                    });
                }
            }
            Err(error) => NOTIFICATIONS.notify(Failure {
                cx,
                window: Some(window.window_handle()),
                error,
            }),
        });
    })
    .detach();
}

use viabox_core::RuleAction;
fn append_rules(model: &mut ProfileState, data: &Value) -> Result<(), String> {
    viabox_core::append_rules(model, data).map_err(crate::error::edit_message)
}
fn target_options(cx: &App) -> (Vec<String>, Vec<RuleAction>) {
    let handle = model(cx);
    let state = handle.read(cx);
    let mut labels = vec![tr("routing.direct").into(), tr("routing.block").into()];
    let mut targets = vec![
        RuleAction::Route(Outbound::Direct),
        RuleAction::Route(Outbound::Block),
    ];
    for server in &state.settings.dns.servers {
        labels.push(format!("DNS · {server}"));
        targets.push(RuleAction::Dns(server.clone()));
    }
    for group in &state.groups {
        labels.push(rust_i18n::t!("routing.group", name = group.name).into_owned());
        targets.push(RuleAction::Route(Outbound::Group(group.id)));
    }
    for node in &state.nodes {
        labels.push(
            rust_i18n::t!(
                "routing.node",
                name = node.name,
                source = state.source_name(node.source)
            )
            .into_owned(),
        );
        targets.push(RuleAction::Route(Outbound::Node(node.id)));
    }
    (labels, targets)
}

fn rule_mode_label(mode: RuleMode) -> &'static str {
    match mode {
        RuleMode::All => tr("routing.all"),
        RuleMode::Any => tr("routing.any"),
    }
}

struct ConditionFields {
    kind: Entity<ChoiceState>,
    text: Entity<TextareaState>,
    sets: Entity<ComboboxState<SearchableVec<String>>>,
    _subscriptions: [Subscription; 3],
}

impl ConditionFields {
    fn new(
        original: Option<&RuleCondition>,
        names: &[String],
        window: &mut Window,
        cx: &mut Context<RuleForm>,
    ) -> Self {
        let selected = original
            .and_then(|condition| kinds().iter().position(|(_, kind)| *kind == condition.kind))
            .unwrap_or(1);
        let patterns = original.map_or(&[][..], |condition| condition.patterns.as_slice());
        let is_rule_set = kinds()[selected].1 == "rule_set";
        let selection = names
            .iter()
            .enumerate()
            .filter(|(_, name)| is_rule_set && patterns.contains(name))
            .map(|(index, _)| IndexPath::new(index))
            .collect::<Vec<_>>();
        let text = if is_rule_set {
            String::new()
        } else {
            patterns.join("\n")
        };
        let kind = choice_state(
            kinds().map(|(label, _)| label.to_owned()).to_vec(),
            selected,
            window,
            cx,
        );
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(tr("routing.one_per_line"))
                .default_value(text)
        });
        let sets = cx.new(|cx| {
            ComboboxState::new(SearchableVec::new(names.to_vec()), selection, window, cx)
                .multiple(true)
                .searchable(true)
        });
        let subscriptions = [
            cx.subscribe(&kind, |form, _, SelectEvent::Confirm(_), cx| {
                form.error = None;
                cx.notify();
            }),
            cx.subscribe(&text, |form, _, event, cx| {
                if matches!(event, InputEvent::Change) && form.error.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&sets, |form, _, event, cx| {
                if matches!(event, ComboboxEvent::Change(_)) && form.error.take().is_some() {
                    cx.notify();
                }
            }),
        ];

        Self {
            kind,
            text,
            sets,
            _subscriptions: subscriptions,
        }
    }

    fn kind(&self, cx: &App) -> &'static str {
        kinds()[self.kind.read(cx).selected_value().copied().unwrap_or(1)].1
    }

    fn value(&self, cx: &App) -> RuleCondition {
        let kind = self.kind(cx);
        let patterns = match kind {
            "rule_set" => self.sets.read(cx).selected_values(),
            "ip_is_private" => vec!["true".into()],
            _ => self
                .text
                .read(cx)
                .value()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
        };
        RuleCondition {
            kind: kind.into(),
            patterns,
        }
    }
}

struct RuleForm {
    name: Entity<InputState>,
    mode: Entity<ChoiceState>,
    conditions: Vec<(usize, ConditionFields)>,
    next_condition: usize,
    set_names: Vec<String>,
    target: Entity<ChoiceState>,
    error: Option<FormError>,
    _name_subscription: Subscription,
}

impl RuleForm {
    fn field(&self, index: usize, input: impl IntoElement) -> FormField {
        let field = FormField::new()
            .label_indent(false)
            .flex_none()
            .child(input);
        if let Some(error) = &self.error
            && error.field == Some(index)
        {
            return field.error(error.message.clone());
        }

        field
    }
}

impl Render for RuleForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let multiple = self.conditions.len() > 1;
        v_flex()
            .px_1()
            .py_2()
            .gap_3()
            .child(detail_field(
                tr("routing.name"),
                self.field(0, Input::new(&self.name).w_full()),
                theme,
            ))
            .children(multiple.then(|| {
                detail_field(
                    tr("routing.relation"),
                    Select::new(&self.mode).w_full(),
                    theme,
                )
            }))
            .children(
                self.conditions
                    .iter()
                    .enumerate()
                    .map(|(index, (key, condition))| {
                        let key = *key;
                        let values = match condition.kind(cx) {
                            "rule_set" => Some(
                                Combobox::new(&condition.sets)
                                    .check_icon(combobox_check())
                                    .placeholder(tr("routing.choose_set"))
                                    .w_full()
                                    .into_any_element(),
                            ),
                            "ip_is_private" => None,
                            _ => Some(
                                Textarea::new(&condition.text)
                                    .w_full()
                                    .h(px(128.))
                                    .into_any_element(),
                            ),
                        };
                        v_flex()
                            .id(("rule-condition", key))
                            .gap_2()
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(Select::new(&condition.kind).flex_1())
                                    .children(multiple.then(|| {
                                        crate::ui::icon_button(
                                            "remove-condition",
                                            IconName::Trash,
                                            tr("routing.remove_condition"),
                                            theme.muted_foreground,
                                        )
                                        .on_click(
                                            cx.listener(move |form, _, _, cx| {
                                                if form.conditions.len() > 1 {
                                                    form.conditions.retain(|(id, _)| *id != key);
                                                    form.error = None;
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                    })),
                            )
                            .children(values.map(|input| self.field(index + 1, input)))
                    }),
            )
            .child(
                Button::new("add-condition")
                    .icon(IconName::Plus)
                    .label(tr("routing.add_condition"))
                    .on_click(cx.listener(|form, _, window, cx| {
                        let fields = ConditionFields::new(None, &form.set_names, window, cx);
                        form.conditions.push((form.next_condition, fields));
                        form.next_condition += 1;
                        cx.notify();
                    })),
            )
            .child(detail_field(
                tr("routing.action"),
                Select::new(&self.target).w_full(),
                theme,
            ))
    }
}

fn rule_form(id: Option<Id>, window: &mut Window, cx: &mut App) {
    let (target_labels, targets) = target_options(cx);
    let handle = model(cx);
    let state = handle.read(cx);
    let original = state.rules.iter().find(|rule| Some(rule.id) == id).cloned();
    if id.is_some() && original.is_none() {
        NOTIFICATIONS.notify(Validation {
            cx,
            window: window.window_handle(),
            text: tr("routing.deleted").into(),
        });
        return;
    }
    let set_names: Vec<_> = state.rule_sets.iter().map(|set| set.name.clone()).collect();
    let name = original
        .as_ref()
        .map_or_else(String::new, |rule| rule.name.clone());
    let any = original
        .as_ref()
        .is_some_and(|rule| rule.mode == RuleMode::Any);
    let target_index = original
        .as_ref()
        .and_then(|rule| {
            let action = rule
                .dns_server
                .as_ref()
                .map_or(RuleAction::Route(rule.target), |server| {
                    RuleAction::Dns(server.clone())
                });
            targets.iter().position(|target| *target == action)
        })
        .unwrap_or(0);
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(tr("routing.name"))
            .default_value(name)
    });
    let mode = choice_state(
        [RuleMode::All, RuleMode::Any]
            .map(|mode| rule_mode_label(mode).to_owned())
            .to_vec(),
        usize::from(any),
        window,
        cx,
    );
    let target = choice_state(target_labels, target_index, window, cx);
    let form = cx.new(|cx: &mut Context<RuleForm>| {
        let conditions = if let Some(rule) = &original {
            rule.conditions
                .iter()
                .enumerate()
                .map(|(index, condition)| {
                    (
                        index,
                        ConditionFields::new(Some(condition), &set_names, window, cx),
                    )
                })
                .collect()
        } else {
            vec![(0, ConditionFields::new(None, &set_names, window, cx))]
        };
        let name_subscription = cx.subscribe(&name, |form, _, event, cx| {
            if matches!(event, InputEvent::Change) && form.error.take().is_some() {
                cx.notify();
            }
        });

        RuleForm {
            name,
            mode,
            next_condition: conditions.len(),
            conditions,
            set_names,
            target,
            error: None,
            _name_subscription: name_subscription,
        }
    });

    window.open_dialog(cx, move |dialog, _, _| {
        let form_state = form.clone();
        let targets = targets.clone();
        let save = Rc::new(move |window: &mut Window, cx: &mut App| {
            let form = form_state.read(cx);
            let name = form.name.read(cx).value().trim().to_owned();
            let mode = if form.mode.read(cx).selected_value() == Some(&1) {
                RuleMode::Any
            } else {
                RuleMode::All
            };
            let action =
                targets[form.target.read(cx).selected_value().copied().unwrap_or(0)].clone();
            let conditions = form
                .conditions
                .iter()
                .map(|(_, fields)| fields.value(cx))
                .collect();
            let result = try_change(cx, |model| {
                save_rule(model, id, name, mode, conditions, action)
            });
            match result {
                Ok(()) => true,
                Err(error) if error.field.is_some() => {
                    form_state.update(cx, |form, cx| {
                        form.error = Some(error);
                        cx.notify();
                    });
                    false
                }
                Err(error) => {
                    NOTIFICATIONS.notify(Validation {
                        cx,
                        window: window.window_handle(),
                        text: error.message,
                    });
                    false
                }
            }
        });
        let save_on_enter = save.clone();
        dialog
            .title(if id.is_some() {
                tr("routing.edit")
            } else {
                tr("routing.add")
            })
            .width(px(EDIT_DIALOG_WIDTH))
            .on_ok(move |_, window, cx| save_on_enter(window, cx))
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-route-rule")
                            .label(tr("common.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("save-route-rule")
                            .label(tr("common.save"))
                            .primary()
                            .on_click(move |_, window, cx| {
                                if save(window, cx) {
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
    });
}

fn save_rule(
    model: &mut ProfileState,
    id: Option<Id>,
    name: String,
    mode: RuleMode,
    conditions: Vec<RuleCondition>,
    action: RuleAction,
) -> Result<(), FormError> {
    use viabox_core::EditError;
    viabox_core::save_rule(model, id, name, mode, conditions, action).map_err(|error| match error {
        EditError::Key("routing.name_required") => {
            FormError::field(0, crate::error::edit_message(error))
        }
        EditError::Condition(index, cause) => {
            FormError::field(index, crate::error::edit_message(*cause))
        }
        _ => FormError::submit(crate::error::edit_message(error)),
    })
}

fn rule_action_badge(rule: &Rule, state: &ProfileState, theme: &Theme) -> impl IntoElement {
    if let Some(server) = &rule.dns_server {
        pill(format!("DNS · {server}"), Some(IconName::Globe), theme.blue).into_any_element()
    } else {
        outbound_badge(
            rule.target,
            state.outbound_name(rule.target).to_owned(),
            theme,
        )
        .into_any_element()
    }
}

fn ruleset_form(id: Option<Id>, window: &mut Window, cx: &mut App) {
    let old = model(cx)
        .read(cx)
        .rule_sets
        .iter()
        .find(|set| Some(set.id) == id)
        .cloned();
    let local = old
        .as_ref()
        .is_some_and(|set| matches!(set.location, Location::File(_)));
    let location = match old.as_ref().map(|set| &set.location) {
        Some(Location::Url(url)) => url.clone(),
        Some(Location::File(path)) => path.to_string_lossy().into_owned(),
        None => String::new(),
    };
    edit_dialog_with_submit(
        if id.is_some() {
            tr("routing.edit_set")
        } else {
            tr("routing.add_set")
        },
        vec![
            Field::Text(
                tr("routing.optional_name"),
                old.as_ref().map_or(String::new(), |set| set.name.clone()),
            ),
            Field::Choice(
                tr("routing.source"),
                vec![tr("routing.remote").into(), tr("routing.local").into()],
                usize::from(local),
            ),
            Field::Text(
                tr("routing.url"),
                if local {
                    String::new()
                } else {
                    location.clone()
                },
            )
            .visible_when(1, 0),
            Field::File(
                tr("routing.local"),
                if local { location } else { String::new() },
            )
            .visible_when(1, 1),
            Field::Text(
                tr("routing.interval_minutes"),
                old.as_ref()
                    .map_or(DEFAULT_RULE_SET_INTERVAL_MINUTES, |set| {
                        set.update_interval_minutes
                    })
                    .to_string(),
            )
            .visible_when(1, 0),
            Field::RequestHeaders(
                old.as_ref()
                    .map(|set| set.headers.clone())
                    .unwrap_or_default(),
            )
            .visible_when(1, 0),
        ],
        None,
        window,
        cx,
        move |fields, cx| {
            let set = ruleset_from_fields(id, fields)?;
            let response = crate::backend::prepare_rule(cx, set);
            Ok(Some(cx.spawn(async move |cx| {
                let (set, refresh) = response.await?;
                cx.update(|cx| save_ruleset(id, set, refresh.updated_at_ms, cx))
            })))
        },
    );
}

fn ruleset_from_fields(
    id: Option<Id>,
    fields: &[crate::ui::Value],
) -> Result<viabox_core::RuleSet, FormError> {
    let (location, update_interval_minutes) = if fields[1].choice() == 1 {
        let path = fields[3].text();
        if path.is_empty() {
            return Err(FormError::field(3, tr("routing.choose_set_file")));
        }

        (Location::File(path.into()), 0)
    } else {
        let location = fields[2].text();
        if !url::Url::parse(location).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        }) {
            return Err(FormError::field(2, tr("routing.url_required")));
        }

        let interval = fields[4].text();
        let minutes = if interval.is_empty() {
            0
        } else {
            interval
                .parse::<u32>()
                .map_err(|_| FormError::field(4, tr("routing.interval_invalid")))?
        };
        (Location::Url(location.into()), minutes)
    };
    let headers = if matches!(location, Location::Url(_)) {
        fields[5]
            .request_headers()
            .map_err(|error| FormError::field(5, error))?
    } else {
        Default::default()
    };
    Ok(viabox_core::RuleSet {
        id: id.unwrap_or_default(),
        name: fields[0].text().into(),
        location,
        update_interval_minutes,
        updated_at_ms: None,
        headers,
        format: None,
    })
}

fn save_ruleset(
    id: Option<Id>,
    set: viabox_core::RuleSet,
    updated_at_ms: i64,
    cx: &mut App,
) -> crate::backend::Result<()> {
    let local = set.location.is_local();
    let id = try_change(cx, |model| {
        model
            .put_rule_set(id, set)
            .map_err(crate::error::AppError::key)
    })?;
    crate::state::refresh(cx).update(cx, |state, cx| {
        let progress = state.progress.entry(id).or_default();
        cx.notify();
        if local {
            *progress = Default::default();
        } else {
            progress.record_download(Ok(updated_at_ms));
        }
        Ok(())
    })
}

fn remove_ruleset(id: Id, window: &mut Window, cx: &mut App) {
    confirm_action(
        tr("routing.delete_set"),
        tr("routing.confirm_delete_set"),
        window,
        cx,
        move |cx| {
            try_change(cx, |model| {
                model
                    .remove_rule_set(id)
                    .map_err(crate::error::edit_message)
            })
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ruleset_validation_targets_the_visible_field() {
        use crate::ui::Value::{Choice, File, Text};

        let mut fields = [
            Text(String::new()),
            Choice(0),
            Text("invalid".into()),
            File(String::new()),
            Text("-1".into()),
            Text("broken header".into()),
        ];
        let invalid_field = |fields: &[crate::ui::Value]| {
            ruleset_from_fields(None, fields)
                .err()
                .expect("invalid rule set")
                .field
        };
        assert_eq!(invalid_field(&fields), Some(2));

        fields[2] = Text("https://example.org/rules.srs".into());
        assert_eq!(invalid_field(&fields), Some(4));

        fields[4] = Text("60".into());
        assert_eq!(invalid_field(&fields), Some(5));

        fields[1] = Choice(1);
        assert_eq!(invalid_field(&fields), Some(3));

        fields[3] = File("rules.srs".into());
        assert!(ruleset_from_fields(None, &fields).is_ok());
    }

    fn condition(kind: &str, patterns: Vec<String>) -> RuleCondition {
        RuleCondition {
            kind: kind.into(),
            patterns,
        }
    }

    #[test]
    fn rule_validation_identifies_the_invalid_condition_after_the_name() {
        let mut model = ProfileState::fixture();
        let error = save_rule(
            &mut model,
            None,
            "test".into(),
            RuleMode::All,
            vec![
                condition("domain", vec!["example.org".into()]),
                condition("domain_regex", vec!["[".into()]),
            ],
            RuleAction::Route(Outbound::Direct),
        )
        .unwrap_err();

        assert_eq!(error.field, Some(2));
    }

    #[test]
    fn preserves_port_arrays_in_sing_box_config() {
        let mut model = ProfileState::fixture();
        let before = model.rules.len();
        let input = json!({
            "route": {"rules": [{"port": [22, 8443], "outbound": "direct"}]}
        });

        assert!(append_rules(&mut model, &input).is_ok());
        assert_eq!(model.rules.len(), before + 1);
        assert_eq!(
            model.preview(".").unwrap().base["route"]["rules"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["port"],
            json!([22, 8443])
        );
    }

    #[test]
    fn dns_targets_use_configured_addresses_and_require_domain_conditions() {
        let mut model = ProfileState::fixture();
        model.settings.dns.servers = vec!["119.29.29.29".into(), "223.5.5.5".into()];
        let input = json!({"dns":{"rules":[{"domain_suffix":["example.test"],"action":"route","server":"dns-2"}]}});
        append_rules(&mut model, &input).unwrap();
        assert_eq!(
            model.rules.last().unwrap().dns_server.as_deref(),
            Some("223.5.5.5")
        );
        let before = model.rules.len();
        assert!(
            save_rule(
                &mut model,
                None,
                "非域名规则".into(),
                RuleMode::All,
                vec![condition("port", vec!["53".into()])],
                RuleAction::Dns("223.5.5.5".into())
            )
            .is_err()
        );
        assert_eq!(model.rules.len(), before);
    }

    #[test]
    fn saves_multiple_rule_set_references_in_one_rule() {
        let mut model = ProfileState::fixture();
        let before = model.rules.len();
        let names: Vec<_> = model.rule_sets.iter().map(|set| set.name.clone()).collect();
        assert!(
            save_rule(
                &mut model,
                None,
                "本地出站".into(),
                RuleMode::All,
                vec![condition("rule_set", names.clone())],
                RuleAction::Route(Outbound::Direct),
            )
            .is_ok()
        );
        assert_eq!(model.rules.len(), before + 1);
        assert_eq!(
            model.preview(".").unwrap().base["route"]["rules"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["rule_set"],
            json!(names)
        );
    }

    #[test]
    fn matches_any_keyword_or_regex_and_rejects_invalid_regex() {
        let mut model = ProfileState::fixture();
        model.rules.clear();

        for (kind, values) in [
            ("domain_keyword", vec!["missing".into(), "youtube".into()]),
            (
                "domain_regex",
                vec!["^missing$".into(), r"^github\.com$".into()],
            ),
        ] {
            assert!(
                save_rule(
                    &mut model,
                    None,
                    kind.into(),
                    RuleMode::All,
                    vec![condition(kind, values)],
                    RuleAction::Route(Outbound::Block)
                )
                .is_ok()
            );
        }
        let preview = model.preview(".").unwrap();
        let rules = preview.config["route"]["rules"].as_array().unwrap();
        assert!(rules.iter().any(|r| r["domain_keyword"][1] == "youtube"));
        assert!(rules.iter().any(|r| r["domain_regex"].is_array()));
        assert!(
            save_rule(
                &mut model,
                None,
                "无效规则".into(),
                RuleMode::All,
                vec![condition("domain_regex", vec!["[".into()])],
                RuleAction::Route(Outbound::Block),
            )
            .is_err()
        );
        assert_eq!(model.rules.len(), 2);
    }

    #[test]
    fn logical_rules_preserve_the_mode_and_apply_all_or_any_conditions() {
        let mut model = ProfileState::fixture();
        model.rules.clear();
        let rule = json!({
            "type": "logical", "mode": "and", "action": "reject",
            "rules": [{"domain": ["github.com"]}, {"port": [443]}]
        });
        append_rules(&mut model, &json!([rule])).unwrap();
        assert_eq!(
            model.preview(".").unwrap().base["route"]["rules"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .clone(),
            rule
        );
        model.rules[0].mode = RuleMode::Any;

        assert_eq!(
            model.preview(".").unwrap().base["route"]["rules"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .clone()["mode"],
            "or"
        );
    }

    #[test]
    fn invalid_import_does_not_leave_partially_added_rules() {
        let mut model = ProfileState::fixture();
        let before = model.rules.len();
        let input = json!([
            {"domain": ["example.net"], "outbound": "direct"},
            {"port": [65536], "outbound": "direct"}
        ]);

        assert!(append_rules(&mut model, &input).is_err());
        assert_eq!(model.rules.len(), before);
    }
}
