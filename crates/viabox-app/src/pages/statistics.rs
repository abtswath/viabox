use std::{sync::Arc, time::Duration};

use crate::{
    i18n::tr,
    state::start_of_day,
    ui::{SHEET_WIDTH, action, truncated_text},
};
use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use gpui_kit::{
    App, AppContext, Context, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Subscription, Task, Window,
    assets::IconName,
    base::StyledExt,
    component::{
        ActiveTheme, Icon, Sizable, Theme, WindowExt as _,
        calendar::Date,
        chart::{AreaChart, PieChart},
        date_picker::{DatePicker, DatePickerEvent, DatePickerState},
        group_box::GroupBox,
        h_flex,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement,
        skeleton::Skeleton,
        v_flex,
    },
    div, px, relative,
};
use viabox_core::stats::{Counters as Totals, Detail, Rank, RankBy, TrafficReport};

use super::matched_rule;
use crate::{
    router::Router,
    state::{ProfileState, bytes, model, today},
    ui::{
        SortDirection, cell, column, empty, gradient, header, icon_tile, page, panel, pill, row,
        sort_header, tabs,
    },
};

const PRESET_OFFSETS: [i64; 3] = [0, 6, 29];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TrafficSort {
    Upload,
    Download,
    Total,
    Share,
}

impl TrafficSort {
    fn value(self, counts: Totals) -> u64 {
        match self {
            Self::Upload => counts.upload,
            Self::Download => counts.download,
            Self::Total | Self::Share => total(counts),
        }
    }
}

fn date(day: i64) -> String {
    NaiveDate::from_num_days_from_ce_opt(day as i32)
        .map_or_else(String::new, |value| value.format("%Y-%m-%d").to_string())
}

fn total(value: Totals) -> u64 {
    value.upload + value.download
}

fn process_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn rank_name(state: &ProfileState, dimension: RankBy, key: &str) -> String {
    match dimension {
        RankBy::Domain if key.is_empty() => tr("statistics.unknown").into(),
        RankBy::Process if key.is_empty() => tr("statistics.unknown_process").into(),
        RankBy::Domain | RankBy::Process => key.to_owned(),
        RankBy::Node if key.is_empty() => "—".into(),
        RankBy::Node => state.tag_name(key),
        RankBy::Rule => matched_rule(key).to_owned(),
    }
}

pub struct StatisticsPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    tab: usize,
    traffic_sort: Option<(TrafficSort, SortDirection)>,
    visit: Option<u64>,
    range: (i64, i64),
    range_index: usize,
    date_picker: Option<Entity<DatePickerState>>,
    snapshot: Option<Arc<TrafficReport>>,
    stats_failed: bool,
    request: u64,
}

