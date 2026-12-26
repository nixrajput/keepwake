//! The tray icon and its menu on Linux. It speaks to the desktop through `ksni`, which tells when the
//! menu opens.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use std::{env, thread};

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
use ksni::{OfflineReason, ToolTip};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

use crate::icon;
use crate::model::{
    Action, DESKTOP_LOST, DISPLAY_LABEL, LID_LABEL, LID_LEFT, NAME, PRESETS, QUIT_LABEL, QUIT_NOTE,
    RESTORE_LABEL, SETTINGS_LABEL, STOP_LABEL, View,
};

/// A desktop's panel can restart. Only when it stays away this long does the window take its place.
const PANEL_RESTART: Duration = Duration::from_secs(10);
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";
const COLOURS: &str = "org.freedesktop.appearance";
const SCHEME: &str = "color-scheme";

/// What the desktop asks for. `ksni` calls it on its own thread and holds its lock meanwhile.
struct Item {
    view: View,
    /// The colour of the icon.
    shade: u8,
    /// Reads the session and gives what the opening menu shows. It must not wait for the tray.
    look: Box<dyn Fn() -> View + Send>,
    act: Arc<dyn Fn(Action) + Send + Sync>,
    /// How often the panel came back.
    returns: Arc<AtomicU32>,
    patience: Duration,
}

pub struct Tray(Handle<Item>);

impl Tray {
    /// An error means that nothing on this desktop shows tray icons.
    pub fn new(
        view: View,
        look: impl Fn() -> View + Send + 'static,
        act: impl Fn(Action) + Send + Sync + 'static,
    ) -> Result<Self, ksni::Error> {
        let item = Item {
            view,
            shade: icon::shade(None),
            look: Box::new(look),
            act: Arc::new(act),
            returns: Arc::default(),
            patience: PANEL_RESTART,
        };
        let tray = item.spawn()?;
        let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !icon::always_dark(&desktop) {
            let handle = tray.clone();
            // Without a portal the icon stays white.
            thread::spawn(move || {
                follow_colours(|scheme| {
                    handle.update(|item| item.shade = icon::shade(icon::light_scheme(scheme)));
                })
            });
        }
        Ok(Self(tray))
    }

    /// Asks for the view only when it has the item, so that it cannot replace a newer one.
    pub fn show(&mut self, view: impl FnOnce() -> View) {
        self.0.update(|item| item.view = view());
    }
}

/// Tells the `color-scheme` of the desktop now, and again each time that it changes.
fn follow_colours(tell: impl Fn(Option<u32>)) -> zbus::Result<()> {
    let bus = Connection::session()?;
    let portal = Proxy::new(&bus, PORTAL, PORTAL_PATH, PORTAL_SETTINGS)?;
    // Before the first read, so that no change is lost between the two.
    let changes =
        portal.receive_signal_with_args("SettingChanged", &[(0, COLOURS), (1, SCHEME)])?;
    if let Ok(value) = portal.call::<_, _, OwnedValue>("Read", &(COLOURS, SCHEME)) {
        tell(number(&value));
    }
    for change in changes {
        let body = change.body();
        let (_, _, value): (&str, &str, Value) = body.deserialize()?;
        tell(number(&value));
    }
    Ok(())
}

/// `Read` wraps its answer in one more variant than the signal does.
fn number(value: &Value) -> Option<u32> {
    match value {
        Value::U32(number) => Some(*number),
        Value::Value(inner) => number(inner),
        _ => None,
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        NAME.into()
    }

    fn title(&self) -> String {
        NAME.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        // The panel takes the size that fits.
        icon::tray_sizes(self.view.running, self.shade)
            .map(|mut icon| {
                for pixel in icon.rgba.as_chunks_mut::<4>().0 {
                    // RGBA to the ARGB of the protocol.
                    pixel.rotate_right(1);
                }
                ksni::Icon {
                    width: icon.width as i32,
                    height: icon.height as i32,
                    data: icon.rgba,
                }
            })
            .collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            description: format!("{NAME}: {}", self.view.menu),
            ..Default::default()
        }
    }

    /// KDE and others send a left click here instead of opening the menu.
    fn activate(&mut self, _: i32, _: i32) {
        (self.act)(Action::Settings);
    }

    fn menu_about_to_show(&mut self) {
        self.view = (self.look)();
    }

    fn watcher_online(&self) {
        self.returns.fetch_add(1, Ordering::SeqCst);
    }

    /// The icon is gone. The tray stays, and comes back with the panel. If the panel stays away, the
    /// window opens.
    fn watcher_offline(&self, _: OfflineReason) -> bool {
        let (returns, act, patience) = (self.returns.clone(), self.act.clone(), self.patience);
        let before = returns.load(Ordering::SeqCst);
        thread::spawn(move || {
            thread::sleep(patience);
            if returns.load(Ordering::SeqCst) == before {
                act(Action::Settings);
            }
        });
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let view = &self.view;
        let mut menu = vec![text(&view.menu)];
        if view.desktop_lost {
            menu.push(text(DESKTOP_LOST));
        }
        if view.lid_left {
            menu.push(text(LID_LEFT));
            menu.push(button(RESTORE_LABEL, view.can_restore, Action::RestoreLid));
        }
        if view.running {
            menu.push(text(QUIT_NOTE));
        }
        menu.push(MenuItem::Separator);
        for (label, duration) in PRESETS {
            menu.push(button(label, view.can_start, Action::Start(duration)));
        }
        let can_switch = view.can_switch;
        menu.extend([
            MenuItem::Separator,
            check(
                DISPLAY_LABEL,
                view.display,
                can_switch,
                Action::ToggleDisplay,
            ),
            check(LID_LABEL, view.lid, can_switch, Action::ToggleLid),
            MenuItem::Separator,
            button(STOP_LABEL, view.can_stop, Action::Stop),
            button(SETTINGS_LABEL, true, Action::Settings),
            button(QUIT_LABEL, true, Action::Quit),
        ]);
        menu
    }
}

