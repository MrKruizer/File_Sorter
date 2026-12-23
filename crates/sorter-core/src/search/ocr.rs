//! Optional local OCR via Tesseract (T-014).
//!
//! The module is self-contained and has no extra Rust dependencies: it looks
//! for the local `tesseract` executable, checks its languages and runs it on
//! image files with a hard deadline and cooperative cancellation.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::extract::truncate_to_bytes;

/// Hard limit for one OCR pass (10 minutes). The timer starts at the first
/// image that needs OCR; batches saved before the limit are kept.
pub const OCR_PASS_LIMIT_SECS: u64 = 600;

/// Timeout for `tesseract --version` / `--list-langs` probes.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const MAX_STDERR_BYTES: usize = 64 * 1024;
const MAX_PROBE_OUTPUT: usize = 32 * 1024;

/// Result of probing the local Tesseract installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrAvailability {
    Available(OcrTool),
    /// No `tesseract` executable was found in PATH or default locations.
    NotFound,
    /// The executable exists but `--version` failed or timed out.
    VersionFailed(String),
    /// `--version` worked, but the language list could not be read.
    LanguagesFailed(String),
}

/// A detected local Tesseract executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrTool {
    program: PathBuf,
    version: String,
    languages: Vec<String>,
}

/// Outcome of one image recognition run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrOutcome {
    /// Non-empty recognized text (already trimmed and limited).
    Text(String),
    /// Tesseract succeeded but recognized no text.
    Empty,
    /// Tesseract failed, exited with an error, or could not be started.
    Failed(String),
    /// Cancelled by the caller; the child process was killed.
    Cancelled,
    /// The OCR pass deadline was reached; the child process was killed.
    TimedOut,
}

impl OcrAvailability {
    /// Technical description of why OCR is unavailable, for index errors.
    pub fn unavailable_message(&self) -> Option<String> {
        match self {
            Self::Available(_) => None,
            Self::NotFound => Some("tesseract executable not found".to_owned()),
            Self::VersionFailed(detail) => Some(format!("tesseract --version failed: {detail}")),
            Self::LanguagesFailed(detail) => {
                Some(format!("tesseract --list-langs failed: {detail}"))
            }
        }
    }
}

impl OcrTool {
    /// Creates a tool descriptor without probing. Normally [`OcrTool::detect`]
    /// should be used; this constructor is useful for tests and integrations.
    pub fn new(
        program: impl Into<PathBuf>,
        version: impl Into<String>,
        languages: Vec<String>,
    ) -> Self {
        Self {
            program: program.into(),
            version: version.into(),
            languages,
        }
    }

