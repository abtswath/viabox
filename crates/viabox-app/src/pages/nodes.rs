use crate::notifications::{Failure, NOTIFICATIONS, Validation};
use std::collections::HashSet;

use crate::{
    i18n::tr,
    pages::{navigate, sync_placeholder},
    router::Router,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window,
    assets::IconName,
    base::{Disableable, StyledExt, input::InputState},
    component::{
        ActiveTheme, Icon, Sizable, Theme,
        checkbox::Checkbox,
        h_flex,
        input::Input,
        menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use viabox_core::{
    GroupMember, Id, LOCAL_SOURCE_ID, Node, NodeReality, NodeTest, NodeTls, NodeTransport,
};

use super::member_traffic::MemberUsage;
use crate::{
    state::{NodeTestState, bytes, change, model, try_change},
    ui::{
        DragPreview, Field, FormError, SortDirection, Value, action, cell, column, confirm_action,
        edit_dialog, empty, header, page, pill, row, sort_delays, sort_header,
    },
};

struct NodeDrag(Id, String);

const DELAY_WIDTH: f32 = 78.;
const TLS_MODE: usize = 6;
const TRANSPORT_MODE: usize = 12;
const TLS: usize = 1;
const REALITY: usize = 2;
const WEBSOCKET: usize = 1;
const GRPC: usize = 2;

use super::member_traffic::MemberList;

pub struct NodesPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    search: Option<Entity<InputState>>,
    delay_sort: Option<SortDirection>,
    checked_nodes: HashSet<Id>,
    visit: Option<u64>,
    member_traffic: MemberUsage,
}

impl NodesPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            search: None,
            delay_sort: None,
            checked_nodes: HashSet::new(),
            visit: None,
            member_traffic: Default::default(),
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

impl MemberList for NodesPage {
    fn usage(&mut self) -> (&mut Option<u64>, &mut MemberUsage) {
        (&mut self.visit, &mut self.member_traffic)
    }
}

impl Render for NodesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let route = cx.global::<Router>().state().read(cx);
        let Some(source) = route.param("id").and_then(|id| id.parse::<Id>().ok()) else {
            navigate("/subscriptions", cx);
            return page();
        };

        if self.visit != Some(route.visit()) {
            self.checked_nodes.clear();
            self.delay_sort = None;
            if let Some(search) = &self.search {
                search.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }

        if !self.mounted {
            self.subscriptions
                .push(cx.observe(&crate::state::tests(cx), |_, _, cx| cx.notify()));
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
        }
        self.load_member_traffic(None, cx);
        let search = self.search(tr("nodes.search"), window, cx);
        let query = search.read(cx).value().trim().to_lowercase();
        let state = model(cx).read(cx);
        let tests = crate::state::tests(cx).read(cx);
        let theme = cx.theme();
        let local = source == LOCAL_SOURCE_ID;
        let name = if local {
            tr("nodes.local")
        } else {
            state
                .subscriptions
                .iter()
                .find(|item| item.id == source)
                .map_or(tr("backend.deleted"), |item| item.name.as_str())
        };
        let mut nodes: Vec<_> = state
            .nodes
            .iter()
            .filter(|node| {
                node.source.unwrap_or(LOCAL_SOURCE_ID) == source
                    && [
                        node.name.as_str(),
                        node.protocol.as_str(),
                        node.server.as_str(),
                    ]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&query))
            })
            .collect();
        let delay_sort = self.delay_sort;
        sort_delays(&mut nodes, delay_sort, |node| tests.delay(node));

        let visible_ids: Vec<_> = nodes.iter().map(|node| node.id).collect();
        let selected_ids: Vec<_> = visible_ids
            .iter()
            .copied()
            .filter(|id| self.checked_nodes.contains(id))
            .collect();
        let checked_all = !visible_ids.is_empty() && visible_ids.len() == selected_ids.len();
        let test_label = if selected_ids.is_empty() {
            tr("nodes.latency_test")
        } else {
            tr("nodes.batch_test")
        };
        let test_ids = if selected_ids.is_empty() {
            visible_ids.clone()
        } else {
            selected_ids
        };
        let download_ids = test_ids.clone();
        let owner = cx.weak_entity();
        let sort_owner = owner.clone();
        let selection_owner = owner.clone();
        let sorted = delay_sort.is_some();

        page()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        action(
                            "back-to-subscriptions",
                            IconName::ArrowLeft,
                            tr("layout.subscriptions"),
                            false,
                            theme,
                        )
                        .on_click(|_, _, cx| navigate("/subscriptions", cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_lg()
                            .font_semibold()
                            .child(name.to_owned()),
                    )
                    .children(local.then(|| {
                        action(
                            "add-local-node",
                            IconName::Plus,
                            tr("nodes.add"),
                            true,
                            theme,
                        )
                        .on_click(|_, window, cx| node_form(None, window, cx))
                    })),
            )
            .child(
                crate::ui::panel(theme, v_flex().p_2().gap_2())
                    .flex_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .px_1()
                            .child(div().w(px(250.)).child(Input::new(&search).small()))
                            .child(div().flex_1())
                            .child(test_button(
                                "test-source-download",
                                NodeTest::Download,
                                tr("nodes.download_test"),
                                download_ids,
                                tests,
                                theme,
                            ))
                            .child(test_button(
                                "test-source-nodes",
                                NodeTest::Latency,
                                test_label,
                                test_ids,
                                tests,
                                theme,
                            )),
                    )
                    .child(
                        header(theme)
                            .child(cell(
                                24.,
                                Checkbox::new("check-source-nodes")
                                    .checked(checked_all)
                                    .accessibility_label(tr("nodes.select_all"))
                                    .on_change(move |checked, _, cx| {
                                        let _ = selection_owner.update(cx, |view, cx| {
                                            for id in &visible_ids {
                                                if *checked {
                                                    view.checked_nodes.insert(*id);
                                                } else {
                                                    view.checked_nodes.remove(id);
                                                }
                                            }
                                            cx.notify();
                                        });
                                    }),
                            ))
                            .child(cell(17., div()))
                            .child(column(1.65, tr("nodes.name")))
                            .child(column(1., tr("common.protocol")))
                            .child(cell(142., tr("strategies.today")))
                            .child(cell(142., tr("connections.cumulative")))
                            .child(cell(
                                DELAY_WIDTH,
                                sort_header(
                                    "sort-node-delay",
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
                            .child(cell(99., tr("nodes.last_test")))
                            .child(cell(92., tr("nodes.download"))),
                    )
                    .child(
                        v_flex()
                            .id("subscription-node-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(nodes.is_empty().then(|| empty(tr("nodes.empty"), theme)))
                            .children(nodes.into_iter().map(|node| {
                                let id = node.id;
                                let owner = owner.clone();
                                node_row(
                                    node,
                                    tests,
                                    theme,
                                    &self.member_traffic,
                                    self.checked_nodes.contains(&id),
                                    sorted,
                                    move |checked, cx| {
                                        let _ = owner.update(cx, |view, cx| {
                                            if checked {
                                                view.checked_nodes.insert(id);
                                            } else {
                                                view.checked_nodes.remove(&id);
                                            }
                                            cx.notify();
                                        });
                                    },
                                )
                            })),
                    ),
            )
    }
}

fn node_row(
    node: &Node,
    state: &NodeTestState,
    theme: &Theme,
    traffic: &MemberUsage,
    checked: bool,
    sorted: bool,
    on_check: impl Fn(bool, &mut App) + 'static,
) -> impl IntoElement {
    let id = node.id;
    let source = node.source;
    let latency_running = state.testing(NodeTest::Latency, &[id]);
    let download_running = state.testing(NodeTest::Download, &[id]);
    let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
        menu.item(
            PopupMenuItem::new(tr("nodes.latency_test"))
                .icon(IconName::Gauge)
                .disabled(latency_running)
                .on_click(move |_, window, cx| run_node_test(&[id], NodeTest::Latency, window, cx)),
        )
        .item(
            PopupMenuItem::new(tr("nodes.download_test"))
                .icon(IconName::Download)
                .disabled(download_running)
                .on_click(move |_, window, cx| {
                    run_node_test(&[id], NodeTest::Download, window, cx)
                }),
        )
        .item(
            PopupMenuItem::new(tr("nodes.edit"))
                .icon(IconName::Pencil)
                .on_click(move |_, window, cx| node_form(Some(id), window, cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr("nodes.delete"))
                .icon(IconName::Trash)
                .danger()
                .on_click(move |_, window, cx| delete_node(id, window, cx)),
        )
    };
    let grip = h_flex()
        .id("node-grip")
        .w_full()
        .h(px(31.))
        .justify_center()
        .child(
            Icon::new(IconName::GripVertical)
                .size(px(14.))
                .text_color(theme.muted_foreground),
        )
        .when(!sorted, |grip| {
            grip.cursor_grab()
                .on_drag(NodeDrag(id, node.name.clone()), |drag, _, _, cx| {
                    DragPreview::new(drag.1.clone(), cx)
                })
        });

    row(theme, ("node", id), 37.)
        .when(checked, |row| row.bg(theme.primary.opacity(0.06)))
        .when(!sorted, |row| {
            row.on_drop(move |drag: &NodeDrag, _, cx| {
                change(cx, |model| {
                    if model
                        .nodes
                        .iter()
                        .any(|node| node.id == drag.0 && node.source == source)
                    {
                        model.reorder_node(source, drag.0, id);
                    }
                });
            })
        })
        .child(cell(
            24.,
            Checkbox::new("check-node")
                .checked(checked)
                .accessibility_label(node.name.clone())
                .on_change(move |checked, _, cx| on_check(*checked, cx)),
        ))
        .child(cell(17., grip))
        .child(column(
            1.65,
            crate::ui::truncated_text(node.name.clone()).font_semibold(),
        ))
        .child(column(1., pill(node.protocol.clone(), None, theme.primary)))
        .children(traffic.cells(GroupMember::Node(id), theme))
        .child(cell(
            DELAY_WIDTH,
            delay_badge(state.delay(node), latency_running, theme),
        ))
        .child(cell(
            99.,
            div().text_sm().text_color(theme.muted_foreground).child(
                state
                    .node_tests
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| "—".into()),
            ),
        ))
        .child(cell(
            92.,
            download_speed(
                state.node_download_speeds.get(&id).copied(),
                download_running,
                theme,
            ),
        ))
        .context_menu(menu)
}

