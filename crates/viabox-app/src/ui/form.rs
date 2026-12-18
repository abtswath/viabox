use super::*;
use gpui_kit::{
    Subscription,
    component::{combobox::ComboboxEvent, input::InputEvent, select::SelectEvent},
};

pub enum Field {
    Text(&'static str, String),
    RequestHeaders(viabox_core::RequestHeaders),
    File(&'static str, String),
    Choice(&'static str, Vec<String>, usize),
    IconChoice(&'static str, Vec<(&'static str, IconName)>, usize),
    Multiple(&'static str, Vec<String>, Vec<usize>),
    VisibleWhen {
        choice: usize,
        selected: Vec<usize>,
        field: Box<Field>,
    },
}

impl Field {
    pub fn visible_when(self, choice: usize, selected: usize) -> Self {
        self.visible_when_any(choice, vec![selected])
    }

    pub fn visible_when_any(self, choice: usize, selected: Vec<usize>) -> Self {
        Self::VisibleWhen {
            choice,
            selected,
            field: Box::new(self),
        }
    }
}

enum Control {
    Text(&'static str, Entity<InputState>),
    RequestHeaders(Entity<TextareaState>),
    File(&'static str, Entity<String>),
    Choice(&'static str, Entity<ChoiceState>),
    Multiple(
        &'static str,
        Entity<ComboboxState<SearchableVec<ChoiceOption>>>,
    ),
}

#[derive(Clone)]
pub(crate) struct ChoiceOption {
    label: SharedString,
    index: usize,
    icon: Option<IconName>,
}

impl ChoiceOption {
    fn display(&self) -> impl IntoElement {
        h_flex()
            .gap_2()
            .children(self.icon.clone().map(|icon| Icon::new(icon).size(px(16.))))
            .child(self.label.clone())
    }
}

impl SearchableListItem for ChoiceOption {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &usize {
        &self.index
    }

    fn display_title(&self) -> Option<AnyElement> {
        self.icon
            .as_ref()
            .map(|_| self.display().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.display()
    }
}

pub(crate) type ChoiceState = SelectState<SearchableVec<ChoiceOption>>;

pub(crate) fn choice_state(
    options: Vec<String>,
    selected: usize,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ChoiceState> {
    let searchable = options.len() > 6;
    cx.new(|cx| {
        SelectState::new(
            choice_options(options),
            Some(IndexPath::new(selected)),
            window,
            cx,
        )
        .searchable(searchable)
    })
}

fn choice_options(options: Vec<String>) -> SearchableVec<ChoiceOption> {
    SearchableVec::new(
        options
            .into_iter()
            .enumerate()
            .map(|(index, label)| ChoiceOption {
                label: label.into(),
                index,
                icon: None,
            })
            .collect::<Vec<_>>(),
    )
}

struct EditForm {
    controls: Vec<Control>,
    visibility: Vec<Option<(usize, Vec<usize>)>>,
    preview: Option<FormPreview>,
    error: Option<FormError>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Debug)]
pub struct FormError {
    pub field: Option<usize>,
    pub message: String,
}

impl FormError {
    pub fn field(index: usize, message: impl Into<String>) -> Self {
        Self {
            field: Some(index),
            message: message.into(),
        }
    }

    pub fn submit(message: String) -> Self {
        Self {
            field: None,
            message,
        }
    }
}

pub enum Value {
    Text(String),
    File(String),
    Choice(usize),
    Multiple(Vec<usize>),
}

impl Value {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(value) => value.trim(),
            Self::File(path) => path,
            _ => unreachable!(),
        }
    }

    pub fn choice(&self) -> usize {
        match self {
            Self::Choice(value) => *value,
            _ => unreachable!(),
        }
    }

    pub fn request_headers(&self) -> Result<viabox_core::RequestHeaders, String> {
        let Self::Text(value) = self else {
            unreachable!()
        };
        viabox_core::parse_request_headers(value)
            .map_err(|line| rust_i18n::t!("ui.header", line = line).into_owned())
    }

    pub fn multiple(&self) -> &[usize] {
        match self {
            Self::Multiple(value) => value,
            _ => unreachable!(),
        }
    }
}

impl EditForm {
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    fn values(&self, cx: &App) -> Vec<Value> {
        self.controls
            .iter()
            .map(|field| match field {
                Control::Text(_, state) => Value::Text(state.read(cx).value().to_string()),
                Control::RequestHeaders(state) => Value::Text(state.read(cx).value().to_string()),
                Control::File(_, path) => Value::File(path.read(cx).clone()),
                Control::Choice(_, choice) => Value::Choice(
                    choice
                        .read(cx)
                        .selected_value()
                        .copied()
                        .unwrap_or_default(),
                ),
                Control::Multiple(_, state) => Value::Multiple(state.read(cx).selected_values()),
            })
            .collect()
    }
}

impl Render for EditForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = Form::vertical().children(
            self.controls
                .iter()
                .zip(&self.visibility)
                .enumerate()
                .filter_map(|(index, (control, visible_when))| {
                    if let Some((choice, selected)) = visible_when
                        && let Control::Choice(_, controller) = &self.controls[*choice]
                        && !controller
                            .read(cx)
                            .selected_value()
                            .is_some_and(|value| selected.contains(value))
                    {
                        return None;
                    }
                    let (label, input): (&str, AnyElement) = match control {
                        Control::Text(label, state) => {
                            (*label, Input::new(state).w_full().into_any_element())
                        }
                        Control::RequestHeaders(state) => (
                            tr("ui.headers"),
                            Textarea::new(state).w_full().h(px(74.)).into_any_element(),
                        ),
                        Control::File(label, path) => {
                            (*label, file_picker(path, cx).into_any_element())
                        }
                        Control::Choice(label, state) => {
                            (*label, Select::new(state).w_full().into_any_element())
                        }
                        Control::Multiple(label, state) => (
                            *label,
                            Combobox::new(state)
                                .placeholder(tr("ui.select"))
                                .check_icon(combobox_check())
                                .w_full()
                                .into_any_element(),
                        ),
                    };
                    let mut field = FormField::new().label(label.to_owned()).child(input);
                    if let Some(error) = &self.error
                        && error.field == Some(index)
                    {
                        field = field.error(error.message.clone());
                    }

                    Some(field)
                }),
        );

        v_flex().gap_3().p_2().child(form).children(
            self.preview
                .as_ref()
                .filter(|_| self.error.is_none())
                .map(|preview| {
                    GroupBox::new()
                        .id("selection-preview")
                        .outline()
                        .child(subtle(preview(&self.values(cx), cx), cx))
                }),
        )
    }
}

type FormPreview = Rc<dyn Fn(&[Value], &App) -> String>;

fn file_picker(path: &Entity<String>, cx: &App) -> Button {
    let current = path.read(cx).clone();
    let path = path.downgrade();
    let label = if current.is_empty() {
        tr("ui.file").to_owned()
    } else {
        current
    };
    Button::new("choose-file")
        .w_full()
        .justify_start()
        .accessibility_label(tr("ui.choose_file"))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    Icon::new(IconName::FolderOpen)
                        .size(px(16.))
                        .flex_shrink_0(),
                )
                .child(div().min_w_0().truncate().child(label)),
        )
        .on_click(move |_, window, cx| {
            let window = window.window_handle();
            let path = path.clone();
            let selection = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(tr("ui.choose_file").into()),
            });
            cx.spawn(async move |cx| {
                let selection = selection.await;
                let _ = window.update(cx, |_, window, cx| match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(selected) = paths.first() {
                            if let Some(selected) = selected.to_str() {
                                let _ = path.update(cx, |path, cx| {
                                    *path = selected.to_owned();
                                    cx.notify();
                                });
                            } else {
                                NOTIFICATIONS.notify(Validation {
                                    cx,
                                    window: window.window_handle(),
                                    text: tr("ui.invalid_path").into(),
                                });
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => NOTIFICATIONS.notify(Validation {
                        cx,
                        window: window.window_handle(),
                        text: tr("ui.dialog_failed").into(),
                    }),
                });
            })
            .detach();
        })
}