    /// Probes the local Tesseract installation.
    ///
    /// Looks for a bundled Tesseract in `<exe_dir>/ocr` first, then for
    /// `tesseract` (`tesseract.exe` on Windows) in `PATH`, then in the
    /// standard Windows installation directories. Never panics and never runs
    /// a shell.
    pub fn detect() -> OcrAvailability {
        let mut last_error: Option<String> = None;
        let mut language_error: Option<String> = None;
        for program in candidate_programs() {
            let probe_cancel = AtomicBool::new(false);
            let mut version_cmd = Command::new(&program);
            version_cmd.arg("--version");
            let deadline = Instant::now() + DETECT_TIMEOUT;
            let version_output =
                match run_command(version_cmd, &probe_cancel, Some(deadline), MAX_PROBE_OUTPUT) {
                    Ok(output) if output.status.success() => output,
                    Ok(output) => {
                        last_error = Some(process_error_text(output.status, &output.stderr));
                        continue;
                    }
                    Err(err) => {
                        last_error = Some(err.message());
                        continue;
                    }
                };
            let version = parse_version(&version_output.stdout, &version_output.stderr);
            if version.is_empty() {
                last_error = Some("tesseract --version produced no output".to_owned());
                continue;
            }

            let mut langs_cmd = Command::new(&program);
            langs_cmd.arg("--list-langs");
            let deadline = Instant::now() + DETECT_TIMEOUT;
            match run_command(langs_cmd, &probe_cancel, Some(deadline), MAX_PROBE_OUTPUT) {
                Ok(output) if output.status.success() => {
                    let languages = parse_language_list(&String::from_utf8_lossy(&output.stdout));
                    return OcrAvailability::Available(OcrTool {
                        program,
                        version,
                        languages,
                    });
                }
                Ok(output) => {
                    let message = process_error_text(output.status, &output.stderr);
                    language_error = Some(message.clone());
                    last_error = Some(message);
                }
                Err(err) => {
                    language_error = Some(err.message());
                    last_error = Some(err.message());
                }
            }
        }
        if let Some(detail) = language_error {
            OcrAvailability::LanguagesFailed(detail)
        } else if let Some(detail) = last_error {
            OcrAvailability::VersionFailed(detail)
        } else {
            OcrAvailability::NotFound
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    /// Requested languages that are present in the local Tesseract.
    pub fn usable_languages(&self, requested: &str) -> Vec<String> {
        parse_requested_languages(requested)
            .into_iter()
            .filter(|language| self.languages.iter().any(|available| available == language))
            .collect()
    }

    /// Requested languages that are missing locally.
    pub fn missing_languages(&self, requested: &str) -> Vec<String> {
        parse_requested_languages(requested)
            .into_iter()
            .filter(|language| !self.languages.iter().any(|available| available == language))
            .collect()
    }

    /// Runs Tesseract on one image file.
    ///
    /// `languages` must be a non-empty list of language codes (for example
    /// `["rus", "eng"]`). `cancel` and `deadline` are checked while the child
    /// process is running; on cancellation/timeout the child is killed.
    pub fn recognize(
        &self,
        image: &Path,
        languages: &[String],
        max_text_bytes: usize,
        cancel: &AtomicBool,
        deadline: Option<Instant>,
    ) -> OcrOutcome {
        if languages.is_empty() {
            return OcrOutcome::Failed("no OCR languages selected".to_owned());
        }
        let mut cmd = Command::new(&self.program);
        cmd.arg(image)
            .arg("stdout")
            .arg("-l")
            .arg(languages.join("+"))
            .arg("--psm")
            .arg("3");
        let stdout_limit = max_text_bytes.saturating_mul(4).saturating_add(64 * 1024);
        match run_command(cmd, cancel, deadline, stdout_limit) {
            Ok(output) if output.status.success() => {
                let raw = String::from_utf8_lossy(&output.stdout);
                let text = clean_ocr_text(&raw, max_text_bytes);
                if text.is_empty() {
                    OcrOutcome::Empty
                } else {
                    OcrOutcome::Text(text)
                }
            }
            Ok(output) => OcrOutcome::Failed(process_error_text(output.status, &output.stderr)),
            Err(RunError::Cancelled) => OcrOutcome::Cancelled,
            Err(RunError::TimedOut) => OcrOutcome::TimedOut,
            Err(RunError::Io(message)) => OcrOutcome::Failed(message),
        }
    }
}

/// Cleans Tesseract stdout: normalizes newlines/form feeds, trims, and limits
/// the text to `max_text_bytes` on a UTF-8 boundary.
fn clean_ocr_text(raw: &str, max_text_bytes: usize) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                normalized.push('\n');
            }
            '\u{000C}' => normalized.push('\n'),
            _ => normalized.push(ch),
        }
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    truncate_to_bytes(trimmed.to_owned(), max_text_bytes)
}

fn parse_version(stdout: &[u8], stderr: &[u8]) -> String {
    for bytes in [stdout, stderr] {
        let text = String::from_utf8_lossy(bytes);
        if let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty()) {
            return line.chars().take(160).collect();
        }
    }
    String::new()
}

