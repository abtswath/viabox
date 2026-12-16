use crate::i18n::tr;
use gpui_kit::{
    App, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
    assets::IconName,
    base::StyledExt,
    component::{
        ActiveTheme, Icon, Theme,
        empty::{Empty, EmptyHeader, EmptyTitle},
        h_flex,
        menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use regex::Regex;
use std::{collections::HashSet, rc::Rc};
use viabox_core::{Group, GroupIcon, GroupMember, Id, LOCAL_SOURCE_ID, NodeTest};

use super::{
    member_traffic::MemberUsage,
    nodes::{delay_badge, download_speed, run_node_test, test_button},
};
use crate::{
    state::{NodeTestState, Outbound, ProfileState, model, try_change},
    ui::{
        Field, FormError, SortDirection, Value, action, cell, column, confirm_action, edit_dialog,
        header, page, panel, pill, row, sort_delays, sort_header,
    },
};

use super::member_traffic::MemberList;

pub struct StrategiesPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    selected_group: Option<Id>,
    active_latency_node: Option<Id>,
    delay_sort: Option<SortDirection>,
    visit: Option<u64>,
    member_traffic: MemberUsage,
}

impl MemberList for StrategiesPage {
    fn usage(&mut self) -> (&mut Option<u64>, &mut MemberUsage) {
        (&mut self.visit, &mut self.member_traffic)
    }
}

impl Render for StrategiesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.subscriptions
                .push(cx.observe(&crate::state::tests(cx), |_, _, cx| cx.notify()));
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
        }

        let selected_id = {
            let handle = model(cx);
            let state = handle.read(cx);
            self.selected_group
                .filter(|id| state.groups.iter().any(|group| group.id == *id))
                .or_else(|| state.groups.first().map(|group| group.id))
        };
        if selected_id.is_some() {
            self.load_member_traffic(selected_id, cx);
        }
        if let Some(id) = self.new_active_node(
            selected_id,
            model(cx).read(cx),
            crate::state::tests(cx).read(cx),
        ) {
            window.defer(cx, move |window, cx| {
                run_node_test(&[id], NodeTest::Latency, window, cx);
            });
        }
        let handle = model(cx);
        let state = handle.read(cx);
        let theme = cx.theme();
        let selected = state
            .groups
            .iter()
            .find(|group| Some(group.id) == self.selected_group)
            .or_else(|| state.groups.first());
        let owner = cx.weak_entity();
        let add_owner = owner.clone();

        page().child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .gap_3()
                .child(
                    panel(theme, v_flex().p_2().gap_2())
                        .w(px(225.))
                        .flex_shrink_0()
                        .child(
                            div()
                                .px_2()
                                .text_sm()
                                .font_semibold()
                                .child(tr("dashboard.group")),
                        )
                        .child(
                            v_flex()
                                .id("strategy-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .gap_1()
                                .children(state.groups.iter().map(|group| {
                                    let active =
                                        selected.is_some_and(|current| current.id == group.id);
                                    strategy_row(group, state, active, theme, owner.clone())
                                })),
                        )
                        .child(
                            action(
                                "add-strategy-group",
                                IconName::Plus,
                                tr("strategies.new"),
                                true,
                                theme,
                            )
                            .w_full()
                            .on_click(move |_, window, cx| {
                                group_form(None, add_owner.clone(), window, cx);
                            }),
                        ),
                )
                .child(
                    panel(theme, v_flex().p_3().gap_2())
                        .flex_1()
                        .children(selected.map(|group| {
                            group_details(
                                crate::state::tests(cx).read(cx),
                                group,
                                state,
                                theme,
                                self.delay_sort,
                                owner,
                                &self.member_traffic,
                            )
                        }))
                        .children(
                            selected
                                .is_none()
                                .then(|| group_empty(tr("strategies.empty"))),
                        ),
                ),
        )
    }
}

