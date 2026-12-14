use crate::i18n::tr;
use std::sync::{Arc, LazyLock};

use gpui_kit::{
    Context, Div, Image, ImageFormat, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Subscription, Window,
    assets::IconName,
    base::StyledExt,
    component::{
        ActiveTheme, Theme, TitleBar, h_flex,
        sidebar::{Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenu, SidebarMenuItem},
        v_flex,
    },
    div, img, px,
};

use crate::{
    backend::Backend,
    router::{Router, is_active, outlet},
    state::model,
};

pub(crate) const CONTENT_MARGIN_REM: f32 = 0.75;
pub(crate) const ICON_SVG: &[u8] = include_bytes!("../../../assets/icon.svg");

static APP_ICON: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Svg, ICON_SVG.to_vec())));

pub(crate) fn content_corners(surface: Div) -> Div {
    surface.rounded_xl()
}

#[derive(Default)]
pub struct Layout {
    route_subscription: Option<Subscription>,
    save_subscription: Option<Subscription>,
    appearance_subscription: Option<Subscription>,
}

impl Render for Layout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let route = cx.global::<Router>().state();
        if self.route_subscription.is_none() {
            self.save_subscription = Some(cx.observe(&model(cx), |_, _, cx| cx.notify()));
            self.route_subscription = Some(cx.observe(&route, |_, _, cx| cx.notify()));
            self.appearance_subscription =
                Some(cx.observe_window_appearance(window, |_, window, cx| {
                    if crate::state::desktop(cx).read(cx).theme == 0 {
                        Theme::sync_system_appearance(Some(window), cx);
                    }
                }));
        }

        let theme = cx.theme();
        let current = route.read(cx).current();
        let profile = model(cx).read(cx);
        let failed = profile.save_failed;
        let pending = profile.pending_apply && !profile.applying_changes;
        v_flex()
            .size_full()
            .bg(theme.tokens.sidebar.background)
            .text_color(theme.foreground)
            .capture_any_mouse_down(|_, _, cx| cx.global::<Backend>().record_input())
            .capture_key_down(|_, _, cx| cx.global::<Backend>().record_input())
            .on_scroll(|_, _, cx| cx.global::<Backend>().record_input())
            .child(
                TitleBar::new()
                    .on_close_window(|_, window, cx| {
                        if crate::app::can_close_window(window, cx) {
                            window.remove_window();
                        }
                    })
                    .child(
                        h_flex()
                            .h_full()
                            .gap_2p5()
                            .font_bold()
                            .child(img(APP_ICON.clone()).size(px(25.)).flex_shrink_0())
                            .child("ViaBox")
                            .children((failed || pending).then(|| {
                                gpui_kit::component::button::Button::new("retry")
                                    .label(tr(if failed {
                                        "history.retry"
                                    } else {
                                        "history.pending"
                                    }))
                                    .on_click(move |_, window, cx| {
                                        if failed {
                                            crate::backend::save(cx);
                                        } else {
                                            crate::backend::restart(
                                                cx,
                                                Some(window.window_handle()),
                                            );
                                        }
                                    })
                            })),
                    )
                    .border_0()
                    .bg(theme.tokens.title_bar.background),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(sidebar(current))
                    .child(
                        content_corners(div())
                            .m(gpui_kit::rems(CONTENT_MARGIN_REM))
                            .id("main")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_hidden()
                            .bg(theme.tokens.background.background)
                            .shadow_md()
                            .child(outlet()),
                    ),
            )
    }
}

fn sidebar(current: &str) -> impl IntoElement {
    let items = [
        (tr("layout.dashboard"), IconName::LayoutDashboard, "/"),
        (tr("layout.strategies"), IconName::Layers, "/strategies"),
        (tr("layout.subscriptions"), IconName::Rss, "/subscriptions"),
        (tr("layout.routing"), IconName::Route, "/routing"),
        (
            tr("layout.statistics"),
            IconName::ChartColumn,
            "/statistics",
        ),
        (
            tr("layout.connections"),
            IconName::ArrowLeftRight,
            "/connections",
        ),
        (tr("layout.logs"), IconName::SquareTerminal, "/logs"),
        (tr("layout.settings"), IconName::Settings, "/settings"),
    ];

    Sidebar::new("main-sidebar")
        .child(
            SidebarGroup::new("base").child(SidebarMenu::new().children(items.into_iter().map(
                |(label, icon, path)| {
                    SidebarMenuItem::new(label)
                        .icon(icon)
                        .active(is_active(current, path))
                        .on_click(move |_, _, cx| cx.global::<Router>().navigate(path))
                },
            ))),
        )
        .collapsed(true)
        .collapsible(SidebarCollapsible::Icon)
        .border_r_0()
}
