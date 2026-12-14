use super::matched_rule;
use crate::i18n::tr;
use crate::pages::sync_placeholder;
use crate::{
    state::{Connection, bytes, model},
    ui::{
        SHEET_WIDTH, SortDirection, action, cell, column, confirm_action, detail_field, empty,
        header, header_filter, icon_button, icon_tile, page, panel, pill, row, sort_header,
    },
};
use gpui_kit::base::input::InputState;
use gpui_kit::{AppContext as _, Entity, Render, Subscription};
use gpui_kit::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window,
    assets::IconName,
    base::StyledExt,
    component::{
        ActiveTheme, Disableable, Icon, Theme, WindowExt, h_flex, input::Input,
        scroll::ScrollableElement, v_flex,
    },
    div, px,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ConnectionSort {
    Duration,
    Traffic,
    Download,
}

pub struct ConnectionsPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    search: Option<Entity<InputState>>,
    tab: usize,
    connection_sort: Option<(ConnectionSort, SortDirection)>,
    connection_filter: usize,
}

impl ConnectionsPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            search: None,
            tab: 0,
            connection_sort: None,
            connection_filter: 0,
        }
    }

    fn search(
        &mut self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(state) = &self.search {
            sync_placeholder(state, placeholder, window, cx);
            return state.clone();
        }
        let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        self.subscriptions
            .push(cx.observe(&state, |_, _, cx| cx.notify()));
        self.search = Some(state.clone());
        state
    }
}

