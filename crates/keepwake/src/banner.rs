//! The help text on a terminal: the logo, the version and the headings.

/// Two rows of the picture make one line of text. v is violet, a is amber.
const ART: &str = include_str!("art.txt");
const RESET: &str = "\x1b[39m";
const BOLD: &str = "\x1b[1m";
const BOLD_END: &str = "\x1b[22m";
const TITLE: &str = concat!("keepwake ", env!("CARGO_PKG_VERSION"));
const SUMMARY: &str = "Keep your computer awake, even with the lid closed.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Colour {
    Full,
    /// One of 256.
    Table,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Style {
    colour: Colour,
    /// Whether the background is light, if the terminal says so.
    light: Option<bool>,
    blocks: bool,
}

/// The general help for this terminal, or nothing if the plain text is right.
pub fn help(plain: &str) -> Option<String> {
    let var = |name: &str| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned());
    let style = style(var, cfg!(windows))?;
    let logo = columns()? >= width();
    Some(format!(
        "{}{}",
        if logo {
            format!("\n{}\n", draw(style))
        } else {
            String::new()
        },
        dress(plain, style)
    ))
}

/// Puts the version in the place of the first line and makes the headings stand out.
fn dress(plain: &str, style: Style) -> String {
    let (bold, end) = match style.colour {
        Colour::None => ("", ""),
        _ => (BOLD, BOLD_END),
    };
    let mut out = format!("{bold}{TITLE}{end}\n{SUMMARY}");
    for line in plain.lines().skip(1) {
        out.push('\n');
        if line.ends_with(':') && !line.starts_with(' ') {
            let colour = heading(style);
            let reset = if colour.is_empty() { "" } else { RESET };
            out.push_str(&format!("{bold}{colour}{line}{reset}{end}"));
        } else {
            out.push_str(line);
        }
    }
    out
}

/// The amber of the logo is too pale on white. Without a known background, the yellow of the person's
/// own theme fits.
fn heading(style: Style) -> &'static str {
    match (style.light, style.colour) {
        (_, Colour::None) => "",
        (None, _) => "\x1b[33m",
        (Some(false), colour) => code(b'a', colour),
        (Some(true), Colour::Full) => "\x1b[38;2;143;82;16m",
        (Some(true), Colour::Table) => "\x1b[38;5;94m",
    }
}

fn style(var: impl Fn(&str) -> Option<String>, windows: bool) -> Option<Style> {
    let term = var("TERM").unwrap_or_default();
    if term == "dumb" {
        return None;
    }
    let colour = if var("NO_COLOR").is_some() {
        Colour::None
    } else if matches!(var("COLORTERM").as_deref(), Some("truecolor" | "24bit")) {
        Colour::Full
    } else if windows || term.contains("256color") {
        Colour::Table
    } else {
        Colour::None
    };
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .filter_map(&var)
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_lowercase();
    // A Windows console takes Unicode text in every locale.
    let blocks = windows || locale.contains("utf-8") || locale.contains("utf8");
    Some(Style {
        colour,
        light: var("COLORFGBG").as_deref().and_then(light),
        blocks,
    })
}

/// Reads `COLORFGBG`, for example `15;0`. The last number is the background, one of 16 colours.
fn light(colours: &str) -> Option<bool> {
    let background: u8 = colours.rsplit(';').next()?.parse().ok()?;
    Some(matches!(background, 7 | 15))
}

fn width() -> usize {
    ART.lines().map(str::len).max().unwrap_or(0)
}