impl StrategiesPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            selected_group: None,
            active_latency_node: None,
            delay_sort: None,
            visit: None,
            member_traffic: Default::default(),
        }
    }

    fn new_active_node(
        &mut self,
        group: Option<Id>,
        state: &ProfileState,
        tests: &NodeTestState,
    ) -> Option<Id> {
        let active = group
            .and_then(|id| state.group_node(id))
            .map(|node| node.id);
        if self.active_latency_node == active {
            return None;
        }
        self.active_latency_node = active;
        active.filter(|id| !tests.testing(NodeTest::Latency, &[*id]))
    }
}

fn group_empty(message: &'static str) -> Empty {
    Empty::new().header(EmptyHeader::new().title(EmptyTitle::new().child(message)))
}

fn group_icons() -> [(GroupIcon, &'static str, IconName); 9] {
    [
        (
            GroupIcon::Auto,
            tr("strategies.auto_icon"),
            IconName::Layers,
        ),
        (GroupIcon::Layers, tr("strategies.layers"), IconName::Layers),
        (GroupIcon::Gauge, tr("strategies.speed"), IconName::Gauge),
        (GroupIcon::Globe, tr("strategies.globe"), IconName::Globe),
        (GroupIcon::Zap, tr("strategies.zap"), IconName::Zap),
        (
            GroupIcon::Monitor,
            tr("strategies.monitor"),
            IconName::Monitor,
        ),
        (GroupIcon::Star, tr("strategies.star"), IconName::Star),
        (GroupIcon::Shield, tr("strategies.shield"), IconName::Shield),
        (
            GroupIcon::Gamepad,
            tr("strategies.game"),
            IconName::Gamepad2,
        ),
    ]
}

fn group_icon(group: &Group) -> IconName {
    if group.icon == GroupIcon::Auto && group.automatic {
        return IconName::Gauge;
    }
    group_icons()
        .iter()
        .find(|(icon, _, _)| *icon == group.icon)
        .map_or(IconName::Layers, |(_, _, icon)| icon.clone())
}

fn strategy_row(
    group: &Group,
    state: &ProfileState,
    active: bool,
    theme: &Theme,
    owner: WeakEntity<StrategiesPage>,
) -> impl IntoElement {
    let id = group.id;
    let menu = group_menu(id, owner.clone());
    let focus = theme.primary.opacity(0.12);
    let hover = theme.primary.opacity(if active { 0.16 } else { 0.07 });
    h_flex()
        .id(("strategy-group", id))
        .tab_index(0)
        .aria_label(group.name.clone())
        .focus_visible(move |style| style.bg(focus))
        .min_w_0()
        .h(px(37.))
        .gap_2()
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .bg(if active {
            theme.primary.opacity(0.10)
        } else {
            theme.transparent
        })
        .hover(move |style| style.bg(hover))
        .child(
            Icon::new(group_icon(group))
                .size(px(16.))
                .text_color(theme.primary),
        )
        .child(column(
            1.,
            crate::ui::truncated_text(group.name.clone()).font_medium(),
        ))
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(group.choices(&state.nodes).len().to_string()),
        )
        .on_click(move |_, _, cx| select_group(&owner, id, cx))
        .context_menu(menu)
}

fn select_group(owner: &WeakEntity<StrategiesPage>, id: Id, cx: &mut App) {
    let _ = owner.update(cx, |view, cx| {
        view.selected_group = Some(id);
        cx.notify();
    });
}

