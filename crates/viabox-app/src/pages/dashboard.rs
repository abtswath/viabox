use crate::i18n::tr;
use crate::notifications::{Failure, NOTIFICATIONS, Validation};
use std::{cmp::Reverse, net::Ipv4Addr};

use super::{matched_rule, navigate};
use crate::{
    backend,
    preferences::CONFIG_VERSION,
    router::Router,
    state::{
        Connection, EngineStatus, Outbound, OutboundMode, ProfileState, bytes, model, try_change,
    },
    ui::{Field, action, cell, column, edit_dialog, empty, gradient, icon_tile, page, panel, row},
};
use gpui_kit::{
    Anchor, AnyWindowHandle, App, Context, Div, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    assets::IconName,
    base::{Disableable, StyledExt},
    component::{
        ActiveTheme, Icon, Selectable, Sizable, Theme,
        button::{Button, ButtonVariants},
        chart::AreaChart,
        group_box::GroupBox,
        h_flex,
        menu::{DropdownMenu, PopupMenuItem},
        spinner::Spinner,
        switch::Switch,
        tooltip::Tooltip,
        v_flex,
    },
    div, px,
};

const MAIN_COLUMN_GROW: f32 = 1.45;

#[derive(Clone, PartialEq, Eq)]
struct IpLookupKey {
    epoch: String,
    url: &'static str,
    mode: OutboundMode,
    outbound: Outbound,
    node: Option<viabox_core::Id>,
}

impl IpLookupKey {
    fn for_model(model: &ProfileState) -> Option<Self> {
        let epoch = model.engine_epoch.clone()?;
        let url = viabox_core::public_ip_url(&model.settings.public_ip_url);
        let outbound = if model.mode == OutboundMode::Rule {
            let endpoint = url::Url::parse(url).ok()?;
            let host = endpoint.host_str()?;
            model.rules.iter().find(|rule| {
                rule.enabled && rule.dns_server.is_none()
                    && matches!(rule.conditions.as_slice(), [condition] if condition.kind == "domain"
                    && condition.patterns.iter().any(|value| value.eq_ignore_ascii_case(host)))
            }).map(|rule| rule.target).unwrap_or_else(|| model.effective_fallback())
        } else {
            model.effective_fallback()
        };
        Some(Self {
            epoch,
            url,
            mode: model.mode,
            outbound,
            node: outbound_node(model, outbound).map(|node| node.id),
        })
    }
}

#[derive(Default)]
pub(super) struct IpLookup {
    key: Option<IpLookupKey>,
    request: u64,
    result: Option<backend::Result<viabox_core::PublicIp>>,
}

impl IpLookup {
    fn refresh(
        &mut self,
        key: Option<IpLookupKey>,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<DashboardPage>,
    ) {
        self.request += 1;
        let request = self.request;
        self.key = key;
        self.result = None;
        let Some(url) = self.key.as_ref().map(|key| key.url) else {
            return;
        };
        let pending = backend::public_ip(cx, url);
        cx.spawn(async move |this, cx| {
            let result = match pending.await {
                Ok(task) => task
                    .await
                    .map_err(backend::error)
                    .and_then(|result| result.map_err(backend::error)),
                Err(error) => Err(error),
            };
            let error = result.as_ref().err().cloned();
            let current = this
                .update(cx, |view, cx| {
                    if view.ip_lookup.request != request {
                        return false;
                    }
                    view.ip_lookup.result = Some(result);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if current && let (Some(window), Some(error)) = (window, error) {
                cx.update(|cx| {
                    NOTIFICATIONS.notify(Failure {
                        cx,
                        window: Some(window),
                        error,
                    })
                });
            }
        })
        .detach();
    }

    fn address(&self) -> String {
        match &self.result {
            Some(Ok(result)) => result.address.to_string(),
            Some(Err(_)) => tr("dashboard.failed").into(),
            None if self.key.is_some() => tr("dashboard.loading").into(),
            _ => "—".into(),
        }
    }

    fn location(&self) -> String {
        let Some(Ok(result)) = &self.result else {
            return "—".into();
        };
        let mut parts = Vec::new();
        for part in [&result.country, &result.region, &result.city]
            .into_iter()
            .flatten()
        {
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
        if parts.is_empty() {
            "—".into()
        } else {
            parts
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" · ")
        }
    }
}

pub struct DashboardPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    visit: Option<u64>,
    ip_lookup: IpLookup,
    lan_address: Option<std::net::Ipv4Addr>,
}

impl DashboardPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            visit: None,
            ip_lookup: IpLookup::default(),
            lan_address: None,
        }
    }
}

