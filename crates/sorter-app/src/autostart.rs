//! Per-user autostart and scheduled-task integration (T-016).
//!
//! Everything here is opt-in: nothing is registered unless a saved folder has
//! `autosort.enabled = true`. Windows uses the current-user `Run` registry key
//! for logon and Task Scheduler for daily schedules; Linux uses systemd user
//! units (service for logon, service+timer for schedules). No administrator
//! rights are requested and PATH/environment variables are never modified.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;
use sorter_core::autosort::{parse_daily_schedule, DailySchedule};
use sorter_core::config::{AppConfig, AutosortTrigger};
use sorter_core::fsutil::atomic_write;
use sorter_core::paths::DataPaths;

const MANIFEST_FILE: &str = "autostart.json";
#[cfg(windows)]
const LOGON_VALUE_NAME: &str = "SorterAutosort";
#[cfg(not(windows))]
const LOGON_SERVICE_NAME: &str = "sorter-autosort.service";

/// OS entries required by the current config.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesiredAutostart {
    /// Install/keep the logon entry (`--autosort --trigger logon`).
    pub logon: bool,
    /// Unique daily schedules; each gets its own OS task/timer.
    pub schedules: Vec<DailySchedule>,
}

/// Aggregates enabled folders into the OS entries that should exist.
pub fn desired_autostart(config: &AppConfig) -> Result<DesiredAutostart, String> {
    let mut logon = false;
    let mut schedules = BTreeSet::new();
    for folder in config.folders.values() {
        if !folder.autosort.enabled {
            continue;
        }
        match folder.autosort.trigger {
            AutosortTrigger::Logon => logon = true,
            AutosortTrigger::Schedule => {
                let schedule =
                    parse_daily_schedule(&folder.autosort.schedule).ok_or_else(|| {
                        format!("invalid autosort schedule: {}", folder.autosort.schedule)
                    })?;
                schedules.insert(schedule);
            }
        }
    }
    Ok(DesiredAutostart {
        logon,
        schedules: schedules.into_iter().collect(),
    })
}

/// Builds the command line used by OS autostart entries. The executable is
/// always quoted so paths with spaces work.
pub fn autostart_command(exe: &Path, portable: bool, args: &[&str]) -> String {
    let mut parts = vec![format!("\"{}\"", exe.display())];
    parts.extend(args.iter().map(|arg| (*arg).to_owned()));
    if portable && !args.contains(&"--portable") {
        parts.push("--portable".to_owned());
    }
    parts.join(" ")
}

pub fn logon_command(exe: &Path, portable: bool) -> String {
    autostart_command(exe, portable, &["--autosort", "--trigger", "logon"])
}

pub fn schedule_command(exe: &Path, portable: bool, schedule: &DailySchedule) -> String {
    let label = schedule.label();
    autostart_command(exe, portable, &["--autosort", "--schedule", label.as_str()])
}

pub fn schedule_task_name(schedule: &DailySchedule) -> String {
    format!("SorterAutosort-{}", schedule.compact())
}

/// Synchronizes the OS autostart entries with the current config.
///
/// Safe to call repeatedly: desired entries are created/updated, stale entries
/// recorded in `<data>/autostart.json` are removed, and when no folder has
/// autosort enabled the logon entry and scheduled tasks are removed.
pub fn sync_autostart(
    paths: &DataPaths,
    config: &AppConfig,
    exe: &Path,
    portable: bool,
) -> Result<DesiredAutostart, String> {
    let desired = desired_autostart(config)?;
    fs::create_dir_all(&paths.root).map_err(|err| format!("data directory: {err}"))?;
    let manifest_path = paths.root.join(MANIFEST_FILE);
    let previous = load_manifest(&manifest_path);

    #[cfg(windows)]
    windows::sync(&manifest_path, &previous, &desired, exe, portable)?;
    #[cfg(not(windows))]
    unix::sync(&manifest_path, &previous, &desired, exe, portable)?;

    Ok(desired)
}

fn load_manifest(path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    value
        .get("tasks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn save_manifest(path: &Path, tasks: &[String]) -> Result<(), String> {
    let value = serde_json::json!({
        "version": 1,
        "tasks": tasks,
    });
    let bytes = serde_json::to_vec_pretty(&value)
        .map_err(|err| format!("could not serialize autostart manifest: {err}"))?;
    atomic_write(path, &bytes, true)
        .map_err(|err| format!("could not save autostart manifest: {err}"))
}

fn manifest_tasks(desired: &DesiredAutostart) -> Vec<String> {
    desired.schedules.iter().map(schedule_task_name).collect()
}

fn run_command(program: &str, args: &[&str]) -> Result<(), String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|err| format!("{program}: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    let code = output
        .status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "?".to_owned());
    Err(format!("{program} exited with code {code}: {detail}"))
}