fn test_targets(member: GroupMember, state: &ProfileState) -> Vec<Id> {
    let id = match member {
        GroupMember::Node(id) => return vec![id],
        GroupMember::Group(id) => id,
    };
    let Some(group) = state.groups.iter().find(|group| group.id == id) else {
        return Vec::new();
    };
    state
        .groups
        .iter()
        .filter(|child| child.id == id || group.reaches(child.id, &state.groups))
        .flat_map(|child| child.members(&state.nodes).into_iter().map(|node| node.id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect()
}

fn latency_item(member: GroupMember, cx: &App) -> PopupMenuItem {
    let state = model(cx).read(cx);
    let ids = test_targets(member, state);
    let running = crate::state::tests(cx)
        .read(cx)
        .testing(NodeTest::Latency, &ids);
    PopupMenuItem::new(if running {
        tr("nodes.testing_latency")
    } else {
        tr("nodes.latency_test")
    })
    .icon(IconName::Gauge)
    .disabled(ids.is_empty() || running)
    .on_click(move |_, window, cx| run_node_test(&ids, NodeTest::Latency, window, cx))
}

fn group_menu(
    id: Id,
    owner: WeakEntity<StrategiesPage>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu {
    move |menu, _, cx| {
        let owner = owner.clone();
        menu.item(latency_item(GroupMember::Group(id), cx))
            .separator()
            .item(
                PopupMenuItem::new(tr("strategies.edit"))
                    .icon(IconName::Pencil)
                    .on_click(move |_, window, cx| group_form(Some(id), owner.clone(), window, cx)),
            )
            .separator()
            .item(
                PopupMenuItem::new(tr("strategies.delete"))
                    .icon(IconName::Trash)
                    .danger()
                    .on_click(move |_, window, cx| delete_group(id, window, cx)),
            )
    }
}

fn group_details(
    tests: &NodeTestState,
    group: &Group,
    state: &ProfileState,
    theme: &Theme,
    delay_sort: Option<SortDirection>,
    owner: WeakEntity<StrategiesPage>,
    member_traffic: &MemberUsage,
) -> impl IntoElement {
    let id = group.id;
    let mut members = group.choices(&state.nodes);
    sort_delays(&mut members, delay_sort, |member| {
        state
            .member_node(*member)
            .and_then(|node| tests.delay(node))
    });
    let current = state.active_member(group);
    let test_ids = test_targets(GroupMember::Group(id), state);
    let is_default = state.fallback == Outbound::Group(id);
    let has_members = !members.is_empty();
    let member_column = if members
        .iter()
        .all(|member| matches!(member, GroupMember::Group(_)))
    {
        tr("strategies.current")
    } else {
        tr("strategies.source")
    };
    let menu = group_menu(id, owner.clone());
    let sort_owner = owner.clone();
    let download_ids = test_ids.clone();

    v_flex()
        .flex_1()
        .min_h_0()
        .gap_2()
        .child(
            h_flex()
                .id(("strategy-heading", id))
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_lg()
                        .font_semibold()
                        .child(group.name.clone()),
                )
                .child(pill(
                    if group.automatic {
                        tr("strategies.auto")
                    } else {
                        tr("strategies.manual")
                    },
                    Some(group_icon(group)),
                    theme.primary,
                ))
                .children(is_default.then(|| pill(tr("connections.fallback"), None, theme.primary)))
                .child(div().flex_1())
                .child(test_button(
                    "test-group-download",
                    NodeTest::Download,
                    tr("nodes.download_test"),
                    download_ids,
                    tests,
                    theme,
                ))
                .child(test_button(
                    "test-group",
                    NodeTest::Latency,
                    tr("nodes.latency_test"),
                    test_ids,
                    tests,
                    theme,
                ))
                .context_menu(menu),
        )
        .children(has_members.then(|| {
            header(theme)
                .child(cell(20., div()))
                .child(column(1.65, tr("strategies.member")))
                .child(column(1., member_column))
                .child(cell(142., tr("strategies.today")))
                .child(cell(142., tr("connections.cumulative")))
                .child(cell(86., tr("nodes.download")))
                .child(cell(
                    82.,
                    sort_header(
                        "sort-strategy-delay",
                        tr("nodes.latency"),
                        delay_sort,
                        theme,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = sort_owner.update(cx, |view, cx| {
                            view.delay_sort = SortDirection::next(view.delay_sort);
                            cx.notify();
                        });
                    }),
                ))
        }))
        .children((!has_members).then(|| group_empty(tr("strategies.no_members"))))
        .children(has_members.then(|| {
            v_flex()
                .id("strategy-member-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(members.into_iter().filter_map(|member| {
                    member_row(
                        tests,
                        member,
                        group,
                        current == Some(member),
                        member_traffic,
                        state,
                        theme,
                    )
                }))
        }))
}