impl Render for DashboardPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.subscriptions
                .push(cx.observe(&crate::state::tests(cx), |_, _, cx| cx.notify()));
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
            self.subscriptions
                .push(cx.observe(&crate::state::runtime(cx), |_, _, cx| cx.notify()));
            self.subscriptions
                .push(cx.observe(&crate::state::connections(cx), |_, _, cx| cx.notify()));
        }

        let visit = cx.global::<Router>().state().read(cx).visit();
        if self.visit != Some(visit) {
            self.visit = Some(visit);
            refresh_lan_address(cx);
        }
        let session = model(cx);
        let lookup = IpLookupKey::for_model(session.read(cx));
        if self.ip_lookup.key != lookup {
            self.ip_lookup.refresh(lookup.clone(), None, cx);
        }
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let state = session.read(cx);
        let metrics = crate::state::runtime(cx).read(cx);
        let mut connections: Vec<_> = crate::state::connections(cx)
            .read(cx)
            .connection_rows
            .iter()
            .filter(|connection| !connection.rejected)
            .collect();
        connections.sort_by_key(|connection| Reverse((connection.started_tick, connection.id)));
        let chart_height = (f32::from(window.viewport_size().height) * 0.26).clamp(160., 225.);

        page()
            .gap(px(14.))
            .child(controls(state, crate::state::tests(cx).read(cx), theme))
            .child(
                h_flex()
                    .h(px(79.))
                    .flex_shrink_0()
                    .gap_3()
                    .items_stretch()
                    .child(metric(
                        IconName::Download,
                        tr("connections.download"),
                        bytes(metrics.totals.download),
                        theme.blue,
                        theme,
                    ))
                    .child(metric(
                        IconName::Upload,
                        tr("connections.upload"),
                        bytes(metrics.totals.upload),
                        theme.primary,
                        theme,
                    ))
                    .child(metric(
                        IconName::Waypoints,
                        tr("connections.active"),
                        connections.len().to_string(),
                        theme.blue,
                        theme,
                    )),
            )
            .child(
                h_flex()
                    .h(px(chart_height))
                    .flex_shrink_0()
                    .gap_3()
                    .items_stretch()
                    .child(
                        traffic_chart(metrics, theme)
                            .min_w_0()
                            .flex_basis(px(0.))
                            .flex_grow(MAIN_COLUMN_GROW),
                    )
                    .child(outbound_modes(state, theme).min_w_0().flex_1()),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .items_stretch()
                    .child(
                        recent_connections(&connections, metrics.tick, theme)
                            .min_w_0()
                            .flex_basis(px(0.))
                            .flex_grow(MAIN_COLUMN_GROW),
                    )
                    .child(
                        core_info(
                            metrics.core_usage,
                            state,
                            theme,
                            &self.ip_lookup,
                            lookup,
                            self.lan_address,
                            owner,
                        )
                        .min_w_0()
                        .flex_1(),
                    ),
            )
    }
}

fn refresh_lan_address(cx: &mut Context<DashboardPage>) {
    let query = cx
        .background_executor()
        .spawn(async { crate::lan::address() });
    cx.spawn(async move |this, cx| {
        let address = query.await;
        let _ = this.update(cx, |view, cx| {
            view.lan_address = address;
            cx.notify();
        });
    })
    .detach();
}