#[cfg(windows)]
mod windows {
    use super::*;

    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    pub(super) fn sync(
        manifest_path: &Path,
        previous: &[String],
        desired: &DesiredAutostart,
        exe: &Path,
        portable: bool,
    ) -> Result<(), String> {
        let desired_tasks = manifest_tasks(desired);

        // Create/update desired scheduled tasks first so an update does not
        // leave a gap if creating the new task fails.
        for schedule in &desired.schedules {
            let name = schedule_task_name(schedule);
            let command = schedule_command(exe, portable, schedule);
            let time = schedule.time_label();
            run_command(
                "schtasks",
                &[
                    "/Create", "/TN", &name, "/TR", &command, "/SC", "DAILY", "/ST", &time, "/F",
                ],
            )?;
        }

        if desired.logon {
            let command = logon_command(exe, portable);
            run_command(
                "reg",
                &[
                    "add",
                    RUN_KEY,
                    "/v",
                    LOGON_VALUE_NAME,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &command,
                    "/f",
                ],
            )?;
        } else {
            remove_logon_value()?;
        }

        // Remove tasks that were registered earlier but are no longer needed.
        for old in previous {
            if !desired_tasks.iter().any(|name| name == old) {
                // Missing tasks are fine: disabling autostart must be idempotent.
                let _ = run_command("schtasks", &["/Delete", "/TN", old, "/F"]);
            }
        }

        save_manifest(manifest_path, &desired_tasks)
    }