impl Render for ConnectionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
            self.subscriptions
                .push(cx.observe(&crate::state::runtime(cx), |_, _, cx| cx.notify()));
            self.subscriptions
                .push(cx.observe(&crate::state::connections(cx), |_, _, cx| cx.notify()));
        }
        let search = self.search(tr("connections.search"), window, cx);
        let theme = cx.theme();
        let query = search.read(cx).value().trim().to_lowercase();
        let handle = crate::state::connections(cx);
        let state = handle.read(cx);
        let active = state
            .connection_rows
            .iter()
            .filter(|connection| !connection.rejected)
            .count();
        let mut connections: Vec<_> = state
            .connection_rows
            .iter()
            .filter(|connection| {
                match self.tab {
                    1 if connection.rejected || connection.network != "TCP" => return false,
                    2 if connection.rejected || connection.network != "UDP" => return false,
                    3 if !connection.rejected => return false,
                    _ => {}
                }
                let traffic = &connection.traffic;
                let group = match self.connection_filter {
                    1 => connection.direct,
                    2 => !connection.rejected && !connection.direct,
                    _ => true,
                };
                group
                    && [
                        traffic.host.as_str(),
                        matched_rule(&traffic.rule),
                        &traffic.group,
                        connection.node_label(),
                        connection.process.as_str(),
                        connection.network.as_str(),
                        connection.inbound.as_str(),
                        connection.ip.as_str(),
                    ]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&query))
            })
            .collect();
        let (sort, direction) = self
            .connection_sort
            .unwrap_or((ConnectionSort::Duration, SortDirection::Descending));
        let sort_value = |connection: &Connection| match sort {
            ConnectionSort::Traffic => connection.traffic.upload + connection.traffic.download,
            ConnectionSort::Download => connection.download_rate,
            ConnectionSort::Duration => crate::state::runtime(cx)
                .read(cx)
                .tick
                .saturating_sub(connection.started_tick),
        };
        connections
            .sort_by(|left, right| direction.apply(sort_value(left).cmp(&sort_value(right))));

        let (upload, download) = state
            .connection_rows
            .iter()
            .fold((0, 0), |(up, down), connection| {
                (up + connection.upload_rate, down + connection.download_rate)
            });
        let total = crate::state::runtime(cx).read(cx).totals.upload
            + crate::state::runtime(cx).read(cx).totals.download;
        let owner = cx.weak_entity();
        let tick = crate::state::runtime(cx).read(cx).tick;

        let path_owner = owner.clone();
        let path_filter = header_filter(
            "connection-path-filter",
            tr("connections.path"),
            [
                tr("connections.all_paths"),
                tr("connections.direct"),
                tr("connections.proxy"),
            ],
            self.connection_filter,
            theme,
            move |index, cx| {
                let _ = path_owner.update(cx, |view, cx| {
                    view.connection_filter = index;
                    cx.notify();
                });
            },
        );
        let protocol_owner = owner.clone();
        let protocol_filter = header_filter(
            "connection-protocol-filter",
            tr("common.protocol"),
            [tr("common.all"), "TCP", "UDP", tr("connections.rejected")],
            self.tab,
            theme,
            move |index, cx| {
                let _ = protocol_owner.update(cx, |view, cx| {
                    view.tab = index;
                    view.connection_filter = 0;
                    cx.notify();
                });
            },
        );
        let sort_column = |column: ConnectionSort, label| {
            let owner = owner.clone();
            let direction = self
                .connection_sort
                .filter(|(sort, _)| *sort == column)
                .map(|(_, direction)| direction);
            sort_header(
                ("connection-sort", column as usize),
                label,
                direction,
                theme,
            )
            .on_click(move |_, _, cx| {
                let _ = owner.update(cx, |view, cx| {
                    let current = view
                        .connection_sort
                        .filter(|(sort, _)| *sort == column)
                        .map(|(_, direction)| direction);
                    view.connection_sort = SortDirection::next(current).map(|next| (column, next));
                    cx.notify();
                });
            })
        };

        let toolbar = h_flex()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(510.))
                    .child(Input::new(&search).prefix(Icon::new(IconName::Search))),
            )
            .child(
                action(
                    "disconnect-all",
                    IconName::Ban,
                    tr("connections.close_all"),
                    false,
                    theme,
                )
                .border_color(theme.red.opacity(0.24))
                .bg(theme.red.opacity(0.07))
                .text_color(theme.red)
                .disabled(active == 0)
                .on_click(|_, window, cx| {
                    confirm_action(
                        tr("connections.disconnect_all"),
                        tr("connections.confirm_close"),
                        window,
                        cx,
                        |cx| {
                            crate::backend::close(cx, None);
                            Ok(())
                        },
                    );
                }),
            );

        page()
            .child(
                h_flex().gap_3().items_stretch().children(
                    [
                        (
                            IconName::Layers,
                            tr("connections.active"),
                            rust_i18n::t!("connections.active_count", active = active).into_owned(),
                            theme.primary,
                        ),
                        (
                            IconName::Download,
                            tr("connections.download_rate"),
                            format!("{}/s", bytes(download)),
                            theme.blue,
                        ),
                        (
                            IconName::Upload,
                            tr("connections.upload_rate"),
                            format!("{}/s", bytes(upload)),
                            theme.primary,
                        ),
                        (
                            IconName::ArrowDownUp,
                            tr("connections.cumulative"),
                            bytes(total),
                            theme.primary,
                        ),
                    ]
                    .map(|(icon, title, value, color)| {
                        panel(theme, v_flex().p_0().gap_0()).flex_1().child(
                            h_flex().p_3().gap_3().child(icon_tile(icon, color)).child(
                                v_flex()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(div().text_xl().font_bold().truncate().child(value)),
                            ),
                        )
                    }),
                ),
            )
            .child(
                panel(theme, v_flex().p_2().gap_2())
                    .flex_1()
                    .child(toolbar)
                    .child(
                        header(theme)
                            .pr_5()
                            .child(column(1.85, tr("connections.host")))
                            .child(column(1., tr("connections.matched")))
                            .child(column(1., path_filter))
                            .child(cell(50., protocol_filter))
                            .child(cell(85., tr("connections.upload_rate")))
                            .child(cell(
                                85.,
                                sort_column(
                                    ConnectionSort::Download,
                                    tr("connections.download_rate"),
                                ),
                            ))
                            .child(cell(
                                82.,
                                sort_column(ConnectionSort::Traffic, tr("connections.total")),
                            ))
                            .child(cell(
                                92.,
                                sort_column(ConnectionSort::Duration, tr("connections.duration")),
                            ))
                            .child(cell(28., div())),
                    )
                    .child(
                        v_flex()
                            .id("connection-table")
                            .flex_1()
                            .min_h_0()
                            .pr_2()
                            .overflow_y_scrollbar()
                            .children(
                                connections
                                    .iter()
                                    .map(|connection| connection_row(connection, tick, theme)),
                            )
                            .children(
                                connections
                                    .is_empty()
                                    .then(|| empty(tr("connections.empty"), theme)),
                            ),
                    ),
            )
    }
}

