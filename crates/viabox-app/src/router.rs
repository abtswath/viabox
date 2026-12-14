use std::collections::HashMap;

use gpui_kit::{
    AnyView, App, AppContext, AsyncApp, Context, Empty, Entity, EntityId, Global, IntoElement,
    Render, RenderOnce, Window,
};

type RouteComponent = Box<dyn FnOnce(&mut App) -> AnyView>;

pub struct Route {
    component: Option<RouteComponent>,
    path: Option<String>,
    name: Option<String>,
    children: Vec<Route>,
}

pub fn route() -> Route {
    Route::new()
}

impl Route {
    pub fn new() -> Self {
        Self {
            component: None,
            path: None,
            name: None,
            children: Vec::new(),
        }
    }

    pub fn component<R: Render>(mut self, component: R) -> Self {
        self.component = Some(Box::new(move |cx| cx.new(|_| component).into()));
        self
    }

    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn children(mut self, children: impl IntoIterator<Item = Route>) -> Self {
        self.children.extend(children);
        self
    }

    fn full_path(&self, prefix: &str) -> String {
        match &self.path {
            Some(path) => format!(
                "{}/{}",
                prefix.trim_end_matches('/'),
                path.trim_start_matches('/')
            ),
            None => prefix.to_owned(),
        }
    }
}

pub struct Router {
    declarations: Vec<Route>,
    state: Entity<RouterState>,
    app: AsyncApp,
}

impl Global for Router {}

impl Router {
    pub fn new(cx: &mut App) -> Self {
        Self {
            declarations: Vec::new(),
            state: cx.new(|_| RouterState::default()),
            app: cx.to_async(),
        }
    }

    pub fn register(&mut self, routes: impl IntoIterator<Item = Route>) {
        self.declarations.extend(routes);
    }

    pub fn navigate(&self, destination: &str) {
        let state = self.state.downgrade();
        let destination = destination.to_owned();

        self.app
            .spawn(async move |cx| {
                let _ = state.update(cx, |state, cx| {
                    if state.current() == destination {
                        return;
                    }
                    let Some(destination) = state.resolve(destination) else {
                        return;
                    };

                    if state.current() == "/settings"
                        && let Some(window) = cx.active_window()
                    {
                        let state = cx.weak_entity();
                        let _ = window.update(cx, |_, window, cx| {
                            crate::ui::after_input_blur(window, cx, move |_, cx| {
                                cx.defer(move |cx| {
                                    let _ = state
                                        .update(cx, |state, cx| state.navigate(destination, cx));
                                });
                            });
                        });
                    } else {
                        state.navigate(destination, cx);
                    }
                });
            })
            .detach();
    }

    pub fn state(&self) -> Entity<RouterState> {
        self.state.clone()
    }
}

pub(crate) fn mount(mut router: Router, root: EntityId, initial: &str, cx: &mut App) {
    let routes = std::mem::take(&mut router.declarations);

    router.state.update(cx, |state, cx| {
        for route in routes {
            state.register(route, "", &[], cx);
        }

        state.routes.sort_by_key(|(path, _)| path.contains('{'));
        state.root = Some(root);
        state.current = Some(
            state
                .resolve(initial.to_owned())
                .unwrap_or_else(|| panic!("unknown route: {initial}")),
        );
    });
    cx.set_global(router);
}

struct RouteMatch {
    path: String,
    index: usize,
    params: HashMap<String, String>,
}

#[derive(Default)]
pub struct RouterState {
    routes: Vec<(String, Vec<AnyView>)>,
    root: Option<EntityId>,
    current: Option<RouteMatch>,
    visit: u64,
}

impl RouterState {
    pub fn current(&self) -> &str {
        self.current.as_ref().map_or("/", |route| &route.path)
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.current.as_ref()?.params.get(name).map(String::as_str)
    }

    pub fn visit(&self) -> u64 {
        self.visit
    }

