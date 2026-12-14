use std::rc::Rc;

use gpui_kit::{
    App,
    component::{Theme, ThemeRegistry},
};

pub(crate) fn init(cx: &mut App) {
    ThemeRegistry::global_mut(cx)
        .load_themes_from_str(include_str!("theme.json"))
        .expect("the bundled ViaBox theme must be valid");

    let registry = ThemeRegistry::global(cx);
    let mut light = registry.themes()["ViaBox Light"].as_ref().clone();
    let mut dark = registry.themes()["ViaBox Dark"].as_ref().clone();
    if light.highlight.is_none() {
        light.highlight = registry.default_light_theme().highlight.clone();
    }
    if dark.highlight.is_none() {
        dark.highlight = registry.default_dark_theme().highlight.clone();
    }

    Theme::update(cx, |theme| {
        theme.light_theme = Rc::new(light);
        theme.dark_theme = Rc::new(dark);
    });
    Theme::sync_system_appearance(None, cx);
}