pub(super) fn download_speed(speed: Option<u64>, running: bool, theme: &Theme) -> impl IntoElement {
    if running {
        return div()
            .text_sm()
            .text_color(theme.primary)
            .child(tr("nodes.testing"));
    }
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(speed.map_or_else(|| "—".into(), |speed| format!("{}/s", bytes(speed))))
}

pub(super) fn test_button(
    id: &'static str,
    test: NodeTest,
    label: &'static str,
    ids: Vec<Id>,
    state: &NodeTestState,
    theme: &Theme,
) -> impl IntoElement {
    let running = state.testing(test, &ids);
    let (icon, progress) = match test {
        NodeTest::Latency => (IconName::Gauge, tr("nodes.testing_latency")),
        NodeTest::Download => (IconName::Download, tr("nodes.testing_download")),
    };
    action(
        id,
        icon,
        if running { progress } else { label },
        false,
        theme,
    )
    .disabled(ids.is_empty())
    .loading(running)
    .on_click(move |_, window, cx| run_node_test(&ids, test, window, cx))
}

pub(super) fn run_node_test(ids: &[Id], test: NodeTest, window: &mut Window, cx: &mut App) {
    if ids.is_empty() {
        NOTIFICATIONS.notify(Validation {
            cx,
            window: window.window_handle(),
            text: tr("nodes.none").into(),
        });
        return;
    }
    let profile = model(cx).read(cx).profile.clone();
    let started = crate::state::tests(cx).update(cx, |model, cx| {
        if !model.begin_node_test(test, ids) {
            return false;
        }
        cx.notify();
        true
    });
    if !started {
        return;
    }

    let ids = ids.to_vec();
    let targets = ids.clone();
    let window = window.window_handle();
    let request = crate::backend::test_nodes(cx, targets, test);
    cx.spawn(async move |cx| {
        let result = match request.await {
            Ok(task) => task
                .await
                .map_err(crate::backend::error)
                .and_then(|result| result.map_err(crate::backend::error)),
            Err(error) => Err(error),
        };
        cx.update(|cx| {
            let handle = crate::state::tests(cx);
            let mut failures = Vec::new();
            let time = chrono::Local::now();
            let outcome: crate::backend::Result<()> = handle.update(cx, |model, cx| {
                model.finish_node_test(test, &ids);
                cx.notify();
                let current = crate::state::model(cx).read(cx);
                if !std::sync::Arc::ptr_eq(&profile, &current.profile) {
                    return Ok(());
                }
                for (id, result) in result? {
                    let Some(node) = current.nodes.iter().find(|node| node.id == id) else {
                        continue;
                    };
                    let result = result.map_err(|error| {
                        failures.push((node.name.clone(), crate::error::AppError::from(error)));
                    });
                    match test {
                        NodeTest::Latency => {
                            model.delays.remove(&id);
                            if let Ok(value) = result
                                && let Ok(delay) = u32::try_from(value)
                            {
                                model.delays.insert(id, delay);
                            }
                            model
                                .node_tests
                                .insert(id, time.format("%H:%M:%S").to_string());
                            model.node_test_at.insert(id, time.timestamp());
                        }
                        NodeTest::Download => {
                            model.node_download_speeds.remove(&id);
                            if let Ok(speed) = result {
                                model.node_download_speeds.insert(id, speed);
                            }
                        }
                    }
                }
                Ok(())
            });
            if let Err(error) = outcome {
                return NOTIFICATIONS.notify(Failure {
                    cx,
                    window: Some(window),
                    error,
                });
            }
            let error = match failures.len() {
                0 => return,
                1 => failures.remove(0).1.context("error.node_test"),
                count => {
                    let details = failures
                        .into_iter()
                        .map(|(name, error)| format!("{name} · {}", error.diagnostic()))
                        .collect();
                    crate::error::AppError::batch("nodes.failed", count, details)
                }
            };
            NOTIFICATIONS.notify(Failure {
                cx,
                window: Some(window),
                error,
            });
        });
    })
    .detach();
}