fn draw(style: Style) -> String {
    let rows: Vec<&[u8]> = ART.lines().map(str::as_bytes).collect();
    let mut out = String::new();
    for pair in rows.chunks(2) {
        let pixel = |row: usize, x: usize| {
            let row = pair.get(row).copied().unwrap_or_default();
            row.get(x).copied().filter(|pixel| *pixel != b'.')
        };
        let mut line = String::new();
        let mut current = None;
        for x in 0..pair.iter().map(|row| row.len()).max().unwrap_or(0) {
            let (top, bottom) = (pixel(0, x), pixel(1, x));
            let Some(ink) = top.or(bottom) else {
                line.push(' ');
                continue;
            };
            if current != Some(ink) {
                line.push_str(code(ink, style.colour));
                current = Some(ink);
            }
            line.push(match (top.is_some(), bottom.is_some(), style.blocks) {
                (true, true, true) => '█',
                (true, false, true) => '▀',
                (_, _, true) => '▄',
                (true, true, false) => '#',
                (true, false, false) => '"',
                (_, _, false) => '_',
            });
        }
        if current.is_some() && style.colour != Colour::None {
            line.push_str(RESET);
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn code(ink: u8, colour: Colour) -> &'static str {
    match (colour, ink) {
        (Colour::Full, b'v') => "\x1b[38;2;155;140;255m",
        (Colour::Full, _) => "\x1b[38;2;240;168;104m",
        (Colour::Table, b'v') => "\x1b[38;5;105m",
        (Colour::Table, _) => "\x1b[38;5;215m",
        (Colour::None, _) => "",
    }
}

/// The width of the terminal, or nothing if the output goes to a file or a pipe.
#[cfg(unix)]
fn columns() -> Option<usize> {
    use std::ffi::{c_int, c_ulong};

    const TIOCGWINSZ: c_ulong = if cfg!(target_os = "macos") {
        0x4008_7468
    } else {
        0x5413
    };
    const STDOUT: c_int = 1;
    unsafe extern "C" {
        fn ioctl(file: c_int, request: c_ulong, ...) -> c_int;
    }
    // Rows, columns, and the size in pixels.
    let mut size = [0u16; 4];
    // SAFETY: the request writes four 16-bit numbers.
    let done = unsafe { ioctl(STDOUT, TIOCGWINSZ, size.as_mut_ptr()) } == 0;
    done.then_some(usize::from(size[1]))
}

/// The width of the console, once it accepts escape codes. A file or a pipe has no console mode.
#[cfg(windows)]
fn columns() -> Option<usize> {
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
        GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode,
    };

    // SAFETY: the handle belongs to this process, and both structures are plain data of the right type.
    unsafe {
        let console = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        let ready = GetConsoleMode(console, &mut mode) != 0
            && SetConsoleMode(console, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
            && GetConsoleScreenBufferInfo(console, &mut info) != 0;
        let window = info.srWindow;
        ready.then(|| usize::try_from(window.Right - window.Left + 1).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XTERM: (&str, &str) = ("TERM", "xterm-256color");
    const UTF8: (&str, &str) = ("LANG", "en_IN.UTF-8");

    fn with(vars: &[(&str, &str)], windows: bool) -> Option<Style> {
        let find = |name: &str| vars.iter().find(|(key, _)| *key == name);
        style(
            |name| find(name).map(|(_, value)| value.to_string()),
            windows,
        )
    }

    fn colour(vars: &[(&str, &str)]) -> Colour {
        with(vars, false).unwrap().colour
    }

    #[test]
    fn the_terminal_says_how_many_colours_it_has() {
        assert_eq!(colour(&[XTERM, ("COLORTERM", "truecolor")]), Colour::Full);
        assert_eq!(colour(&[XTERM, ("COLORTERM", "24bit")]), Colour::Full);
        assert_eq!(colour(&[XTERM]), Colour::Table);
        assert_eq!(colour(&[("TERM", "vt100")]), Colour::None);
        assert_eq!(colour(&[]), Colour::None);
        assert_eq!(with(&[], true).unwrap().colour, Colour::Table);
    }

    #[test]
    fn no_color_and_a_dumb_terminal_win() {
        let full = ("COLORTERM", "truecolor");
        assert_eq!(colour(&[XTERM, full, ("NO_COLOR", "1")]), Colour::None);
        assert_eq!(with(&[("TERM", "dumb"), full], false), None);
        assert_eq!(with(&[("TERM", "dumb")], true), None);
    }

    #[test]
    fn blocks_need_a_utf8_locale() {
        let blocks = |vars: &[(&str, &str)]| with(vars, false).unwrap().blocks;
        assert!(blocks(&[UTF8]));
        assert!(blocks(&[("LC_CTYPE", "C.utf8")]));
        assert!(blocks(&[("LC_ALL", ""), UTF8]));
        assert!(!blocks(&[("LC_ALL", "C"), UTF8]));
        assert!(!blocks(&[]));
        assert!(with(&[], true).unwrap().blocks);
    }

    #[test]
    fn the_art_has_the_shape_of_the_picture_in_every_style() {
        let plain = draw(Style {
            colour: Colour::None,
            light: None,
            blocks: true,
        });
        assert_eq!(plain.lines().count(), ART.lines().count().div_ceil(2));
        assert_eq!(
            plain.lines().map(|line| line.chars().count()).max(),
            Some(width())
        );
        for (colour, start) in [(Colour::Full, "\x1b[38;2;"), (Colour::Table, "\x1b[38;5;")] {
            let drawn = draw(Style {
                colour,
                light: None,
                blocks: true,
            });
            assert!(drawn.contains(start));
            for line in drawn.lines().filter(|line| line.contains('\x1b')) {
                assert!(line.ends_with(RESET));
            }
            let mut bare = drawn.replace(RESET, "");
            for ink in *b"va" {
                bare = bare.replace(code(ink, colour), "");
            }
            assert_eq!(bare, plain);
        }
        let ascii = draw(Style {
            colour: Colour::None,
            light: None,
            blocks: false,
        });
        assert!(ascii.is_ascii() && !ascii.contains('\x1b'));
        for (a, b) in ascii.lines().zip(plain.lines()) {
            assert_eq!(a.chars().count(), b.chars().count());
        }
    }

    #[test]
    fn the_background_decides_the_amber_of_a_heading() {
        for (value, expected) in [
            ("15;0", Some(false)),
            ("0;15", Some(true)),
            ("0;default;7", Some(true)),
            ("12;8", Some(false)),
            ("0;default", None),
            ("", None),
        ] {
            assert_eq!(light(value), expected, "{value}");
            let found = with(&[XTERM, ("COLORFGBG", value)], false).unwrap();
            assert_eq!(found.light, expected, "{value}");
        }
        let text = |light, colour| {
            let style = Style {
                colour,
                light,
                blocks: true,
            };
            dress("first\n\nUsage:\n  keepwake", style)
        };
        let title = format!("\x1b[1m{TITLE}\x1b[22m\n{SUMMARY}\n\n");
        for (light, colour, heading) in [
            (
                Some(false),
                Colour::Full,
                "\x1b[1m\x1b[38;2;240;168;104mUsage:\x1b[39m\x1b[22m",
            ),
            (
                Some(true),
                Colour::Full,
                "\x1b[1m\x1b[38;2;143;82;16mUsage:\x1b[39m\x1b[22m",
            ),
            (
                Some(true),
                Colour::Table,
                "\x1b[1m\x1b[38;5;94mUsage:\x1b[39m\x1b[22m",
            ),
            (None, Colour::Full, "\x1b[1m\x1b[33mUsage:\x1b[39m\x1b[22m"),
        ] {
            assert_eq!(text(light, colour), format!("{title}{heading}\n  keepwake"));
        }
        let plain = format!("{TITLE}\n{SUMMARY}\n\nUsage:\n  keepwake");
        assert_eq!(text(Some(false), Colour::None), plain);
    }

    #[test]
    fn a_line_of_text_never_mixes_two_colours_in_one_cell() {
        let rows: Vec<&[u8]> = ART.lines().map(str::as_bytes).collect();
        for pair in rows.chunks(2).filter(|pair| pair.len() == 2) {
            for (top, bottom) in pair[0].iter().zip(pair[1]) {
                assert!(top == bottom || *top == b'.' || *bottom == b'.');
            }
        }
    }
}
