use crate::notifications::{Completed, NOTIFICATIONS, SubscriptionWarning};
use crate::{i18n::tr, pages::navigate};
use gpui_kit::{
    Anchor, App, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window,
    assets::IconName,
    base::StyledExt,
    component::{
        ActiveTheme, Icon, Theme, h_flex,
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
        v_flex,
    },
    div, px,
};
use viabox_core::{DownloadRoute, Id, LOCAL_SOURCE_ID, Location};

use super::nodes::node_form;
use crate::{
    state::{SubscriptionSource, SubscriptionUpdate, bytes, model, try_change},
    ui::{
        Field, FormError, action, column, confirm_action, edit_dialog_with_submit, icon_button,
        icon_tile, page, panel,
    },
};

const CARD_MIN_HEIGHT: f32 = 172.;

pub struct SubscriptionsPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
}

impl SubscriptionsPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
        }
    }
}

impl Render for SubscriptionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let local_count = state
            .nodes
            .iter()
            .filter(|node| node.source.is_none())
            .count();

        let cards = div()
            .grid()
            .grid_cols(if window.viewport_size().width >= px(1160.) {
                4
            } else {
                3
            })
            .gap_3()
            .children((local_count > 0).then(|| source_card(None, None, local_count, theme)))
            .children(state.subscriptions.iter().map(|source| {
                let count = state
                    .nodes
                    .iter()
                    .filter(|node| node.source == Some(source.id))
                    .count();
                source_card(
                    Some(source),
                    crate::state::refresh(cx)
                        .read(cx)
                        .subscription_updates
                        .get(&source.id),
                    count,
                    theme,
                )
            }));

        page()
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .children((local_count == 0).then(|| {
                        action(
                            "add-local-node",
                            IconName::Plus,
                            tr("subscriptions.add_local"),
                            false,
                            theme,
                        )
                        .on_click(|_, window, cx| node_form(None, window, cx))
                    }))
                    .child(
                        action(
                            "refresh-all-sources",
                            IconName::RefreshCw,
                            tr("subscriptions.update_all"),
                            false,
                            theme,
                        )
                        .on_click(|_, window, cx| refresh_all(window, cx)),
                    )
                    .child(
                        action(
                            "new-source",
                            IconName::Plus,
                            tr("subscriptions.add"),
                            true,
                            theme,
                        )
                        .on_click(|_, window, cx| source_form(None, window, cx)),
                    ),
            )
            .child(
                v_flex()
                    .id("subscriptions-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_4()
                    .child(cards),
            )
    }
}

fn source_icon(local: bool) -> IconName {
    if local {
        IconName::FileText
    } else {
        IconName::Link
    }
}

fn source_metadata(
    source: Option<&SubscriptionSource>,
    update: Option<&SubscriptionUpdate>,
    count: usize,
) -> Vec<(IconName, &'static str, String)> {
    let count = (
        IconName::Waypoints,
        tr("subscriptions.nodes"),
        rust_i18n::t!("subscriptions.count", count = count).into_owned(),
    );
    let Some(source) = source else {
        return vec![count];
    };
    let usage = source.usage.as_ref().map_or_else(
        || "—".into(),
        |usage| {
            let used = bytes(usage.upload.saturating_add(usage.download));
            match usage.total {
                Some(quota) => format!("{used} / {}", bytes(quota)),
                None => used,
            }
        },
    );
    let status = match update {
        Some(SubscriptionUpdate::Updating) => tr("subscriptions.updating").into(),
        Some(SubscriptionUpdate::Failed(error)) => {
            rust_i18n::t!("subscriptions.failed", error = error).into_owned()
        }
        None if source.updated_at_ms.is_some() => tr("subscriptions.updated").into(),
        None => tr("subscriptions.pending").into(),
    };
    vec![
        count,
        (IconName::Activity, tr("subscriptions.status"), status),
        (
            IconName::Clock,
            tr("subscriptions.last_update"),
            source
                .updated_at_ms
                .and_then(crate::state::rule_set_stamp)
                .unwrap_or_else(|| tr("subscriptions.never").into()),
        ),
        (
            IconName::Timer,
            tr("subscriptions.expires"),
            source
                .usage
                .and_then(|u| u.expires_at_seconds)
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
                .map(|d| d.with_timezone(&chrono::Local).date_naive())
                .map_or_else(|| "—".into(), |date| date.to_string()),
        ),
        (IconName::Gauge, tr("subscriptions.usage"), usage),
    ]
}

fn view_nodes(id: Id, cx: &mut App) {
    navigate(&format!("/subscriptions/{id}"), cx);
}

