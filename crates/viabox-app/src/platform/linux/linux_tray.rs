use crate::i18n::tr;
use std::{
    collections::HashMap,
    env,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

use async_channel::Sender;
use gpui_kit::{AnyWindowHandle, App, AsyncApp, BackgroundExecutor, Global, QuitMode, SvgRenderer};
use zbus::{
    Proxy,
    connection::Builder,
    fdo::{self, DBusProxy},
    names::BusName,
    object_server::SignalEmitter,
    proxy::{Builder as ProxyBuilder, CacheProperties},
    zvariant::{ObjectPath, OwnedValue, Str, Structure},
};

use crate::{
    app::{self, open_main_window},
    backend,
    layout::ICON_SVG,
    pages::set_outbound_mode,
    state::{Outbound, OutboundMode, model},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const SHOW: i32 = 1;
const RESTART: i32 = 2;
const RULE: i32 = 4;
const GLOBAL: i32 = 5;
const DIRECT: i32 = 6;
const QUIT: i32 = 8;
const MENU_ITEMS: [i32; 8] = [SHOW, RESTART, 3, RULE, GLOBAL, DIRECT, 7, QUIT];

struct Availability(bool);

impl Global for Availability {}

pub(crate) fn available(cx: &App) -> bool {
    cx.global::<Availability>().0
}

enum Event {
    Availability(bool),
    Show,
    Restart,
    Mode(OutboundMode),
    Quit,
}

pub(crate) async fn notify(message: &str) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let proxy = Proxy::new(
        &connection,
        NOTIFICATIONS,
        "/org/freedesktop/Notifications",
        NOTIFICATIONS,
    )
    .await?;
    let actions: Vec<&str> = Vec::new();
    let hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    proxy
        .call::<_, _, u32>(
            "Notify",
            &(
                "ViaBox", 0u32, "viabox", "ViaBox", message, actions, hints, -1i32,
            ),
        )
        .await?;
    Ok(())
}

pub(crate) fn start(cx: &mut App, silent: bool) {
    cx.set_quit_mode(QuitMode::Explicit);
    cx.set_global(Availability(false));

    let initial_mode = model(cx).read(cx).mode;
    let mode = Arc::new(MenuMode {
        checked: AtomicI32::new(mode_id(initial_mode)),
        revision: AtomicU32::new(1),
    });
    let observed_mode = mode.clone();
    cx.observe(&model(cx), move |entity, cx| {
        let checked = mode_id(entity.read(cx).mode);
        if observed_mode.checked.swap(checked, Relaxed) != checked {
            observed_mode.revision.fetch_add(1, Relaxed);
        }
    })
    .detach();
    let observed_mode = mode.clone();
    let mut language = crate::state::desktop(cx).read(cx).language;
    cx.observe(&crate::state::desktop(cx), move |entity, cx| {
        let next = entity.read(cx).language;
        if language != next {
            language = next;
            observed_mode.revision.fetch_add(1, Relaxed);
        }
    })
    .detach();

    let icon = tray_pixmaps(&cx.svg_renderer());
    let (events, receiver) = async_channel::unbounded();
    let executor = cx.background_executor().clone();
    let server = executor.clone().spawn(async move {
        loop {
            match serve(events.clone(), mode.clone(), icon.clone(), &executor).await {
                Ok(()) => return,
                Err(_) => {
                    if events.send(Event::Availability(false)).await.is_err() {
                        return;
                    }
                }
            }
            executor.timer(Duration::from_secs(2)).await;
        }
    });

    cx.spawn(async move |cx| {
        let _server = server;
        let mut window = None;
        if !silent {
            show_window(&mut window, cx).await;
        }

        while let Ok(event) = receiver.recv().await {
            match event {
                Event::Availability(ready) => {
                    let was_ready = cx.update(|cx| {
                        let was_ready = available(cx);
                        cx.global_mut::<Availability>().0 = ready;
                        was_ready
                    });
                    if !ready && (was_ready || window.is_none()) {
                        show_window(&mut window, cx).await;
                    }
                }
                Event::Show => {
                    show_window(&mut window, cx).await;
                }
                Event::Quit => {
                    cx.update(|cx| app::quit(cx));
                    break;
                }
                Event::Restart | Event::Mode(_) => {
                    apply_action(event, &mut window, cx).await;
                }
            }
        }
    })
    .detach();
}

async fn show_window(handle: &mut Option<AnyWindowHandle>, cx: &mut AsyncApp) -> bool {
    if let Some(window) = *handle {
        if cx
            .update(|cx| window.update(cx, |_, window, _| window.activate_window()))
            .is_ok()
        {
            return true;
        }
    }
    let opened = cx.update(|cx| open_main_window(cx, false)).await;
    *handle = match opened {
        Ok((window, _)) => Some(window),
        Err(error) => {
            eprintln!("Could not open the ViaBox window: {error}");
            None
        }
    };
    handle.is_some()
}

async fn apply_action(event: Event, handle: &mut Option<AnyWindowHandle>, cx: &mut AsyncApp) {
    match event {
        Event::Restart => cx.update(|cx| backend::restart(cx, *handle)),
        Event::Mode(mode) => {
            let group = cx.update(|cx| match model(cx).read(cx).fallback {
                Outbound::Group(id) if mode == OutboundMode::Global => Some(id),
                _ => None,
            });
            if mode == OutboundMode::Global && group.is_none() {
                if show_window(handle, cx).await
                    && let Some(window) = *handle
                {
                    cx.update(|cx| {
                        let _ =
                            window.update(cx, |_, window, cx| set_outbound_mode(mode, window, cx));
                    });
                }
            } else {
                cx.update(|cx| backend::mode(cx, *handle, mode, group));
            }
        }
        _ => {}
    }
}

fn mode_id(mode: OutboundMode) -> i32 {
    match mode {
        OutboundMode::Rule => RULE,
        OutboundMode::Global => GLOBAL,
        OutboundMode::Direct => DIRECT,
    }
}

type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

fn tray_pixmaps(renderer: &SvgRenderer) -> Pixmaps {
    let image = match renderer.render_single_frame(ICON_SVG, 0.25) {
        Ok(image) => image,
        Err(error) => {
            eprintln!("Could not render the ViaBox tray icon: {error}");
            return Vec::new();
        }
    };
    let Some(frame) = image.as_bytes(0) else {
        eprintln!("The ViaBox tray icon has no frame");
        return Vec::new();
    };

    let size = image.size(0);
    let pixels = frame
        .chunks_exact(4)
        .flat_map(|pixel| [pixel[3], pixel[2], pixel[1], pixel[0]])
        .collect();

    vec![(size.width.into(), size.height.into(), pixels)]
}

async fn serve(
    events: Sender<Event>,
    mode: Arc<MenuMode>,
    icon: Pixmaps,
    executor: &BackgroundExecutor,
) -> zbus::Result<()> {
    let connection = Builder::session()?
        .serve_at(
            ITEM_PATH,
            Item {
                events: events.clone(),
                icon,
                appimage: env::var_os("APPDIR").is_some_and(|dir| {
                    Path::new(&dir).is_absolute()
                        && env::current_exe().is_ok_and(|exe| exe.starts_with(dir))
                }),
            },
        )?
        .serve_at(
            MENU_PATH,
            Menu {
                events: events.clone(),
                mode: mode.clone(),
            },
        )?
        .build()
        .await?;
    let dbus = DBusProxy::new(&connection).await?;
    let menu = connection
        .object_server()
        .interface::<_, Menu>(MENU_PATH)
        .await?;
    let mut registered_owner = None;
    let mut last_ready = None;
    let mut revision = mode.revision.load(Relaxed);

    loop {
        let owner = dbus
            .get_name_owner(BusName::from_static_str(WATCHER)?)
            .await
            .ok();
        let mut ready = false;
        if let Some(owner) = owner {
            let watcher: Proxy<'_> = ProxyBuilder::new(&connection)
                .destination(owner.clone())?
                .path(WATCHER_PATH)?
                .interface(WATCHER)?
                .cache_properties(CacheProperties::No)
                .build()
                .await?;
            if registered_owner.as_ref() != Some(&owner) {
                if watcher
                    .call::<_, _, ()>("RegisterStatusNotifierItem", &(ITEM_PATH,))
                    .await
                    .is_ok()
                {
                    registered_owner = Some(owner.clone());
                }
            }
            ready = registered_owner.as_ref() == Some(&owner)
                && watcher
                    .get_property::<bool>("IsStatusNotifierHostRegistered")
                    .await
                    .unwrap_or(false);
        } else {
            registered_owner = None;
        }

        if last_ready != Some(ready) {
            if events.send(Event::Availability(ready)).await.is_err() {
                return Ok(());
            }
            last_ready = Some(ready);
        }
        let current = mode.revision.load(Relaxed);
        if ready && current != revision {
            Menu::layout_updated(menu.signal_emitter(), current, 0).await?;
            revision = current;
        }
        executor.timer(Duration::from_secs(2)).await;
    }
}

struct Item {
    events: Sender<Event>,
    icon: Pixmaps,
    appimage: bool,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.events.try_send(Event::Show);
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        self.activate(x, y);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "viabox"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "ViaBox"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> &Pixmaps {
        &self.icon
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        // GNOME prefers a theme name over IconPixmap, but AppImage installs no theme icon.
        if self.appimage {
            return "";
        }

        "viabox"
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (&str, &Pixmaps, &str, &str) {
        (self.icon_name(), &self.icon, "ViaBox", "")
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }
}

#[cfg(test)]
#[test]
fn appimage_tray_and_tooltip_use_the_embedded_pixmap() {
    let (events, _) = async_channel::unbounded();
    let mut item = Item {
        events,
        icon: tray_pixmaps(&SvgRenderer::new(Arc::new(()))),
        appimage: true,
    };

    assert_eq!(item.icon_name(), "");
    assert_eq!(item.tool_tip().0, "");
    assert_eq!(item.tool_tip().1, item.icon_pixmap());
    let (width, height, pixels) = &item.icon_pixmap()[0];
    assert_eq!(pixels.len(), (width * height * 4) as usize);
    assert!(pixels.chunks_exact(4).any(|pixel| pixel[0] == 255));
    assert!(pixels.chunks_exact(4).any(|pixel| pixel[0] == 0));

    item.appimage = false;
    assert_eq!(item.icon_name(), "viabox");
    assert_eq!(item.tool_tip().0, "viabox");
}

struct MenuMode {
    checked: AtomicI32,
    revision: AtomicU32,
}

struct Menu {
    events: Sender<Event>,
    mode: Arc<MenuMode>,
}

type Properties = HashMap<String, OwnedValue>;
type Layout = (i32, Properties, Vec<OwnedValue>);

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(out_args("revision", "layout"))]
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> fdo::Result<(u32, Layout)> {
        let mut children = Vec::new();
        if parent_id == 0 && recursion_depth != 0 {
            for id in MENU_ITEMS {
                let child = (
                    id,
                    self.properties(id, &property_names),
                    Vec::<OwnedValue>::new(),
                );
                children.push(
                    OwnedValue::try_from(Structure::from(child))
                        .map_err(|err| fdo::Error::Failed(err.to_string()))?,
                );
            }
        } else if parent_id != 0 && !MENU_ITEMS.contains(&parent_id) {
            return Err(fdo::Error::InvalidArgs("Unknown menu item".into()));
        }
        Ok((
            self.mode.revision.load(Relaxed),
            (
                parent_id,
                self.properties(parent_id, &property_names),
                children,
            ),
        ))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, Properties)> {
        let ids = if ids.is_empty() {
            Vec::from(MENU_ITEMS)
        } else {
            ids
        };
        ids.into_iter()
            .filter(|id| *id == 0 || MENU_ITEMS.contains(id))
            .map(|id| (id, self.properties(id, &property_names)))
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> fdo::Result<OwnedValue> {
        self.properties(id, &[])
            .remove(&name)
            .ok_or_else(|| fdo::Error::InvalidArgs("Unknown menu property".into()))
    }

    fn event(&self, id: i32, event_id: &str, _data: OwnedValue, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        let event = match id {
            SHOW => Event::Show,
            RESTART => Event::Restart,
            RULE => Event::Mode(OutboundMode::Rule),
            GLOBAL => Event::Mode(OutboundMode::Global),
            DIRECT => Event::Mode(OutboundMode::Direct),
            QUIT => Event::Quit,
            _ => return,
        };
        let _ = self.events.try_send(event);
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        let mut errors = Vec::new();
        for (id, event, data, stamp) in events {
            if !MENU_ITEMS.contains(&id) && id != 0 {
                errors.push(id);
            } else {
                self.event(id, &event, data, stamp);
            }
        }
        errors
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

impl Menu {
    fn properties(&self, id: i32, names: &[String]) -> Properties {
        let mut props = Properties::new();
        let string = |value: &'static str| OwnedValue::from(Str::from(value));
        match id {
            0 => {
                props.insert("children-display".into(), string("submenu"));
            }
            3 | 7 => {
                props.insert("type".into(), string("separator"));
            }
            _ => {
                let label = match id {
                    SHOW => tr("tray.show"),
                    RESTART => tr("tray.restart"),
                    RULE => tr("layout.routing"),
                    GLOBAL => tr("tray.global"),
                    DIRECT => tr("tray.direct"),
                    QUIT => tr("tray.quit"),
                    _ => return props,
                };
                props.insert("label".into(), string(label));
                if matches!(id, RULE | GLOBAL | DIRECT) {
                    props.insert("toggle-type".into(), string("radio"));
                    props.insert(
                        "toggle-state".into(),
                        i32::from(self.mode.checked.load(Relaxed) == id).into(),
                    );
                }
            }
        }
        if !names.is_empty() {
            props.retain(|name, _| names.contains(name));
        }
        props
    }
}
