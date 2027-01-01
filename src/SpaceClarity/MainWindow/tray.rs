//! The icon in the system tray, and notifications. Both are services of the
//! desktop. GNOME only has a tray with an extension. Without one, SpaceClarity
//! still runs in the background, and starting it again shows the window.
use crate::Core::{APP_ID, localise::t};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};
use zbus::{
    blocking::{Connection, MessageIterator, connection::Builder, fdo::DBusProxy},
    interface,
    zvariant::{ObjectPath, OwnedValue, Value},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayEvent {
    Open,
    Scan,
    Pause,
    Quit,
}

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "/StatusNotifierItem";
const MENU: &str = "/MenuBar";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_AT: &str = "/org/freedesktop/Notifications";

/// The width, the height, and four bytes for each pixel, the opaqueness first.
type Picture = (i32, i32, Vec<u8>);

/// The icon in the sizes of most trays, for a SpaceClarity that isn't
/// installed. Otherwise, the desktop finds it by its name.
fn pictures() -> Vec<Picture> {
    let logo = include_bytes!("../../../assets/logo.png");
    let Ok(logo) = image::load_from_memory(logo) else {
        return Vec::new();
    };
    let picture = |size: u32| {
        let small = logo.resize(size, size, image::imageops::FilterType::Lanczos3);
        let pixels = small.into_rgba8();
        let bytes = pixels
            .pixels()
            .flat_map(|p| [p.0[3], p.0[0], p.0[1], p.0[2]])
            .collect();
        (pixels.width() as i32, pixels.height() as i32, bytes)
    };
    [22, 32, 48, 64].into_iter().map(picture).collect()
}

fn installed_icon() -> bool {
    ["/usr/share", "/usr/local/share"].iter().any(|place| {
        let icon = format!("icons/hicolor/scalable/apps/{APP_ID}.svg");
        Path::new(place).join(icon).is_file()
    })
}

struct Item {
    events: Sender<TrayEvent>,
    installed: bool,
    pictures: Vec<Picture>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        "spaceclarity"
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "SpaceClarity"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        if self.installed { APP_ID } else { "" }
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Picture> {
        self.pictures.clone()
    }
    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<Picture>, String, String) {
        (
            String::new(),
            Vec::new(),
            "SpaceClarity".into(),
            String::new(),
        )
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU)
    }

    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.events.send(TrayEvent::Open);
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.events.send(TrayEvent::Open);
    }
    fn context_menu(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

/// What the menu has, in its order. The line has no name.
const ENTRIES: [(i32, &str, Option<TrayEvent>); 5] = [
    (1, "Open SpaceClarity", Some(TrayEvent::Open)),
    (2, "Scan now", Some(TrayEvent::Scan)),
    (3, "Pause reminders for one day", Some(TrayEvent::Pause)),
    (4, "", None),
    (5, "Quit", Some(TrayEvent::Quit)),
];

type Properties = HashMap<String, OwnedValue>;
/// A number, what it looks like, and what is in it.
type Node = (i32, Properties, Vec<OwnedValue>);

fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    // Only a file that is part of a value can't be copied.
    value
        .into()
        .try_to_owned()
        .unwrap_or_else(|_| OwnedValue::from(0u8))
}

