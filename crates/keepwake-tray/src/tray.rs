//! The tray icon and its menu. It draws a `View` and turns a click into an `Action`.

use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::icon;
#[cfg(target_os = "macos")]
use crate::icon_macos;
#[cfg(windows)]
use crate::icon_windows;
use crate::model::{
    Action, DISPLAY_LABEL, LID_LABEL, LID_LEFT, NAME, PRESETS, QUIT_LABEL, QUIT_NOTE,
    RESTORE_LABEL, SETTINGS_LABEL, STOP_LABEL, View,
};

const DISPLAY_ID: &str = "display";
const LID_ID: &str = "lid";
const STOP_ID: &str = "stop";
const RESTORE_ID: &str = "restore";
const SETTINGS_ID: &str = "settings";
const QUIT_ID: &str = "quit";
const NO_TRAY: &str = "keepwake could not add its tray icon.";

pub fn action(id: &MenuId) -> Option<Action> {
    match id.0.as_str() {
        DISPLAY_ID => Some(Action::ToggleDisplay),
        LID_ID => Some(Action::ToggleLid),
        STOP_ID => Some(Action::Stop),
        RESTORE_ID => Some(Action::RestoreLid),
        SETTINGS_ID => Some(Action::Settings),
        QUIT_ID => Some(Action::Quit),
        other => PRESETS
            .iter()
            .find(|(_, arg)| *arg == other)
            .map(|(_, arg)| Action::Start(arg)),
    }
}

pub struct Tray {
    icon: TrayIcon,
    menu: Menu,
    status: MenuItem,
    note: MenuItem,
    note_shown: bool,
    lid_left: MenuItem,
    restore: MenuItem,
    lid_left_shown: bool,
    presets: Vec<MenuItem>,
    display: CheckMenuItem,
    lid: CheckMenuItem,
    stop: MenuItem,
    /// The state and the shade of the icon on the screen.
    shown: Option<Look>,
}

type Look = (bool, u8);

/// Draws a look that is not on the screen yet. A draw that fails is tried again at the next call.
fn draw_once(shown: &mut Option<Look>, look: Look, draw: impl FnOnce(Look) -> bool) {
    if *shown != Some(look) && draw(look) {
        *shown = Some(look);
    }
}

impl Tray {
    /// Call on the main thread. On macOS the event loop must already run.
    pub fn new() -> Result<Self, String> {
        let menu = Menu::new();
        let status = MenuItem::new(NAME, false, None);
        let note = MenuItem::new(QUIT_NOTE, false, None);
        let lid_left = MenuItem::new(LID_LEFT, false, None);
        let restore = MenuItem::with_id(RESTORE_ID, RESTORE_LABEL, false, None);
        let presets: Vec<MenuItem> = PRESETS
            .iter()
            .map(|(label, arg)| MenuItem::with_id(*arg, label, true, None))
            .collect();
        let display = CheckMenuItem::with_id(DISPLAY_ID, DISPLAY_LABEL, true, false, None);
        let lid = CheckMenuItem::with_id(LID_ID, LID_LABEL, true, false, None);
        let stop = MenuItem::with_id(STOP_ID, STOP_LABEL, false, None);
        let settings = MenuItem::with_id(SETTINGS_ID, SETTINGS_LABEL, true, None);
        let quit = MenuItem::with_id(QUIT_ID, QUIT_LABEL, true, None);

        let failed = |_| NO_TRAY.to_string();
        menu.append(&status).map_err(failed)?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(failed)?;
        for item in &presets {
            menu.append(item).map_err(failed)?;
        }
        menu.append_items(&[
            &PredefinedMenuItem::separator(),
            &display,
            &lid,
            &PredefinedMenuItem::separator(),
            &stop,
            &settings,
            &quit,
        ])
        .map_err(failed)?;

        let builder = TrayIconBuilder::new()
            .with_tooltip(NAME)
            .with_menu(Box::new(menu.clone()));
        // macOS draws a template icon in the menu bar's own colour.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(image((false, shade()))?);
        #[cfg(windows)]
        let builder = builder.with_icon(image((false, shade()))?);
        let icon = builder.build().map_err(|_| NO_TRAY.to_string())?;

        Ok(Self {
            icon,
            menu,
            status,
            note,
            note_shown: false,
            lid_left,
            restore,
            lid_left_shown: false,
            presets,
            display,
            lid,
            stop,
            shown: None,
        })
    }

