use super::*;

pub fn header(theme: &Theme) -> Div {
    h_flex()
        .h(px(38.))
        .flex_shrink_0()
        .gap_2()
        .px_3()
        .rounded_md()
        .bg(theme.tokens.table_head.background)
        .text_sm()
        .font_medium()
        .text_color(theme.table_head_foreground)
}

pub(crate) fn header_button(
    id: impl Into<ElementId>,
    label: &'static str,
    icon: IconName,
    active: bool,
    theme: &Theme,
) -> Button {
    let color = if active {
        theme.primary
    } else {
        theme.muted_foreground
    };
    Button::new(id)
        .ghost()
        .h(px(28.))
        .px_0()
        .w_full()
        .justify_start()
        .accessibility_label(label)
        .child(
            h_flex()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(color)
                        .child(label),
                )
                .child(
                    Icon::new(icon)
                        .size(px(12.))
                        .flex_shrink_0()
                        .text_color(color),
                ),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SortDirection {
    Descending,
    Ascending,
}

impl SortDirection {
    pub(crate) fn next(current: Option<Self>) -> Option<Self> {
        match current {
            None => Some(Self::Descending),
            Some(Self::Descending) => Some(Self::Ascending),
            Some(Self::Ascending) => None,
        }
    }

    pub(crate) fn apply(self, order: Ordering) -> Ordering {
        match self {
            Self::Descending => order.reverse(),
            Self::Ascending => order,
        }
    }
}

pub(crate) fn sort_header(
    id: impl Into<ElementId>,
    label: &'static str,
    direction: Option<SortDirection>,
    theme: &Theme,
) -> Button {
    let (icon, description) = match direction {
        None => (IconName::ChevronsUpDown, tr("ui.sort_desc")),
        Some(SortDirection::Descending) => (IconName::ArrowDown, tr("ui.sort_asc")),
        Some(SortDirection::Ascending) => (IconName::ArrowUp, tr("ui.sort_clear")),
    };
    header_button(id, label, icon, direction.is_some(), theme)
        .tooltip(format!("{label} · {description}"))
}

pub(crate) fn sort_delays<T>(
    items: &mut [T],
    direction: Option<SortDirection>,
    delay: impl Fn(&T) -> Option<u32>,
) {
    if let Some(direction) = direction {
        items.sort_by_cached_key(|item| {
            let delay = delay(item);
            (
                delay.is_none(),
                delay.map(|delay| match direction {
                    SortDirection::Ascending => delay,
                    SortDirection::Descending => u32::MAX - delay,
                }),
            )
        });
    }
}

#[cfg(test)]
mod sorting_tests {
    use super::{SortDirection, sort_delays};

    #[test]
    fn sort_cycles_back_to_the_default_order() {
        let descending = SortDirection::next(None);
        assert_eq!(descending, Some(SortDirection::Descending));
        let ascending = SortDirection::next(descending);
        assert_eq!(ascending, Some(SortDirection::Ascending));
        assert_eq!(SortDirection::next(ascending), None);
    }

    #[test]
    fn untested_members_stay_last_for_both_delay_directions() {
        let mut delays = [Some(25), None, Some(42)];
        sort_delays(&mut delays, Some(SortDirection::Descending), |delay| *delay);
        assert_eq!(delays, [Some(42), Some(25), None]);
        sort_delays(&mut delays, Some(SortDirection::Ascending), |delay| *delay);
        assert_eq!(delays, [Some(25), Some(42), None]);
    }
}

pub(crate) fn header_filter<const N: usize>(
    id: &'static str,
    label: &'static str,
    options: [&'static str; N],
    selected: usize,
    theme: &Theme,
    select: impl Fn(usize, &mut App) + 'static,
) -> impl IntoElement {
    let select = Rc::new(select);
    header_button(id, label, IconName::ListFilter, selected != 0, theme)
        .tooltip(format!("{label} · {}", options[selected]))
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
            for (index, label) in options.iter().copied().enumerate() {
                let select = select.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(index == selected)
                        .on_click(move |_, _, cx| select(index, cx)),
                );
            }
            menu
        })
}

pub fn row(theme: &Theme, id: impl Into<ElementId>, height: f32) -> Stateful<Div> {
    let hover = theme.primary.opacity(0.055);
    h_flex()
        .id(id)
        .h(px(height))
        .flex_shrink_0()
        .gap_2()
        .px_3()
        .border_b_1()
        .border_color(theme.border.opacity(0.8))
        .hover(move |style| style.bg(hover))
}
