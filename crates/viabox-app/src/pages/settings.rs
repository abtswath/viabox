use crate::notifications::{Failure, NOTIFICATIONS, Validation};
use gpui_kit::Render;

use crate::i18n::tr;
use gpui_kit::component::{Sizable, button::Button, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Axis, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
    Subscription, Task, Window,
    base::{Disableable, StyledExt},
    component::{
        ActiveTheme, TITLE_BAR_HEIGHT, Theme, ThemeMode,
        button::{ButtonVariants, Toggle, ToggleGroup},
        input::{
            Editor, EditorState, Input, InputEvent, InputState, NumberInput, Position, Rope,
            Textarea, TextareaState,
        },
        setting::{SettingField, SettingGroup, SettingItem, SettingPage, Settings},
    },
    div, px, relative,
};
use serde_json::Value;
use viabox_core::{
    ConfigOverride, DOWNLOAD_TEST_URLS, IcmpPolicy, LATENCY_TEST_URLS, LogLevel, NetworkSettings,
    PUBLIC_IP_URLS, merge_config,
};

use crate::{
    layout::{CONTENT_MARGIN_REM, content_corners},
    preferences::{cidr, dns_endpoint, parse_hosts},
    state::{change, model, try_change},
    ui::{page, subtle},
};

const TEXTAREA_HEIGHT: f32 = 144.;

pub struct SettingsPage {
    mounted: bool,
    subscriptions: Vec<Subscription>,
    editor: Option<Entity<EditorState>>,
    preview: Option<Entity<EditorState>>,
    output: Option<Entity<Preview>>,
}

impl SettingsPage {
    pub fn new() -> Self {
        Self {
            mounted: false,
            subscriptions: Vec::new(),
            editor: None,
            preview: None,
            output: None,
        }
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.mounted {
            self.mounted = true;
            self.subscriptions
                .push(cx.observe(&crate::state::model(cx), |_, _, cx| cx.notify()));
            self.subscriptions
                .push(cx.observe(&crate::state::desktop(cx), |_, _, cx| cx.notify()));
        }
        let draft = if let Some(editor) = &self.editor {
            editor.clone()
        } else {
            let handle = model(cx);
            let initial = pretty(&handle.read(cx).extension);
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("json")
                    .searchable(true)
                    .default_value(initial)
            });
            self.subscriptions
                .push(cx.observe(&editor, |_, _, cx| cx.notify()));
            self.editor = Some(editor.clone());
            editor
        };
        let preview = self
            .preview
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language("json")
                        .searchable(true)
                })
            })
            .clone();
        let output = if let Some(output) = &self.output {
            output.clone()
        } else {
            let output = cx.new(|_| Preview::default());
            self.subscriptions
                .push(cx.observe(&output, |_, _, cx| cx.notify()));
            self.output = Some(output.clone());
            output
        };
        let state = model(cx).read(cx);
        let profile = state.profile.clone();
        let dir = state.core_dir.join("engine");
        let text = draft.read(cx).text();
        if !output.read(cx).matches(&profile, text) {
            let text = text.clone();
            output.update(cx, |out, cx| out.schedule(profile, dir, text, cx));
        }
        page()
            .p_0()
            .child(settings_panel(output, draft, preview, model(cx).read(cx)))
    }
}