fn member_row(
    tests: &NodeTestState,
    member: GroupMember,
    parent: &Group,
    active: bool,
    traffic: &MemberUsage,
    state: &ProfileState,
    theme: &Theme,
) -> Option<impl IntoElement> {
    let group_id = parent.id;
    let automatic = parent.automatic;
    let node = state.member_node(member);
    let (row_id, name, icon, description) = match member {
        GroupMember::Node(id) => {
            let node = node?;
            (
                ("member-node", id),
                node.name.clone(),
                IconName::Waypoints,
                format!("{} · {}", state.source_name(node.source), node.protocol),
            )
        }
        GroupMember::Group(id) => {
            let group = state.groups.iter().find(|group| group.id == id)?;
            let selected = state.active_member(group);
            let label = match selected {
                Some(GroupMember::Group(id)) => state.group_name(Some(id)),
                Some(GroupMember::Node(id)) => state.outbound_name(Outbound::Node(id)),
                None => tr("strategies.direct"),
            };
            (
                ("member-group", id),
                group.name.clone(),
                group_icon(group),
                label.to_owned(),
            )
        }
    };
    let focus = theme.primary.opacity(0.12);
    let highlight = theme.primary.opacity(0.09);
    let name_label = if active {
        rust_i18n::t!("strategies.selected", name = name).into_owned()
    } else {
        name.clone()
    };
    Some(
        row(theme, row_id, 42.)
            .aria_label(name_label)
            .when(active, |row| row.bg(highlight))
            .child(cell(
                20.,
                div().children(active.then(|| {
                    Icon::new(IconName::Check)
                        .size(px(16.))
                        .text_color(theme.primary)
                })),
            ))
            .child(column(
                1.65,
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(icon).size(px(16.)).text_color(theme.primary))
                    .child(crate::ui::truncated_text(name).font_semibold()),
            ))
            .child(column(
                1.,
                crate::ui::truncated_text(description)
                    .text_sm()
                    .text_color(theme.muted_foreground),
            ))
            .children(traffic.cells(member, theme))
            .child(cell(
                86.,
                download_speed(
                    node.and_then(|node| tests.node_download_speeds.get(&node.id).copied()),
                    node.is_some_and(|node| tests.testing(NodeTest::Download, &[node.id])),
                    theme,
                ),
            ))
            .child(cell(
                82.,
                delay_badge(
                    node.and_then(|node| tests.delay(node)),
                    node.is_some_and(|node| tests.testing(NodeTest::Latency, &[node.id])),
                    theme,
                ),
            ))
            .when(!automatic, |row| {
                row.cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |style| style.bg(focus))
                    .on_click(move |event, window, cx| {
                        if event.click_count() == 2 || matches!(event, ClickEvent::Keyboard(_)) {
                            crate::backend::select_member(cx, window, group_id, member);
                        }
                    })
            })
            .context_menu(move |menu, _, cx| menu.item(latency_item(member, cx))),
    )
}

const MEMBER_SOURCE_FIELD: usize = 2;
const REGEX: usize = 0;
const SOURCES: usize = 1;
const NODES: usize = 2;
const GROUPS: usize = 3;

fn member_source(group: &Group) -> usize {
    if !group.groups.is_empty() {
        GROUPS
    } else if group.name_pattern.is_some() || group.exclude_pattern.is_some() {
        REGEX
    } else if group.all_sources || !group.sources.is_empty() {
        SOURCES
    } else {
        NODES
    }
}