/// Parses `tesseract --list-langs` output. Header lines contain `:` and are
/// skipped; language codes are simple tokens (`eng`, `rus`, `osd`, ...).
fn parse_language_list(output: &str) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for line in output.lines() {
        let token = line.trim();
        if token.is_empty()
            || token.contains(':')
            || !token
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '/'))
        {
            continue;
        }
        if !languages.iter().any(|existing| existing == token) {
            languages.push(token.to_owned());
        }
    }
    languages
}

/// Parses the requested language list (`rus+eng`, `rus,eng`).
fn parse_requested_languages(requested: &str) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for part in requested.split(['+', ',']) {
        let language = part.trim().to_ascii_lowercase();
        if language.is_empty() || languages.iter().any(|existing| existing == &language) {
            continue;
        }
        languages.push(language);
    }
    languages
}

fn candidate_programs() -> Vec<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let path_entries: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    #[cfg(windows)]
    let extra_roots = {
        let mut roots: Vec<PathBuf> = Vec::new();
        for variable in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
            if let Some(base) = std::env::var_os(variable) {
                roots.push(PathBuf::from(base).join("Tesseract-OCR"));
            }
        }
        roots.push(PathBuf::from(r"C:\Program Files\Tesseract-OCR"));
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Tesseract-OCR"));
        roots
    };
    #[cfg(not(windows))]
    let extra_roots: Vec<PathBuf> = Vec::new();
    candidate_programs_from(exe_dir.as_deref(), &path_entries, &extra_roots)
}

/// Builds the ordered list of existing Tesseract executables.
///
/// Order: bundled `<exe_dir>/ocr/tesseract(.exe)`, then `PATH` entries, then
/// platform fallback directories (Program Files on Windows). The pure helper
/// takes its inputs explicitly so the order and deduplication can be tested
/// without changing process-wide environment variables.
fn candidate_programs_from(
    exe_dir: Option<&Path>,
    path_entries: &[PathBuf],
    extra_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_file() && !candidates.iter().any(|existing| existing == &path) {
            candidates.push(path);
        }
    };

    if let Some(exe_dir) = exe_dir {
        #[cfg(windows)]
        push(exe_dir.join("ocr").join("tesseract.exe"));
        #[cfg(not(windows))]
        push(exe_dir.join("ocr").join("tesseract"));
    }

    for dir in path_entries {
        #[cfg(windows)]
        {
            push(dir.join("tesseract.exe"));
            push(dir.join("tesseract"));
        }
        #[cfg(not(windows))]
        {
            push(dir.join("tesseract"));
        }
    }

    for root in extra_roots {
        #[cfg(windows)]
        push(root.join("tesseract.exe"));
        #[cfg(not(windows))]
        push(root.join("tesseract"));
    }

    candidates
}

enum RunError {
    Io(String),
    Cancelled,
    TimedOut,
}

impl RunError {
    fn message(&self) -> String {
        match self {
            Self::Io(message) => message.clone(),
            Self::Cancelled => "cancelled".to_owned(),
            Self::TimedOut => "timed out".to_owned(),
        }
    }
}

struct CommandOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn process_error_text(status: ExitStatus, stderr: &[u8]) -> String {
    let detail = String::from_utf8_lossy(stderr);
    let detail = detail.trim();
    let code = status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "terminated".to_owned());
    if detail.is_empty() {
        format!("exit code {code}")
    } else {
        let short: String = detail.chars().take(400).collect();
        format!("exit code {code}: {short}")
    }
}