fn controls(state: &ProfileState, tests: &crate::state::NodeTestState, theme: &Theme) -> Div {
    let (status, status_color) = match state.engine_status {
        EngineStatus::Starting => (tr("dashboard.starting"), theme.yellow),
        EngineStatus::Running => (tr("dashboard.running"), theme.green),
        EngineStatus::Stopped => (tr("dashboard.stopped"), theme.muted_foreground),
        EngineStatus::Failed(_) => (tr("dashboard.error"), theme.red),
    };
    let selected = state.outbound_name(state.fallback).to_owned();
    let delay = if state.fallback == state.effective_fallback() {
        active_node(state).and_then(|node| tests.delay(node))
    } else {
        None
    };
    let delay_color = match delay {
        Some(0..=99) => theme.green,
        Some(100..=199) => theme.yellow,
        Some(_) => theme.red,
        None => theme.muted_foreground,
    };
    let toolbar_item = || {
        h_flex()
            .h(px(38.))
            .gap_2()
            .px_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.group_box.opacity(0.7))
    };
    let engine_status = toolbar_item()
        .id("engine-status")
        .child(
            Icon::new(IconName::Activity)
                .size(px(19.))
                .text_color(theme.primary),
        )
        .child(dot(status_color))
        .child(div().font_semibold().child(status));
    let engine_status = if let EngineStatus::Failed(reason) = &state.engine_status {
        let reason = reason.to_string();
        engine_status.tooltip(move |window, cx| {
            Tooltip::new(reason.clone())
                .max_w(px(480.))
                .whitespace_normal()
                .build(window, cx)
        })
    } else {
        engine_status
    };

    h_flex()
        .gap_3()
        .flex_shrink_0()
        .child(engine_status)
        .child(
            action(
                "restart-engine",
                IconName::RefreshCw,
                tr("dashboard.restart"),
                false,
                theme,
            )
            .tooltip(tr("dashboard.restart_note"))
            .disabled(
                state.applying_changes
                    || state.tun_changing
                    || matches!(state.engine_status, EngineStatus::Starting),
            )
            .on_click(|_, window, cx| {
                backend::restart(cx, Some(window.window_handle()));
            }),
        )
        .child(div().h(px(22.)).w(px(1.)).bg(theme.border))
        .child(
            h_flex()
                .gap_1()
                .child(
                    Switch::new("dashboard-tun")
                        .label("TUN")
                        .checked(state.settings.tun_enabled)
                        .disabled(
                            state.tun_changing
                                || state.applying_changes
                                || matches!(state.engine_status, EngineStatus::Starting),
                        )
                        .on_change(|enabled, window, cx| backend::tun(cx, window, *enabled)),
                )
                .child(
                    div().w(px(16.)).children(
                        state
                            .tun_changing
                            .then(|| Spinner::new().with_size(px(14.)).color(theme.primary)),
                    ),
                ),
        )
        .child(
            Switch::new("dashboard-proxy")
                .label(tr("dashboard.system_proxy"))
                .checked(state.proxy)
                .on_change(|enabled, window, cx| {
                    let enabled = *enabled;
                    backend::proxy(cx, window.window_handle(), enabled);
                }),
        )
        .child(div().flex_1())
        .child(if state.mode == OutboundMode::Direct {
            toolbar_item()
                .child(div().font_semibold().child("DIRECT"))
                .into_any_element()
        } else {
            Button::new("dashboard-default-outbound")
                .ghost()
                .h(px(38.))
                .min_w_0()
                .max_w(px(280.))
                .px_0()
                .child(
                    toolbar_item()
                        .child(crate::ui::truncated_text(selected).font_semibold())
                        .children(delay.map(|value| {
                            div()
                                .flex_shrink_0()
                                .font_medium()
                                .text_color(delay_color)
                                .child(format!("{value} ms"))
                        }))
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground),
                        ),
                )
                .dropdown_menu_with_anchor(Anchor::TopRight, |menu, _, cx| {
                    let state = model(cx).read(cx);
                    let targets = std::iter::once(Outbound::Direct)
                        .chain(state.groups.iter().map(|group| Outbound::Group(group.id)));
                    targets.fold(menu, |menu, target| {
                        menu.item(
                            PopupMenuItem::new(state.outbound_name(target).to_owned())
                                .checked(target == state.fallback)
                                .on_click(move |_, window, cx| {
                                    let result = try_change(cx, |model| model.set_fallback(target));
                                    if let Err(error) = result {
                                        NOTIFICATIONS.notify(Validation {
                                            cx,
                                            window: window.window_handle(),
                                            text: error,
                                        });
                                    }
                                }),
                        )
                    })
                })
                .into_any_element()
        })
}

fn active_node(state: &ProfileState) -> Option<&viabox_core::Node> {
    if !state.is_running() || state.mode == OutboundMode::Direct {
        return None;
    }

    outbound_node(state, state.effective_fallback())
}

fn outbound_node(state: &ProfileState, outbound: Outbound) -> Option<&viabox_core::Node> {
    match outbound {
        Outbound::Group(id) => state.group_node(id),
        Outbound::Node(id) => state.nodes.iter().find(|node| node.id == id),
        Outbound::Direct | Outbound::Block => None,
    }
}