fn source_card(
    source: Option<&SubscriptionSource>,
    update: Option<&SubscriptionUpdate>,
    count: usize,
    theme: &Theme,
) -> impl IntoElement {
    let id = source.map_or(LOCAL_SOURCE_ID, |source| source.id);
    let remote = source.is_some_and(|source| !source.location.is_local());
    let title = source.map_or(tr("nodes.local"), SubscriptionSource::display_name);
    let icon = source.map_or(IconName::Database, |source| {
        source_icon(source.location.is_local())
    });
    let active = theme.primary;

    panel(theme, v_flex().p_3().gap_2())
        .id(("subscription-card", id))
        .min_h(px(CARD_MIN_HEIGHT))
        .child(
            h_flex()
                .gap_2()
                .child(icon_tile(icon, theme.primary))
                .child(column(
                    1.,
                    crate::ui::truncated_text(title.to_owned())
                        .tab_index(0)
                        .aria_label(rust_i18n::t!("subscriptions.view", title = title).into_owned())
                        .font_semibold()
                        .cursor_pointer()
                        .hover(move |style| style.text_color(active))
                        .focus_visible(move |style| style.text_color(active))
                        .on_click(move |_, _, cx| view_nodes(id, cx)),
                ))
                .child(
                    icon_button(
                        "source-actions",
                        IconName::Ellipsis,
                        tr("subscriptions.actions"),
                        theme.muted_foreground,
                    )
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        source_menu(id, remote, menu, window, cx)
                    }),
                ),
        )
        .children(
            source_metadata(source, update, count)
                .into_iter()
                .map(|(icon, label, value)| {
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            Icon::new(icon)
                                .size(px(16.))
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(crate::ui::truncated_text(value).ml_auto())
                }),
        )
}

fn source_menu(
    id: Id,
    remote: bool,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let menu = menu.item(
        PopupMenuItem::new(tr("subscriptions.view_nodes"))
            .icon(IconName::Waypoints)
            .on_click(move |_, _, cx| view_nodes(id, cx)),
    );
    if id == LOCAL_SOURCE_ID {
        return menu.item(
            PopupMenuItem::new(tr("nodes.add"))
                .icon(IconName::Plus)
                .on_click(|_, window, cx| node_form(None, window, cx)),
        );
    }

    let menu = if remote {
        menu.submenu_with_icon(
            Some(Icon::new(IconName::RefreshCw)),
            tr("subscriptions.update"),
            window,
            cx,
            move |menu, _, _| {
                menu.item(
                    PopupMenuItem::new(tr("subscriptions.update_proxy"))
                        .on_click(move |_, window, cx| refresh(id, Some(true), window, cx)),
                )
                .item(
                    PopupMenuItem::new(tr("subscriptions.update_direct"))
                        .on_click(move |_, window, cx| refresh(id, Some(false), window, cx)),
                )
            },
        )
    } else {
        menu.item(
            PopupMenuItem::new(tr("subscriptions.update"))
                .icon(IconName::RefreshCw)
                .on_click(move |_, window, cx| refresh(id, None, window, cx)),
        )
    };
    menu.item(
        PopupMenuItem::new(tr("subscriptions.edit"))
            .icon(IconName::Pencil)
            .on_click(move |_, window, cx| source_form(Some(id), window, cx)),
    )
    .separator()
    .item(
        PopupMenuItem::new(tr("subscriptions.delete"))
            .icon(IconName::Trash)
            .danger()
            .on_click(move |_, window, cx| delete_source(id, window, cx)),
    )
}

fn refresh_all(window: &mut Window, cx: &mut App) {
    let ids = model(cx)
        .read(cx)
        .subscriptions
        .iter()
        .map(|source| source.id)
        .collect();
    crate::backend::refresh(cx, Some(window.window_handle()), ids, None);
}

fn refresh(id: Id, via_proxy: Option<bool>, window: &mut Window, cx: &mut App) {
    let route = via_proxy.map(|proxied| {
        if proxied {
            viabox_core::DownloadRoute::ViaProxy
        } else {
            viabox_core::DownloadRoute::Direct
        }
    });
    crate::backend::refresh(cx, Some(window.window_handle()), vec![id], route);
}