    pub fn show(&mut self, view: impl FnOnce() -> View) {
        let view = view();
        self.status.set_text(&view.menu);
        if view.running != self.note_shown {
            let changed = if view.running {
                self.menu.insert(&self.note, 1)
            } else {
                self.menu.remove(&self.note)
            };
            if changed.is_ok() {
                self.note_shown = view.running;
            }
        }
        if view.lid_left != self.lid_left_shown {
            let changed = if view.lid_left {
                self.menu.insert_items(&[&self.lid_left, &self.restore], 1)
            } else {
                self.menu
                    .remove(&self.lid_left)
                    .and_then(|()| self.menu.remove(&self.restore))
            };
            if changed.is_ok() {
                self.lid_left_shown = view.lid_left;
            }
        }
        self.restore.set_enabled(view.can_restore);
        for preset in &self.presets {
            preset.set_enabled(view.can_start);
        }
        for (item, checked) in [(&self.display, view.display), (&self.lid, view.lid)] {
            item.set_checked(checked);
            item.set_enabled(view.can_switch);
        }
        self.stop.set_enabled(view.can_stop);
        let _ = self
            .icon
            .set_tooltip(Some(format!("{NAME}: {}", view.menu)));
        draw_once(&mut self.shown, (view.running, shade()), |look| {
            set_image(&self.icon, look)
        });
    }

    /// Calls `changed` when Windows gets other colours.
    #[cfg(windows)]
    pub fn follow_colours(&self, changed: impl Fn() + 'static) {
        icon_windows::follow_colours(self.icon.window_handle(), changed);
    }
}

#[cfg(target_os = "macos")]
fn shade() -> u8 {
    icon::TEMPLATE
}

#[cfg(windows)]
fn shade() -> u8 {
    icon::shade(icon_windows::light_taskbar())
}

#[cfg(target_os = "macos")]
fn set_image(icon: &TrayIcon, (active, _): (bool, u8)) -> bool {
    icon_macos::show(icon, active)
}

#[cfg(windows)]
fn set_image(icon: &TrayIcon, look: (bool, u8)) -> bool {
    image(look).is_ok_and(|image| icon.set_icon(Some(image)).is_ok())
}

#[cfg(target_os = "macos")]
fn image((active, _): (bool, u8)) -> Result<Icon, String> {
    icon_macos::picture(active, 1).ok_or_else(|| NO_TRAY.to_string())
}

#[cfg(windows)]
fn image((active, shade): (bool, u8)) -> Result<Icon, String> {
    icon::tray(active, icon_windows::tray_size(), shade)
        .and_then(|icon| Icon::from_rgba(icon.rgba, icon.width, icon.height).ok())
        .ok_or_else(|| NO_TRAY.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_drawn_for_each_change_and_only_then() {
        let (mut shown, mut drawn) = (None, Vec::new());
        let mut show = |look, works| {
            draw_once(&mut shown, look, |look| {
                drawn.push(look);
                works
            })
        };
        let (idle, running, light) = ((false, 0), (true, 0), (true, 1));
        show(idle, true);
        show(idle, true);
        show(running, false);
        show(running, true);
        show(light, true);
        show(idle, true);
        assert_eq!(drawn, [idle, running, running, light, idle]);
    }

    #[test]
    fn every_menu_id_has_its_action() {
        for (id, expected) in [
            ("30m", Action::Start("30m")),
            ("4h", Action::Start("4h")),
            (DISPLAY_ID, Action::ToggleDisplay),
            (LID_ID, Action::ToggleLid),
            (STOP_ID, Action::Stop),
            (RESTORE_ID, Action::RestoreLid),
            (SETTINGS_ID, Action::Settings),
            (QUIT_ID, Action::Quit),
        ] {
            assert_eq!(action(&MenuId::new(id)), Some(expected));
        }
        assert_eq!(action(&MenuId::new("other")), None);
    }
}