/// How an entry looks. Zero is the menu itself.
fn properties(id: i32) -> Properties {
    let list: Vec<(&str, OwnedValue)> = match ENTRIES.iter().find(|entry| entry.0 == id) {
        Some((_, "", _)) => vec![("type", owned("separator"))],
        // An underscore would mark a key for the letter behind it.
        Some((_, name, _)) => vec![("label", owned(t(name).replace('_', "__")))],
        None => vec![("children-display", owned("submenu"))],
    };
    list.into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

struct Menu {
    events: Sender<TrayEvent>,
}

impl Menu {
    fn clicked(&self, id: i32, event: &str) {
        let entry = ENTRIES.iter().find(|entry| entry.0 == id);
        if event == "clicked"
            && let Some(event) = entry.and_then(|entry| entry.2)
        {
            let _ = self.events.send(event);
        }
    }
}

#[interface(name = "com.canonical.dbusmenu")]
impl Menu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    /// The entries below `parent`, and how often that has changed.
    fn get_layout(&self, parent: i32, depth: i32, _names: Vec<String>) -> (u32, Node) {
        let inside = |id: i32| {
            let none = Vec::<Value>::new();
            owned((id, properties(id), none))
        };
        let children = if parent == 0 && depth != 0 {
            ENTRIES.iter().map(|entry| inside(entry.0)).collect()
        } else {
            Vec::new()
        };
        (1, (parent, properties(parent), children))
    }

    fn get_group_properties(&self, ids: Vec<i32>, _names: Vec<String>) -> Vec<(i32, Properties)> {
        let all = ENTRIES.iter().map(|entry| entry.0);
        let wanted = all.filter(|id| ids.is_empty() || ids.contains(id));
        wanted.map(|id| (id, properties(id))).collect()
    }

    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<OwnedValue> {
        let found = properties(id).remove(name);
        found.ok_or_else(|| zbus::fdo::Error::InvalidArgs("No such property".into()))
    }

    fn event(&self, id: i32, event: &str, _data: Value<'_>, _time: u32) {
        self.clicked(id, event);
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event, ..) in events {
            self.clicked(id, &event);
        }
        Vec::new()
    }

    /// The language can have changed since the last time.
    fn about_to_show(&self, _id: i32) -> bool {
        true
    }

    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (ids, Vec::new())
    }
}

pub struct Tray {
    bus: Connection,
    name: String,
    events: Receiver<TrayEvent>,
    /// The numbers of the notifications that were shown.
    shown: Arc<Mutex<Vec<u32>>>,
}

fn failed(error: zbus::Error) -> io::Error {
    io::Error::other(error.to_string())
}

impl Tray {
    pub fn new() -> io::Result<Self> {
        let (send, events) = mpsc::channel();
        let installed = installed_icon();
        let item = Item {
            events: send.clone(),
            installed,
            pictures: if installed { Vec::new() } else { pictures() },
        };
        let menu = Menu {
            events: send.clone(),
        };
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let open = || {
            Builder::session()?
                .method_timeout(Duration::from_secs(5))
                .serve_at(ITEM, item)?
                .serve_at(MENU, menu)?
                .name(name.clone())?
                .build()
        };
        let bus = open().map_err(failed)?;
        let tray = Self {
            bus,
            name,
            events,
            shown: Arc::default(),
        };
        // Without a tray, this does nothing. One can still come later, for
        // example when the desktop has finished starting.
        tray.register();
        tray.follow(send)?;
        Ok(tray)
    }

    fn register(&self) {
        register(&self.bus, &self.name);
    }

    /// Whether the desktop has a place for the icon.
    pub fn has_a_place(&self) -> bool {
        let owner = DBusProxy::new(&self.bus).map(|proxy| match WATCHER.try_into() {
            Ok(name) => proxy.name_has_owner(name).unwrap_or(false),
            Err(_) => false,
        });
        owner.unwrap_or(false)
    }

    /// Hear about a new tray, and about clicks on a notification.
    fn follow(&self, events: Sender<TrayEvent>) -> io::Result<()> {
        let (bus, name) = (self.bus.clone(), self.name.clone());
        let proxy = DBusProxy::new(&bus).map_err(failed)?;
        let changes = proxy
            .receive_name_owner_changed_with_args(&[(0, WATCHER)])
            .map_err(failed)?;
        let first = bus.clone();
        thread::Builder::new()
            .name("System tray".into())
            .spawn(move || {
                for change in changes {
                    let owner = change
                        .args()
                        .ok()
                        .is_some_and(|args| args.new_owner.is_some());
                    if owner {
                        register(&first, &name);
                    }
                }
            })?;
        let rule = format!("type='signal',interface='{NOTIFICATIONS}',member='ActionInvoked'");
        let messages =
            MessageIterator::for_match_rule(rule.as_str(), &bus, None).map_err(failed)?;
        let shown = self.shown.clone();
        thread::Builder::new()
            .name("Notifications".into())
            .spawn(move || {
                for message in messages.flatten() {
                    let Ok((id, _action)) = message.body().deserialize::<(u32, String)>() else {
                        continue;
                    };
                    let ours = shown.lock().unwrap_or_else(PoisonError::into_inner);
                    if ours.contains(&id) {
                        let _ = events.send(TrayEvent::Scan);
                    }
                }
            })?;
        Ok(())
    }