fn metric(
    icon: IconName,
    title: &'static str,
    value: String,
    color: Hsla,
    theme: &Theme,
) -> GroupBox {
    panel(theme, v_flex().justify_center().p_0().px_3().gap_0())
        .flex_1()
        .child(
            h_flex().gap_3().child(icon_tile(icon, color)).child(
                v_flex()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(title),
                    )
                    .child(div().text_xl().font_bold().child(value)),
            ),
        )
}

fn traffic_chart(state: &crate::state::RuntimeState, theme: &Theme) -> GroupBox {
    let latest = state.samples.back();
    let download = latest.map_or(0, |sample| sample.download);
    let upload = latest.map_or(0, |sample| sample.upload);
    let peak = state
        .samples
        .iter()
        .map(|sample| sample.upload.max(sample.download))
        .max()
        .unwrap_or(0)
        .max(1024);
    let tick = state.tick;
    let down_color = theme.chart_1;
    let up_color = theme.chart_2;

    panel(theme, v_flex().p_3().gap_2())
        .child(heading(IconName::ArrowDownUp, tr("dashboard.live"), theme))
        .child(
            h_flex()
                .gap_5()
                .child(rate(
                    tr("connections.download"),
                    download,
                    down_color,
                    theme,
                ))
                .child(rate(tr("connections.upload"), upload, up_color, theme)),
        )
        .child(
            div().flex_1().min_h_0().child(
                AreaChart::new(state.samples.iter().copied())
                    .id("dashboard-speed-chart")
                    .appear(false)
                    .x(|sample| sample.second.to_string())
                    .y(|sample| sample.download as f64)
                    .stroke(down_color)
                    .fill(chart_fill(down_color))
                    .name(tr("connections.download"))
                    .y(|sample| sample.upload as f64)
                    .stroke(up_color)
                    .fill(chart_fill(up_color))
                    .name(tr("connections.upload"))
                    .natural()
                    .y_domain(0., peak as f64 * 1.12)
                    .x_axis(false)
                    .y_axis(false)
                    .tooltip_title(move |sample| {
                        let ago = tick.saturating_sub(sample.second);
                        if ago == 0 {
                            tr("dashboard.now").into()
                        } else {
                            rust_i18n::t!("dashboard.seconds_ago", ago = ago)
                                .into_owned()
                                .into()
                        }
                    })
                    .tooltip_value(|_, _, value| format!("{}/s", bytes(value as u64)).into()),
            ),
        )
}

fn outbound_modes(state: &ProfileState, theme: &Theme) -> GroupBox {
    let modes = [
        (
            OutboundMode::Rule,
            IconName::Waypoints,
            tr("dashboard.rule"),
        ),
        (OutboundMode::Direct, IconName::Link, tr("dashboard.direct")),
        (
            OutboundMode::Global,
            IconName::Globe,
            tr("dashboard.global"),
        ),
    ];

    panel(theme, v_flex().p_3().gap_0())
        .child(heading(IconName::Layers, tr("dashboard.mode"), theme))
        .child(
            v_flex().flex_1().min_h_0().justify_center().child(
                h_flex()
                    .gap_1()
                    .items_stretch()
                    .p_1()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.48))
                    .children(
                        modes
                            .into_iter()
                            .enumerate()
                            .map(|(index, (mode, icon, label))| {
                                let active = mode == state.mode;
                                let color = if active {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                };
                                Button::new(("dashboard-mode", index))
                                    .ghost()
                                    .selected(active)
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(67.))
                                    .rounded(px(9.))
                                    .bg(if active {
                                        theme.primary.opacity(0.13)
                                    } else {
                                        theme.group_box.opacity(0.)
                                    })
                                    .accessibility_label(label)
                                    .child(
                                        v_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(Icon::new(icon).size(px(22.)).text_color(color))
                                            .child(
                                                div()
                                                    .font_semibold()
                                                    .text_color(color)
                                                    .child(label),
                                            ),
                                    )
                                    .on_click(move |_, window, cx| {
                                        set_outbound_mode(mode, window, cx);
                                    })
                            }),
                    ),
            ),
        )
}

