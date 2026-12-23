//! Command-line parsing and startup for the headless autosort mode (T-016).
//!
//! Invocations:
//! - `sorter --autosort` — process every enabled folder (manual run);
//! - `sorter --autosort --trigger logon` — logon entry from the OS;
//! - `sorter --autosort --schedule daily@HH:MM` — scheduled task/timer entry;
//! - add `--portable` when portable mode was enabled by flag (not marker).
//!
//! The process never opens a window and exits with 0 when no folder had an
//! error, 1 on folder errors/config failures, 2 on invalid arguments.

use std::ffi::OsString;
use std::sync::atomic::AtomicBool;

use sorter_core::autosort::{
    append_autosort_log, parse_daily_schedule, run_autosort, AutosortSelector,
};
use sorter_core::config::load_config;
use sorter_core::paths::DataPaths;

pub fn parse_selector(args: &[OsString]) -> Result<AutosortSelector, String> {
    let mut trigger: Option<String> = None;
    let mut schedule: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--trigger") => {
                let value = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| "--trigger requires a value (logon)".to_owned())?;
                trigger = Some(value.to_owned());
            }
            Some("--schedule") => {
                let value = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| "--schedule requires a value (daily@HH:MM)".to_owned())?;
                schedule = Some(value.to_owned());
            }
            _ => {}
        }
    }
    match (trigger.as_deref(), schedule) {
        (None, None) => Ok(AutosortSelector::All),
        (Some("logon"), None) => Ok(AutosortSelector::Logon),
        (Some("logon"), Some(_)) => {
            Err("use either --trigger logon or --schedule, not both".to_owned())
        }
        (Some("schedule"), Some(value)) | (None, Some(value)) => {
            let parsed = parse_daily_schedule(&value).ok_or_else(|| {
                format!("invalid --schedule value {value:?} (expected daily@HH:MM)")
            })?;
            Ok(AutosortSelector::Schedule(parsed))
        }
        (Some("schedule"), None) => {
            Err("--trigger schedule requires --schedule daily@HH:MM".to_owned())
        }
        (Some(other), _) => Err(format!(
            "unknown --trigger value {other:?} (expected logon)"
        )),
    }
}

/// Runs a headless autosort pass and returns the process exit code.
pub fn run_cli(args: &[OsString], portable: bool) -> i32 {
    let paths = DataPaths::resolve(portable);
    let selector = match parse_selector(args) {
        Ok(selector) => selector,
        Err(message) => {
            append_autosort_log(&paths, &format!("fatal: {message}"));
            eprintln!("sorter: {message}");
            return 2;
        }
    };
    let loaded = load_config(&paths.config_file());
    let cancel = AtomicBool::new(false);
    match run_autosort(&loaded.config, &paths, &selector, &cancel) {
        Ok(report) => {
            if report.errors() > 0 {
                1
            } else {
                0
            }
        }
        Err(err) => {
            append_autosort_log(&paths, &format!("fatal: {err}"));
            eprintln!("sorter: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorter_core::autosort::DailySchedule;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_manual_logon_and_schedule_selectors() {
        assert_eq!(
            parse_selector(&args(&["--autosort"])).expect("all"),
            AutosortSelector::All
        );
        assert_eq!(
            parse_selector(&args(&["--autosort", "--trigger", "logon"])).expect("logon"),
            AutosortSelector::Logon
        );
        assert_eq!(
            parse_selector(&args(&["--autosort", "--schedule", "daily@03:00"])).expect("schedule"),
            AutosortSelector::Schedule(DailySchedule { hour: 3, minute: 0 })
        );
        assert_eq!(
            parse_selector(&args(&[
                "--autosort",
                "--schedule",
                "daily@23:59",
                "--portable"
            ]))
            .expect("schedule portable"),
            AutosortSelector::Schedule(DailySchedule {
                hour: 23,
                minute: 59
            })
        );
    }

    #[test]
    fn rejects_invalid_selector_arguments() {
        assert!(parse_selector(&args(&["--autosort", "--trigger", "schedule"])).is_err());
        assert!(parse_selector(&args(&["--autosort", "--trigger", "boot"])).is_err());
        assert!(parse_selector(&args(&["--autosort", "--trigger"])).is_err());
        assert!(parse_selector(&args(&["--autosort", "--schedule"])).is_err());
        assert!(
            parse_selector(&args(&["--autosort", "--schedule", "daily@25:00"])).is_err(),
            "invalid time must be rejected"
        );
        assert!(parse_selector(&args(&[
            "--autosort",
            "--trigger",
            "logon",
            "--schedule",
            "daily@03:00"
        ]))
        .is_err());
    }
}
