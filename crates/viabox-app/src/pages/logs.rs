use crate::i18n::tr;
use crate::state::{Level, LogEntry};
use crate::ui::{action, page, panel};
use gpui_kit::{
    AppContext, Context, IntoElement, ParentElement, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme,
        button::Button,
        h_flex,
        input::{Editor, EditorState},
        menu::{DropdownMenu, PopupMenuItem},
        switch::Switch,
        v_flex,
    },
    px, relative,
};
use gpui_kit::{Entity, Render, Subscription};
use viabox_core::Id;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LogSource {
    All,
    Application,
    Engine,
}

impl LogSource {
    fn label(self) -> &'static str {
        match self {
            Self::All => tr("logs.sources"),
            Self::Application => tr("logs.application"),
            Self::Engine => tr("logs.engine"),
        }
    }

    fn matches(self, entry: &LogEntry) -> bool {
        match self {
            Self::All => true,
            Self::Application => !entry.engine,
            Self::Engine => entry.engine,
        }
    }
}

pub struct LogsPage {
    editor: Option<Entity<EditorState>>,
    mounted: bool,
    subscriptions: Vec<Subscription>,
    log_levels: [bool; 4],
    log_source: LogSource,
    log_filter_changed: bool,
    follow: bool,
    jump_logs: bool,
    log_bounds: Option<(Id, Id)>,
}

impl LogsPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            editor: None,
            log_levels: [true; 4],
            log_source: LogSource::All,
            log_filter_changed: false,
            follow: true,
            jump_logs: false,
            log_bounds: None,
        }
    }
}

impl Render for LogsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::logs(cx), |_, _, cx| cx.notify()));
        }
        let editor = self
            .editor
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language("log")
                        .soft_wrap(false)
                        .searchable(true)
                })
            })
            .clone();

        let handle = crate::state::logs(cx);
        let levels = self.log_levels;
        let source = self.log_source;
        let entries = handle
            .read(cx)
            .logs
            .iter()
            .filter(|entry| levels[entry.level as usize] && source.matches(entry));
        let bounds = entries.clone().next().map(|first| {
            (
                first.id,
                entries.clone().next_back().map_or(first.id, |last| last.id),
            )
        });
        let update = self.log_filter_changed || self.log_bounds != bounds;
        if update || self.jump_logs {
            let follow = self.follow;
            let jump = self.jump_logs;
            let same_start = !self.log_filter_changed
                && self
                    .log_bounds
                    .zip(bounds)
                    .is_some_and(|(previous, next)| previous.0 == next.0);
            let value = update.then(|| entries.map(line).collect::<Vec<_>>().join("\n"));
            editor.update(cx, |state, cx| {
                let follow = follow && !state.search_session().is_active();
                let scroll = state.scroll_y_f64();
                if let Some(value) = value {
                    let selection = same_start.then(|| state.selections());
                    state.set_value(value, window, cx);
                    if let Some(selection) = selection {
                        state.set_selections(selection, cx);
                    }
                }
                state.set_scroll_y_f64(if jump || follow { -1_000_000. } else { scroll }, cx);
            });
        }
        self.log_bounds = bounds;
        self.log_filter_changed = false;
        self.jump_logs = false;

        let theme = cx.theme();
        let count = levels.into_iter().filter(|selected| *selected).count();
        let filter_label = match count {
            0 => tr("logs.none").to_owned(),
            4 => tr("common.all").to_owned(),
            _ => rust_i18n::t!("logs.selected", count = count).into_owned(),
        };
        let filter_owner = cx.weak_entity();
        let follow_owner = filter_owner.clone();
        let source_owner = filter_owner.clone();
        let jump_owner = filter_owner.clone();
        let search = editor.clone();

        let filter = Button::new("log-filter")
            .outline()
            .label(filter_label)
            .child(IconName::ChevronDown)
            .h(px(38.))
            .min_w(px(114.))
            .accessibility_label(tr("logs.filter_level"))
            .dropdown_menu(move |menu, _, cx| {
                let levels = filter_owner
                    .upgrade()
                    .map_or(levels, |view| view.read(cx).log_levels);
                let all_selected = levels.into_iter().all(|selected| selected);
                let all_owner = filter_owner.clone();
                let mut menu = menu
                    .item(
                        PopupMenuItem::new(tr("common.all"))
                            .checked(all_selected)
                            .on_click(move |_, _, cx| {
                                let _ = all_owner.update(cx, |view, cx| {
                                    view.log_levels.fill(!all_selected);
                                    view.log_filter_changed = true;
                                    cx.notify();
                                });
                            }),
                    )
                    .separator();
                for (index, level) in Level::ALL.into_iter().enumerate() {
                    let owner = filter_owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(level.name().to_uppercase())
                            .checked(levels[index])
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |view, cx| {
                                    view.log_levels[index] = !view.log_levels[index];
                                    view.log_filter_changed = true;
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });

        let source_filter = Button::new("log-source")
            .outline()
            .label(source.label())
            .child(IconName::ChevronDown)
            .h(px(38.))
            .accessibility_label(tr("logs.filter_source"))
            .dropdown_menu(move |menu, _, cx| {
                let current = source_owner
                    .upgrade()
                    .map_or(source, |view| view.read(cx).log_source);
                [LogSource::All, LogSource::Application, LogSource::Engine]
                    .into_iter()
                    .fold(menu, |menu, source| {
                        let owner = source_owner.clone();
                        menu.item(
                            PopupMenuItem::new(source.label())
                                .checked(current == source)
                                .on_click(move |_, _, cx| {
                                    let _ = owner.update(cx, |view, cx| {
                                        view.log_source = source;
                                        view.log_filter_changed = true;
                                        cx.notify();
                                    });
                                }),
                        )
                    })
            });

        page()
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(h_flex().gap_2().child(filter).child(source_filter))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Switch::new("follow-logs")
                                    .label(tr("logs.follow"))
                                    .checked(self.follow)
                                    .on_change(move |enabled, _, cx| {
                                        let _ = follow_owner.update(cx, |view, cx| {
                                            view.follow = *enabled;
                                            view.jump_logs = *enabled;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                action(
                                    "jump-logs",
                                    IconName::ArrowDown,
                                    tr("logs.bottom"),
                                    false,
                                    theme,
                                )
                                .on_click(move |_, _, cx| {
                                    let _ = jump_owner.update(cx, |view, cx| {
                                        view.jump_logs = true;
                                        cx.notify();
                                    });
                                }),
                            )
                            .child(
                                action(
                                    "search-logs",
                                    IconName::Search,
                                    tr("common.search"),
                                    false,
                                    theme,
                                )
                                .on_click(move |_, _, cx| {
                                    search.update(cx, |state, cx| {
                                        state.open_search(false, cx);
                                    })
                                }),
                            )
                            .child(
                                action(
                                    "clear-logs",
                                    IconName::Trash,
                                    tr("common.clear"),
                                    false,
                                    theme,
                                )
                                .on_click(move |_, _, cx| {
                                    crate::backend::clear_logs(cx);
                                }),
                            ),
                    ),
            )
            .child(
                panel(theme, v_flex().p_0().gap_0()).flex_1().child(
                    Editor::new(&editor)
                        .aria_label(tr("logs.content"))
                        .bordered(false)
                        .readonly(true)
                        .h(relative(1.)),
                ),
            )
    }
}

fn line(entry: &LogEntry) -> String {
    let source = if entry.engine { "sing-box" } else { "via-box" };
    format!(
        "{}  {:5}  [{}]  {}",
        entry.time,
        entry.level.name().to_uppercase(),
        source,
        entry.text
    )
}