fn extension_group(
    output: Entity<Preview>,
    draft: Entity<EditorState>,
    preview: Entity<EditorState>,
) -> SettingGroup {
    SettingGroup::new().item(SettingItem::render(move |_, window, cx| {
        let current = output.read(cx);
        let overrides = current.overrides.clone();
        let issue = current.error.clone();
        if preview.read(cx).text() != current.text.as_ref() {
            let value = current.text.clone();
            let lines = current.fold_lines;
            let previous = current.displayed_folds;
            preview.update(cx, |editor, cx| {
                let folds = lines
                    .into_iter()
                    .zip(previous)
                    .filter_map(|(next, old)| {
                        if let Some(old) = old
                            && editor.display_map().is_fold_candidate(old)
                            && !editor.display_map().is_folded_at(old)
                        {
                            return None;
                        }

                        next
                    })
                    .collect::<Vec<_>>();

                editor.set_value(value, window, cx);
                editor.set_initial_folded_lines(folds, cx);
            });
            output.update(cx, |out, _| out.displayed_folds = lines);
        }

        let format = draft.clone();
        let save = draft.clone();
        let group_padding = window.rem_size() * 2.;
        let page_margin = window.rem_size() * (2. * CONTENT_MARGIN_REM);
        let height = (window.viewport_size().height
            - TITLE_BAR_HEIGHT
            - page_margin
            - group_padding
            - px(4.))
        .max(px(280.));
        let editors = h_flex()
            .flex_1()
            .min_h_0()
            .gap_4()
            .items_stretch()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_between()
                            .h(px(30.))
                            .flex_shrink_0()
                            .child(div().font_semibold().child(tr("settings.json")))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("pretty-json")
                                            .label(tr("settings.format"))
                                            .small()
                                            .outline()
                                            .on_click(move |_, window, cx| {
                                                if let Some(value) = parse(&format, window, cx) {
                                                    format.update(cx, |editor, cx| {
                                                        editor.set_value(pretty(&value), window, cx)
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("save-json")
                                            .label(tr("common.save"))
                                            .small()
                                            .primary()
                                            .on_click(move |_, window, cx| {
                                                if let Some(value) = parse(&save, window, cx) {
                                                    change(cx, |model| model.extension = value);
                                                }
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Editor::new(&draft).h(relative(1.))),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .h(px(30.))
                            .flex_shrink_0()
                            .child(div().font_semibold().child(tr("settings.preview")))
                            .children(issue.map(|e| subtle(e, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Editor::new(&preview).readonly(true).h(relative(1.))),
                    ),
            );
        v_flex()
            .h(height)
            .gap_2()
            .child(editors)
            .children((!overrides.is_empty()).then(|| {
                let fields = overrides
                    .iter()
                    .map(|field| match field {
                        ConfigOverride::Value(path) => path.clone(),
                        ConfigOverride::Prepend(path) => {
                            rust_i18n::t!("settings.prepend", path = path).into_owned()
                        }
                        ConfigOverride::Replace(path) => {
                            rust_i18n::t!("settings.replace", path = path).into_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(tr("common.separator"));
                subtle(
                    rust_i18n::t!("settings.overrides", fields = fields).into_owned(),
                    cx,
                )
                .truncate()
                .flex_shrink_0()
            }))
    }))
}

fn pretty(config: &Value) -> String {
    serde_json::to_string_pretty(config).expect("JSON values are serializable")
}

// Match only the three generated paths in serde_json's two-space pretty output.
fn preview_fold_lines(text: &str) -> [Option<usize>; 3] {
    const MIN_CONTENT_LINES: usize = 12;
    let mut lines = [None; 3];
    let mut section = None;
    let mut array = None;

    for (line, content) in text.lines().enumerate() {
        if let Some((index, start, closing)) = array {
            if content.trim_end_matches(',') == closing {
                if line - start > MIN_CONTENT_LINES {
                    lines[index] = Some(start);
                }

                array = None;
            }

            continue;
        }

        if content.starts_with("  \"") {
            section = match content {
                "  \"dns\": {" => Some(1),
                "  \"route\": {" => Some(2),
                _ => None,
            };
        }

        if content == "  \"outbounds\": [" {
            array = Some((0, line, "  ]"));
        } else if content == "    \"rules\": ["
            && let Some(index) = section
        {
            array = Some((index, line, "    ]"));
        }
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn about_build_metadata_is_valid_without_requiring_git() {
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
        assert!(!env!("VIABOX_BUILD_TARGET").is_empty());
        chrono::NaiveDate::parse_from_str(env!("VIABOX_BUILD_DATE"), "%Y-%m-%d").unwrap();

        if let Some(commit) = option_env!("VIABOX_COMMIT") {
            assert!(commit.len() >= 12);
            assert!(commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn folds_only_long_arrays_at_the_expected_preview_paths() {
        let long = vec![json!({"name": "a", "values": [1, 2]}); 4];
        let value = json!({
            "outbounds": long,
            "dns": {"rules": long},
            "route": {"rules": long},
            "custom": {"rules": long},
        });
        let text = pretty(&value);
        let lines: Vec<_> = text.lines().collect();
        let [outbounds, dns, route] = preview_fold_lines(&text).map(Option::unwrap);
        assert_eq!(lines[outbounds], "  \"outbounds\": [");
        assert_eq!(lines[dns - 1], "  \"dns\": {");
        assert_eq!(lines[route - 1], "  \"route\": {");

        let short = json!({
            "outbounds": [],
            "dns": {"rules": [1]},
            "route": {"other": {"rules": long}},
            "custom": {"rules": long},
        });
        assert_eq!(preview_fold_lines(&pretty(&short)), [None; 3]);
    }
}

fn parse(editor: &Entity<EditorState>, window: &mut Window, cx: &mut App) -> Option<Value> {
    let text = editor.read(cx).value();
    match serde_json::from_str::<Value>(&text) {
        Ok(value) if value.is_object() => Some(value),
        Ok(_) => {
            NOTIFICATIONS.notify(Validation {
                cx,
                window: window.window_handle(),
                text: tr("settings.json_object").into(),
            });
            None
        }
        Err(error) => {
            let line = error.line().saturating_sub(1);
            let byte_column = error.column().saturating_sub(1);
            let source_line = text.lines().nth(line).unwrap_or("");
            let mut boundary = byte_column.min(source_line.len());
            while !source_line.is_char_boundary(boundary) {
                boundary -= 1;
            }
            let column = source_line[..boundary].encode_utf16().count();
            editor.update(cx, |editor, cx| {
                editor.set_cursor_position(Position::new(line as u32, column as u32), window, cx);
            });
            NOTIFICATIONS.notify(Validation {
                cx,
                window: window.window_handle(),
                text: rust_i18n::t!(
                    "settings.json_error",
                    line = error.line(),
                    column = error.column()
                )
                .into_owned(),
            });
            None
        }
    }
}

fn listen_port(value: &str, other_port: u16) -> Result<u16, String> {
    let port = value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .ok_or(tr("settings.invalid_port"))?;
    if port == other_port {
        return Err(tr("settings.port_conflict").into());
    }
    Ok(port)
}

fn settings_panel(
    output: Entity<Preview>,
    draft: Entity<EditorState>,
    preview: Entity<EditorState>,
    state: &crate::state::ProfileState,
) -> Settings {
    let prefs = &state.settings;
    let kernel = SettingGroup::new()
        .item(text_setting(
            "settings.port",
            "1–65535",
            false,
            |prefs| prefs.mixed_port.to_string(),
            |prefs, value| {
                prefs.mixed_port = listen_port(value, prefs.api_port)?;
                Ok(())
            },
        ))
        .item(toggle(
            tr("settings.lan"),
            |prefs| prefs.allow_lan,
            |prefs, value| prefs.allow_lan = value,
        ))
        .item(
            text_setting(
                "settings.username",
                tr("settings.optional_auth"),
                false,
                |prefs| prefs.username.clone(),
                |prefs, value| {
                    prefs.username = value.trim().into();
                    Ok(())
                },
            )
            .disabled(!prefs.allow_lan),
        )
        .item(
            text_setting(
                "settings.password",
                tr("settings.enter_password"),
                true,
                |prefs| prefs.password.clone(),
                |prefs, value| {
                    prefs.password = value.into();
                    Ok(())
                },
            )
            .disabled(!prefs.allow_lan),
        )
        .item(toggle(
            "UDP",
            |prefs| prefs.udp,
            |prefs, value| prefs.udp = value,
        ))
        .item(text_setting(
            "settings.api_port",
            "1–65535",
            false,
            |prefs| prefs.api_port.to_string(),
            |prefs, value| {
                prefs.api_port = listen_port(value, prefs.mixed_port)?;
                Ok(())
            },
        ))
        .item(text_setting(
            "settings.secret",
            tr("settings.generated"),
            true,
            |prefs| prefs.api_secret.clone().unwrap_or_default(),
            |prefs, value| {
                if !value.bytes().all(|byte| byte.is_ascii_graphic()) {
                    return Err(tr("settings.invalid_secret").into());
                }
                prefs.api_secret = (!value.is_empty()).then(|| value.to_owned());
                Ok(())
            },
        ))
        .item(system_proxy_bypass_setting());

    let stack = pick(
        tr("settings.stack"),
        &[
            ("system", tr("settings.system")),
            ("gvisor", "gVisor"),
            ("mixed", tr("settings.mixed")),
        ],
        |prefs| prefs.tun.stack.clone().into(),
        |value, cx| change(cx, |model| model.settings.tun.stack = value.to_string()),
    );

    let tun = SettingGroup::new()
        .item(toggle(
            tr("settings.ipv6"),
            |prefs| prefs.tun.ipv6_enabled(),
            |prefs, value| prefs.tun.enable_ipv6 = Some(value),
        ))
        .item(toggle(
            tr("settings.auto_route"),
            |prefs| prefs.tun.auto_route,
            |prefs, value| prefs.tun.auto_route = value,
        ));

    #[cfg(target_os = "linux")]
    let tun = tun.item(
        toggle(
            tr("settings.auto_redirect"),
            |prefs| prefs.tun.auto_route && prefs.tun.auto_redirect,
            |prefs, value| prefs.tun.auto_redirect = value,
        )
        .disabled(!prefs.tun.auto_route),
    );

    let tun = tun
        .item(toggle(
            tr("settings.strict_route"),
            |prefs| prefs.tun.strict_route,
            |prefs, value| prefs.tun.strict_route = value,
        ))
        .item(stack)
        .item(text_setting(
            "settings.mtu",
            "576–65535",
            false,
            |prefs| prefs.tun.mtu.to_string(),
            |prefs, value| {
                prefs.tun.mtu = value
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|mtu| *mtu >= 576)
                    .ok_or(tr("settings.invalid_mtu"))?;
                Ok(())
            },
        ))
        .item(pick(
            tr("settings.icmp"),
            &[
                ("rules", tr("settings.follow_rules")),
                ("direct", tr("tray.direct")),
                ("reject", tr("settings.reject")),
            ],
            |prefs| match prefs.tun.icmp {
                IcmpPolicy::Rules => "rules".into(),
                IcmpPolicy::Direct => "direct".into(),
                IcmpPolicy::Reject => "reject".into(),
            },
            |value, cx| {
                change(cx, |model| {
                    model.settings.tun.icmp = match value.as_ref() {
                        "direct" => IcmpPolicy::Direct,
                        "reject" => IcmpPolicy::Reject,
                        _ => IcmpPolicy::Rules,
                    };
                })
            },
        ))
        .item(
            textarea_setting(
                "settings.addresses",
                "172.19.0.1/30\nfdfe:dcba:9876::1/126",
                |prefs| prefs.tun.addresses.join("\n"),
                |prefs, value| {
                    let addresses = entries(value);
                    if addresses.is_empty() {
                        return Err(tr("settings.address_required").into());
                    }
                    for address in &addresses {
                        cidr(address)?;
                    }
                    prefs.tun.addresses = addresses;
                    Ok(())
                },
            )
            .description(tr("settings.addresses_help")),
        )
        .item(textarea_setting(
            "settings.exclusions",
            "192.168.0.0/16\nfc00::/7",
            |prefs| prefs.tun.route_exclude.join("\n"),
            |prefs, value| {
                let entries = entries(value);
                for entry in &entries {
                    cidr(entry)?;
                }
                prefs.tun.route_exclude = entries;
                Ok(())
            },
        ));

    #[cfg(target_os = "linux")]
    let tun = if let Some(authorized) = state.tun_authorized {
        tun.item(
            SettingItem::new(
                tr("settings.remember_tun"),
                SettingField::switch(
                    move |_| authorized,
                    |enable, cx| crate::backend::set_tun_access(cx, enable, None),
                ),
            )
            .description(tr("settings.remember_tun_help"))
            .disabled(state.tun_changing),
        )
    } else {
        tun
    };

    let dns = SettingGroup::new()
        .title(tr("settings.resolution"))
        .item(toggle(
            tr("settings.custom_dns"),
            |prefs| prefs.dns.enabled,
            |prefs, value| prefs.dns.enabled = value,
        ))
        .item(
            textarea_setting(
                "settings.servers",
                "https://1.1.1.1/dns-query\n8.8.8.8",
                |prefs| prefs.dns.servers.join("\n"),
                |prefs, value| {
                    let mut servers = Vec::new();
                    for entry in entries(value) {
                        dns_endpoint(&entry)?;
                        if !servers.contains(&entry) {
                            servers.push(entry);
                        }
                    }
                    if servers.is_empty() {
                        return Err(tr("settings.server_required").into());
                    }
                    for selection in [
                        &mut prefs.dns.default_server,
                        &mut prefs.dns.bootstrap_server,
                        &mut prefs.dns.proxy_server,
                        &mut prefs.dns.remote_server,
                    ] {
                        if selection.as_ref().is_some_and(|s| !servers.contains(s)) {
                            *selection = None;
                        }
                    }
                    prefs.dns.servers = servers;
                    Ok(())
                },
            )
            .description(tr("settings.servers_help"))
            .disabled(!prefs.dns.enabled),
        )
        .item(
            dns_choice(
                tr("settings.direct_dns"),
                tr("settings.first"),
                prefs.dns.servers.iter(),
                |prefs| prefs.dns.default_server.as_deref().unwrap_or_default(),
                |prefs, value| prefs.dns.default_server = (!value.is_empty()).then_some(value),
            )
            .description(tr("settings.direct_help"))
            .disabled(!prefs.dns.enabled),
        )
        .item(
            dns_choice(
                tr("settings.remote_dns"),
                tr("settings.off"),
                prefs.dns.servers.iter().filter(|server| {
                    dns_endpoint(server).is_ok_and(|endpoint| endpoint["type"] != "local")
                }),
                |prefs| prefs.dns.remote_server.as_deref().unwrap_or_default(),
                |prefs, value| prefs.dns.remote_server = (!value.is_empty()).then_some(value),
            )
            .description(tr("settings.remote_help"))
            .disabled(!prefs.dns.enabled),
        )
        .item(
            dns_choice(
                tr("settings.bootstrap"),
                tr("settings.system_dns"),
                prefs.dns.servers.iter().filter(|address| {
                    dns_endpoint(address)
                        .is_ok_and(|server| server.get("domain_resolver").is_none())
                }),
                |prefs| prefs.dns.bootstrap_server.as_deref().unwrap_or_default(),
                |prefs, value| prefs.dns.bootstrap_server = (!value.is_empty()).then_some(value),
            )
            .disabled(!prefs.dns.enabled),
        )
        .item(
            dns_choice(
                tr("settings.node_dns"),
                tr("settings.use_direct"),
                prefs.dns.servers.iter(),
                |prefs| prefs.dns.proxy_server.as_deref().unwrap_or_default(),
                |prefs, value| prefs.dns.proxy_server = (!value.is_empty()).then_some(value),
            )
            .disabled(!prefs.dns.enabled),
        )
        .item(pick(
            tr("settings.strategy"),
            &[
                ("prefer_ipv4", tr("settings.prefer_ipv4")),
                ("prefer_ipv6", tr("settings.prefer_ipv6")),
                ("ipv4_only", tr("settings.ipv4_only")),
                ("ipv6_only", tr("settings.ipv6_only")),
            ],
            |prefs| prefs.dns.strategy.clone().into(),
            |value, cx| change(cx, |model| model.settings.dns.strategy = value.to_string()),
        ))
        .item(toggle(
            tr("settings.cache"),
            |prefs| prefs.dns.cache,
            |prefs, value| prefs.dns.cache = value,
        ))
        .item(
            text_setting(
                "settings.capacity",
                tr("settings.minimum"),
                false,
                |prefs| prefs.dns.cache_capacity.to_string(),
                |prefs, value| {
                    prefs.dns.cache_capacity = value
                        .trim()
                        .parse::<u32>()
                        .ok()
                        .filter(|capacity| *capacity >= 1024)
                        .ok_or(tr("settings.invalid_capacity"))?;
                    Ok(())
                },
            )
            .disabled(!prefs.dns.cache),
        )
        .item(toggle(
            tr("settings.reverse"),
            |prefs| prefs.dns.reverse_mapping,
            |prefs, value| prefs.dns.reverse_mapping = value,
        ))
        .item(
            textarea_setting(
                "settings.hosts",
                "nas.home 192.168.1.10\ntest.home 192.168.1.20 fd00::20",
                |prefs| {
                    prefs
                        .dns
                        .hosts
                        .iter()
                        .map(|(domain, addresses)| {
                            let addresses = addresses
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(" ");
                            format!("{domain} {addresses}")
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                },
                |prefs, value| {
                    prefs.dns.hosts = parse_hosts(value)?;
                    Ok(())
                },
            )
            .description(tr("settings.hosts_help"))
            .disabled(!prefs.dns.enabled),
        );

    let application = SettingGroup::new()
        .item(SettingItem::new(
            tr("settings.language"),
            SettingField::dropdown(
                vec![
                    ("system".into(), tr("settings.follow_system").into()),
                    ("zh-CN".into(), "简体中文".into()),
                    ("en".into(), "English".into()),
                ],
                |cx| crate::state::desktop(cx).read(cx).language.key().into(),
                |value, cx| {
                    crate::backend::set_language(cx, crate::i18n::Language::from_key(&value))
                },
            ),
        ))
        .item(SettingItem::new(
            tr("settings.theme"),
            SettingField::render(|_, _, cx| {
                let selected = crate::state::desktop(cx).read(cx).theme;
                let theme = cx.theme();
                ToggleGroup::new("settings-theme")
                    .single()
                    .segmented()
                    .gap_1()
                    .p_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.group_box.opacity(0.65))
                    .children(
                        [
                            tr("settings.follow_system"),
                            tr("settings.light"),
                            tr("settings.dark"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, label)| {
                            let active = index == selected;
                            let toggle = Toggle::new(("theme", index))
                                .label(label)
                                .checked(active)
                                .px_3()
                                .rounded_md()
                                .font_medium();
                            if active {
                                toggle
                                    .bg(theme.primary.opacity(0.13))
                                    .text_color(theme.primary)
                            } else {
                                toggle.text_color(theme.muted_foreground)
                            }
                        }),
                    )
                    .on_click(|values, window, cx| {
                        let Some(index) = values.iter().position(|&selected| selected) else {
                            return;
                        };
                        crate::backend::edit_desktop(cx, |prefs| prefs.theme = index);
                        match index {
                            1 => Theme::change(ThemeMode::Light, None, cx),
                            2 => Theme::change(ThemeMode::Dark, None, cx),
                            _ => Theme::sync_system_appearance(Some(window), cx),
                        }
                    })
            }),
        ))
        .item(pick(
            tr("settings.log_level"),
            &[
                ("Debug", "Debug"),
                ("Info", "Info"),
                ("Warn", "Warn"),
                ("Error", "Error"),
            ],
            |prefs| format!("{:?}", prefs.log_level).into(),
            |value, cx| {
                change(cx, |model| {
                    model.settings.log_level = match value.as_ref() {
                        "Debug" => LogLevel::Debug,
                        "Warn" => LogLevel::Warn,
                        "Error" => LogLevel::Error,
                        _ => LogLevel::Info,
                    }
                })
            },
        ))
        .item(SettingItem::new(
            tr("settings.file_logging"),
            SettingField::switch(
                |cx| crate::state::desktop(cx).read(cx).file_logging,
                |v, cx| crate::backend::edit_desktop(cx, |prefs| prefs.file_logging = v),
            ),
        ))
        .item(log_file_limit_setting())
        .item(SettingItem::new(
            tr("settings.silent"),
            SettingField::switch(
                |cx| crate::state::desktop(cx).read(cx).silent,
                |v, cx| crate::backend::edit_desktop(cx, |prefs| prefs.silent = v),
            ),
        ))
        .item(SettingItem::new(
            tr("history.retention"),
            SettingField::dropdown(
                [
                    ("7", "history.week"),
                    ("30", "history.month"),
                    ("90", "history.quarter"),
                    ("0", "history.forever"),
                ]
                .into_iter()
                .map(|(key, name)| (key.into(), tr(name).into()))
                .collect(),
                |cx| {
                    crate::state::desktop(cx)
                        .read(cx)
                        .history_days
                        .to_string()
                        .into()
                },
                |v, cx| {
                    crate::backend::edit_desktop(cx, |prefs| {
                        prefs.history_days = v.parse().unwrap_or(30)
                    })
                },
            ),
        ))
        .item(SettingItem::new(
            tr("history.storage"),
            SettingField::render(|_, _, _| {
                Button::new("clear-history")
                    .label(tr("history.clear"))
                    .small()
                    .danger()
                    .on_click(|_, window, cx| {
                        crate::ui::confirm_action(
                            tr("history.clear"),
                            tr("history.confirm"),
                            window,
                            cx,
                            |cx| {
                                crate::backend::clear_statistics(cx);
                                Ok(())
                            },
                        )
                    })
            }),
        ))
        .item(url_setting(
            tr("settings.test_url"),
            LATENCY_TEST_URLS,
            prefs,
            |prefs| &prefs.test_url,
            |prefs, value| prefs.test_url = value,
        ))
        .item(url_setting(
            tr("settings.download_url"),
            DOWNLOAD_TEST_URLS,
            prefs,
            |prefs| &prefs.download_test_url,
            |prefs, value| prefs.download_test_url = value,
        ))
        .item(url_setting(
            tr("settings.public_ip_url"),
            PUBLIC_IP_URLS,
            prefs,
            |prefs| &prefs.public_ip_url,
            |prefs, value| prefs.public_ip_url = viabox_core::public_ip_url(&value).into(),
        ));

    #[cfg(any(windows, target_os = "linux"))]
    let application = application.item(SettingItem::new(
        tr("settings.autostart"),
        SettingField::switch(
            |cx| crate::state::desktop(cx).read(cx).auto_launch,
            |value, cx| crate::backend::set_auto_launch(cx, value),
        ),
    ));

    let settings_page = |title, group| {
        SettingPage::new(title)
            .header_style(div().hidden().style())
            .group(group)
    };
    Settings::new("viabox-settings")
        .sidebar_width(px(168.))
        .sidebar_style(
            content_corners(div())
                .rounded_tr(px(0.))
                .rounded_br(px(0.))
                .style(),
        )
        .pages([
            settings_page(tr("settings.kernel"), kernel),
            settings_page(tr("settings.tun"), tun),
            settings_page(tr("settings.dns"), dns),
            settings_page(tr("settings.application"), application),
            settings_page(
                tr("settings.extension"),
                extension_group(output, draft, preview),
            ),
            settings_page(tr("settings.about"), about_group()),
        ])
}

fn about_group() -> SettingGroup {
    let details = [
        ("settings.version", env!("CARGO_PKG_VERSION")),
        (
            "settings.commit",
            option_env!("VIABOX_COMMIT").unwrap_or("—"),
        ),
        ("settings.build_date", env!("VIABOX_BUILD_DATE")),
        ("settings.build_target", env!("VIABOX_BUILD_TARGET")),
    ];

    SettingGroup::new()
        .title("ViaBox")
        .items(details.into_iter().map(|(label, value)| {
            SettingItem::new(
                tr(label),
                SettingField::render(move |_, _, _| div().text_sm().child(value)),
            )
        }))
}

fn entries(value: &str) -> Vec<String> {
    value
        .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，'))
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn toggle(
    label: &'static str,
    get: fn(&NetworkSettings) -> bool,
    set: fn(&mut NetworkSettings, bool),
) -> SettingItem {
    SettingItem::new(
        label,
        SettingField::switch(
            move |cx| get(&model(cx).read(cx).settings),
            move |value, cx| change(cx, |model| set(&mut model.settings, value)),
        ),
    )
}

fn pick(
    label: &'static str,
    options: &[(&'static str, &'static str)],
    get: fn(&NetworkSettings) -> SharedString,
    set: fn(SharedString, &mut App),
) -> SettingItem {
    SettingItem::new(
        label,
        SettingField::dropdown(
            options
                .iter()
                .map(|(key, label)| ((*key).into(), (*label).into()))
                .collect(),
            move |cx| get(&model(cx).read(cx).settings),
            set,
        ),
    )
}

fn url_setting(
    label: &'static str,
    urls: &[&str],
    prefs: &NetworkSettings,
    get: fn(&NetworkSettings) -> &str,
    set: fn(&mut NetworkSettings, String),
) -> SettingItem {
    let current = get(prefs);
    let options = urls
        .iter()
        .copied()
        .chain((!urls.contains(&current) && !current.is_empty()).then_some(current))
        .map(|url| (url.to_owned().into(), url.to_owned().into()))
        .collect();
    SettingItem::new(
        label,
        SettingField::dropdown(
            options,
            move |cx| get(&model(cx).read(cx).settings).to_owned().into(),
            move |value, cx| change(cx, |model| set(&mut model.settings, value.to_string())),
        ),
    )
    .layout(Axis::Vertical)
}

fn dns_choice<'a>(
    label: &'static str,
    default_label: &'static str,
    servers: impl Iterator<Item = &'a String>,
    get: fn(&NetworkSettings) -> &str,
    set: fn(&mut NetworkSettings, String),
) -> SettingItem {
    let options = std::iter::once(("".into(), default_label.into()))
        .chain(servers.map(|address| (address.clone().into(), address.clone().into())))
        .collect();
    SettingItem::new(
        label,
        SettingField::dropdown(
            options,
            move |cx| get(&model(cx).read(cx).settings).to_owned().into(),
            move |value, cx| change(cx, |model| set(&mut model.settings, value.to_string())),
        ),
    )
}

type SettingGetter = fn(&NetworkSettings) -> String;
type SettingSetter = fn(&mut NetworkSettings, &str) -> Result<(), String>;

fn save_text_setting(
    value: &str,
    blur: bool,
    get: SettingGetter,
    set: SettingSetter,
    window: &mut Window,
    cx: &mut App,
) -> Option<String> {
    if value == get(&model(cx).read(cx).settings) {
        return None;
    }
    let result = try_change(cx, |model| {
        let mut prefs = model.settings.clone();
        set(&mut prefs, value)?;
        if prefs.dns.servers != model.settings.dns.servers
            && let Some(rule) = model.rules.iter().find(|rule| {
                rule.dns_server
                    .as_ref()
                    .is_some_and(|server| !prefs.dns.servers.contains(server))
            })
        {
            return Err(rust_i18n::t!("settings.server_in_use", name = rule.name).into_owned());
        }
        model.settings = prefs;
        Ok(())
    });
    let updated = (result.is_ok() || blur)
        .then(|| get(&model(cx).read(cx).settings))
        .filter(|saved| saved != value);
    if let Err(error) = result {
        NOTIFICATIONS.notify(Validation {
            cx,
            window: window.window_handle(),
            text: error,
        });
    }
    updated
}

struct SettingInput {
    input: Entity<InputState>,
    _subscription: Subscription,
}

fn log_file_limit_setting() -> SettingItem {
    let label = tr("settings.log_file_limit");
    SettingItem::new(
        label,
        SettingField::render(move |options, window, cx| {
            let state = window.use_keyed_state("settings.log_file_limit", cx, |window, cx| {
                let saved = crate::state::desktop(cx).read(cx).log_file_limit;
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(saved.to_string())
                        .min(0.0)
                        .step(1.0)
                        .validate(|text, _| text.is_empty() || text.parse::<usize>().is_ok())
                });
                let subscription = cx.subscribe_in(
                    &input,
                    window,
                    |_: &mut SettingInput, input, event, window, cx| {
                        // Saving a partial number would immediately prune older log files.
                        if !matches!(event, InputEvent::Blur) {
                            return;
                        }

                        let saved = crate::state::desktop(cx).read(cx).log_file_limit;
                        let text = input.read(cx).value();
                        let limit = text.parse().unwrap_or(saved);
                        if limit != saved {
                            crate::backend::edit_desktop(cx, |prefs| prefs.log_file_limit = limit);
                        }

                        let value = limit.to_string();
                        if text != value {
                            input.update(cx, |input, cx| input.set_value(value, window, cx));
                        }
                    },
                );

                SettingInput {
                    input,
                    _subscription: subscription,
                }
            });

            NumberInput::new(&state.read(cx).input)
                .accessibility_label(label)
                .with_size(options.size())
                .disabled(options.is_disabled() || !crate::state::desktop(cx).read(cx).file_logging)
                .w_32()
        }),
    )
}

fn text_setting(
    key: &'static str,
    placeholder: &'static str,
    masked: bool,
    get: SettingGetter,
    set: SettingSetter,
) -> SettingItem {
    let label = tr(key);
    SettingItem::new(
        label,
        SettingField::render(move |options, window, cx| {
            let state = window.use_keyed_state(key, cx, |window, cx| {
                let value = get(&model(cx).read(cx).settings);
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                        .masked(masked)
                });
                let subscription = cx.subscribe_in(
                    &input,
                    window,
                    move |_: &mut SettingInput, input, event, window, cx| {
                        if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                            return;
                        }
                        let value = input.read(cx).value();
                        if let Some(updated) = save_text_setting(
                            &value,
                            matches!(event, InputEvent::Blur),
                            get,
                            set,
                            window,
                            cx,
                        ) {
                            input.update(cx, |input, cx| input.set_value(updated, window, cx));
                        }
                    },
                );
                SettingInput {
                    input,
                    _subscription: subscription,
                }
            });
            let input = state.read(cx).input.clone();
            super::sync_placeholder(&input, placeholder, window, cx);
            let input = Input::new(&input)
                .aria_label(label)
                .with_size(options.size())
                .disabled(options.is_disabled());
            let input = if options.layout() == Axis::Vertical {
                input.w_full()
            } else {
                input.w_64()
            };
            if masked { input.mask_toggle() } else { input }
        }),
    )
}

struct SettingTextarea {
    input: Entity<TextareaState>,
    _subscription: Subscription,
}

struct SystemProxyBypassInput {
    input: Entity<TextareaState>,
    saved: Option<String>,
    saving: bool,
    refresh_task: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl SystemProxyBypassInput {
    fn has_edits(&self, cx: &App) -> bool {
        self.saved
            .as_deref()
            .is_some_and(|saved| self.input.read(cx).value().as_ref() != saved)
    }

    fn accept(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).value().as_ref() != value {
            self.input
                .update(cx, |input, cx| input.set_value(value.clone(), window, cx));
        }
        self.saved = Some(value);
        cx.notify();
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(any(windows, target_os = "linux")) || self.saving || self.has_edits(cx) {
            return;
        }
        let read = crate::backend::bypass(cx, None);
        self.refresh_task = cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |field, window, cx| {
                if field.saving || field.has_edits(cx) {
                    return;
                }
                match result {
                    Ok(value) => field.accept(value, window, cx),
                    Err(error) => NOTIFICATIONS.notify(Failure {
                        cx,
                        window: Some(window.window_handle()),
                        error: error.context("settings.bypass_read"),
                    }),
                }
            });
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || !self.has_edits(cx) {
            return;
        }
        self.refresh_task = Task::ready(());
        self.saving = true;
        cx.notify();
        let value = self.input.read(cx).value().to_string();
        let write = crate::backend::bypass(cx, Some(value));
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await;
            let _ = this.update_in(cx, |field, window, cx| {
                field.saving = false;
                match result {
                    Ok(value) => field.accept(value, window, cx),
                    Err(error) => {
                        NOTIFICATIONS.notify(Failure {
                            cx,
                            window: Some(window.window_handle()),
                            error: error.context("settings.bypass_save"),
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

fn system_proxy_bypass_setting() -> SettingItem {
    let label = tr("settings.bypass");
    SettingItem::new(
        label,
        SettingField::render(move |_, window, cx| {
            let field = window.use_keyed_state("settings.bypass", cx, |window, cx| {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx).placeholder(if cfg!(target_os = "linux") {
                        "localhost;127.0.0.1;::1"
                    } else {
                        "localhost;127.0.0.1;*.local;<local>"
                    })
                });
                let edit = cx.subscribe_in(
                    &input,
                    window,
                    |field: &mut SystemProxyBypassInput, _, event, window, cx| match event {
                        InputEvent::Focus => field.refresh(window, cx),
                        InputEvent::Blur
                        | InputEvent::PressEnter {
                            secondary: true, ..
                        } => {
                            field.save(window, cx);
                        }
                        _ => {}
                    },
                );
                let activation = cx.observe_window_activation(window, |field, window, cx| {
                    if window.is_window_active() {
                        field.refresh(window, cx);
                    }
                });
                cx.defer_in(window, SystemProxyBypassInput::refresh);
                SystemProxyBypassInput {
                    input,
                    saved: None,
                    saving: false,
                    refresh_task: Task::ready(()),
                    _subscriptions: [edit, activation],
                }
            });
            let field = field.read(cx);
            Textarea::new(&field.input)
                .aria_label(label)
                .disabled(field.saved.is_none())
                .readonly(field.saving)
                .w_full()
                .h(px(TEXTAREA_HEIGHT))
        }),
    )
    .layout(Axis::Vertical)
    .description(if cfg!(target_os = "linux") {
        tr("settings.linux_bypass_help")
    } else if cfg!(windows) {
        tr("settings.bypass_help")
    } else {
        tr("settings.windows_only")
    })
}

fn textarea_setting(
    key: &'static str,
    placeholder: &'static str,
    get: SettingGetter,
    set: SettingSetter,
) -> SettingItem {
    let label = tr(key);
    SettingItem::new(
        label,
        SettingField::render(move |options, window, cx| {
            let state = window.use_keyed_state(key, cx, |window, cx| {
                let value = get(&model(cx).read(cx).settings);
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                });
                let subscription = cx.subscribe_in(
                    &input,
                    window,
                    move |_: &mut SettingTextarea, input, event, window, cx| {
                        let blur = matches!(event, InputEvent::Blur);
                        if !blur
                            && !matches!(
                                event,
                                InputEvent::PressEnter {
                                    secondary: true,
                                    ..
                                }
                            )
                        {
                            return;
                        }
                        let value = input.read(cx).value();
                        if let Some(updated) = save_text_setting(&value, blur, get, set, window, cx)
                        {
                            input.update(cx, |input, cx| input.set_value(updated, window, cx));
                        }
                    },
                );
                SettingTextarea {
                    input,
                    _subscription: subscription,
                }
            });
            Textarea::new(&state.read(cx).input)
                .aria_label(label)
                .disabled(options.is_disabled())
                .w_full()
                .h(px(TEXTAREA_HEIGHT))
        }),
    )
    .layout(Axis::Vertical)
}

#[derive(Default)]
pub(in crate::pages) struct Preview {
    request: u64,
    profile: Option<std::sync::Arc<viabox_core::Profile>>,
    source: Rope,
    base: Option<std::sync::Arc<Value>>,
    text: SharedString,
    fold_lines: [Option<usize>; 3],
    displayed_folds: [Option<usize>; 3],
    pub(super) overrides: Vec<ConfigOverride>,
    pub(super) error: Option<String>,
    task: Option<Task<()>>,
}

impl Preview {
    fn matches(&self, p: &std::sync::Arc<viabox_core::Profile>, text: &Rope) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|v| std::sync::Arc::ptr_eq(v, p))
            && &self.source == text
    }

    fn schedule(
        &mut self,
        p: std::sync::Arc<viabox_core::Profile>,
        dir: std::path::PathBuf,
        text: Rope,
        cx: &mut Context<Self>,
    ) {
        if !self
            .profile
            .as_ref()
            .is_some_and(|v| std::sync::Arc::ptr_eq(v, &p))
        {
            self.base = None;
        }
        self.profile = Some(p.clone());
        self.source = text.clone();
        self.request += 1;
        let request = self.request;
        let base = self.base.clone();
        let executor = cx.background_executor().clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            executor.timer(std::time::Duration::from_millis(250)).await;
            let result = executor
                .spawn(async move {
                    let ext = serde_json::from_str::<Value>(&text.to_string())
                        .map_err(|e| e.to_string())?;
                    if !ext.is_object() {
                        return Err(viabox_core::ConfigError::JsonObject.to_string());
                    }
                    let base = match base {
                        Some(base) => base,
                        None => {
                            std::sync::Arc::new(p.preview(dir).map_err(|e| e.to_string())?.base)
                        }
                    };
                    let (value, overrides) = merge_config((*base).clone(), &ext);
                    let text = pretty(&value);
                    let folds = preview_fold_lines(&text);
                    Ok((base, text, folds, overrides))
                })
                .await;
            let _ = this.update(cx, |out, cx| {
                if out.request != request {
                    return;
                }
                match result {
                    Ok((base, value, folds, overrides)) => {
                        out.base = Some(base);
                        out.text = value.into();
                        out.fold_lines = folds;
                        out.overrides = overrides;
                        out.error = None;
                    }
                    Err(error) => {
                        out.error = Some(if out.text.is_empty() {
                            error
                        } else {
                            format!("{} · {}", tr("settings.last_preview"), error)
                        });
                    }
                }
                cx.notify();
            });
        }));
    }
}