/// Spawns a child process, drains stdout/stderr without blocking, and enforces
/// cooperative cancellation and an optional hard deadline.
fn run_command(
    mut cmd: Command,
    cancel: &AtomicBool,
    deadline: Option<Instant>,
    max_stdout: usize,
) -> Result<CommandOutput, RunError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_command(&mut cmd);
    let mut child = cmd.spawn().map_err(|err| RunError::Io(err.to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RunError::Io("failed to capture stdout".to_owned()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| RunError::Io("failed to capture stderr".to_owned()))?;
    let stdout_reader = thread::spawn(move || read_limited(stdout, max_stdout));
    let stderr_reader = thread::spawn(move || read_limited(stderr, MAX_STDERR_BYTES));

    let mut cancelled = false;
    let mut timed_out = false;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            break child.wait();
        }
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                timed_out = true;
                let _ = child.kill();
                break child.wait();
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(err) => {
                let _ = child.kill();
                break Err(err);
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if cancelled {
        return Err(RunError::Cancelled);
    }
    if timed_out {
        return Err(RunError::TimedOut);
    }
    let status = status.map_err(|err| RunError::Io(err.to_string()))?;
    Ok(CommandOutput {
        status,
        stdout,
        stderr,
    })
}

fn read_limited<R: Read>(mut reader: R, limit: usize) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if data.len() < limit {
                    let take = (limit - data.len()).min(read);
                    data.extend_from_slice(&buffer[..take]);
                }
            }
            Err(_) => break,
        }
    }
    data
}