pub(super) fn delay_badge(delay: Option<u32>, running: bool, theme: &Theme) -> impl IntoElement {
    if running {
        return pill(tr("nodes.testing"), None, theme.primary);
    }
    let label = delay.map_or_else(|| "—".into(), |delay| format!("{delay} ms"));
    let color = match delay {
        Some(0..=99) => theme.green,
        Some(100..=199) => theme.yellow,
        Some(_) => theme.red,
        None => theme.muted_foreground,
    };
    pill(label, None, color)
}

fn node_options(
    fields: &[Value],
    protocol: &str,
) -> Result<(Option<NodeTls>, Option<NodeTransport>), FormError> {
    let tls_mode = fields[TLS_MODE].choice();
    let reality = if tls_mode == REALITY {
        if fields[9].text().is_empty() {
            return Err(FormError::field(9, tr("nodes.reality_required")));
        }
        Some(NodeReality {
            public_key: fields[9].text().into(),
            short_id: fields[10].text().into(),
        })
    } else {
        None
    };
    if tls_mode != 0 && matches!(protocol, "Shadowsocks" | "SOCKS") {
        return Err(FormError::field(TLS_MODE, tr("nodes.unsupported_tls")));
    }
    let tls = (tls_mode != 0).then(|| NodeTls {
        server_name: fields[7].text().into(),
        insecure: tls_mode == TLS && fields[8].choice() == 1,
        fingerprint: if tls_mode == REALITY && fields[11].text().is_empty() {
            "chrome".into()
        } else {
            fields[11].text().into()
        },
        reality,
    });
    let transport_mode = fields[TRANSPORT_MODE].choice();
    if transport_mode != 0 && !matches!(protocol, "VMess" | "VLESS" | "Trojan") {
        return Err(FormError::field(
            TRANSPORT_MODE,
            tr("nodes.unsupported_transport"),
        ));
    }
    let transport = match transport_mode {
        WEBSOCKET => {
            let path = fields[13].text();
            if !path.is_empty() && !path.starts_with('/') {
                return Err(FormError::field(13, tr("nodes.websocket_invalid")));
            }
            Some(NodeTransport::WebSocket {
                path: if path.is_empty() {
                    "/".into()
                } else {
                    path.into()
                },
                host: fields[14].text().into(),
            })
        }
        GRPC => Some(NodeTransport::Grpc {
            service_name: fields[15].text().into(),
        }),
        _ => None,
    };
    Ok((tls, transport))
}