fn connection_row(connection: &Connection, tick: u64, theme: &Theme) -> impl IntoElement {
    let id = connection.id;
    let traffic = &connection.traffic;
    let ip = format!("{}:{}", connection.ip, connection.port);
    let duration = tick.saturating_sub(connection.started_tick);
    let rate = |value| {
        if connection.rejected {
            "—".into()
        } else {
            format!("{}/s", bytes(value))
        }
    };
    let path = if connection.rejected {
        tr("connections.rejected").into()
    } else {
        connection.node_label().to_owned()
    };
    let route_icon = if connection.direct {
        IconName::Route
    } else {
        IconName::Waypoints
    };
    let color = if connection.network == "TCP" {
        theme.blue
    } else {
        theme.primary
    };
    row(theme, ("connection", id), 47.)
        .child(column(
            1.85,
            h_flex()
                .id("host-details")
                .min_w_0()
                .gap_2()
                .cursor_pointer()
                .on_click(move |_, window, cx| details(id, window, cx))
                .child(icon_tile(
                    IconName::Globe,
                    if connection.rejected {
                        theme.red
                    } else {
                        theme.blue
                    },
                ))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(crate::ui::truncated_text(traffic.host.clone()).font_semibold())
                        .child(
                            crate::ui::truncated_text(ip)
                                .text_xs()
                                .text_color(theme.muted_foreground),
                        ),
                ),
        ))
        .child(column(
            1.,
            crate::ui::truncated_text(matched_rule(&traffic.rule).to_owned()).text_sm(),
        ))
        .child(column(
            1.,
            h_flex()
                .min_w_0()
                .gap_1p5()
                .child(
                    Icon::new(route_icon)
                        .size(px(15.))
                        .text_color(theme.muted_foreground),
                )
                .child(crate::ui::truncated_text(path).text_sm()),
        ))
        .child(cell(50., pill(connection.network.clone(), None, color)))
        .child(cell(85., rate(connection.upload_rate)))
        .child(cell(85., rate(connection.download_rate)))
        .child(cell(82., bytes(traffic.upload + traffic.download)))
        .child(cell(
            92.,
            duration_label(duration, connection.rejected, theme),
        ))
        .child(cell(
            28.,
            icon_button(
                "close-connection",
                if connection.rejected {
                    IconName::Trash
                } else {
                    IconName::CircleX
                },
                if connection.rejected {
                    tr("connections.remove")
                } else {
                    tr("connections.disconnect")
                },
                theme.muted_foreground,
            )
            .on_click(move |_, _window, cx| {
                let target = crate::state::connections(cx)
                    .read(cx)
                    .connections_by_id
                    .iter()
                    .find_map(|(uuid, key)| (*key == id).then(|| uuid.clone()));
                if let Some(target) = target {
                    crate::backend::close(cx, Some(target));
                }
            }),
        ))
}

fn duration_label(seconds: u64, rejected: bool, theme: &Theme) -> Div {
    h_flex()
        .gap_1p5()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(
            Icon::new(IconName::Clock)
                .size(px(15.))
                .text_color(theme.muted_foreground),
        )
        .child(if rejected {
            "—".into()
        } else {
            format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        })
}

fn details(id: u64, window: &mut Window, cx: &mut gpui_kit::App) {
    window.open_sheet(cx, move |sheet, _, cx| {
        let sheet = sheet.size(px(SHEET_WIDTH));
        let handle = crate::state::connections(cx);
        let state = handle.read(cx);
        let Some(
            connection @ Connection {
                traffic,
                outbound_chain,
                ip,
                port,
                network,
                inbound,
                process,
                started,
                ..
            },
        ) = state
            .connection_rows
            .iter()
            .find(|connection| connection.id == id)
        else {
            return sheet
                .title(tr("connections.details"))
                .child(tr("connections.ended"));
        };
        let theme = cx.theme();
        let route = if outbound_chain.is_empty() {
            connection.node_label().to_owned()
        } else {
            outbound_chain
                .iter()
                .map(|tag| model(cx).read(cx).tag_name(tag))
                .collect::<Vec<_>>()
                .join(" → ")
        };
        sheet
            .title(div().min_w_0().truncate().child(traffic.host.clone()))
            .child(
                v_flex()
                    .py_2()
                    .gap_3()
                    .child(
                        panel(theme, v_flex().p_3().gap_3())
                            .child(detail_field(
                                tr("connections.target"),
                                div().child(format!("{ip}:{port}")),
                                theme,
                            ))
                            .child(
                                div()
                                    .grid()
                                    .grid_cols(2)
                                    .gap_3()
                                    .child(detail_field(
                                        tr("connections.inbound"),
                                        div().child(format!("{network} / {inbound}")),
                                        theme,
                                    ))
                                    .child(detail_field(
                                        tr("connections.process"),
                                        div().child(process.clone()),
                                        theme,
                                    ))
                                    .child(detail_field(
                                        tr("connections.time"),
                                        div().child(started.clone()),
                                        theme,
                                    )),
                            ),
                    )
                    .child(
                        panel(theme, v_flex().p_3().gap_2())
                            .child(detail_field(
                                tr("connections.rule"),
                                div().child(matched_rule(&traffic.rule).to_owned()),
                                theme,
                            ))
                            .child(detail_field(
                                tr("connections.chain"),
                                div().child(route),
                                theme,
                            )),
                    )
                    .child(
                        panel(theme, v_flex().p_3().gap_0()).child(
                            div()
                                .grid()
                                .grid_cols(2)
                                .gap_3()
                                .child(detail_field(
                                    tr("connections.upload"),
                                    div().font_semibold().child(bytes(traffic.upload)),
                                    theme,
                                ))
                                .child(detail_field(
                                    tr("connections.download"),
                                    div().font_semibold().child(bytes(traffic.download)),
                                    theme,
                                )),
                        ),
                    ),
            )
    });
}