fn group_from_fields(
    fields: &[Value],
    sources: &[Id],
    nodes: &[Id],
    groups: &[Id],
) -> Result<Group, FormError> {
    let mut group = Group {
        id: 0,
        name: fields[0].text().into(),
        icon: group_icons()[fields[7].choice()].0,
        automatic: fields[1].choice() == 1,
        name_pattern: None,
        exclude_pattern: None,
        all_sources: false,
        sources: Vec::new(),
        nodes: Vec::new(),
        groups: Vec::new(),
        selected: None,
    };
    match fields[MEMBER_SOURCE_FIELD].choice() {
        REGEX => {
            let compile = |value: &str| (!value.is_empty()).then(|| Regex::new(value)).transpose();
            group.name_pattern = compile(fields[3].text())
                .map_err(|_| FormError::field(3, tr("strategies.regex")))?;
            group.exclude_pattern = compile(fields[8].text())
                .map_err(|_| FormError::field(8, tr("strategies.exclude_invalid")))?;

            if group.name_pattern.is_none() && group.exclude_pattern.is_none() {
                return Err(FormError::field(3, tr("strategies.pattern_required")));
            }

            group.all_sources = true;
        }
        SOURCES => {
            let selected = fields[4].multiple();
            group.all_sources = selected.contains(&0);
            if !group.all_sources {
                group.sources = selected.iter().map(|index| sources[index - 1]).collect();
            }
        }
        NODES => {
            group.nodes = fields[5]
                .multiple()
                .iter()
                .map(|index| nodes[*index])
                .collect()
        }
        GROUPS => {
            group.groups = fields[6]
                .multiple()
                .iter()
                .map(|index| groups[*index])
                .collect()
        }
        _ => unreachable!("unknown group member source"),
    }
    Ok(group)
}

