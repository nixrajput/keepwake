/// The longest request and the longest reply, in bytes, newline included.
pub const MAX_LINE: usize = 64;

/// The reply to `stop`.
pub const REPLY_OK: &str = "ok\n";
/// The reply to `desktop` while the desktop does not hold the request.
pub const REPLY_LOST: &str = "lost\n";
/// The reply to anything that is not a request for this session.
pub const REPLY_ERROR: &str = "error\n";

const VERSION: &str = "1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Status,
    /// Ends the session with this PID, or any session. Another session replies `REPLY_ERROR` and goes on,
    /// and so does a session of a version without the PID.
    Stop(Option<u32>),
    /// Asks if the desktop holds the request. A session of a version without it replies `REPLY_ERROR`.
    Desktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    For,
    Until,
    While,
}

impl Mode {
    fn word(self) -> &'static str {
        match self {
            Self::For => "for",
            Self::Until => "until",
            Self::While => "while",
        }
    }
}

/// What a running session reports about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub pid: u32,
    /// Unix time.
    pub start: u64,
    /// Unix time. `None` when the session waits for a process.
    pub end: Option<u64>,
    pub mode: Mode,
    pub display: bool,
    pub lid: bool,
}

impl Request {
    pub fn line(self) -> String {
        match self {
            Self::Status => "status\n".into(),
            Self::Stop(None) => "stop\n".into(),
            Self::Stop(Some(pid)) => format!("stop {pid}\n"),
            Self::Desktop => "desktop\n".into(),
        }
    }

    pub fn parse(line: &[u8]) -> Option<Self> {
        match std::str::from_utf8(line).ok()?.strip_suffix('\n')? {
            "status" => Some(Self::Status),
            "stop" => Some(Self::Stop(None)),
            "desktop" => Some(Self::Desktop),
            text => Some(Self::Stop(Some(process_id(text.strip_prefix("stop ")?)?))),
        }
    }
}

impl Status {
    pub fn to_line(&self) -> String {
        format!(
            "ok {VERSION} {} {} {} {} {} {}\n",
            self.pid,
            self.start,
            self.end.unwrap_or(0),
            self.mode.word(),
            u8::from(self.display),
            u8::from(self.lid),
        )
    }

    /// The reply comes from another process, so only the exact form is accepted.
    pub fn parse(line: &str) -> Result<Self, String> {
        Self::parse_fields(line).ok_or_else(|| {
            "The running session sent a reply that keepwake does not understand. \
             It may be another version. Stop that process, then try again."
                .into()
        })
    }

    fn parse_fields(line: &str) -> Option<Self> {
        if line.len() > MAX_LINE {
            return None;
        }
        let fields: Vec<&str> = line.strip_suffix('\n')?.split(' ').collect();
        let ["ok", VERSION, pid, start, end, mode, display, lid] = fields[..] else {
            return None;
        };
        let mode = [Mode::For, Mode::Until, Mode::While]
            .into_iter()
            .find(|m| m.word() == mode)?;
        let end = match number(end)? {
            0 => None,
            end => Some(end),
        };
        if end.is_none() != (mode == Mode::While) {
            return None;
        }
        Some(Self {
            pid: process_id(pid)?,
            start: number(start)?,
            end,
            mode,
            display: flag(display)?,
            lid: flag(lid)?,
        })
    }
}

/// Accepts digits only, with no sign and no leading zero.
fn number(text: &str) -> Option<u64> {
    text.parse().ok().filter(|n: &u64| n.to_string() == text)
}

fn process_id(text: &str) -> Option<u32> {
    u32::try_from(number(text)?).ok().filter(|&pid| pid > 0)
}

fn flag(text: &str) -> Option<bool> {
    match text {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Status {
        Status {
            pid: 4_194_304,
            start: 1_798_000_000,
            end: Some(1_798_003_600),
            mode: Mode::Until,
            display: true,
            lid: false,
        }
    }

    #[test]
    fn parses_only_exact_requests() {
        for (line, request) in [
            ("status\n", Request::Status),
            // An older version sends this form.
            ("stop\n", Request::Stop(None)),
            ("stop 4294967295\n", Request::Stop(Some(u32::MAX))),
            ("desktop\n", Request::Desktop),
        ] {
            assert_eq!(Request::parse(line.as_bytes()), Some(request));
            assert_eq!(request.line(), line);
        }
        for bad in [
            &b""[..],
            b"stop",
            b"STOP\n",
            b" stop\n",
            b"stop\n\n",
            b"stop\0",
            b"stop \n",
            b"stop 0\n",
            b"stop 07\n",
            b"stop +7\n",
            b"stop 7",
            b"stop 7 \n",
            b"stop 4294967296\n",
            b"\xff\n",
        ] {
            assert_eq!(Request::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn status_round_trips_and_fits_the_line_limit() {
        for status in [
            sample(),
            Status {
                pid: u32::MAX,
                end: None,
                mode: Mode::While,
                lid: true,
                ..sample()
            },
            Status {
                mode: Mode::For,
                ..sample()
            },
        ] {
            let line = status.to_line();
            assert!(line.len() <= MAX_LINE, "{line}");
            assert_eq!(Status::parse(&line), Ok(status));
        }
        assert_eq!(
            sample().to_line(),
            "ok 1 4194304 1798000000 1798003600 until 1 0\n"
        );
    }

    #[test]
    fn rejects_replies_that_are_not_exact() {
        for bad in [
            "",
            "ok\n",
            "error\n",
            "ok 1 5 10 20 for 0 0",
            "ok 1 5 10 20 for 0 0\n\n",
            "ok 2 5 10 20 for 0 0\n",
            "ok 1 0 10 20 for 0 0\n",
            "ok 1 +5 10 20 for 0 0\n",
            "ok 1 05 10 20 for 0 0\n",
            "ok 1 5 -1 20 for 0 0\n",
            "ok 1 5 10 20 for 2 0\n",
            "ok 1 5 10 20 for 0 true\n",
            "ok 1 5 10 20 ever 0 0\n",
            "ok 1 5 10 0 for 0 0\n",
            "ok 1 5 10 20 while 0 0\n",
            "ok 1 5  10 20 for 0 0\n",
            "ok 1 5 10 20 for 0 0 1\n",
            "ok 1 5 10 99999999999999999999 for 0 0\n",
            "ok 1 5 11111111111111111111111 2222222222222222222222222222222222 for 0 0\n",
        ] {
            assert!(Status::parse(bad).is_err(), "{bad:?}");
        }
    }
}