    pub fn poll(&self) -> Option<TrayEvent> {
        self.events.try_recv().ok()
    }

    /// Returns whether the desktop accepted the notification. It can still be
    /// shown later, or never, if nobody wants to be disturbed.
    pub fn notify(&self, title: &str, message: &str) -> bool {
        let quiet = self.bus.call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_AT,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(NOTIFICATIONS, "Inhibited"),
        );
        let quiet = quiet.ok().and_then(|reply| {
            let value: OwnedValue = reply.body().deserialize().ok()?;
            bool::try_from(value).ok()
        });
        if quiet == Some(true) {
            return false;
        }
        let open = t("Open SpaceClarity");
        let hints = HashMap::from([("desktop-entry", Value::from(APP_ID))]);
        // The first part of an action is its name. This one is a click on the
        // notification itself.
        let actions = ["default", open.as_str()];
        let sent = self.bus.call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_AT,
            Some(NOTIFICATIONS),
            "Notify",
            &(
                "SpaceClarity",
                0u32,
                APP_ID,
                title,
                message,
                &actions[..],
                hints,
                -1i32,
            ),
        );
        let id = sent
            .ok()
            .and_then(|reply| reply.body().deserialize::<u32>().ok());
        if let Some(id) = id {
            let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
            shown.push(id);
        }
        id.is_some()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // The icon goes with its name, and the two threads with their bus.
        let _ = self.bus.release_name(self.name.as_str());
        let _ = self.bus.clone().close();
    }
}

fn register(bus: &Connection, name: &str) {
    let path = "/StatusNotifierWatcher";
    let _ = bus.call_method(
        Some(WATCHER),
        path,
        Some(WATCHER),
        "RegisterStatusNotifierItem",
        &(name,),
    );
}

/// Say something without a window, for example that none could be opened.
pub(crate) fn tell(title: &str, message: &str) {
    let hints = HashMap::from([("desktop-entry", Value::from(APP_ID))]);
    let none: &[&str] = &[];
    let limit = Duration::from_secs(5);
    let bus = Builder::session().and_then(|bus| bus.method_timeout(limit).build());
    if let Ok(bus) = bus {
        let _ = bus.call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_AT,
            Some(NOTIFICATIONS),
            "Notify",
            &(
                "SpaceClarity",
                0u32,
                APP_ID,
                title,
                message,
                none,
                hints,
                -1i32,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_has_every_entry_and_a_click_is_heard() {
        let (events, heard) = mpsc::channel();
        let menu = Menu { events };
        let (_, (id, own, children)) = menu.get_layout(0, -1, Vec::new());
        assert_eq!((id, children.len()), (0, ENTRIES.len()));
        assert!(own.contains_key("children-display"));
        assert!(menu.get_layout(2, -1, Vec::new()).1.2.is_empty());
        assert!(menu.get_layout(0, 0, Vec::new()).1.2.is_empty());
        let label = |id| menu.get_property(id, "label").ok();
        let label = |id| label(id).and_then(|value| String::try_from(value).ok());
        assert_eq!(label(5).as_deref(), Some("Quit"));
        assert_eq!(label(4), None);
        assert_eq!(menu.get_group_properties(vec![1, 4, 9], vec![]).len(), 2);
        menu.event(3, "hovered", Value::from(0), 0);
        menu.event(4, "clicked", Value::from(0), 0);
        menu.event(3, "clicked", Value::from(0), 0);
        menu.event_group(vec![(5, "clicked".into(), owned(0), 0)]);
        let all: Vec<_> = heard.try_iter().collect();
        assert_eq!(all, [TrayEvent::Pause, TrayEvent::Quit]);
    }

    #[test]
    fn the_pictures_have_four_bytes_for_each_pixel() {
        let pictures = pictures();
        assert_eq!(pictures.len(), 4);
        for (width, height, bytes) in &pictures {
            assert_eq!(bytes.len() as i32, width * height * 4);
        }
        // The corner is clear, and something in the middle isn't.
        let (width, height, bytes) = &pictures[2];
        let middle = ((height / 2 * width + width / 2) * 4) as usize;
        assert!(bytes[0] == 0 && bytes[middle] == 255);
    }
}