fn group_form(
    id: Option<Id>,
    owner: WeakEntity<StrategiesPage>,
    window: &mut Window,
    cx: &mut App,
) {
    let handle = model(cx);
    let state = handle.read(cx);
    let group = state.groups.iter().find(|group| Some(group.id) == id);
    let source_ids: Vec<_> = state
        .subscriptions
        .iter()
        .map(|source| source.id)
        .chain([LOCAL_SOURCE_ID])
        .collect();
    let node_ids: Vec<_> = state.nodes.iter().map(|node| node.id).collect();
    let groups: Vec<_> = state
        .groups
        .iter()
        .filter(|group| id.is_none_or(|id| group.id != id && !group.reaches(id, &state.groups)))
        .collect();
    let group_ids: Vec<_> = groups.iter().map(|group| group.id).collect();
    let source_preview = source_ids.clone();
    let node_preview = node_ids.clone();
    let group_preview = group_ids.clone();
    let fields =
        vec![
            Field::Text(
                tr("strategies.name"),
                group.map_or(String::new(), |group| group.name.clone()),
            ),
            Field::Choice(
                tr("strategies.mode"),
                vec![
                    tr("strategies.manual").into(),
                    tr("strategies.url_test").into(),
                ],
                usize::from(group.is_some_and(|group| group.automatic)),
            ),
            Field::Choice(
                tr("strategies.sources"),
                [
                    tr("strategies.filter_regex"),
                    tr("strategies.filter_subscription"),
                    tr("strategies.specific"),
                    tr("strategies.reference"),
                ]
                .map(String::from)
                .to_vec(),
                group.map_or(NODES, member_source),
            ),
            Field::Text(
                tr("strategies.pattern"),
                group
                    .and_then(|group| group.name_pattern.as_ref())
                    .map_or_else(String::new, |pattern| pattern.as_str().to_owned()),
            )
            .visible_when(MEMBER_SOURCE_FIELD, REGEX),
            Field::Multiple(
                tr("strategies.node_source"),
                std::iter::once(tr("strategies.all_sources").to_owned())
                    .chain(source_ids.iter().map(|id| {
                        let source = (*id != LOCAL_SOURCE_ID).then_some(*id);
                        state.source_name(source).to_owned()
                    }))
                    .collect(),
                group.map_or_else(Vec::new, |group| {
                    group
                        .all_sources
                        .then_some(0)
                        .into_iter()
                        .chain(source_ids.iter().enumerate().filter_map(|(index, id)| {
                            group.sources.contains(id).then_some(index + 1)
                        }))
                        .collect()
                }),
            )
            .visible_when(MEMBER_SOURCE_FIELD, SOURCES),
            Field::Multiple(
                tr("strategies.specific"),
                state
                    .nodes
                    .iter()
                    .map(|node| format!("{} · {}", node.name, state.source_name(node.source)))
                    .collect(),
                selected_indices(&node_ids, group.map_or(&[], |group| group.nodes.as_slice())),
            )
            .visible_when(MEMBER_SOURCE_FIELD, NODES),
            Field::Multiple(
                tr("strategies.members"),
                groups.iter().map(|group| group.name.clone()).collect(),
                selected_indices(
                    &group_ids,
                    group.map_or(&[], |group| group.groups.as_slice()),
                ),
            )
            .visible_when(MEMBER_SOURCE_FIELD, GROUPS),
            Field::IconChoice(
                tr("strategies.icon"),
                group_icons()
                    .iter()
                    .map(|(_, label, icon)| (*label, icon.clone()))
                    .collect(),
                group
                    .and_then(|group| {
                        group_icons()
                            .iter()
                            .position(|(icon, _, _)| *icon == group.icon)
                    })
                    .unwrap_or_default(),
            ),
            Field::Text(
                tr("strategies.exclude"),
                group
                    .and_then(|group| group.exclude_pattern.as_ref())
                    .map_or_else(String::new, |pattern| pattern.as_str().to_owned()),
            )
            .visible_when(MEMBER_SOURCE_FIELD, REGEX),
        ];
    edit_dialog(
        if id.is_some() {
            tr("strategies.edit")
        } else {
            tr("strategies.create")
        },
        fields,
        Some(Rc::new(move |fields, cx| {
            let handle = model(cx);
            let state = handle.read(cx);
            let group =
                match group_from_fields(fields, &source_preview, &node_preview, &group_preview) {
                    Ok(group) => group,
                    Err(error) => return error.message,
                };
            let count = group.members(&state.nodes).len();
            if fields[MEMBER_SOURCE_FIELD].choice() == GROUPS {
                rust_i18n::t!("strategies.includes", count = group.groups.len()).into_owned()
            } else {
                rust_i18n::t!("strategies.matches", count = count).into_owned()
            }
        })),
        window,
        cx,
        move |fields, cx| {
            let group = group_from_fields(fields, &source_ids, &node_ids, &group_ids)?;
            if !group.all_sources
                && group.sources.is_empty()
                && group.nodes.is_empty()
                && group.groups.is_empty()
            {
                let index = match fields[MEMBER_SOURCE_FIELD].choice() {
                    SOURCES => 4,
                    NODES => 5,
                    GROUPS => 6,
                    _ => unreachable!("regex groups always use all sources"),
                };
                return Err(FormError::field(index, tr("strategies.source_required")));
            }

            let id = try_change(cx, |model| model.save_group(id, group)).map_err(|error| {
                use viabox_core::EditError;
                match error {
                    EditError::Key("session.name_required" | "session.duplicate") => {
                        FormError::field(0, crate::error::edit_message(error))
                    }
                    EditError::Cycle(_) => FormError::field(6, crate::error::edit_message(error)),
                    _ => FormError::submit(crate::error::edit_message(error)),
                }
            })?;
            select_group(&owner, id, cx);
            Ok(())
        },
    );
}

fn selected_indices(options: &[Id], selected: &[Id]) -> Vec<usize> {
    options
        .iter()
        .enumerate()
        .filter_map(|(index, id)| selected.contains(id).then_some(index))
        .collect()
}