impl StatisticsPage {
    pub fn new() -> Self {
        let day = today();
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            tab: 0,
            traffic_sort: Some((TrafficSort::Share, SortDirection::Descending)),
            visit: None,
            range: (day, day),
            range_index: 0,
            date_picker: None,
            snapshot: None,
            stats_failed: false,
            request: 0,
        }
    }

    fn load_stats(&mut self, cx: &mut Context<Self>) {
        self.snapshot = None;
        self.stats_failed = false;
        self.request += 1;
        let request = self.request;
        let from = start_of_day(self.range.0);
        let until = start_of_day(self.range.1 + 1);
        let pending = crate::backend::traffic_report(cx, from, until);
        cx.spawn(async move |this, cx| {
            let result = match pending.await {
                Ok(task) => task
                    .await
                    .map_err(crate::backend::error)
                    .and_then(|result| result.map_err(crate::backend::error)),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |view, cx| {
                if view.request != request {
                    return;
                }
                match result {
                    Ok(report) => view.snapshot = Some(Arc::new(report)),
                    Err(error) => {
                        view.stats_failed = true;
                        crate::backend::report(cx, None, error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for StatisticsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
        }
        let visit = cx.global::<Router>().state().read(cx).visit();
        if self.visit != Some(visit) {
            self.visit = Some(visit);
            if let Some(offset) = PRESET_OFFSETS.get(self.range_index) {
                let end = today();
                self.range = (end - offset, end);
            }
            self.load_stats(cx);
        }

        let picker = self
            .date_picker
            .get_or_insert_with(|| {
                let picker =
                    cx.new(|cx| DatePickerState::range(window, cx).date_format("%Y-%m-%d"));
                self.subscriptions
                    .push(cx.subscribe(&picker, |view, _, event, cx| {
                        let DatePickerEvent::Change(value) = event;
                        let [start, end] = [value.start(), value.end()].map(|value| {
                            value.and_then(|value| {
                                NaiveDate::from_ymd_opt(
                                    i32::from(value.year()),
                                    value.month() as u32,
                                    value.day() as u32,
                                )
                                .map(|date| i64::from(date.num_days_from_ce()))
                            })
                        });

                        if let (Some(start), Some(end)) = (start, end) {
                            view.range = (start, end);
                            view.range_index = PRESET_OFFSETS.len();
                        } else {
                            let day = today();
                            view.range = (day, day);
                            view.range_index = 0;
                        }
                        view.load_stats(cx);
                    }));
                picker
            })
            .clone();

        let range = self.range;
        let selected_dates = Date::Range(date(range.0).parse().ok(), date(range.1).parse().ok());
        if picker.read(cx).date() != selected_dates {
            picker.update(cx, |state, cx| state.set_date(selected_dates, window, cx));
        }

        let theme = cx.theme();
        let owner = cx.weak_entity();
        let dates_owner = owner.clone();
        let top = page().child(
            h_flex()
                .gap_1()
                .child(
                    tabs(
                        "traffic-range",
                        [
                            (IconName::Minus, tr("statistics.today")),
                            (IconName::Minus, tr("statistics.week")),
                            (IconName::Minus, tr("statistics.month")),
                        ],
                        self.range_index,
                        theme,
                        move |index, _, cx| {
                            let _ = dates_owner.update(cx, |view, cx| {
                                let end = today();
                                view.range = (end - PRESET_OFFSETS[index], end);
                                view.range_index = index;
                                view.load_stats(cx);
                            });
                        },
                    )
                    .h_11(),
                )
                .child(
                    DatePicker::new(&picker)
                        .number_of_months(2)
                        .large()
                        .w(px(280.)),
                ),
        );

        let Some(report) = &self.snapshot else {
            if self.stats_failed {
                return top
                    .child(empty(tr("error.stats"), theme))
                    .into_any_element();
            }
            return top
                .child(
                    h_flex()
                        .gap_3()
                        .h(px(251.))
                        .items_stretch()
                        .child(
                            panel(theme, v_flex().p_3().gap_0())
                                .flex_grow(1.65)
                                .flex_basis(px(0.))
                                .child(Skeleton::new().h(px(200.))),
                        )
                        .child(
                            panel(theme, v_flex().p_3().gap_0())
                                .flex_1()
                                .child(Skeleton::new().h(px(200.))),
                        ),
                )
                .child(
                    panel(theme, v_flex().p_3().gap_2())
                        .flex_1()
                        .children((0..4).map(|_| Skeleton::new().h(px(31.)))),
                )
                .into_any_element();
        };
        let totals = report.total;
        let tab = self.tab;
        let dimension = [RankBy::Domain, RankBy::Node, RankBy::Rule, RankBy::Process][tab];
        let state = model(cx).read(cx);
        let (sort, direction) = self
            .traffic_sort
            .unwrap_or((TrafficSort::Share, SortDirection::Descending));
        let mut ranks: Vec<_> = report.ranks(dimension).iter().collect();
        ranks.sort_by(|left, right| {
            direction.apply(sort.value(left.total).cmp(&sort.value(right.total)))
        });

        let rank_owner = owner.clone();
        let sort_column = |column: TrafficSort, label| {
            let owner = owner.clone();
            let direction = self
                .traffic_sort
                .filter(|(sort, _)| *sort == column)
                .map(|(_, direction)| direction);
            sort_header(("traffic-sort", column as usize), label, direction, theme).on_click(
                move |_, _, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        let current = view
                            .traffic_sort
                            .filter(|(sort, _)| *sort == column)
                            .map(|(_, direction)| direction);
                        view.traffic_sort = SortDirection::next(current).map(|next| (column, next));
                        cx.notify();
                    });
                },
            )
        };
        let filters = tabs(
            "traffic-dimension",
            [
                (IconName::Activity, tr("statistics.by_domain")),
                (IconName::Waypoints, tr("statistics.by_node")),
                (IconName::Layers, tr("statistics.by_rule")),
                (IconName::Monitor, tr("statistics.by_process")),
            ],
            tab,
            theme,
            move |index, _, cx| {
                let _ = rank_owner.update(cx, |view, cx| {
                    view.tab = index;
                    cx.notify();
                });
            },
        );
        let top_height = (f32::from(window.viewport_size().height) * 0.34).clamp(210., 315.);
        top.child(
            h_flex()
                .gap_3()
                .h(px(top_height))
                .flex_shrink_0()
                .items_stretch()
                .child(trend(report, range, theme))
                .child(distribution(report, state, theme)),
        )
        .child(
            panel(theme, v_flex().p_2().gap_2())
                .flex_1()
                .child(
                    h_flex()
                        .gap_3()
                        .child(icon_tile(IconName::Trophy, theme.primary))
                        .child(filters),
                )
                .child(
                    header(theme)
                        .pr_5()
                        .child(cell(40., "#"))
                        .child(column(
                            1.55,
                            [
                                tr("routing.domain"),
                                tr("statistics.node"),
                                tr("layout.routing"),
                                tr("connections.process"),
                            ][tab],
                        ))
                        .child(column(1.1, tr("statistics.primary")))
                        .child(column(
                            0.93,
                            sort_column(TrafficSort::Upload, tr("connections.upload")),
                        ))
                        .child(column(
                            0.93,
                            sort_column(TrafficSort::Download, tr("connections.download")),
                        ))
                        .child(column(
                            0.93,
                            sort_column(TrafficSort::Total, tr("statistics.total")),
                        ))
                        .child(column(
                            1.3,
                            sort_column(TrafficSort::Share, tr("statistics.share")),
                        )),
                )
                .child(
                    v_flex()
                        .id("traffic-rank")
                        .flex_1()
                        .min_h_0()
                        .pr_2()
                        .overflow_y_scrollbar()
                        .children(ranks.iter().enumerate().map(|(index, rank)| {
                            let name = rank_name(state, dimension, &rank.key);
                            let outbound = rank_name(state, RankBy::Node, &rank.primary);
                            let counts = rank.total;
                            let share = if total(totals) == 0 {
                                0.
                            } else {
                                total(counts) as f32 / total(totals) as f32
                            };
                            let selected = (*rank).clone();
                            let snapshot = report.clone();
                            let process = rank_name(state, RankBy::Process, &rank.process);
                            let label = if dimension == RankBy::Process {
                                process_name(&name).to_owned()
                            } else {
                                name
                            };

                            let subtitle = if dimension == RankBy::Process {
                                process
                            } else if process_name(&process) == process {
                                format!("{} · {process}", tr("statistics.main_process"))
                            } else {
                                format!(
                                    "{} · {} · {process}",
                                    tr("statistics.main_process"),
                                    process_name(&process)
                                )
                            };

                            row(theme, format!("traffic-rank-{tab}-{}", rank.key), 54.)
                                .cursor_pointer()
                                .on_click(move |_, window, cx| {
                                    open(snapshot.clone(), dimension, selected.clone(), window, cx);
                                })
                                .child(cell(
                                    40.,
                                    pill((index + 1).to_string(), None, theme.primary),
                                ))
                                .child(column(
                                    1.55,
                                    v_flex()
                                        .min_w_0()
                                        .flex_1()
                                        .child(truncated_text(label).font_semibold())
                                        .child(
                                            truncated_text(subtitle)
                                                .text_xs()
                                                .text_color(theme.muted_foreground),
                                        ),
                                ))
                                .child(column(
                                    1.1,
                                    pill(outbound, Some(IconName::Globe), theme.primary),
                                ))
                                .child(column(
                                    0.93,
                                    div()
                                        .text_sm()
                                        .child(format!("↑  {}", bytes(counts.upload))),
                                ))
                                .child(column(
                                    0.93,
                                    div()
                                        .text_sm()
                                        .child(format!("↓  {}", bytes(counts.download))),
                                ))
                                .child(column(
                                    0.93,
                                    div().font_semibold().child(bytes(total(counts))),
                                ))
                                .child(column(
                                    1.3,
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .h(px(8.))
                                                .rounded_full()
                                                .bg(theme.muted)
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(relative(share))
                                                        .rounded_full()
                                                        .bg(gradient(
                                                            theme.primary.opacity(0.5),
                                                            theme.primary,
                                                            90.,
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .w(px(48.))
                                                .flex_shrink_0()
                                                .text_right()
                                                .text_sm()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{:.1}%", share * 100.)),
                                        ),
                                ))
                        }))
                        .children(
                            ranks
                                .is_empty()
                                .then(|| empty(tr("statistics.empty"), theme)),
                        ),
                ),
        )
        .into_any_element()
    }
}

fn chart_heading(icon: IconName, title: &'static str, theme: &Theme) -> Div {
    h_flex()
        .gap_2()
        .child(icon_tile(icon, theme.primary))
        .child(div().text_lg().font_semibold().child(title))
}

fn dot(color: Hsla) -> Div {
    div().size(px(9.)).flex_shrink_0().bg(color).rounded_full()
}

fn trend(report: &TrafficReport, range: (i64, i64), theme: &Theme) -> GroupBox {
    let totals = report.total;
    let down = theme.chart_1;
    let up = theme.chart_2;
    let daily = range.1 > range.0;
    let days = range.1 - range.0 + 1;
    let stride = ((days + 29) / 30).max(1);
    let mut series = std::collections::BTreeMap::<i64, Totals>::new();
    for (stamp, counts) in &report.hourly {
        let Some(time) = Local.timestamp_millis_opt(*stamp).single() else {
            continue;
        };
        let index = if daily {
            (i64::from(time.num_days_from_ce()) - range.0) / stride
        } else {
            i64::from(time.hour() / 2)
        };
        let bucket = series.entry(index).or_default();
        bucket.upload += counts.upload;
        bucket.download += counts.download;
    }
    let bucket_count = if daily {
        ((days + stride - 1) / stride) as usize
    } else {
        12
    };
    let points: Vec<_> = (0..bucket_count)
        .map(|index| {
            let label = if daily {
                date(range.0 + index as i64 * stride)
                    .chars()
                    .skip(5)
                    .collect()
            } else {
                format!("{:02}:00", index * 2)
            };
            (
                label,
                series.get(&(index as i64)).copied().unwrap_or_default(),
            )
        })
        .collect();
    let peak = points
        .iter()
        .map(|(_, value)| value.download.max(value.upload))
        .max()
        .unwrap_or(0);
    let unit = if peak >= 1024 * 1024 * 1024 {
        1024. * 1024. * 1024.
    } else {
        1024. * 1024.
    };

    panel(theme, v_flex().p_3().gap_2())
        .flex_basis(px(0.))
        .flex_grow(1.66)
        .child(chart_heading(
            IconName::Activity,
            tr("statistics.trend"),
            theme,
        ))
        .child(
            h_flex().gap_5().children(
                [
                    (tr("connections.download"), totals.download, down),
                    (tr("connections.upload"), totals.upload, up),
                    (
                        tr("statistics.total"),
                        total(totals),
                        theme.blue.opacity(0.55),
                    ),
                ]
                .map(|(label, value, color)| {
                    h_flex()
                        .gap_2()
                        .child(dot(color))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(div().font_bold().text_xl().child(bytes(value)))
                }),
            ),
        )
        .child(
            div().flex_1().min_h_0().w_full().child(
                AreaChart::new(points)
                    .id("traffic-trend")
                    .x(|point| point.0.clone())
                    .y(move |point| point.1.download as f64 / unit)
                    .stroke(down)
                    .fill(gradient(down.opacity(0.35), down.opacity(0.015), 180.))
                    .name(tr("connections.download"))
                    .y(move |point| point.1.upload as f64 / unit)
                    .stroke(up)
                    .fill(gradient(up.opacity(0.27), up.opacity(0.01), 180.))
                    .name(tr("connections.upload"))
                    .natural()
                    .grid(true)
                    .grid_dashed(true)
                    .x_tick_count(bucket_count.min(8))
                    .y_tick_count(4)
                    .point_count(bucket_count)
                    .y_domain(0., (peak as f64 / unit * 1.14).max(1.))
                    .y_tick_format(move |value| bytes((value * unit).max(0.) as u64))
                    .tooltip_value(move |_, _, value| bytes((value * unit) as u64).into()),
            ),
        )
}

fn distribution(report: &TrafficReport, state: &ProfileState, theme: &Theme) -> GroupBox {
    let palette = [
        theme.chart_1,
        theme.chart_2,
        theme.chart_3,
        theme.chart_4,
        theme.chart_5,
        theme.yellow,
    ];
    let sum = total(report.total);
    let slices: Vec<_> = report
        .distribution
        .iter()
        .enumerate()
        .map(|(index, (tag, counts))| {
            (
                rank_name(state, RankBy::Node, tag),
                total(*counts),
                palette[index % palette.len()],
            )
        })
        .filter(|(_, count, _)| *count > 0)
        .collect();
    let body = if slices.is_empty() {
        empty(tr("statistics.empty"), theme)
    } else {
        let pie = PieChart::new(slices.clone())
            .id("traffic-distribution")
            .value(|slice| slice.1 as f32)
            .color(|slice| slice.2)
            .tooltip_name(|slice| slice.0.clone().into())
            .tooltip_value(|slice, _, _| bytes(slice.1).into())
            .inner_radius_ratio(0.68)
            .pad_angle(0.025);
        h_flex()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .w(px(116.))
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(116.)).child(pie))
                    .child(div().text_sm().font_bold().child(bytes(sum)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr("connections.total")),
                    ),
            )
            .child(
                v_flex()
                    .id("traffic-outbounds")
                    .flex_1()
                    .min_w_0()
                    .max_h_full()
                    .overflow_y_scroll()
                    .children(slices.into_iter().map(|(label, value, color)| {
                        h_flex()
                            .h(px(34.))
                            .flex_shrink_0()
                            .gap_2()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(dot(color))
                            .child(column(
                                1.,
                                crate::ui::truncated_text(format!(
                                    "{label} ({:.1}%)",
                                    value as f64 / sum as f64 * 100.
                                ))
                                .text_sm(),
                            ))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_semibold()
                                    .child(bytes(value)),
                            )
                    })),
            )
    };
    panel(theme, v_flex().p_3().gap_2())
        .flex_1()
        .child(chart_heading(
            IconName::Layers,
            tr("statistics.distribution"),
            theme,
        ))
        .child(body)
}

