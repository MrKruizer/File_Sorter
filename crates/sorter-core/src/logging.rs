//! Minimal local file logging for the desktop application (T-027).
//!
//! Logs live in `<data>/logs/sorter.log` and are rotated to `sorter.log.1`
//! when they reach [`LOG_MAX_BYTES`] (at most two files are kept). File
//! contents and search queries must never be passed to this module; callers
//! log lifecycle events, counts, paths and error messages only.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use chrono::{Local, SecondsFormat};

use crate::paths::DataPaths;

/// Maximum size of one log file before rotation to `sorter.log.1`.
pub const LOG_MAX_BYTES: u64 = 1024 * 1024;
/// Log file name inside the data directory's `logs/` folder.
pub const LOG_FILE_NAME: &str = "sorter.log";

/// Severity of a log event, ordered from least to most verbose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl LogLevel {
    /// Parses one of `error`, `warn`, `info`, `debug`.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "error" => Some(Self::Error),
            "warn" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    /// Configured level, falling back to `info` for unknown values.
    pub fn from_config(text: &str) -> Self {
        Self::parse(text).unwrap_or(Self::Info)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
        }
    }
}

/// Appends `message` to `<data>/logs/sorter.log` when `level` is within the
/// configured threshold. Logging failures are ignored and never affect file
/// sorting or UI operations.
pub fn log(paths: &DataPaths, configured_level: &str, level: LogLevel, message: &str) {
    if level > LogLevel::from_config(configured_level) {
        return;
    }
    let log_path = paths.logs_dir().join(LOG_FILE_NAME);
    let line = format_line(level, message);
    append_log_file(&log_path, &line, LOG_MAX_BYTES);
}

/// Formats one log line without writing it (used by tests and callers that
/// need to inspect wording).
pub fn format_line(level: LogLevel, message: &str) -> String {
    format!(
        "{} [{}] {}\n",
        Local::now().to_rfc3339_opts(SecondsFormat::Millis, false),
        level.label(),
        single_line(message)
    )
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect()
}

fn append_log_file(path: &Path, line: &str, max_bytes: u64) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let too_big = fs::metadata(path)
        .map(|meta| meta.len() >= max_bytes)
        .unwrap_or(false);
    if too_big {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| LOG_FILE_NAME.to_owned());
        let rotated = parent.join(format!("{file_name}.1"));
        // Only Sorter's own rotated log file is replaced here.
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(path, &rotated);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_levels_and_unknown_falls_back_to_info() {
        assert_eq!(LogLevel::parse("error"), Some(LogLevel::Error));
        assert_eq!(LogLevel::parse("warn"), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse(" info "), Some(LogLevel::Info));
        assert_eq!(LogLevel::parse("debug"), Some(LogLevel::Debug));
        assert_eq!(LogLevel::parse("trace"), None);
        assert_eq!(LogLevel::from_config("trace"), LogLevel::Info);
        assert_eq!(LogLevel::from_config("error"), LogLevel::Error);
        assert!(LogLevel::Error < LogLevel::Warn);
        assert!(LogLevel::Info < LogLevel::Debug);
        assert_eq!(LogLevel::Debug.as_str(), "debug");
        assert_eq!(LogLevel::Warn.label(), "WARN");
    }

    #[test]
    fn threshold_filters_lower_priority_and_rotates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("logs").join(LOG_FILE_NAME);
        // Fill the log close to the limit to exercise rotation without
        // writing a full megabyte in the unit test.
        append_log_file(&path, "existing\n", 32);
        assert!(fs::read_to_string(&path).expect("log").contains("existing"));

        log_to_with_limit(&path, "warn", LogLevel::Error, "only error", 32);
        log_to_with_limit(&path, "warn", LogLevel::Warn, "a warning", 1000);
        log_to_with_limit(&path, "warn", LogLevel::Info, "hidden info", 1000);
        log_to_with_limit(&path, "warn", LogLevel::Debug, "hidden debug", 1000);
        let text = fs::read_to_string(&path).expect("log");
        assert!(text.contains("[ERROR] only error"), "{text}");
        assert!(text.contains("[WARN] a warning"), "{text}");
        assert!(!text.contains("hidden info"), "{text}");
        assert!(!text.contains("hidden debug"), "{text}");
    }

    #[test]
    fn rotation_keeps_previous_file_and_message_stays_single_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("logs").join(LOG_FILE_NAME);
        append_log_file(&path, &"x".repeat(80), 32);
        assert_eq!(fs::metadata(&path).expect("meta").len(), 80);
        log_to_with_limit(&path, "debug", LogLevel::Info, "line1\nline2\r\nline3", 32);
        let rotated = dir.path().join("logs").join("sorter.log.1");
        assert_eq!(fs::metadata(&rotated).expect("rotated").len(), 80);
        let text = fs::read_to_string(&path).expect("log");
        assert!(text.contains("[INFO] line1 line2  line3\n"), "{text}");
        assert!(!text.contains("line1\nline2"), "{text}");

        // A second rotation replaces the older `.1` and still keeps both logs
        // bounded to two files.
        append_log_file(&path, &"y".repeat(100), 32);
        let rotated_text = fs::read_to_string(&rotated).expect("rotated");
        assert!(
            rotated_text.contains("[INFO] line1 line2  line3"),
            "{rotated_text}"
        );
        let current = fs::read_to_string(&path).expect("log");
        assert_eq!(current, "y".repeat(100));
    }

    #[test]
    fn public_log_writes_under_data_logs_dir() {
        let base = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::at(base.path().join("data"));
        log(&paths, "info", LogLevel::Info, "startup version 0.1.0");
        let file = paths.logs_dir().join(LOG_FILE_NAME);
        let text = fs::read_to_string(&file).expect("log");
        assert!(text.contains("[INFO] startup version 0.1.0"), "{text}");
    }

    fn log_to_with_limit(path: &Path, configured: &str, level: LogLevel, message: &str, max: u64) {
        if level > LogLevel::from_config(configured) {
            return;
        }
        append_log_file(path, &format_line(level, message), max);
    }
}
