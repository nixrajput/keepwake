use std::fs::{self, DirBuilder, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::duration::{show, show_path};

pub const LID_MIN_BATTERY_MIN: u8 = 5;
pub const LID_MIN_BATTERY_MAX: u8 = 50;
pub const LID_MIN_BATTERY_DEFAULT: u8 = 10;

const FILE_NAME: &str = "settings";
/// Far more than keepwake ever writes, in bytes.
const MAX_FILE: u64 = 64 * 1024;
const LID_MIN_BATTERY: &str = "lid_min_battery";
const DISPLAY: &str = "display";
const LID: &str = "lid";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub lid_min_battery: u8,
    pub display: bool,
    pub lid: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lid_min_battery: LID_MIN_BATTERY_DEFAULT,
            display: false,
            lid: false,
        }
    }
}

impl Settings {
    /// Reads the settings file. A missing file means the defaults.
    pub fn load() -> Result<Self, String> {
        load_from(&path()?)
    }

    /// Writes a temporary file in the same folder, then renames it.
    pub fn save(&self) -> Result<(), String> {
        save_to(self, &path()?)
    }

    fn text(&self) -> String {
        format!(
            "{LID_MIN_BATTERY} = {}\n{DISPLAY} = {}\n{LID} = {}\n",
            self.lid_min_battery, self.display, self.lid
        )
    }
}

/// The location of the settings file.
pub fn path() -> Result<PathBuf, String> {
    Ok(config_dir()?.join("keepwake").join(FILE_NAME))
}

#[cfg(target_os = "macos")]
fn config_dir() -> Result<PathBuf, String> {
    Ok(folder_from("HOME")?.join("Library/Application Support"))
}

#[cfg(target_os = "linux")]
fn config_dir() -> Result<PathBuf, String> {
    // The XDG rules say that a relative path counts as unset.
    folder_from("XDG_CONFIG_HOME").or_else(|_| Ok(folder_from("HOME")?.join(".config")))
}

#[cfg(target_os = "windows")]
fn config_dir() -> Result<PathBuf, String> {
    folder_from("APPDATA")
}

/// The number of the line that `Settings::load` refuses, or `None` if the file has another problem or none.
pub fn bad_line() -> Option<usize> {
    let text = read_file(&path().ok()?).ok()?;
    parse_lines(&text).err().map(|(line, _)| line)
}

fn folder_from(variable: &str) -> Result<PathBuf, String> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| format!("{variable} is not set to a full path, so keepwake cannot find its settings. Set {variable}, then try again."))
}

fn load_from(path: &Path) -> Result<Settings, String> {
    match read_file(path) {
        Ok(text) => parse(&text, path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(format!(
            "Cannot read the settings file {}: {e}",
            show_path(path)
        )),
    }
}

/// Refuses what has no end, such as a pipe or a device, so that no command hangs or fills the memory.
pub(crate) fn read_file(path: &Path) -> io::Result<String> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("it is not a normal file"));
    }
    let mut text = String::new();
    File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE {
        return Err(io::Error::other(format!(
            "it is larger than {MAX_FILE} bytes"
        )));
    }
    Ok(text)
}

fn parse(text: &str, path: &Path) -> Result<Settings, String> {
    parse_lines(text)
        .map_err(|(line, problem)| format!("{}, line {line}: {problem}", show_path(path)))
}

/// The error is the number of the line and its problem.
fn parse_lines(text: &str) -> Result<Settings, (usize, String)> {
    let mut settings = Settings::default();
    let mut seen = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fail = |problem: String| (index + 1, problem);
        let (key, value) = line
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .ok_or_else(|| fail(format!("'{}' is not a 'key = value' line", show(line))))?;
        let on_or_off = || {
            value
                .parse::<bool>()
                .map_err(|_| fail(format!("{} must be true or false", show(key))))
        };
        match key {
            LID_MIN_BATTERY => settings.lid_min_battery = parse_limit(value).map_err(fail)?,
            DISPLAY => settings.display = on_or_off()?,
            LID => settings.lid = on_or_off()?,
            _ => {
                return Err(fail(format!(
                    "'{}' is not a setting. Use {LID_MIN_BATTERY}, {DISPLAY} or {LID}",
                    show(key)
                )));
            }
        }
        if seen.contains(&key) {
            return Err(fail(format!("{key} appears more than once")));
        }
        seen.push(key);
    }
    Ok(settings)
}

/// Checks a value for `lid_min_battery`.
pub fn parse_limit(text: &str) -> Result<u8, String> {
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    text.parse()
        .ok()
        .filter(|&n| digits && in_range(n))
        .ok_or_else(limit_error)
}

