use crate::{i18n::tr, state::Level};
use std::{cell::Cell, cmp::Ordering, rc::Rc};

use gpui_kit::{
    Anchor, AnyElement, App, AppContext, Context, Div, ElementId, Entity, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Task, Window,
    assets::IconName,
    base::Disableable,
    base::StyledExt,
    component::{
        ActiveTheme, Icon, IndexPath, Theme, WindowExt,
        button::{Button, ButtonVariant, ButtonVariants},
        combobox::{Combobox, ComboboxState},
        dialog::DialogFooter,
        form::{Field as FormField, Form},
        group_box::{GroupBox, GroupBoxVariants},
        h_flex,
        input::{Input, InputState, Textarea, TextareaState},
        menu::{DropdownMenu, PopupMenuItem},
        notification::Notification,
        searchable_list::SearchableListItem,
        select::{SearchableVec, Select, SelectState},
        tooltip::Tooltip,
        v_flex,
    },
    div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder,
    px,
};

pub const SHEET_WIDTH: f32 = 480.;
pub const EDIT_DIALOG_WIDTH: f32 = 600.;

pub(crate) fn combobox_check() -> Icon {
    Icon::new(IconName::Check).mr_3()
}

pub fn page() -> Div {
    v_flex().size_full().min_h_0().min_w_0().gap_4().p_5()
}

pub fn subtle(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn toast(window: &mut Window, cx: &mut App, result: Result<(), String>) {
    if let Err(message) = result {
        notify(window, cx, Level::Error, message);
    }
}

pub(crate) fn notify(window: &mut Window, cx: &mut App, level: Level, message: String) {
    let notification = match level {
        Level::Error => Notification::error(message),
        Level::Warn => Notification::warning(message),
        _ => Notification::success(message),
    };
    window.push_notification(notification.autohide(true), cx);
}

pub(crate) fn show_failure(window: &mut Window, cx: &mut App, failure: crate::error::AppError) {
    crate::state::logs(cx).update(cx, |model, cx| {
        model.log(false, Level::Error, failure.diagnostic());
        cx.notify();
    });
    notify(window, cx, Level::Error, failure.to_string());
}

pub(crate) fn after_input_blur(
    window: &mut Window,
    cx: &mut App,
    action: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    if window.focused(cx).is_none() {
        action(window, cx);
        return;
    }

    cx.global::<crate::backend::Backend>().record_input();
    window.blur(cx);
    window.on_next_frame(|window, _| window.on_next_frame(action));
}

mod form;
pub use form::*;
mod dialog;
pub use dialog::*;
pub fn panel(theme: &Theme, content: Div) -> GroupBox {
    GroupBox::new()
        .outline()
        .grid()
        .grid_rows(1)
        .grid_cols(1)
        .min_w_0()
        .min_h_0()
        .content_style(
            content
                .flex_1()
                .min_h_0()
                .rounded(px(13.))
                .bg(theme.group_box.opacity(0.88))
                .overflow_hidden()
                .style()
                .clone(),
        )
}

pub(crate) fn detail_field(label: &'static str, value: impl IntoElement, theme: &Theme) -> Div {
    v_flex()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(value)
}

pub fn icon_tile(icon: IconName, color: Hsla) -> Div {
    h_flex()
        .size(px(36.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(10.))
        .bg(color.opacity(0.10))
        .child(Icon::new(icon).size(px(20.)).text_color(color))
}

mod table;
pub use table::*;
pub fn gradient(from: Hsla, to: Hsla, degrees: f32) -> gpui_kit::Background {
    linear_gradient(
        degrees,
        linear_color_stop(from, 0.),
        linear_color_stop(to, 1.),
    )
}

pub fn action(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &Theme,
) -> Button {
    let button = Button::new(id)
        .icon(icon)
        .label(label)
        .h(px(38.))
        .px_3()
        .rounded_md()
        .font_medium();

    if primary {
        button.primary()
    } else {
        button
            .outline()
            .bg(theme.group_box.opacity(0.7))
            .border_color(theme.border)
            .text_color(theme.foreground)
    }
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    color: Hsla,
) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .size(px(28.))
        .text_color(color)
        .tooltip(label)
        .accessibility_label(label)
}

pub fn tabs(
    id: &'static str,
    labels: impl IntoIterator<Item = (IconName, &'static str)>,
    selected: usize,
    theme: &Theme,
    on_change: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    let on_change = std::rc::Rc::new(on_change);
    h_flex()
        .gap_1()
        .p_0p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.group_box.opacity(0.65))
        .children(
            labels
                .into_iter()
                .enumerate()
                .map(|(index, (icon, label))| {
                    let click = on_change.clone();
                    let active = index == selected;
                    let button = Button::new((id, index))
                        .ghost()
                        .label(label)
                        .h(px(33.))
                        .px_3()
                        .rounded_md()
                        .font_medium()
                        .when(icon != IconName::Minus, |button| button.icon(icon))
                        .text_color(if active {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        })
                        .on_click(move |_, window, cx| click(index, window, cx));

                    if active {
                        button.bg(theme.primary.opacity(0.13))
                    } else {
                        button
                    }
                }),
        )
}

pub fn cell(width: f32, child: impl IntoElement) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .min_w_0()
        .truncate()
        .child(child)
}

pub fn column(grow: f32, child: impl IntoElement) -> Div {
    div()
        .flex_basis(px(0.))
        .flex_grow(grow)
        .min_w_0()
        .truncate()
        .child(child)
}

#[track_caller]
pub(crate) fn truncated_text(text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    let line = std::panic::Location::caller().line() as usize;
    div()
        .id(("truncated-text", line))
        .min_w_0()
        .truncate()
        .child(text.clone())
        .tooltip(move |window, cx| {
            Tooltip::new(text.clone())
                .max_w(px(520.))
                .whitespace_normal()
                .build(window, cx)
        })
}

pub fn pill(label: impl Into<SharedString>, icon: Option<IconName>, color: Hsla) -> Div {
    h_flex().max_w_full().child(
        h_flex()
            .min_w_0()
            .gap_1p5()
            .h(px(24.))
            .px_2()
            .rounded_full()
            .bg(color.opacity(0.105))
            .text_color(color)
            .text_xs()
            .font_semibold()
            .children(icon.map(|name| Icon::new(name).size(px(14.)).text_color(color)))
            .child(div().min_w_0().truncate().child(label.into())),
    )
}

pub fn empty(message: &'static str, theme: &Theme) -> Div {
    h_flex()
        .w_full()
        .justify_center()
        .py_8()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(message)
}

pub struct DragPreview(String);

impl DragPreview {
    pub fn new(label: String, cx: &mut App) -> Entity<Self> {
        cx.new(|_| Self(label))
    }
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        pill(self.0.clone(), Some(IconName::GripVertical), theme.primary).bg(theme.group_box)
    }
}

pub use viabox_core::reorder;