pub fn edit_dialog(
    title: &'static str,
    fields: Vec<Field>,
    preview: Option<FormPreview>,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&[Value], &mut App) -> Result<(), FormError> + 'static,
) {
    edit_dialog_with_submit(title, fields, preview, window, cx, move |values, cx| {
        save(values, cx)?;
        Ok(None)
    });
}

type FormSubmission = Result<Option<Task<crate::backend::Result<()>>>, FormError>;

pub fn edit_dialog_with_submit(
    title: &'static str,
    fields: Vec<Field>,
    preview: Option<FormPreview>,
    window: &mut Window,
    cx: &mut App,
    submit: impl Fn(&[Value], &mut App) -> FormSubmission + 'static,
) {
    let (controls, visibility): (Vec<_>, Vec<_>) = fields
        .into_iter()
        .map(|field| {
            let (field, visibility) = match field {
                Field::VisibleWhen {
                    choice,
                    selected,
                    field,
                } => (*field, Some((choice, selected))),
                field => (field, None),
            };
            let control = match field {
                Field::Text(label, value) => Control::Text(
                    label,
                    cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(label)
                            .default_value(value)
                    }),
                ),
                Field::RequestHeaders(headers) => Control::RequestHeaders(cx.new(|cx| {
                    let value = headers
                        .iter()
                        .map(|(name, value)| format!("{name}: {value}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    TextareaState::new(window, cx)
                        .placeholder(tr("ui.header_hint"))
                        .default_value(value)
                })),
                Field::File(label, path) => Control::File(label, cx.new(|_| path)),
                Field::Choice(label, options, selected) => {
                    Control::Choice(label, choice_state(options, selected, window, cx))
                }
                Field::IconChoice(label, options, selected) => {
                    let options = options
                        .into_iter()
                        .enumerate()
                        .map(|(index, (label, icon))| ChoiceOption {
                            label: label.into(),
                            index,
                            icon: Some(icon),
                        })
                        .collect::<Vec<_>>();
                    Control::Choice(
                        label,
                        cx.new(|cx| {
                            SelectState::new(
                                SearchableVec::new(options),
                                Some(IndexPath::new(selected)),
                                window,
                                cx,
                            )
                            .searchable(false)
                        }),
                    )
                }
                Field::Multiple(label, options, selected) => Control::Multiple(
                    label,
                    cx.new(|cx| {
                        let selected = selected.into_iter().map(IndexPath::new).collect::<Vec<_>>();
                        ComboboxState::new(choice_options(options), selected, window, cx)
                            .multiple(true)
                            .searchable(true)
                    }),
                ),
                Field::VisibleWhen { .. } => {
                    unreachable!("conditional form fields cannot be nested")
                }
            };
            (control, visibility)
        })
        .unzip();
    let first = controls.iter().find_map(|control| match control {
        Control::Text(_, input) => Some(input.clone()),
        _ => None,
    });
    let handle = cx.new(|cx: &mut Context<EditForm>| {
        let subscriptions = controls
            .iter()
            .map(|control| match control {
                Control::Text(_, input) => cx.subscribe(input, |form, _, event, cx| {
                    if matches!(event, InputEvent::Change)
                        && (form.error.is_some() || form.preview.is_some())
                    {
                        form.changed(cx);
                    }
                }),
                Control::RequestHeaders(input) => cx.subscribe(input, |form, _, event, cx| {
                    if matches!(event, InputEvent::Change) && form.error.is_some() {
                        form.changed(cx);
                    }
                }),
                Control::File(_, path) => cx.observe(path, |form, _, cx| form.changed(cx)),
                Control::Choice(_, select) => cx
                    .subscribe(select, |form, _, SelectEvent::Confirm(_), cx| {
                        form.changed(cx)
                    }),
                Control::Multiple(_, select) => cx.subscribe(select, |form, _, event, cx| {
                    if matches!(event, ComboboxEvent::Change(_)) {
                        form.changed(cx);
                    }
                }),
            })
            .collect();

        EditForm {
            controls,
            visibility,
            preview,
            error: None,
            _subscriptions: subscriptions,
        }
    });
    let once = Cell::new(true);
    let submit = Rc::new(submit);
    let dialog_id = Rc::new(Cell::new(None));
    let dialog_ref = dialog_id.clone();
    let pending = Rc::new(Cell::new(false));
    let id = window.open_dialog(cx, move |dialog, window, cx| {
        if once.replace(false)
            && let Some(first) = &first
        {
            first.focus_handle(cx).focus(window, cx);
        }
        let read = handle.clone();
        let submit = submit.clone();
        let saving = pending.get();
        let pending = pending.clone();
        let dialog_ref = dialog_ref.clone();
        let close_dialog = dialog_ref.clone();
        let save = Rc::new(move |window: &mut Window, cx: &mut App| {
            if pending.get() {
                return false;
            }
            let values = read.read(cx).values(cx);
            let Some(id) = dialog_ref.get() else {
                return false;
            };
            match submit(&values, cx) {
                Err(error) => {
                    if let Some(index) = error.field {
                        read.update(cx, |form, cx| {
                            match &form.controls[index] {
                                Control::Text(_, input) => input.focus_handle(cx).focus(window, cx),
                                Control::RequestHeaders(input) => {
                                    input.focus_handle(cx).focus(window, cx)
                                }
                                _ => {}
                            }

                            form.error = Some(error);
                            cx.notify();
                        });
                    } else {
                        NOTIFICATIONS.notify(Validation {
                            cx,
                            window: window.window_handle(),
                            text: error.message,
                        });
                    }

                    false
                }
                Ok(None) => true,
                Ok(Some(task)) => {
                    pending.set(true);
                    window.refresh();
                    let pending = pending.clone();
                    let handle = window.window_handle();
                    cx.spawn(async move |cx| {
                        let result = task.await;
                        pending.set(false);
                        cx.update(|cx| {
                            let _ = handle.update(cx, |_, window, cx| {
                                if result.is_ok() {
                                    window.close_dialog_by_id(id, cx);
                                }
                                if let Err(error) = result {
                                    NOTIFICATIONS.notify(Failure {
                                        cx,
                                        window: Some(window.window_handle()),
                                        error,
                                    });
                                }
                                window.refresh();
                            });
                        });
                    })
                    .detach();
                    false
                }
            }
        });
        let save_on_enter = save.clone();
        dialog
            .title(title)
            .width(px(EDIT_DIALOG_WIDTH))
            .keyboard(!saving)
            .overlay_closable(!saving)
            .close_button(!saving)
            .on_ok(move |_, window, cx| save_on_enter(window, cx))
            .child(handle.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel-form")
                            .label(tr("common.cancel"))
                            .disabled(saving)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("save-form")
                            .label(if saving {
                                tr("ui.saving")
                            } else {
                                tr("common.save")
                            })
                            .primary()
                            .loading(saving)
                            .on_click(move |_, window, cx| {
                                if save(window, cx)
                                    && let Some(id) = close_dialog.get()
                                {
                                    window.close_dialog_by_id(id, cx);
                                }
                            }),
                    ),
            )
    });
    dialog_id.set(Some(id));
}