pub(crate) fn set_outbound_mode(mode: OutboundMode, window: &mut Window, cx: &mut App) {
    let state = model(cx).read(cx);
    let choose_group =
        mode == OutboundMode::Global && !matches!(state.fallback, Outbound::Group(_));
    if state.mode == mode && !choose_group {
        return;
    }
    if !choose_group {
        let group = match state.fallback {
            Outbound::Group(group) if mode == OutboundMode::Global => Some(group),
            _ => None,
        };
        backend::mode(cx, Some(window.window_handle()), mode, group);
        return;
    }

    let group_ids: Vec<_> = state.groups.iter().map(|group| group.id).collect();
    if group_ids.is_empty() {
        NOTIFICATIONS.notify(Validation {
            cx,
            window: window.window_handle(),
            text: tr("dashboard.create_first").into(),
        });
        return;
    }
    let group_names = state
        .groups
        .iter()
        .map(|group| group.name.clone())
        .collect();
    let selected = group_ids
        .iter()
        .position(|id| state.effective_fallback() == Outbound::Group(*id))
        .unwrap_or_default();
    edit_dialog(
        tr("dashboard.global"),
        vec![Field::Choice(tr("dashboard.group"), group_names, selected)],
        None,
        window,
        cx,
        move |fields, cx| {
            backend::mode(
                cx,
                cx.active_window(),
                OutboundMode::Global,
                Some(group_ids[fields[0].choice()]),
            );
            Ok(())
        },
    );
}

fn recent_connections(connections: &[&Connection], tick: u64, theme: &Theme) -> GroupBox {
    panel(theme, v_flex().p_3().gap_0())
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(heading(IconName::Clock, tr("dashboard.recent"), theme))
                .child(
                    Button::new("dashboard-see-connections")
                        .ghost()
                        .text_color(theme.primary)
                        .child(tr("dashboard.view_all"))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(15.))
                                .text_color(theme.primary),
                        )
                        .on_click(|_, _, cx| navigate("/connections", cx)),
                ),
        )
        .child(
            h_flex()
                .h(px(30.))
                .flex_shrink_0()
                .gap_2()
                .px_3()
                .border_b_1()
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(column(1.8, tr("connections.host")))
                .child(column(1., tr("layout.routing")))
                .child(column(1.12, tr("dashboard.outbound")))
                .child(column(
                    0.93,
                    div().text_right().child(tr("dashboard.speed")),
                ))
                .child(cell(
                    56.,
                    div().text_right().child(tr("dashboard.duration")),
                )),
        )
        .child(
            v_flex()
                .id("dashboard-recent-connections")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(connections.iter().take(5).map(|connection| {
                    let traffic = &connection.traffic;
                    let direct = connection.direct;
                    let dot_color = if direct {
                        theme.muted_foreground.opacity(0.58)
                    } else if connection.network == "UDP" {
                        theme.cyan
                    } else {
                        theme.primary
                    };
                    let rate = connection.upload_rate + connection.download_rate;
                    let elapsed = tick.saturating_sub(connection.started_tick);
                    row(theme, ("dashboard-connection", connection.id), 34.)
                        .text_sm()
                        .child(column(
                            1.8,
                            h_flex().gap_2().child(dot(dot_color)).child(
                                crate::ui::truncated_text(traffic.host.clone()).font_semibold(),
                            ),
                        ))
                        .child(column(
                            1.,
                            crate::ui::truncated_text(matched_rule(&traffic.rule).to_owned())
                                .text_color(theme.muted_foreground),
                        ))
                        .child(column(
                            1.12,
                            crate::ui::truncated_text(connection.node_label().to_owned())
                                .text_color(if direct {
                                    theme.muted_foreground
                                } else {
                                    theme.primary
                                }),
                        ))
                        .child(column(
                            0.93,
                            div()
                                .text_right()
                                .text_color(if rate == 0 {
                                    theme.muted_foreground
                                } else {
                                    theme.green
                                })
                                .child(format!("{}/s", bytes(rate))),
                        ))
                        .child(cell(
                            56.,
                            div()
                                .text_right()
                                .text_color(theme.muted_foreground)
                                .child(connection_duration(elapsed)),
                        ))
                }))
                .children(
                    connections
                        .is_empty()
                        .then(|| empty(tr("dashboard.empty"), theme)),
                ),
        )
}

