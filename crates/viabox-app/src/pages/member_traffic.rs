use crate::notifications::{Failure, NOTIFICATIONS};
use std::{collections::HashMap, time::Duration};

use gpui_kit::{
    Context, Div, IntoElement, ParentElement, Styled, Task,
    assets::IconName,
    component::{Icon, Theme, h_flex, skeleton::Skeleton},
    px,
};
use viabox_core::{
    GroupMember, Id,
    stats::{Counters, MemberBucket},
};

use super::start_of_day;
use crate::{
    backend,
    router::Router,
    state::{bytes, group_member, model, today},
    ui::cell,
};

#[derive(Default)]
pub(super) struct MemberUsage {
    group: Option<Id>,
    values: Option<HashMap<GroupMember, MemberBucket>>,
    task: Option<Task<()>>,
    failed: bool,
}

pub(super) trait MemberList: Sized + 'static {
    fn usage(&mut self) -> (&mut Option<u64>, &mut MemberUsage);
    fn load_member_traffic(&mut self, group: Option<Id>, cx: &mut Context<Self>) {
        let visit = cx.global::<Router>().state().read(cx).visit();
        let (last, usage) = self.usage();
        if last.replace(visit) != Some(visit) || usage.group != group {
            *usage = MemberUsage {
                group,
                ..Default::default()
            };
        } else if usage.task.is_some()
            || (usage.values.is_some() && !model(cx).read(cx).is_running())
        {
            return;
        }

        let from = start_of_day(today());
        let pending = backend::members(cx, group, from);
        let executor = cx.background_executor().clone();
        usage.task = Some(cx.spawn(async move |this, cx| {
            let result = match pending.await {
                Ok(task) => task
                    .await
                    .map_err(backend::error)
                    .and_then(|result| result.map_err(backend::error)),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |screen, cx| {
                let usage = screen.usage().1;
                match result {
                    Ok(buckets) => {
                        let values = buckets
                            .into_iter()
                            .filter_map(|bucket| Some((group_member(&bucket.tag)?, bucket)))
                            .collect();
                        usage.values = Some(values);
                        usage.failed = false;
                    }
                    Err(error) if !usage.failed => {
                        usage.failed = true;
                        NOTIFICATIONS.notify(Failure {
                            cx,
                            window: None,
                            error,
                        });
                    }
                    Err(_) => {}
                }
                cx.notify();
            });

            executor.timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |screen, cx| {
                screen.usage().1.task = None;
                cx.notify();
            });
        }));
    }
}

impl MemberUsage {
    pub(super) fn cells(&self, member: GroupMember, theme: &Theme) -> [Div; 2] {
        let Some(values) = &self.values else {
            return std::array::from_fn(|_| {
                if self.failed {
                    cell(142., "—")
                } else {
                    cell(142., Skeleton::new().w(px(96.)).h(px(12.)))
                }
            });
        };
        let counts = values
            .get(&member)
            .map(|traffic| [traffic.today, traffic.total])
            .unwrap_or_default();
        counts.map(|totals| cell(142., traffic_cell(totals, theme)))
    }
}

fn traffic_cell(totals: Counters, theme: &Theme) -> impl IntoElement {
    h_flex()
        .gap_2()
        .text_xs()
        .whitespace_nowrap()
        .child(
            h_flex()
                .gap_1()
                .child(
                    Icon::new(IconName::Download)
                        .size(px(13.))
                        .text_color(theme.blue),
                )
                .child(bytes(totals.download)),
        )
        .child(
            h_flex()
                .gap_1()
                .child(
                    Icon::new(IconName::Upload)
                        .size(px(13.))
                        .text_color(theme.primary),
                )
                .child(bytes(totals.upload)),
        )
}