fn text(label: &str) -> MenuItem<Item> {
    StandardItem {
        // One underscore would mark a shortcut key.
        label: label.replace('_', "__"),
        enabled: false,
        ..Default::default()
    }
    .into()
}

fn button(label: &str, enabled: bool, action: Action) -> MenuItem<Item> {
    StandardItem {
        label: label.into(),
        enabled,
        activate: Box::new(move |item: &mut Item| (item.act)(action)),
        ..Default::default()
    }
    .into()
}

fn check(label: &str, checked: bool, enabled: bool, action: Action) -> MenuItem<Item> {
    CheckmarkItem {
        label: label.into(),
        checked,
        enabled,
        activate: Box::new(move |item: &mut Item| (item.act)(action)),
        ..Default::default()
    }
    .into()
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};

    use ksni::Tray;

    use super::*;
    use crate::app::fake::faked;
    use crate::app::tests::running_session;
    use crate::model::STATUS_UNKNOWN;
    use crate::sync::{SYNC, fake::FakeCore};
    use crate::test_home::in_temp_home;

    fn item(core: &FakeCore) -> (Item, mpsc::Receiver<Action>) {
        let app = faked(core);
        let view = app.view();
        let app = Mutex::new(app);
        let (sender, chosen) = mpsc::channel();
        let item = Item {
            view,
            shade: icon::shade(None),
            look: Box::new(move || {
                let mut app = app.lock().unwrap();
                app.refresh();
                app.view()
            }),
            act: Arc::new(move |action| sender.send(action).unwrap()),
            returns: Arc::default(),
            patience: Duration::from_secs(1),
        };
        (item, chosen)
    }

    /// Each line as its label, with `-` before a disabled one and `*` before a checked one.
    fn lines(item: &Item) -> Vec<String> {
        let line = |entry| match entry {
            MenuItem::Standard(entry) => match entry.enabled {
                true => entry.label,
                false => format!("-{}", entry.label),
            },
            MenuItem::Checkmark(entry) => {
                let enabled = if entry.enabled { "" } else { "-" };
                let checked = if entry.checked { "*" } else { "" };
                format!("{enabled}{checked}{}", entry.label)
            }
            _ => "---".into(),
        };
        item.menu().into_iter().map(line).collect()
    }

    #[test]
    fn the_menu_shows_the_view_and_each_item_does_its_action() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.lid_left = true);
        let (mut item, chosen) = item(&core);
        assert_eq!(
            lines(&item),
            [
                "-Not keeping awake",
                "-An earlier session left the lid setting changed.",
                "Restore lid setting",
                "---",
                "Start for 30 minutes",
                "Start for 1 hour",
                "Start for 2 hours",
                "Start for 4 hours",
                "---",
                "Keep screen on",
                "Keep running with lid closed",
                "---",
                "-Stop",
                "Settings...",
                "Quit",
            ]
        );
        for entry in item.menu() {
            match entry {
                MenuItem::Standard(entry) if entry.enabled => (entry.activate)(&mut item),
                MenuItem::Checkmark(entry) => (entry.activate)(&mut item),
                _ => {}
            }
        }
        assert_eq!(
            chosen.try_iter().collect::<Vec<_>>(),
            [
                Action::RestoreLid,
                Action::Start("30m"),
                Action::Start("1h"),
                Action::Start("2h"),
                Action::Start("4h"),
                Action::ToggleDisplay,
                Action::ToggleLid,
                Action::Settings,
                Action::Quit,
            ]
        );
    }

    #[test]
    fn an_opening_menu_shows_the_session_as_it_is_or_not_known() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let (mut item, _chosen) = item(&core);
        let sizes: Vec<_> = item.icon_pixmap().iter().map(|icon| icon.width).collect();
        assert_eq!(sizes, [16, 20, 22, 24, 28, 32, 40, 48]);
        let idle = item.icon_pixmap().remove(0).data;
        core.set(|reading| reading.session = running_session());
        item.menu_about_to_show();
        let shown = lines(&item);
        assert!(shown[0].starts_with("-Awake: "), "{shown:?}");
        assert_eq!(shown[1], format!("-{QUIT_NOTE}"));
        assert!(shown.contains(&STOP_LABEL.to_string()));
        assert!(shown.contains(&format!("-{DISPLAY_LABEL}")));
        assert_ne!(item.icon_pixmap()[0].data, idle);

        core.set(|reading| reading.desktop_lost = true);
        item.menu_about_to_show();
        assert_eq!(lines(&item)[1], format!("-{DESKTOP_LOST}"));

        core.pass(SYNC * 2);
        core.hang();
        item.menu_about_to_show();
        assert_eq!(lines(&item)[0], format!("-{STATUS_UNKNOWN}"));
        core.resume();
    }

    #[test]
    fn the_window_opens_only_when_the_panel_stays_away() {
        if in_temp_home() {
            return;
        }
        let (item, chosen) = item(&FakeCore::new());
        // A restart: the panel goes and comes back.
        assert!(item.watcher_offline(OfflineReason::No));
        item.watcher_online();
        assert!(chosen.recv_timeout(item.patience * 2).is_err());

        assert!(item.watcher_offline(OfflineReason::No));
        let opened = chosen.recv_timeout(Duration::from_secs(30));
        assert_eq!(opened, Ok(Action::Settings));
    }
}