fn source_form(id: Option<Id>, window: &mut Window, cx: &mut App) {
    const SOURCE_TYPE: usize = 1;
    const LINK: usize = 0;
    const FILE: usize = 1;
    let handle = model(cx);
    let source = handle
        .read(cx)
        .subscriptions
        .iter()
        .find(|source| Some(source.id) == id);
    let owner = window.window_handle();
    edit_dialog_with_submit(
        if id.is_some() {
            tr("subscriptions.edit")
        } else {
            tr("subscriptions.add")
        },
        vec![
            Field::Text(
                tr("routing.optional_name"),
                source.map_or_else(String::new, |source| source.name.clone()),
            ),
            Field::Choice(
                tr("routing.type"),
                vec![tr("subscriptions.url").into(), tr("routing.local").into()],
                usize::from(source.is_some_and(|source| source.location.is_local())),
            ),
            Field::Text(
                tr("subscriptions.url"),
                source
                    .filter(|source| !source.location.is_local())
                    .map_or_else(String::new, |source| source.location.text()),
            )
            .visible_when(SOURCE_TYPE, LINK),
            Field::File(
                tr("routing.local"),
                source
                    .filter(|source| source.location.is_local())
                    .map_or_else(String::new, |source| source.location.text()),
            )
            .visible_when(SOURCE_TYPE, FILE),
            Field::Text(
                tr("routing.interval_minutes"),
                source
                    .filter(|source| source.update_interval_minutes > 0)
                    .map_or_else(String::new, |source| {
                        source.update_interval_minutes.to_string()
                    }),
            ),
            Field::Choice(
                tr("subscriptions.mode"),
                vec![
                    tr("subscriptions.direct").into(),
                    tr("subscriptions.proxy").into(),
                ],
                usize::from(
                    source.is_some_and(|source| source.download_route == DownloadRoute::ViaProxy),
                ),
            )
            .visible_when(SOURCE_TYPE, LINK),
            Field::RequestHeaders(
                source
                    .map(|source| source.headers.clone())
                    .unwrap_or_default(),
            )
            .visible_when(SOURCE_TYPE, LINK),
        ],
        None,
        window,
        cx,
        move |fields, cx| {
            let local = fields[SOURCE_TYPE].choice() == FILE;
            let location_index = if local { 3 } else { 2 };
            let location = fields[location_index].text();

            if location.is_empty() {
                let message = if local {
                    tr("subscriptions.select_file")
                } else {
                    tr("subscriptions.url_required")
                };
                return Err(FormError::field(location_index, message));
            }

            if !local
                && !url::Url::parse(location).is_ok_and(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.host_str().is_some()
                        && url.username().is_empty()
                        && url.password().is_none()
                })
            {
                return Err(FormError::field(
                    location_index,
                    tr("subscriptions.invalid_url"),
                ));
            }

            let interval = fields[4].text();
            let update_interval_minutes = if interval.is_empty() {
                0
            } else {
                interval
                    .parse::<u32>()
                    .map_err(|_| FormError::field(4, tr("routing.interval_invalid")))?
            };
            let source = viabox_core::SubscriptionSource {
                id: id.unwrap_or_default(),
                name: fields[0].text().into(),
                location: if local {
                    Location::File(location.into())
                } else {
                    Location::Url(location.into())
                },
                update_interval_minutes,
                download_route: if !local && fields[5].choice() == 1 {
                    DownloadRoute::ViaProxy
                } else {
                    DownloadRoute::Direct
                },
                headers: if local {
                    Default::default()
                } else {
                    fields[6]
                        .request_headers()
                        .map_err(|error| FormError::field(6, error))?
                },
                updated_at_ms: None,
                usage: None,
                file_name: None,
                custom_order: false,
                nodes: Vec::new(),
            };
            let response = crate::backend::save_subscription(cx, id, source);
            Ok(Some(cx.spawn(async move |cx| {
                let skipped = response.await?;
                cx.update(|cx| {
                    let _ = owner.update(cx, |_, window, cx| {
                        if skipped > 0 {
                            NOTIFICATIONS.notify(SubscriptionWarning {
                                cx,
                                window: Some(window.window_handle()),
                                error: crate::error::AppError::batch(
                                    "subscriptions.skipped",
                                    skipped,
                                    vec![],
                                ),
                            });
                        } else {
                            NOTIFICATIONS.notify(Completed {
                                cx,
                                window: Some(window.window_handle()),
                                text: tr("subscriptions.success"),
                            });
                        }
                    });
                });
                Ok(())
            })))
        },
    );
}

fn delete_source(id: Id, window: &mut Window, cx: &mut App) {
    confirm_action(
        tr("subscriptions.delete"),
        tr("subscriptions.delete_note"),
        window,
        cx,
        move |cx| {
            try_change(cx, |model| {
                model
                    .remove_subscription(id)
                    .map_err(|_| tr("subscriptions.referenced").to_owned())?;
                Ok(())
            })
        },
    );
}
