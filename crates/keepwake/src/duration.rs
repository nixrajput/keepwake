use std::path::Path;

pub const MAX_SECS: u64 = 30 * 86_400;
const MAX_ARG_LEN: usize = 32;

/// Parses durations like `30m`, `1h30m` or `1h 30m` (one unit per letter, each unit once).
/// Accepts only ASCII digits and the lowercase units s, m, h, d. Returns whole seconds.
pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<u64, String> {
    let mut seen = [false; 4];
    let mut total: u64 = 0;
    for arg in args {
        let arg = arg.as_ref();
        if arg.is_empty() {
            return Err("empty duration".into());
        }
        if arg.len() > MAX_ARG_LEN {
            return Err(format!(
                "duration '{}' is longer than {MAX_ARG_LEN} characters",
                show(arg)
            ));
        }
        let mut num: Option<u64> = None;
        for c in arg.chars() {
            match c {
                '0'..='9' => {
                    let digit = u64::from(c as u8 - b'0');
                    num = Some(
                        num.unwrap_or(0)
                            .checked_mul(10)
                            .and_then(|n| n.checked_add(digit))
                            .ok_or_else(|| too_big(arg))?,
                    );
                }
                'd' | 'h' | 'm' | 's' => {
                    let n = num.take().ok_or_else(|| {
                        format!("'{}': a number must come before '{c}'", show(arg))
                    })?;
                    let (slot, unit) = match c {
                        'd' => (0, 86_400),
                        'h' => (1, 3_600),
                        'm' => (2, 60),
                        _ => (3, 1),
                    };
                    if seen[slot] {
                        return Err(format!(
                            "'{}': the unit '{c}' appears more than once",
                            show(arg)
                        ));
                    }
                    seen[slot] = true;
                    total = n
                        .checked_mul(unit)
                        .and_then(|v| total.checked_add(v))
                        .ok_or_else(|| too_big(arg))?;
                }
                'D' | 'H' | 'M' | 'S' => {
                    return Err(format!(
                        "'{}': units are lowercase (s, m, h, d); '{c}' is not accepted",
                        show(arg)
                    ));
                }
                _ => {
                    return Err(format!(
                        "'{}': unexpected character '{}' (use e.g. 45s, 30m, 2h, 1d)",
                        show(arg),
                        c.escape_default()
                    ));
                }
            }
        }
        if num.is_some() {
            return Err(format!(
                "'{}': the number needs a unit, e.g. 30m",
                show(arg)
            ));
        }
    }
    if total == 0 {
        return Err("the duration must be more than 0".into());
    }
    if total > MAX_SECS {
        return Err(format!(
            "the duration is longer than the maximum of {}",
            format(MAX_SECS)
        ));
    }
    Ok(total)
}

fn too_big(arg: &str) -> String {
    format!(
        "'{}' is longer than the maximum of {}",
        show(arg),
        format(MAX_SECS)
    )
}

/// Echoes user input safely: every character that a reader cannot see, such as a terminal escape or a
/// change of the text direction, is escaped. The length is capped.
pub fn show(s: &str) -> String {
    escape(s.chars().take(MAX_ARG_LEN))
}

/// Like `show`, but in full, because a cut path would name another file.
pub fn show_path(path: &Path) -> String {
    escape(path.to_string_lossy().chars())
}

fn escape(chars: impl Iterator<Item = char>) -> String {
    chars
        .flat_map(|c| {
            if c.is_control() || is_format(c) {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

/// The Unicode categories Cf, Zl and Zp: no picture of their own, but they can move or hide other text.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
        | '\u{600}'..='\u{605}'
        | '\u{61c}'
        | '\u{6dd}'
        | '\u{70f}'
        | '\u{890}'..='\u{891}'
        | '\u{8e2}'
        | '\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206f}'
        | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{110bd}'
        | '\u{110cd}'
        | '\u{13430}'..='\u{1343f}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0001}'
        | '\u{e0020}'..='\u{e007f}'
    )
}

pub fn format(secs: u64) -> String {
    let parts = [
        (secs / 86_400, 'd'),
        (secs % 86_400 / 3_600, 'h'),
        (secs % 3_600 / 60, 'm'),
        (secs % 60, 's'),
    ];
    let out: Vec<String> = parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, u)| format!("{n}{u}"))
        .collect();
    if out.is_empty() {
        "0s".into()
    } else {
        out.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_forms() {
        for (input, want) in [
            (vec!["45s"], 45),
            (vec!["30m"], 1_800),
            (vec!["2h"], 7_200),
            (vec!["1d"], 86_400),
            (vec!["1h30m"], 5_400),
            (vec!["1h", "30m"], 5_400),
            (vec!["30m", "1h"], 5_400),
            (vec!["1d2h3m4s"], 93_784),
            (vec!["030m"], 1_800),
            (vec!["30d"], MAX_SECS),
        ] {
            assert_eq!(parse(&input), Ok(want), "{input:?}");
        }
    }

    #[test]
    fn rejects_invalid_forms() {
        for input in [
            vec![""],
            vec!["30"],
            vec!["m"],
            vec!["30M"],
            vec!["1H"],
            vec!["-5m"],
            vec!["+5m"],
            vec!["1.5h"],
            vec!["1h1h"],
            vec!["1h", "1h"],
            vec!["0m"],
            vec!["0s", "0m"],
            vec!["31d"],
            vec!["30d1s"],
            vec!["５m"],
            vec!["1 h"],
            vec!["1w"],
            vec!["99999999999999999999h"],
            vec!["18446744073709551615s"],
            vec!["1h\u{1b}[31m"],
            vec!["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
        ] {
            assert!(parse(&input).is_err(), "{input:?} should be rejected");
        }
    }

    #[test]
    fn errors_never_echo_raw_control_characters() {
        let err = parse(&["1h\u{1b}[2J"]).unwrap_err();
        assert!(!err.contains('\u{1b}'), "{err:?}");
    }

    #[test]
    fn show_escapes_only_what_a_reader_cannot_see() {
        for (text, want) in [
            ("a\u{202e}b\u{200b}", "a\\u{202e}b\\u{200b}"),
            ("\u{2028}\u{1b}\n", "\\u{2028}\\u{1b}\\n"),
        ] {
            assert_eq!(show(text), want);
        }
        for text in ["it's \"a\" C:\\b", "é e\u{301} नमस्ते 日本 🙂"] {
            assert_eq!(show(text), text);
        }
    }

    #[test]
    fn format_round_trips() {
        for secs in [
            1, 59, 60, 3_599, 3_600, 5_400, 86_399, 86_400, 93_784, MAX_SECS,
        ] {
            let text = format(secs);
            let parts: Vec<&str> = text.split(' ').collect();
            assert_eq!(parse(&parts), Ok(secs), "{text}");
        }
    }

    /// Randomized robustness test (not coverage-guided fuzzing): no panic, and every accepted
    /// input stays in range and round-trips through `format`.
    #[test]
    fn random_inputs_never_panic() {
        let alphabet: Vec<char> = "0123456789dhmsDHMSw .-+\u{1b}\u{ff15}é".chars().collect();
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..1_000_000 {
            let len = (next() % 40) as usize;
            let s: String = (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect();
            if let Ok(secs) = parse(&[s.as_str()]) {
                assert!(secs > 0 && secs <= MAX_SECS, "{s:?} -> {secs}");
                let text = format(secs);
                let parts: Vec<&str> = text.split(' ').collect();
                assert_eq!(parse(&parts), Ok(secs));
            }
        }
    }
}