fn in_range(percent: u8) -> bool {
    (LID_MIN_BATTERY_MIN..=LID_MIN_BATTERY_MAX).contains(&percent)
}

fn limit_error() -> String {
    format!(
        "{LID_MIN_BATTERY} must be a whole number from {LID_MIN_BATTERY_MIN} to {LID_MIN_BATTERY_MAX}"
    )
}

fn save_to(settings: &Settings, path: &Path) -> Result<(), String> {
    if !in_range(settings.lid_min_battery) {
        return Err(limit_error());
    }
    let temporary = path.with_file_name(format!("{FILE_NAME}.{}.tmp", std::process::id()));
    let write = || -> io::Result<()> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let mut file = File::create(&temporary)?;
        file.write_all(settings.text().as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&temporary);
        format!("Cannot write the settings file {}: {e}", show_path(path))
    })
}

// On macOS this is also the state folder, which must have mode 700.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Settings, String> {
        parse(text, Path::new("/x/settings"))
    }

    #[test]
    fn reads_values_and_defaults() {
        assert_eq!(read(""), Ok(Settings::default()));
        assert_eq!(
            read("lid_min_battery = 25\n\ndisplay=true\r\n lid = true "),
            Ok(Settings {
                lid_min_battery: 25,
                display: true,
                lid: true
            })
        );
    }

    #[test]
    fn errors_name_the_file_and_the_line() {
        for bad in [
            "unknown = 1",
            "lid_min_battery = 4",
            "lid_min_battery = 51",
            "lid_min_battery = +10",
            "lid_min_battery = 9999",
            "lid_min_battery =",
            "display = yes",
            "display = True",
            "display",
            "lid = \u{1b}[2J",
        ] {
            let err = read(&format!("\n{bad}\n")).unwrap_err();
            assert!(err.contains("/x/settings, line 2"), "{err}");
            assert!(!err.contains('\u{1b}'), "{err:?}");
        }
        let err = read("lid = true\nlid = false").unwrap_err();
        assert!(err.contains("line 2"), "{err}");
        assert_eq!(parse_lines("lid = true\n\nlid").unwrap_err().0, 3);
    }

    #[test]
    fn errors_escape_the_path_and_keep_its_length() {
        let folder = format!("/\u{1b}[2J{}", "x".repeat(200));
        let path = Path::new(&folder).join("settings");
        // A folder cannot be read or replaced as a file.
        let taken = std::env::temp_dir().join(format!("keepwake-\u{202e}-{}", std::process::id()));
        std::fs::create_dir_all(taken.join("x")).unwrap();
        for error in [
            parse("lid", &path).unwrap_err(),
            load_from(&taken).unwrap_err(),
            save_to(&Settings::default(), &taken).unwrap_err(),
        ] {
            assert!(!error.contains(['\u{1b}', '\u{202e}']), "{error:?}");
            assert!(error.contains("\\u{"), "{error}");
        }
        assert!(parse("lid", &path).unwrap_err().contains(&"x".repeat(200)));
        std::fs::remove_dir_all(taken).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_never_ends_is_refused() {
        let dir = std::env::temp_dir().join(format!("keepwake-endless-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let fifo = dir.join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        let zero = dir.join("zero");
        std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
        let large = dir.join("large");
        std::fs::write(&large, "\n".repeat(MAX_FILE as usize + 1)).unwrap();
        for file in [fifo, zero, large] {
            let (send, reply) = std::sync::mpsc::channel();
            std::thread::spawn(move || send.send(load_from(&file)));
            let result = reply.recv_timeout(std::time::Duration::from_secs(5));
            assert!(result.expect("the read hangs").is_err());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_round_trips() {
        let settings = Settings {
            lid_min_battery: 50,
            display: true,
            lid: false,
        };
        assert_eq!(read(&settings.text()), Ok(settings));
    }

    #[test]
    fn saves_and_loads_a_file() {
        let dir = std::env::temp_dir().join(format!("keepwake-settings-{}", std::process::id()));
        let file = dir.join("settings");
        assert_eq!(load_from(&file), Ok(Settings::default()));
        let settings = Settings {
            lid_min_battery: 33,
            ..Settings::default()
        };
        save_to(&settings, &file).unwrap();
        save_to(&settings, &file).unwrap();
        assert_eq!(load_from(&file), Ok(settings.clone()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let bad = Settings {
            lid_min_battery: 51,
            ..settings.clone()
        };
        assert!(save_to(&bad, &file).is_err());
        assert_eq!(load_from(&file), Ok(settings));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