pub(super) fn open(
    report: Arc<TrafficReport>,
    dimension: RankBy,
    rank: Rank,
    window: &mut Window,
    cx: &mut App,
) {
    let title = rank_name(model(cx).read(cx), dimension, &rank.key);
    let details = cx.new(|cx| {
        let placeholder = match dimension {
            RankBy::Domain => tr("statistics.search_addresses"),
            _ => tr("statistics.search_hosts"),
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&search, |view: &mut Details, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.rows.clear();
                view.has_more = false;
                view.load(true, cx);
            }
        });
        let mut view = Details {
            report,
            dimension,
            rank,
            search,
            _subscription: subscription,
            rows: Vec::new(),
            has_more: false,
            pending: None,
            failed: false,
        };
        view.load(false, cx);
        view
    });
    window.open_sheet(cx, move |sheet, _, _| {
        sheet
            .size(px(SHEET_WIDTH))
            .title(title.clone())
            .child(details.clone())
    });
}

struct Details {
    report: Arc<TrafficReport>,
    dimension: RankBy,
    rank: Rank,
    search: Entity<InputState>,
    _subscription: Subscription,
    rows: Vec<Detail>,
    has_more: bool,
    pending: Option<Task<()>>,
    failed: bool,
}

impl Details {
    fn load(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let report = self.report.clone();
        let dimension = self.dimension;
        let key = self.rank.key.clone();
        let offset = self.rows.len();
        let search = self.search.read(cx).value().to_string();
        let executor = cx.background_executor().clone();
        self.failed = false;
        self.pending = Some(cx.spawn(async move |view, cx| {
            if debounce {
                executor.timer(Duration::from_millis(200)).await;
            }
            let result = executor
                .spawn(async move { report.details(dimension, &key, &search, offset) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.pending = None;
                match result {
                    Ok(page) => {
                        view.rows.extend(page.rows);
                        view.has_more = page.has_more;
                    }
                    Err(error) => {
                        view.failed = true;
                        crate::backend::report(
                            cx,
                            None,
                            viabox_core::CoreError::Statistics(error).into(),
                        );
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn subtitle(&self, detail: &Detail, state: &ProfileState) -> String {
        match self.dimension {
            RankBy::Domain | RankBy::Process => format!(
                "{} · {}",
                rank_name(state, RankBy::Node, &detail.node),
                matched_rule(&detail.rule)
            ),
            RankBy::Node => format!(
                "{} · {}",
                tr("statistics.main_rule"),
                matched_rule(&detail.rule)
            ),
            RankBy::Rule => format!(
                "{} · {}",
                tr("statistics.main_node"),
                rank_name(state, RankBy::Node, &detail.node)
            ),
        }
    }

    fn detail_row(
        &self,
        index: usize,
        detail: &Detail,
        state: &ProfileState,
        theme: &Theme,
    ) -> impl IntoElement {
        let sum = total(self.rank.total);
        let share = if sum == 0 {
            0.
        } else {
            total(detail.total) as f64 / sum as f64
        };
        let target = if detail.target.is_empty() {
            tr("statistics.unknown").to_owned()
        } else {
            detail.target.clone()
        };
        let subtitle = self.subtitle(detail, state);
        let subtitle = if self.dimension == RankBy::Process {
            subtitle
        } else {
            let process = rank_name(state, RankBy::Process, &detail.process);
            if process_name(&process) == process {
                format!("{process} · {subtitle}")
            } else {
                format!("{} · {subtitle} · {process}", process_name(&process))
            }
        };

        row(theme, ("traffic-detail", index), 64.)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(truncated_text(target).font_semibold())
                    .child(
                        truncated_text(subtitle)
                            .text_xs()
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                v_flex()
                    .items_end()
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(72.))
                                    .h(px(5.))
                                    .rounded_full()
                                    .bg(theme.muted)
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(theme.primary)
                                            .w(relative(share as f32)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(52.))
                                    .text_right()
                                    .text_sm()
                                    .font_semibold()
                                    .child(format!("{:.1}%", share * 100.)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "↑ {}   ↓ {}",
                                bytes(detail.total.upload),
                                bytes(detail.total.download)
                            )),
                    ),
            )
    }
}

impl Render for Details {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = model(cx).read(cx);
        let totals = self.rank.total;
        let count_label = if self.dimension == RankBy::Domain {
            tr("statistics.endpoints")
        } else {
            tr("statistics.targets")
        };
        let loading = self.pending.is_some();
        let owner = cx.weak_entity();
        v_flex()
            .w_full()
            .gap_3()
            .py_2()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .rounded_md()
                    .bg(theme.primary.opacity(0.055))
                    .p_3()
                    .children(
                        [
                            (tr("connections.upload"), bytes(totals.upload)),
                            (tr("connections.download"), bytes(totals.download)),
                            (tr("statistics.total"), bytes(total(totals))),
                            (count_label, self.rank.targets.to_string()),
                        ]
                        .map(|(label, value)| {
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(label),
                                )
                                .child(div().text_sm().font_semibold().child(value))
                        }),
                    ),
            )
            .child(
                Input::new(&self.search)
                    .prefix(Icon::new(IconName::Search))
                    .cleanable(true),
            )
            .child(
                v_flex().w_full().children(
                    self.rows
                        .iter()
                        .enumerate()
                        .map(|(i, row)| self.detail_row(i, row, state, theme)),
                ),
            )
            .children((self.rows.is_empty() && loading).then(|| {
                v_flex()
                    .gap_2()
                    .children((0..4).map(|_| Skeleton::new().h(px(48.))))
            }))
            .children(
                (self.rows.is_empty() && !loading && !self.failed)
                    .then(|| empty(tr("statistics.no_matches"), theme)),
            )
            .children((self.has_more || self.failed).then(|| {
                let label = if self.failed {
                    tr("statistics.retry")
                } else {
                    tr("statistics.more")
                };
                action("traffic-more", IconName::ChevronDown, label, false, theme)
                    .w_full()
                    .loading(loading)
                    .on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            if view.pending.is_none() {
                                view.load(false, cx);
                            }
                        });
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_display_names_keep_raw_filters_separate_from_labels() {
        let state = ProfileState::fixture();
        assert_eq!(
            rank_name(&state, RankBy::Rule, ""),
            tr("connections.fallback")
        );
        assert_eq!(
            rank_name(&state, RankBy::Rule, "rule_set=geoip-cn"),
            "rule_set=geoip-cn"
        );
        assert_eq!(rank_name(&state, RankBy::Node, "direct"), tr("tray.direct"));
        assert_eq!(
            rank_name(&state, RankBy::Node, "node-101"),
            state.nodes[0].name
        );
        assert_eq!(
            rank_name(&state, RankBy::Node, "group-21"),
            state.group_name(Some(21))
        );
        assert_eq!(rank_name(&state, RankBy::Node, ""), "—");
    }
}
