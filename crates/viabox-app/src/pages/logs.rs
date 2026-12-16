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
use std::fmt::Write;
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
    follow: bool,
    jump_logs: bool,
    rendered: Vec<(Id, usize)>,
}

impl LogsPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            editor: None,
            log_levels: [true; 4],
            log_source: LogSource::All,
            follow: true,
            jump_logs: false,
            rendered: Vec::new(),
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
        let update = log_update(&mut self.rendered, entries);
        if update.is_some() || self.jump_logs {
            let follow = self.follow;
            let jump = self.jump_logs;
            editor.update(cx, |state, cx| {
                let follow = follow && !state.search_session().is_active();
                let scroll = state.scroll_y_f64();

                match update {
                    Some(LogUpdate::Reset(text)) => state.set_value(text, window, cx),
                    Some(LogUpdate::Append { removed, text }) => {
                        let mut selections = state.selections();
                        if removed > 0 {
                            state.set_selected_range(0..removed, cx);
                            state.replace("", window, cx);
                            for (range, _) in &mut selections {
                                range.start = range.start.saturating_sub(removed);
                                range.end = range.end.saturating_sub(removed);
                            }
                        }

                        if !text.is_empty() {
                            let end = state.text().len();
                            state.set_selected_range(end..end, cx);
                            state.insert(text, window, cx);
                        }

                        state.set_selections(selections, cx);
                    }
                    None => {}
                }

                state.set_scroll_y_f64(if jump || follow { -1_000_000. } else { scroll }, cx);
            });
        }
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

#[derive(Debug, PartialEq)]
enum LogUpdate {
    Reset(String),
    Append { removed: usize, text: String },
}

fn log_update<'a>(
    rendered: &mut Vec<(Id, usize)>,
    entries: impl Iterator<Item = &'a LogEntry> + Clone,
) -> Option<LogUpdate> {
    // An engine reset can remove rows in the middle without changing either endpoint.
    let first = entries.clone().next();
    if first.is_none() && rendered.is_empty() {
        return None;
    }

    let mut pending = entries.clone();
    let start = first.and_then(|first| rendered.iter().position(|(id, _)| *id == first.id));
    let overlap = start.filter(|start| {
        rendered[*start..]
            .iter()
            .all(|(id, _)| pending.next().is_some_and(|entry| entry.id == *id))
    });

    let removed = if let Some(start) = overlap {
        rendered.drain(..start).map(|(_, len)| len + 1).sum()
    } else {
        rendered.clear();
        pending = entries;
        0
    };

    let mut text = String::new();
    for entry in pending {
        if !rendered.is_empty() {
            text.push('\n');
        }

        let start = text.len();
        let source = if entry.engine { "sing-box" } else { "via-box" };
        write!(
            text,
            "{}  {:5}  [{}]  {}",
            entry.time,
            entry.level.name().to_uppercase(),
            source,
            entry.text
        )
        .expect("writing to a string cannot fail");
        rendered.push((entry.id, text.len() - start));
    }

    if overlap.is_none() {
        return Some(LogUpdate::Reset(text));
    }

    (removed > 0 || !text.is_empty()).then_some(LogUpdate::Append { removed, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: Id, text: &str) -> LogEntry {
        LogEntry {
            id,
            time: "12:30".into(),
            engine: id == 2,
            level: Level::Info,
            text: text.into(),
        }
    }

    #[test]
    fn log_updates_append_only_new_text_and_trim_evicted_bytes() {
        let logs = [entry(1, "中文\nline"), entry(2, "second"), entry(3, "last")];
        let mut rows = Vec::new();
        assert_eq!(log_update(&mut rows, logs[..0].iter()), None);
        let Some(LogUpdate::Reset(first)) = log_update(&mut rows, logs[..1].iter()) else {
            panic!("expected initial text");
        };

        assert_eq!(
            log_update(&mut rows, logs[..2].iter()),
            Some(LogUpdate::Append {
                removed: 0,
                text: "\n12:30  INFO   [sing-box]  second".into()
            })
        );
        assert_eq!(
            log_update(&mut rows, logs[1..].iter()),
            Some(LogUpdate::Append {
                removed: first.len() + 1,
                text: "\n12:30  INFO   [via-box]  last".into()
            })
        );
        assert_eq!(log_update(&mut rows, logs[1..].iter()), None);
    }

    #[test]
    fn log_updates_detect_removed_middle_rows_and_clear() {
        let logs = [entry(1, "first"), entry(2, "second"), entry(3, "last")];
        let mut rows = Vec::new();
        log_update(&mut rows, logs.iter());
        let filtered = logs.iter().filter(|entry| !entry.engine);
        assert_eq!(
            log_update(&mut rows, filtered),
            Some(LogUpdate::Reset(
                "12:30  INFO   [via-box]  first\n12:30  INFO   [via-box]  last".into()
            ))
        );
        assert_eq!(
            log_update(&mut rows, logs[..0].iter()),
            Some(LogUpdate::Reset(String::new()))
        );
        assert!(rows.is_empty());
    }
}