    fn remove_logon_value() -> Result<(), String> {
        let output = std::process::Command::new("reg")
            .args(["query", RUN_KEY, "/v", LOGON_VALUE_NAME])
            .output()
            .map_err(|err| format!("reg: {err}"))?;
        if output.status.success() {
            run_command("reg", &["delete", RUN_KEY, "/v", LOGON_VALUE_NAME, "/f"])?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod unix {
    use super::*;
    use std::path::PathBuf;

    pub(super) fn sync(
        manifest_path: &Path,
        previous: &[String],
        desired: &DesiredAutostart,
        exe: &Path,
        portable: bool,
    ) -> Result<(), String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set; cannot configure systemd user units".to_owned())?;
        let unit_dir = home.join(".config/systemd/user");
        fs::create_dir_all(&unit_dir)
            .map_err(|err| format!("could not create {}: {err}", unit_dir.display()))?;

        let desired_tasks = manifest_tasks(desired);

        // Disable/remove stale timers first.
        for old in previous {
            if !desired_tasks.iter().any(|name| name == old) {
                let _ = run_command("systemctl", &["--user", "disable", "--now", old]);
                let _ = fs::remove_file(unit_dir.join(old));
                if let Some(stem) = old.strip_suffix(".timer") {
                    let _ = fs::remove_file(unit_dir.join(format!("{stem}.service")));
                }
            }
        }

        // Logon service file.
        let logon_path = unit_dir.join(LOGON_SERVICE_NAME);
        if desired.logon {
            fs::write(&logon_path, unix_logon_unit(exe, portable))
                .map_err(|err| format!("could not write {}: {err}", logon_path.display()))?;
        } else if logon_path.exists() {
            fs::remove_file(&logon_path)
                .map_err(|err| format!("could not remove {}: {err}", logon_path.display()))?;
        }

        // Scheduled service+timer files.
        for schedule in &desired.schedules {
            let name = schedule_task_name(schedule);
            let service_path = unit_dir.join(format!("{name}.service"));
            let timer_path = unit_dir.join(format!("{name}.timer"));
            fs::write(
                &service_path,
                unix_schedule_service(exe, portable, schedule),
            )
            .map_err(|err| format!("could not write {}: {err}", service_path.display()))?;
            fs::write(&timer_path, unix_schedule_timer(schedule))
                .map_err(|err| format!("could not write {}: {err}", timer_path.display()))?;
        }

        run_command("systemctl", &["--user", "daemon-reload"])?;

        if desired.logon {
            run_command("systemctl", &["--user", "enable", LOGON_SERVICE_NAME])?;
        } else {
            let _ = run_command("systemctl", &["--user", "disable", LOGON_SERVICE_NAME]);
        }
        for schedule in &desired.schedules {
            let timer = format!("{}.timer", schedule_task_name(schedule));
            run_command("systemctl", &["--user", "enable", "--now", &timer])?;
        }

        save_manifest(manifest_path, &desired_tasks)
    }
}

#[cfg(any(not(windows), test))]
fn unix_logon_unit(exe: &Path, portable: bool) -> String {
    let command = logon_command(exe, portable);
    format!(
        "[Unit]\nDescription=Sorter autosort at logon\n\n[Service]\nType=oneshot\nExecStart={command}\n\n[Install]\nWantedBy=default.target\n"
    )
}

#[cfg(any(not(windows), test))]
fn unix_schedule_service(exe: &Path, portable: bool, schedule: &DailySchedule) -> String {
    let command = schedule_command(exe, portable, schedule);
    format!(
        "[Unit]\nDescription=Sorter scheduled autosort ({})\n\n[Service]\nType=oneshot\nExecStart={command}\n",
        schedule.label()
    )
}

#[cfg(any(not(windows), test))]
fn unix_schedule_timer(schedule: &DailySchedule) -> String {
    format!(
        "[Unit]\nDescription=Sorter autosort timer ({})\n\n[Timer]\nOnCalendar=*-*-* {}:00\nPersistent=false\nUnit={}.service\n\n[Install]\nWantedBy=timers.target\n",
        schedule.label(),
        schedule.time_label(),
        schedule_task_name(schedule)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorter_core::config::{AppConfig, FolderSettings};
    use std::path::PathBuf;

    fn add_folder(
        config: &mut AppConfig,
        name: &str,
        enabled: bool,
        trigger: AutosortTrigger,
        schedule: &str,
    ) {
        let mut folder = FolderSettings::new(Path::new(name));
        folder.path = PathBuf::from(name);
        folder.autosort.enabled = enabled;
        folder.autosort.trigger = trigger;
        folder.autosort.schedule = schedule.to_owned();
        config
            .folders
            .insert(sorter_core::paths::path_key(&folder.path), folder);
    }

    #[test]
    fn desired_entries_aggregate_enabled_folders_and_deduplicate_schedules() {
        let mut config = AppConfig::default();
        assert_eq!(
            desired_autostart(&config).expect("desired"),
            DesiredAutostart::default()
        );
        add_folder(
            &mut config,
            "D:/A",
            true,
            AutosortTrigger::Logon,
            "daily@03:00",
        );
        add_folder(
            &mut config,
            "D:/B",
            true,
            AutosortTrigger::Schedule,
            "daily@03:00",
        );
        add_folder(
            &mut config,
            "D:/C",
            true,
            AutosortTrigger::Schedule,
            "daily@03:00",
        );
        add_folder(
            &mut config,
            "D:/D",
            false,
            AutosortTrigger::Schedule,
            "daily@05:00",
        );
        add_folder(
            &mut config,
            "D:/E",
            true,
            AutosortTrigger::Schedule,
            "daily@04:15",
        );
        let desired = desired_autostart(&config).expect("desired");
        assert!(desired.logon);
        assert_eq!(
            desired.schedules,
            vec![
                DailySchedule { hour: 3, minute: 0 },
                DailySchedule {
                    hour: 4,
                    minute: 15
                }
            ]
        );
        assert_eq!(
            manifest_tasks(&desired),
            vec![
                "SorterAutosort-0300".to_owned(),
                "SorterAutosort-0415".to_owned()
            ]
        );
    }

    #[test]
    fn desired_entries_reject_invalid_schedule() {
        let mut config = AppConfig::default();
        add_folder(
            &mut config,
            "D:/A",
            true,
            AutosortTrigger::Schedule,
            "daily@25:00",
        );
        assert!(desired_autostart(&config).is_err());
    }

    #[test]
    fn commands_quote_executable_and_respect_portable_flag() {
        let exe = Path::new(r"C:\Program Files\Sorter\sorter.exe");
        assert_eq!(
            logon_command(exe, false),
            r#""C:\Program Files\Sorter\sorter.exe" --autosort --trigger logon"#
        );
        let schedule = DailySchedule { hour: 3, minute: 5 };
        assert_eq!(
            schedule_command(exe, true, &schedule),
            r#""C:\Program Files\Sorter\sorter.exe" --autosort --schedule daily@03:05 --portable"#
        );
        assert_eq!(schedule_task_name(&schedule), "SorterAutosort-0305");
    }

    #[test]
    fn unix_units_contain_commands_schedule_and_install_targets() {
        let exe = Path::new("/opt/Sorter/sorter");
        let schedule = DailySchedule {
            hour: 23,
            minute: 7,
        };
        let logon = unix_logon_unit(exe, false);
        assert!(logon.contains("ExecStart=\"/opt/Sorter/sorter\" --autosort --trigger logon"));
        assert!(logon.contains("WantedBy=default.target"));
        let service = unix_schedule_service(exe, true, &schedule);
        assert!(service.contains(
            "ExecStart=\"/opt/Sorter/sorter\" --autosort --schedule daily@23:07 --portable"
        ));
        let timer = unix_schedule_timer(&schedule);
        assert!(timer.contains("OnCalendar=*-*-* 23:07:00"));
        assert!(timer.contains("Unit=SorterAutosort-2307.service"));
        assert!(timer.contains("WantedBy=timers.target"));
    }

    #[test]
    fn manifest_roundtrips_and_ignores_corruption() {
        let base = tempfile::tempdir().expect("tempdir");
        let path = base.path().join("autostart.json");
        assert!(load_manifest(&path).is_empty());
        let tasks = vec!["SorterAutosort-0300".to_owned()];
        save_manifest(&path, &tasks).expect("save");
        assert_eq!(load_manifest(&path), tasks);
        fs::write(&path, "not json").expect("corrupt");
        assert!(load_manifest(&path).is_empty());
    }
}
