//! The tray icon and the window icon. `assets/make.py` makes the pictures.

use eframe::egui::IconData;
use eframe::icon_data::from_png_bytes;

/// The app icon.
const WINDOW: &[u8] = include_bytes!("../icons/window.png");
/// The same logo for a corner of the window, at two pixels per point.
const CORNER: &[u8] = include_bytes!("../icons/corner.png");

/// macOS takes a black picture as a template and recolours it itself.
#[cfg(any(target_os = "macos", test))]
pub const TEMPLATE: u8 = 0;
#[cfg(any(not(target_os = "macos"), test))]
const ON_DARK: u8 = 0xff;
#[cfg(any(not(target_os = "macos"), test))]
const ON_LIGHT: u8 = 0x1a;

macro_rules! picture {
    ($size:literal) => {
        (
            $size,
            include_bytes!(concat!("../icons/running-", $size, ".png")),
            include_bytes!(concat!("../icons/idle-", $size, ".png")),
        )
    };
}
/// Size in pixels, running and idle. Each size is drawn for its own pixel grid.
const PICTURES: [(u32, &[u8], &[u8]); 8] = [
    picture!(16),
    picture!(20),
    picture!(22),
    picture!(24),
    picture!(28),
    picture!(32),
    picture!(40),
    picture!(48),
];

/// The shade for a bar. Most bars are dark, so one that does not say what it is gets white.
#[cfg(any(not(target_os = "macos"), test))]
pub fn shade(light_bar: Option<bool>) -> u8 {
    if light_bar == Some(true) {
        ON_LIGHT
    } else {
        ON_DARK
    }
}

/// `desktop` is `XDG_CURRENT_DESKTOP`, a list with colons. The top bar of GNOME is always dark.
#[cfg(any(target_os = "linux", test))]
pub fn always_dark(desktop: &str) -> bool {
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("GNOME"))
}

/// The portal's `color-scheme`: 1 is dark, 2 is light, 0 is no preference.
#[cfg(any(target_os = "linux", test))]
pub fn light_scheme(scheme: Option<u32>) -> Option<bool> {
    match scheme? {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// The smallest picture that has at least `size` pixels, or the largest one, in one shade of grey.
/// The two states differ in shape, not in colour.
pub fn tray(active: bool, size: u32, shade: u8) -> Option<IconData> {
    let (_, running, idle) = PICTURES
        .iter()
        .find(|(pixels, ..)| *pixels >= size)
        .or(PICTURES.last())?;
    let mut icon = from_png_bytes(if active { running } else { idle }).ok()?;
    for pixel in icon.rgba.chunks_mut(4) {
        pixel[..3].fill(shade);
    }
    Some(icon)
}

/// Every size, for a Linux panel, which takes the one that fits.
#[cfg(target_os = "linux")]
pub fn tray_sizes(active: bool, shade: u8) -> impl Iterator<Item = IconData> {
    PICTURES
        .iter()
        .filter_map(move |(size, ..)| tray(active, *size, shade))
}

pub fn window() -> IconData {
    from_png_bytes(WINDOW).unwrap_or_default()
}

pub fn corner() -> IconData {
    from_png_bytes(CORNER).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::tests::contrast;
    use eframe::egui::Color32;

    #[test]
    fn states_differ_in_shape_not_colour() {
        for (size, ..) in PICTURES {
            let (idle, active) = (
                tray(false, size, TEMPLATE).unwrap(),
                tray(true, size, TEMPLATE).unwrap(),
            );
            let ink = |icon: &IconData| icon.rgba.chunks(4).map(|p| u32::from(p[3])).sum::<u32>();
            assert!(ink(&active) > ink(&idle) * 11 / 10, "{size}");
            for pixel in idle.rgba.chunks(4).chain(active.rgba.chunks(4)) {
                assert_eq!(pixel[..3], [TEMPLATE; 3], "{size}");
            }
        }
    }

    #[test]
    fn each_size_has_its_own_picture_and_others_get_the_next_larger_one() {
        for (size, ..) in PICTURES {
            for active in [false, true] {
                let icon = tray(active, size, TEMPLATE).unwrap();
                assert_eq!((icon.width, icon.height), (size, size));
            }
        }
        assert_eq!(tray(true, 26, TEMPLATE).unwrap().width, 28);
        assert_eq!(tray(true, 64, TEMPLATE).unwrap().width, 48);
    }

    #[test]
    fn the_icon_is_white_unless_the_bar_is_light() {
        assert_eq!(shade(Some(true)), ON_LIGHT);
        assert_eq!(shade(Some(false)), ON_DARK);
        assert_eq!(shade(None), ON_DARK);
        for scheme in [None, Some(0), Some(1), Some(3)] {
            assert_eq!(shade(light_scheme(scheme)), ON_DARK, "{scheme:?}");
        }
        assert_eq!(shade(light_scheme(Some(2))), ON_LIGHT);
    }

    #[test]
    fn gnome_is_found_in_the_list_of_desktops() {
        for name in ["GNOME", "ubuntu:GNOME", "GNOME-Classic:GNOME", "pop:gnome"] {
            assert!(always_dark(name), "{name}");
        }
        for name in ["", "KDE", "XFCE", "X-Cinnamon", "Budgie"] {
            assert!(!always_dark(name), "{name}");
        }
    }

    #[test]
    fn both_shades_are_clear_on_their_bars() {
        let ink = |light| Color32::from_gray(tray(true, 16, shade(Some(light))).unwrap().rgba[0]);
        for bar in [0x00, 0x20, 0x2d] {
            assert!(
                contrast(ink(false), Color32::from_gray(bar)) >= 12.0,
                "{bar}"
            );
        }
        for bar in [0xe0, 0xee, 0xff] {
            assert!(
                contrast(ink(true), Color32::from_gray(bar)) >= 12.0,
                "{bar}"
            );
        }
    }

    #[test]
    fn the_window_has_the_logo() {
        let icon = window();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!((corner().width, corner().height), (64, 64));
    }
}