fn configure_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Avoid a console window flashing when the GUI app runs Tesseract.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper_command() -> Command {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("powershell.exe");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 5",
            ]);
            cmd
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("sleep");
            cmd.arg("5");
            cmd
        }
    }

    fn ocr_binary_name() -> &'static str {
        if cfg!(windows) {
            "tesseract.exe"
        } else {
            "tesseract"
        }
    }

    #[test]
    fn bundled_ocr_candidate_is_checked_before_path_and_program_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_dir = dir.path().join("app");
        let bundled_dir = app_dir.join("ocr");
        let path_dir = dir.path().join("path-dir");
        let program_files_ocr = dir.path().join("program-files").join("Tesseract-OCR");
        for directory in [&bundled_dir, &path_dir, &program_files_ocr] {
            std::fs::create_dir_all(directory).expect("create test dir");
        }
        let binary = ocr_binary_name();
        std::fs::write(bundled_dir.join(binary), b"").expect("write bundled");
        std::fs::write(path_dir.join(binary), b"").expect("write PATH");
        std::fs::write(program_files_ocr.join(binary), b"").expect("write pf");

        // Put the bundled directory also into PATH to verify deduplication.
        let path_entries = [path_dir.clone(), bundled_dir.clone()];
        let extra_roots = [program_files_ocr.clone()];
        let candidates = candidate_programs_from(Some(&app_dir), &path_entries, &extra_roots);
        assert_eq!(
            candidates,
            vec![
                bundled_dir.join(binary),
                path_dir.join(binary),
                program_files_ocr.join(binary),
            ]
        );
    }

    #[test]
    fn missing_bundled_ocr_falls_back_to_path_and_program_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_dir = dir.path().join("app");
        std::fs::create_dir_all(&app_dir).expect("create app dir");
        let path_dir = dir.path().join("path-dir");
        let program_files_ocr = dir.path().join("program-files").join("Tesseract-OCR");
        for directory in [&path_dir, &program_files_ocr] {
            std::fs::create_dir_all(directory).expect("create test dir");
        }
        let binary = ocr_binary_name();
        std::fs::write(path_dir.join(binary), b"").expect("write PATH");
        std::fs::write(program_files_ocr.join(binary), b"").expect("write pf");

        let path_entries = [path_dir.clone()];
        let extra_roots = [program_files_ocr.clone()];
        assert_eq!(
            candidate_programs_from(Some(&app_dir), &path_entries, &extra_roots),
            vec![path_dir.join(binary), program_files_ocr.join(binary)]
        );
        assert!(candidate_programs_from(None, &[], &[]).is_empty());
    }

    #[test]
    fn language_list_and_requested_languages_are_parsed() {
        let output =
            "List of available languages in \"C:\\Tesseract-OCR/tessdata/\" (3):\neng\nosd\nrus\n";
        assert_eq!(parse_language_list(output), vec!["eng", "osd", "rus"]);
        assert!(parse_language_list("").is_empty());

        assert_eq!(
            parse_requested_languages(" rus + ENG, rus "),
            vec!["rus", "eng"]
        );
        let tool = OcrTool {
            program: PathBuf::from("tesseract"),
            version: "tesseract v5.4.0".to_owned(),
            languages: vec!["eng".to_owned(), "osd".to_owned(), "rus".to_owned()],
        };
        assert_eq!(tool.usable_languages("rus+eng"), vec!["rus", "eng"]);
        assert_eq!(tool.usable_languages("rus+deu"), vec!["rus"]);
        assert_eq!(tool.usable_languages("deu+fra"), Vec::<String>::new());
        assert_eq!(tool.missing_languages("rus+deu+fra"), vec!["deu", "fra"]);
    }

    #[test]
    fn version_uses_first_non_empty_line() {
        assert_eq!(
            parse_version(b"\n  tesseract v5.4.0\n leptonica-1.84\n", b""),
            "tesseract v5.4.0"
        );
        assert_eq!(parse_version(b"", b"tesseract 5\n"), "tesseract 5");
        assert!(parse_version(b"", b"").is_empty());
    }

    #[test]
    fn ocr_text_is_cleaned_trimmed_and_limited() {
        let cleaned = clean_ocr_text("  Hello\r\nWorld\u{000C}\r\n", 1024);
        assert_eq!(cleaned, "Hello\nWorld");
        assert!(clean_ocr_text(" \r\n\t ", 1024).is_empty());
        let truncated = clean_ocr_text("абвгд", 5);
        assert_eq!(truncated, "аб");
        assert!(truncated.len() <= 5);
    }

    #[test]
    fn run_command_enforces_deadline_and_cancellation() {
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let timed_out = run_command(
            sleeper_command(),
            &cancel,
            Some(Instant::now() + Duration::from_millis(200)),
            1024,
        );
        assert!(matches!(timed_out, Err(RunError::TimedOut)));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "timeout must kill the child promptly"
        );

        let cancel = AtomicBool::new(true);
        let cancelled = run_command(sleeper_command(), &cancel, None, 1024);
        assert!(matches!(cancelled, Err(RunError::Cancelled)));
    }

    #[test]
    fn tesseract_smoke_test_is_skipped_when_unavailable() {
        let availability = OcrTool::detect();
        let OcrAvailability::Available(tool) = availability else {
            eprintln!("Tesseract is not available; skipping OCR smoke test");
            return;
        };
        assert!(!tool.version().is_empty());
        assert!(!tool.languages().is_empty());
        let languages = tool.usable_languages("rus+eng");
        if languages.is_empty() {
            eprintln!("Tesseract has neither rus nor eng; skipping OCR smoke test");
            return;
        }
        let image = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("search")
            .join("testdata")
            .join("ocr-sample.png");
        let cancel = AtomicBool::new(false);
        let outcome = tool.recognize(
            &image,
            &languages,
            64 * 1024,
            &cancel,
            Some(Instant::now() + Duration::from_secs(60)),
        );
        let OcrOutcome::Text(text) = outcome else {
            panic!("unexpected OCR outcome for sample image: {outcome:?}");
        };
        assert!(
            text.to_uppercase().contains("SORTER"),
            "unexpected OCR text: {text}"
        );
        assert!(
            text.to_uppercase().contains("42"),
            "unexpected OCR text: {text}"
        );
    }

    #[test]
    fn recognition_reports_failure_for_missing_image() {
        let OcrAvailability::Available(tool) = OcrTool::detect() else {
            eprintln!("Tesseract is not available; skipping OCR failure test");
            return;
        };
        let languages = tool.usable_languages("rus+eng");
        if languages.is_empty() {
            return;
        }
        let missing = std::env::temp_dir().join("sorter-ocr-missing-image.png");
        let outcome = tool.recognize(
            &missing,
            &languages,
            1024,
            &AtomicBool::new(false),
            Some(Instant::now() + Duration::from_secs(30)),
        );
        assert!(
            matches!(outcome, OcrOutcome::Failed(_)),
            "missing image must fail: {outcome:?}"
        );
    }
}