fn core_info(
    memory: u64,
    state: &ProfileState,
    theme: &Theme,
    ip: &IpLookup,
    lookup: Option<IpLookupKey>,
    lan_address: Option<Ipv4Addr>,
    owner: gpui_kit::WeakEntity<DashboardPage>,
) -> GroupBox {
    let groups = state
        .groups
        .iter()
        .filter(|group| group.current(&state.nodes, &state.groups).is_some())
        .count();
    let uptime = state
        .is_running()
        .then_some(memory)
        .map_or_else(|| "—".into(), bytes);
    let items = [
        (
            IconName::Box,
            tr("dashboard.version"),
            format!("sing-box {CONFIG_VERSION}"),
        ),
        (IconName::Cpu, tr("dashboard.usage"), uptime),
        (IconName::Globe, tr("dashboard.public_ip"), ip.address()),
        (IconName::MapPin, tr("dashboard.location"), ip.location()),
        (
            IconName::BookText,
            tr("layout.routing"),
            rust_i18n::t!("dashboard.rules", count = state.rules.len()).into_owned(),
        ),
        (
            IconName::Layers,
            tr("layout.subscriptions"),
            rust_i18n::t!("dashboard.count", count = state.subscriptions.len()).into_owned(),
        ),
        (
            IconName::Users,
            tr("dashboard.active_groups"),
            rust_i18n::t!(
                "dashboard.count",
                count = if state.is_running() { groups } else { 0 }
            )
            .into_owned(),
        ),
        (
            IconName::Network,
            tr("dashboard.lan_ip"),
            lan_address.map_or_else(|| "—".into(), |address| address.to_string()),
        ),
    ];

    panel(theme, v_flex().p_3().gap_2())
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(heading(IconName::Info, tr("dashboard.info"), theme))
                .child({
                    Button::new("refresh-public-ip")
                        .ghost()
                        .child(tr("dashboard.refresh"))
                        .disabled(lookup.is_some() && ip.key.is_some() && ip.result.is_none())
                        .on_click(move |_, window, cx| {
                            let key = IpLookupKey::for_model(model(cx).read(cx));
                            let _ = owner.update(cx, |view, cx| {
                                refresh_lan_address(cx);
                                view.ip_lookup
                                    .refresh(key, Some(window.window_handle()), cx);
                                cx.notify();
                            });
                        })
                }),
        )
        .child(
            div()
                .grid()
                .grid_cols(2)
                .grid_rows(4)
                .flex_1()
                .min_h_0()
                .gap_1p5()
                .children(
                    items
                        .into_iter()
                        .enumerate()
                        .map(|(index, (icon, label, value))| {
                            let color = if matches!(index, 0 | 4 | 5) {
                                theme.blue
                            } else {
                                theme.primary
                            };
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .px_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.group_box.opacity(0.48))
                                .child(icon_tile(icon, color).size(px(29.)))
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(label),
                                        )
                                        .child(crate::ui::truncated_text(value).font_semibold()),
                                )
                        }),
                ),
        )
}

fn heading(icon: IconName, title: &'static str, theme: &Theme) -> Div {
    h_flex()
        .gap_2p5()
        .flex_shrink_0()
        .child(icon_tile(icon, theme.primary))
        .child(div().text_lg().font_semibold().child(title))
}

fn dot(color: Hsla) -> Div {
    div().size(px(8.)).flex_shrink_0().rounded_full().bg(color)
}

fn chart_fill(color: Hsla) -> gpui_kit::Background {
    gradient(color.opacity(0.34), color.opacity(0.015), 180.)
}

fn rate(label: &'static str, value: u64, color: Hsla, theme: &Theme) -> Div {
    h_flex()
        .gap_2()
        .child(dot(color))
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_lg()
                .font_bold()
                .child(format!("{}/s", bytes(value))),
        )
}

fn connection_duration(seconds: u64) -> SharedString {
    if seconds >= 3600 {
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
        .into()
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viabox_core::{PUBLIC_IP_URLS, Profile};

    #[test]
    fn changing_the_ip_provider_updates_the_saved_url_and_lookup_key() {
        let mut profile = Profile::default();
        profile.settings.public_ip_url.clear();
        let mut model = ProfileState::new(profile.into(), Default::default());
        model.engine_epoch = Some("test".into());
        let initial = IpLookupKey::for_model(&model).unwrap();
        assert_eq!(initial.url, PUBLIC_IP_URLS[0]);
        model.settings.public_ip_url = PUBLIC_IP_URLS[3].into();
        let saved = model.profile.clone();
        assert_eq!(saved.settings.public_ip_url, PUBLIC_IP_URLS[3]);
        model.accept(saved, 0);
        let updated = IpLookupKey::for_model(&model).unwrap();
        assert!(initial != updated);
        assert_eq!(updated.url, PUBLIC_IP_URLS[3]);
    }
}