pub(super) fn node_form(id: Option<Id>, window: &mut Window, cx: &mut App) {
    let handle = model(cx);
    let node = handle
        .read(cx)
        .nodes
        .iter()
        .find(|node| Some(node.id) == id)
        .cloned();
    let protocols = [
        "Shadowsocks",
        "VLESS",
        "VMess",
        "Trojan",
        "Hysteria2",
        "AnyTLS",
        "SOCKS",
        "HTTP",
    ];
    let protocol = node
        .as_ref()
        .and_then(|node| protocols.iter().position(|value| *value == node.protocol))
        .unwrap_or(0);
    let tls = node.as_ref().and_then(|node| node.tls.as_ref());
    let reality = tls.and_then(|tls| tls.reality.as_ref());
    let transport = node.as_ref().and_then(|node| node.transport.as_ref());
    let (transport_mode, path, host, service_name) = match transport {
        Some(NodeTransport::WebSocket { path, host }) => {
            (WEBSOCKET, path.as_str(), host.as_str(), "")
        }
        Some(NodeTransport::Grpc { service_name }) => (GRPC, "", "", service_name.as_str()),
        None => (0, "/", "", ""),
    };
    edit_dialog(
        if id.is_some() {
            tr("nodes.edit")
        } else {
            tr("nodes.add")
        },
        vec![
            Field::Text(
                tr("nodes.name"),
                node.as_ref()
                    .map_or(String::new(), |node| node.name.clone()),
            ),
            Field::Choice(
                tr("common.protocol"),
                protocols.map(String::from).to_vec(),
                protocol,
            ),
            Field::Text(
                tr("nodes.server"),
                node.as_ref()
                    .map_or(String::new(), |node| node.server.clone()),
            ),
            Field::Text(
                tr("nodes.port"),
                node.as_ref()
                    .map_or("443".into(), |node| node.port.to_string()),
            ),
            Field::Text(
                tr("nodes.password"),
                node.as_ref()
                    .map_or(String::new(), |node| node.credential.clone()),
            ),
            Field::Text(
                tr("nodes.cipher"),
                node.as_ref()
                    .filter(|node| !node.cipher.is_empty())
                    .map_or("aes-128-gcm".into(), |node| node.cipher.clone()),
            )
            .visible_when(1, 0),
            Field::Choice(
                tr("nodes.security"),
                vec![
                    tr("nodes.protocol_default").into(),
                    "TLS".into(),
                    "Reality".into(),
                ],
                if reality.is_some() {
                    REALITY
                } else if tls.is_some() {
                    TLS
                } else {
                    0
                },
            ),
            Field::Text(
                tr("nodes.sni"),
                tls.map_or_else(String::new, |tls| tls.server_name.clone()),
            )
            .visible_when_any(TLS_MODE, vec![TLS, REALITY]),
            Field::Choice(
                tr("nodes.verification"),
                vec![tr("nodes.verify").into(), tr("nodes.skip").into()],
                usize::from(tls.is_some_and(|tls| tls.insecure)),
            )
            .visible_when(TLS_MODE, TLS),
            Field::Text(
                tr("nodes.reality"),
                reality.map_or_else(String::new, |reality| reality.public_key.clone()),
            )
            .visible_when(TLS_MODE, REALITY),
            Field::Text(
                "Reality Short ID",
                reality.map_or_else(String::new, |reality| reality.short_id.clone()),
            )
            .visible_when(TLS_MODE, REALITY),
            Field::Text(
                tr("nodes.fingerprint"),
                tls.map_or_else(String::new, |tls| tls.fingerprint.clone()),
            )
            .visible_when_any(TLS_MODE, vec![TLS, REALITY]),
            Field::Choice(
                tr("nodes.transport"),
                vec![
                    tr("common.default").into(),
                    "WebSocket".into(),
                    "gRPC".into(),
                ],
                transport_mode,
            ),
            Field::Text(tr("nodes.websocket"), path.into()).visible_when(TRANSPORT_MODE, WEBSOCKET),
            Field::Text("WebSocket Host", host.into()).visible_when(TRANSPORT_MODE, WEBSOCKET),
            Field::Text(tr("nodes.grpc"), service_name.into()).visible_when(TRANSPORT_MODE, GRPC),
            Field::Choice(
                "VLESS Flow",
                vec![tr("common.default").into(), "xtls-rprx-vision".into()],
                usize::from(
                    node.as_ref()
                        .is_some_and(|node| node.flow == "xtls-rprx-vision"),
                ),
            )
            .visible_when(1, 1),
        ],
        None,
        window,
        cx,
        move |fields, cx| {
            let name = fields[0].text();
            let server = fields[2].text();
            let protocol = protocols[fields[1].choice()];
            let credential = fields[4].text();
            let cipher = fields[5].text();

            if name.is_empty() || server.is_empty() {
                let index = if name.is_empty() { 0 } else { 2 };
                return Err(FormError::field(index, tr("nodes.required")));
            }

            if credential.is_empty() && !matches!(protocol, "SOCKS" | "HTTP") {
                return Err(FormError::field(4, tr("nodes.password_required")));
            }

            if protocol == "Shadowsocks" && cipher.is_empty() {
                return Err(FormError::field(5, tr("nodes.cipher_required")));
            }

            let port = fields[3]
                .text()
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| FormError::field(3, tr("nodes.invalid_port")))?;
            let (tls, transport) = node_options(fields, protocol)?;
            try_change(cx, |model| {
                let existing = id
                    .and_then(|id| model.nodes.iter().find(|node| node.id == id))
                    .cloned();
                if id.is_some() && existing.is_none() {
                    return Err(tr("nodes.deleted").into());
                }
                let id = match id {
                    Some(id) => id,
                    None => model.allocate_id()?,
                };
                let node = Node {
                    id,
                    name: name.into(),
                    protocol: protocol.into(),
                    server: server.into(),
                    port,
                    credential: credential.into(),
                    cipher: cipher.into(),
                    flow: if protocol == "VLESS" && fields[16].choice() == 1 {
                        "xtls-rprx-vision".into()
                    } else {
                        String::new()
                    },
                    tls,
                    transport,
                    source: existing.as_ref().and_then(|node| node.source),
                    delay: existing.as_ref().and_then(|node| node.delay),
                };
                model.put_node(node)?;
                Ok(())
            })
            .map_err(FormError::submit)
        },
    );
}
fn delete_node(id: Id, window: &mut Window, cx: &mut App) {
    confirm_action(
        tr("nodes.delete"),
        tr("nodes.delete_note"),
        window,
        cx,
        move |cx| {
            try_change(cx, |model| {
                model
                    .remove_node(id)
                    .map_err(|_| tr("nodes.referenced").to_owned())?;
                Ok(())
            })
        },
    );
}