    fn resolve(&self, path: String) -> Option<RouteMatch> {
        for (index, (pattern, _)) in self.routes.iter().enumerate() {
            if let Some(params) = match_path(pattern, &path) {
                return Some(RouteMatch {
                    path,
                    index,
                    params,
                });
            }
        }
        None
    }

    fn navigate(&mut self, destination: RouteMatch, cx: &mut Context<Self>) {
        if self.current() == destination.path {
            return;
        }
        let backend = cx.global::<crate::backend::Backend>();
        backend.visible(Some(&destination.path));
        backend.apply_on_leave();
        self.current = Some(destination);
        self.visit += 1;
        cx.notify();
    }

    fn register(&mut self, route: Route, prefix: &str, parents: &[AnyView], cx: &mut App) {
        let path = route.full_path(prefix);
        let mut branch = parents.to_vec();
        if let Some(component) = route.component {
            branch.push(component(cx));
            let name = route.name.filter(|name| name != &path);
            let key = (!path.is_empty()).then_some(&path);
            for key in [key, name.as_ref()].into_iter().flatten() {
                assert!(
                    !self.routes.iter().any(|(path, _)| path == key),
                    "duplicate route path or name: {key}"
                );
                self.routes.push((key.clone(), branch.clone()));
            }
        }

        for child in route.children {
            self.register(child, &path, &branch, cx);
        }
    }

    fn child_view(&self, parent: EntityId) -> Option<AnyView> {
        let branch = &self.routes[self.current.as_ref()?.index].1;
        let index = if self.root == Some(parent) {
            0
        } else {
            branch.iter().position(|view| view.entity_id() == parent)? + 1
        };

        branch.get(index).cloned()
    }
}

fn match_path(pattern: &str, path: &str) -> Option<HashMap<String, String>> {
    let mut params = HashMap::new();
    let mut segments = path.split('/');
    for part in pattern.split('/') {
        let segment = segments.next()?;
        if let Some(name) = part.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            if name.is_empty() || segment.is_empty() {
                return None;
            }
            params.insert(name.to_owned(), segment.to_owned());
        } else if part != segment {
            return None;
        }
    }
    segments.next().is_none().then_some(params)
}

pub(crate) fn is_active(current: &str, path: &str) -> bool {
    current == path
        || current
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn outlet() -> impl IntoElement {
    Outlet
}

#[derive(IntoElement)]
struct Outlet;

impl RenderOnce for Outlet {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let router = cx.global::<Router>();
        let view = router.state.read(cx).child_view(window.current_view());

        view.map_or_else(|| Empty.into_any_element(), IntoElement::into_any_element)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_routes_share_a_prefix_and_reset_params() {
        let prefix = route().path("/subscriptions").full_path("");
        let list = route().full_path(&prefix);
        let nodes = route().path("/{id}").full_path(&prefix);
        let mut state = RouterState {
            routes: vec![(list, vec![]), (nodes, vec![])],
            ..Default::default()
        };

        for id in ["0", "42"] {
            let path = format!("/subscriptions/{id}");
            state.current = state.resolve(path.clone());
            assert_eq!(state.current(), path);
            assert_eq!(state.param("id"), Some(id));
            assert!(is_active(state.current(), "/subscriptions"));
            assert!(!is_active(state.current(), "/"));
        }

        state.current = state.resolve("/subscriptions".into());
        assert_eq!(state.current(), "/subscriptions");
        assert_eq!(state.param("id"), None);
    }

    #[test]
    fn params_match_one_nonempty_segment_each() {
        let pattern = "/subscriptions/{id}/nodes/{node}";
        let params = match_path(pattern, "/subscriptions/1/nodes/2").unwrap();
        assert_eq!(params["id"], "1");
        assert_eq!(params["node"], "2");
        assert!(match_path(pattern, "/subscriptions//nodes/2").is_none());
        assert!(match_path(pattern, "/subscriptions/1/nodes").is_none());
        assert!(match_path(pattern, "/subscriptions/1/nodes/2/3").is_none());
        assert!(match_path(pattern, "/other/1/nodes/2").is_none());
    }
}