fn delete_group(id: Id, window: &mut Window, cx: &mut App) {
    let name = model(cx).read(cx).group_name(Some(id)).to_owned();
    confirm_action(
        tr("strategies.delete"),
        rust_i18n::t!("strategies.confirm_delete", name = name).into_owned(),
        window,
        cx,
        move |cx| try_change(cx, |model| model.delete_group(id)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_latency_follows_nested_selection_without_repeating_on_render() {
        let mut screen = StrategiesPage::new();
        let mut state = ProfileState::fixture();
        let mut tests = NodeTestState::default();
        state.runtime_groups.insert(22, GroupMember::Group(21));
        state.runtime_groups.insert(21, GroupMember::Node(101));
        assert_eq!(screen.new_active_node(Some(22), &state, &tests), Some(101));
        assert_eq!(screen.new_active_node(Some(22), &state, &tests), None);

        state.runtime_groups.insert(21, GroupMember::Node(102));
        assert_eq!(screen.new_active_node(Some(22), &state, &tests), Some(102));
        tests.begin_node_test(NodeTest::Latency, &[103]);
        state.runtime_groups.insert(21, GroupMember::Node(103));
        assert_eq!(screen.new_active_node(Some(22), &state, &tests), None);
        tests.finish_node_test(NodeTest::Latency, &[103]);
        assert_eq!(screen.new_active_node(Some(22), &state, &tests), None);
    }

    #[test]
    fn latency_targets_stay_within_the_clicked_member() {
        let state = ProfileState::fixture();
        let node = state.nodes[0].id;
        assert_eq!(test_targets(GroupMember::Node(node), &state), vec![node]);

        let targets = test_targets(GroupMember::Group(21), &state);
        let group = state.groups.iter().find(|group| group.id == 21).unwrap();
        let expected = group.members(&state.nodes);
        assert!(expected.len() > 1 && expected.len() < state.nodes.len());
        assert_eq!(targets.len(), expected.len());
        assert!(expected.iter().all(|node| targets.contains(&node.id)));

        let parent = test_targets(GroupMember::Group(22), &state);
        assert!(parent.len() > targets.len());
        assert!(targets.iter().all(|id| parent.contains(id)));
    }

    #[test]
    fn group_form_saves_only_the_selected_member_source() {
        let mut fields = vec![
            Value::Text("测试".into()),
            Value::Choice(0),
            Value::Choice(GROUPS),
            Value::Text("香港".into()),
            Value::Multiple(vec![1]),
            Value::Multiple(vec![0]),
            Value::Multiple(vec![0]),
            Value::Choice(3),
            Value::Text("测试排除".into()),
        ];
        let group = group_from_fields(&fields, &[12], &[101], &[21]).unwrap();
        assert_eq!(group.groups, vec![21]);
        assert_eq!(group.icon, GroupIcon::Globe);
        assert!(group.nodes.is_empty() && group.sources.is_empty() && group.name_pattern.is_none());
        assert!(!group.all_sources);

        fields[MEMBER_SOURCE_FIELD] = Value::Choice(REGEX);
        let group = group_from_fields(&fields, &[12], &[101], &[21]).unwrap();
        assert_eq!(group.name_pattern.as_ref().unwrap().as_str(), "香港");
        assert_eq!(group.exclude_pattern.as_ref().unwrap().as_str(), "测试排除");
        assert!(group.all_sources);
        assert!(group.groups.is_empty() && group.nodes.is_empty() && group.sources.is_empty());

        fields[MEMBER_SOURCE_FIELD] = Value::Choice(SOURCES);
        let group = group_from_fields(&fields, &[12], &[101], &[21]).unwrap();
        assert_eq!(group.sources, vec![12]);
        assert!(group.groups.is_empty() && group.nodes.is_empty() && group.name_pattern.is_none());
        assert!(!group.all_sources);

        fields[MEMBER_SOURCE_FIELD] = Value::Choice(NODES);
        let group = group_from_fields(&fields, &[12], &[101], &[21]).unwrap();
        assert_eq!(group.nodes, vec![101]);
        assert!(
            group.groups.is_empty() && group.sources.is_empty() && group.name_pattern.is_none()
        );
        assert!(!group.all_sources);

        fields[MEMBER_SOURCE_FIELD] = Value::Choice(REGEX);
        fields[3] = Value::Text("[".into());
        let error = group_from_fields(&fields, &[12], &[101], &[21])
            .err()
            .expect("invalid pattern");
        assert_eq!(error.field, Some(3));

        fields[3] = Value::Text(String::new());
        fields[8] = Value::Text("[".into());
        let error = group_from_fields(&fields, &[12], &[101], &[21])
            .err()
            .expect("invalid exclusion");
        assert_eq!(error.field, Some(8));
    }
}
