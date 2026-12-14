mod connections;
mod dashboard;
mod logs;
mod member_traffic;
mod nodes;
mod routing;
mod settings;
mod statistics;
mod strategies;
mod subscriptions;

#[cfg(any(windows, target_os = "linux"))]
pub(crate) use dashboard::set_outbound_mode;
use gpui_kit::{Entity, Window, base::input::InputState};

use crate::{
    pages::{
        connections::ConnectionsPage, dashboard::DashboardPage, logs::LogsPage, nodes::NodesPage,
        routing::RoutingPage, settings::SettingsPage, statistics::StatisticsPage,
        strategies::StrategiesPage, subscriptions::SubscriptionsPage,
    },
    state::start_of_day,
};

use crate::router::{Route, Router, route};

pub fn routes() -> impl IntoIterator<Item = Route> {
    [
        route()
            .component(DashboardPage::new())
            .path("/")
            .name("dashboard"),
        route().component(StrategiesPage::new()).path("/strategies"),
        route().path("/subscriptions").children([
            route().component(SubscriptionsPage::new()),
            route().component(NodesPage::new()).path("/{id}"),
        ]),
        route().component(RoutingPage::new()).path("/routing"),
        route().component(StatisticsPage::new()).path("/statistics"),
        route()
            .component(ConnectionsPage::new())
            .path("/connections"),
        route().component(LogsPage::new()).path("/logs"),
        route().component(SettingsPage::new()).path("/settings"),
    ]
}

fn navigate(path: &str, cx: &mut gpui_kit::App) {
    cx.global::<Router>().navigate(path);
}

fn matched_rule(rule: &str) -> &str {
    if rule.trim().is_empty() {
        crate::i18n::tr("connections.fallback")
    } else {
        rule
    }
}

fn sync_placeholder(
    state: &Entity<InputState>,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    if state.read(cx).presentation().placeholder().as_str() != placeholder {
        state.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }
}
