//! Text extraction for the search index (T-011).
//!
//! Plain text and code are decoded with automatic encoding detection
//! (UTF-8 / UTF-16 / CP1251 and fallbacks). PDF, DOCX, XLSX and PPTX are
//! parsed as read-only containers with size limits against zip bombs.
//! Extraction never fails the whole indexing run: problems are reported as a
//! [`ContentState`] plus an error message on the file record.

use std::fs::{self, File};
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use quick_xml::events::{BytesRef, Event};
use quick_xml::Reader;

use crate::classify::FileType;

pub const DEFAULT_MAX_FILE_SIZE_MB: u64 = 20;
pub const DEFAULT_MAX_TEXT_KB: usize = 256;

/// Hard limits for XML parts read from OOXML (zip) containers.
const MAX_UNCOMPRESSED_TOTAL: u64 = 50 * 1024 * 1024;
const MAX_XML_ENTRY_BYTES: u64 = 20 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 10_000;

/// Result of content extraction for one file, stored in `files.content_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentState {
    /// Text was extracted.
    Ok,
    /// Content indexing was disabled in the folder settings.
    Disabled,
    /// The file type is not text-like or the extracted text was empty.
    Skipped,
    /// The file is larger than `max_file_size_mb`.
    TooBig,
    /// The file looks binary (contains NUL bytes and is not UTF-16).
    Binary,
    /// Extraction failed (parser error, I/O error, panic).
    Error,
    /// OCR text was produced (T-014).
    OcrOk,
    /// OCR ran successfully but recognized no text (T-014).
    OcrEmpty,
    /// OCR failed or Tesseract was unavailable (T-014).
    OcrError,
}

impl ContentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Disabled => "disabled",
            Self::Skipped => "skipped",
            Self::TooBig => "too_big",
            Self::Binary => "binary",
            Self::Error => "error",
            Self::OcrOk => "ocr_ok",
            Self::OcrEmpty => "ocr_empty",
            Self::OcrError => "ocr_error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "ok" => Self::Ok,
            "disabled" => Self::Disabled,
            "skipped" => Self::Skipped,
            "too_big" => Self::TooBig,
            "binary" => Self::Binary,
            "error" => Self::Error,
            "ocr_ok" => Self::OcrOk,
            "ocr_empty" => Self::OcrEmpty,
            "ocr_error" => Self::OcrError,
            _ => return None,
        })
    }
}

/// Outcome of extracting one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedText {
    pub state: ContentState,
    pub text: Option<String>,
    pub error: Option<String>,
}

impl ExtractedText {
    fn ok(text: String) -> Self {
        Self {
            state: ContentState::Ok,
            text: Some(text),
            error: None,
        }
    }

    fn state(state: ContentState) -> Self {
        Self {
            state,
            text: None,
            error: None,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            state: ContentState::Error,
            text: None,
            error: Some(message.into()),
        }
    }
}

/// Extracts indexable text from `path`.
///
/// The current on-disk metadata is authoritative (a size from the index may
/// be stale): symlinks and non-regular files are skipped, and files above
/// `max_file_size_bytes` are not opened. `max_text_bytes` limits the amount
/// of extracted text (cut on a UTF-8 character boundary).
pub fn extract_text(
    path: &Path,
    file_type: FileType,
    _size: u64,
    max_file_size_bytes: u64,
    max_text_bytes: usize,
) -> ExtractedText {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) => return ExtractedText::error(err.to_string()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return ExtractedText::state(ContentState::Skipped);
    }
    if meta.len() > max_file_size_bytes {
        return ExtractedText::state(ContentState::TooBig);
    }
    let ext = extension_of(path);
    if ext == "pdf" {
        return extract_pdf(path, max_text_bytes);
    }
    match ext.as_str() {
        "docx" | "docm" | "dotx" | "dotm" => return extract_docx(path, max_text_bytes),
        "xlsx" | "xlsm" | "xltx" | "xltm" => return extract_xlsx(path, max_text_bytes),
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => {
            return extract_pptx(path, max_text_bytes)
        }
        _ => {}
    }
    if is_plain_text_type(file_type, &ext) {
        extract_plain_text(path, max_file_size_bytes, max_text_bytes)
    } else {
        ExtractedText::state(ContentState::Skipped)
    }
}

/// Lower-case extension without the dot (empty when there is none).
pub fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_plain_text_type(file_type: FileType, ext: &str) -> bool {
    match file_type {
        // All extensions classified as source code/configs are textual.
        FileType::Code => true,
        FileType::Design => ext == "svg",
        FileType::Documents => matches!(
            ext,
            "txt" | "text" | "md" | "markdown" | "rst" | "tex" | "latex" | "log" | "nfo"
        ),
        FileType::Tables => matches!(ext, "csv" | "tsv"),
        _ => false,
    }
}

fn extract_plain_text(
    path: &Path,
    max_file_size_bytes: u64,
    max_text_bytes: usize,
) -> ExtractedText {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) => return ExtractedText::error(err.to_string()),
    };
    let limit = max_file_size_bytes.saturating_add(1);
    let mut bytes = Vec::new();
    if let Err(err) = file.by_ref().take(limit).read_to_end(&mut bytes) {
        return ExtractedText::error(err.to_string());
    }
    if bytes.len() as u64 > max_file_size_bytes {
        return ExtractedText::state(ContentState::TooBig);
    }
    if bytes.is_empty() {
        return ExtractedText::state(ContentState::Skipped);
    }
    let decoded = match decode_text(&bytes) {
        Some(text) => text,
        None => return ExtractedText::state(ContentState::Binary),
    };
    finish_text(decoded, max_text_bytes)
}

/// Decodes text bytes: BOM (UTF-8/UTF-16) first, then valid UTF-8, then
/// UTF-16 without BOM heuristics, then `chardetng` (which recognizes
/// windows-1251 and other legacy encodings). Returns `None` for binary data.
pub fn decode_text(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(&bytes[3..]).into_owned());
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (text, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return Some(text.into_owned());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (text, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return Some(text.into_owned());
    }
    if let Some(encoding) = guess_utf16_without_bom(bytes) {
        let (text, _, _) = encoding.decode(bytes);
        if !looks_like_decoded_text(&text) {
            return None;
        }
        return Some(text.into_owned());
    }
    if bytes.contains(&0) {
        return None;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(text.to_owned());
    }
    if looks_like_cp1251(bytes) {
        let (text, _, _) = encoding_rs::WINDOWS_1251.decode(bytes);
        return Some(text.into_owned());
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    let (text, _, _) = encoding.decode(bytes);
    Some(text.into_owned())
}

/// Heuristic for legacy Russian text: CP1251 encodes Cyrillic letters in
/// `0xC0..=0xFF` (plus `Ё`/`ё` at `0xA8`/`0xB8`), while ASCII stays ASCII.
/// Web-oriented detectors sometimes mistake such byte pairs for CJK, so
/// prefer windows-1251 when the high bytes are overwhelmingly Cyrillic.
fn looks_like_cp1251(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    let mut non_ascii = 0usize;
    let mut cyrillic = 0usize;
    let mut controls = 0usize;
    for &byte in sample {
        if byte >= 0x80 {
            non_ascii += 1;
            if (0xC0..=0xFF).contains(&byte) || byte == 0xA8 || byte == 0xB8 {
                cyrillic += 1;
            }
        } else if byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r') {
            controls += 1;
        }
    }
    non_ascii > 0 && controls * 20 < sample.len() && (cyrillic as f32 / non_ascii as f32) >= 0.6
}

fn guess_utf16_without_bom(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    if bytes.len() < 8 || bytes.len() % 2 != 0 {
        return None;
    }
    let len = bytes.len().min(1024);
    let pairs = len / 2;
    let mut zeros_even = 0usize;
    let mut zeros_odd = 0usize;
    for chunk in bytes[..pairs * 2].chunks_exact(2) {
        if chunk[0] == 0 {
            zeros_even += 1;
        }
        if chunk[1] == 0 {
            zeros_odd += 1;
        }
    }
    let even_ratio = zeros_even as f32 / pairs as f32;
    let odd_ratio = zeros_odd as f32 / pairs as f32;
    // Latin text produces many NUL bytes on one side; Cyrillic UTF-16 keeps
    // the high byte non-zero but still has NUL high bytes for spaces and
    // punctuation on the same side.
    if zeros_odd > 0 && zeros_even == 0 && odd_ratio >= 0.03 {
        Some(encoding_rs::UTF_16LE)
    } else if zeros_even > 0 && zeros_odd == 0 && even_ratio >= 0.03 {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    }
}

/// Rejects NUL-pattern lookalikes that decode to mostly control characters or
/// replacement characters (a common failure mode of BOM-less UTF-16 guessing).
fn looks_like_decoded_text(text: &str) -> bool {
    let mut total = 0usize;
    let mut suspicious = 0usize;
    for ch in text.chars().take(1024) {
        total += 1;
        if ch == '\u{FFFD}' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
            suspicious += 1;
        }
    }
    total > 0 && suspicious * 10 <= total
}

fn normalize_newlines(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Truncates a string to at most `max_bytes` bytes on a character boundary.
pub fn truncate_to_bytes(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn finish_text(raw: String, max_text_bytes: usize) -> ExtractedText {
    let normalized = normalize_newlines(&raw);
    let text = truncate_to_bytes(normalized, max_text_bytes);
    if text.trim().is_empty() {
        ExtractedText::state(ContentState::Skipped)
    } else {
        ExtractedText::ok(text)
    }
}

fn extract_pdf(path: &Path, max_text_bytes: usize) -> ExtractedText {
    // pdf-extract can panic on malformed PDFs; never let that abort indexing.
    let outcome = catch_unwind(AssertUnwindSafe(|| pdf_extract::extract_text(path)));
    match outcome {
        Ok(Ok(text)) => finish_text(text, max_text_bytes),
        Ok(Err(err)) => ExtractedText::error(err.to_string()),
        Err(_) => ExtractedText::error("PDF parser panicked"),
    }
}

// ----- OOXML containers (zip + XML) --------------------------------------

fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>, String> {
    let file = File::open(path).map_err(|err| err.to_string())?;
    let archive = zip::ZipArchive::new(file).map_err(|err| err.to_string())?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!(
            "archive has too many entries ({} > {MAX_ZIP_ENTRIES})",
            archive.len()
        ));
    }
    Ok(archive)
}

fn read_zip_entry(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
    budget: &mut u64,
) -> Result<Option<Vec<u8>>, String> {
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    if entry.size() > MAX_XML_ENTRY_BYTES {
        return Err(format!("archive entry {name} is too large"));
    }
    let remaining = MAX_UNCOMPRESSED_TOTAL.saturating_sub(*budget);
    if remaining == 0 {
        return Err("archive exceeds uncompressed size limit".to_owned());
    }
    let limit = MAX_XML_ENTRY_BYTES.min(remaining);
    let mut data = Vec::new();
    entry
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|err| err.to_string())?;
    if data.len() as u64 > limit {
        return Err("archive exceeds uncompressed size limit".to_owned());
    }
    *budget += data.len() as u64;
    Ok(Some(data))
}

fn zip_entry_names<F>(archive: &zip::ZipArchive<File>, predicate: F) -> Vec<String>
where
    F: Fn(&str) -> bool,
{
    let mut names: Vec<String> = archive
        .file_names()
        .filter(|name| predicate(name))
        .map(str::to_owned)
        .collect();
    sort_part_names(&mut names);
    names
}

/// Sorts OOXML part names by their numeric suffix so that `slide2.xml` comes
/// before `slide10.xml` (plain lexicographic order would put `slide10` first).
fn sort_part_names(names: &mut [String]) {
    names.sort_by(|a, b| {
        part_sort_key(a)
            .cmp(&part_sort_key(b))
            .then_with(|| a.cmp(b))
    });
}

fn part_sort_key(name: &str) -> (String, u64) {
    let stem = name.strip_suffix(".xml").unwrap_or(name);
    let (prefix, digits) = match stem.rfind(|ch: char| !ch.is_ascii_digit()) {
        Some(index) => (&stem[..=index], &stem[index + 1..]),
        None => ("", stem),
    };
    let number = if digits.is_empty() {
        0
    } else {
        digits.parse::<u64>().unwrap_or(u64::MAX)
    };
    (prefix.to_owned(), number)
}

fn extract_docx(path: &Path, max_text_bytes: usize) -> ExtractedText {
    let result = (|| -> Result<String, String> {
        let mut archive = open_zip(path)?;
        if !archive.file_names().any(|name| name == "word/document.xml") {
            return Err("word/document.xml is missing".to_owned());
        }
        let names = zip_entry_names(&archive, |name| {
            name == "word/document.xml"
                || (name.starts_with("word/header") && name.ends_with(".xml"))
                || (name.starts_with("word/footer") && name.ends_with(".xml"))
        });
        let mut budget = 0u64;
        let mut output = String::new();
        for name in names {
            if let Some(data) = read_zip_entry(&mut archive, &name, &mut budget)? {
                let text = collect_ooxml_text(&data, max_text_bytes)?;
                if !text.is_empty() {
                    output.push_str(&text);
                    output.push('\n');
                }
            }
        }
        Ok(output)
    })();
    match result {
        Ok(text) => finish_text(text, max_text_bytes),
        Err(err) => ExtractedText::error(err),
    }
}

fn extract_pptx(path: &Path, max_text_bytes: usize) -> ExtractedText {
    let result = (|| -> Result<String, String> {
        let mut archive = open_zip(path)?;
        let names = zip_entry_names(&archive, |name| {
            name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
        });
        if names.is_empty() {
            return Err("no ppt/slides/slide*.xml entries found".to_owned());
        }
        let mut budget = 0u64;
        let mut output = String::new();
        for name in names {
            if let Some(data) = read_zip_entry(&mut archive, &name, &mut budget)? {
                let text = collect_ooxml_text(&data, max_text_bytes)?;
                if !text.is_empty() {
                    output.push_str(&text);
                    output.push('\n');
                }
            }
        }
        Ok(output)
    })();
    match result {
        Ok(text) => finish_text(text, max_text_bytes),
        Err(err) => ExtractedText::error(err),
    }
}

fn extract_xlsx(path: &Path, max_text_bytes: usize) -> ExtractedText {
    let result = (|| -> Result<String, String> {
        let mut archive = open_zip(path)?;
        let sheet_names = zip_entry_names(&archive, |name| {
            name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml")
        });
        if sheet_names.is_empty() {
            return Err("no xl/worksheets/sheet*.xml entries found".to_owned());
        }
        let mut budget = 0u64;
        let shared = match read_zip_entry(&mut archive, "xl/sharedStrings.xml", &mut budget)? {
            Some(data) => parse_shared_strings(&data)?,
            None => Vec::new(),
        };
        let mut output = String::new();
        for name in sheet_names {
            if let Some(data) = read_zip_entry(&mut archive, &name, &mut budget)? {
                let text = parse_worksheet(&data, &shared, max_text_bytes)?;
                if !text.is_empty() {
                    output.push_str(&text);
                    output.push('\n');
                }
            }
        }
        Ok(output)
    })();
    match result {
        Ok(text) => finish_text(text, max_text_bytes),
        Err(err) => ExtractedText::error(err),
    }
}

/// Appends an XML text/entity event to `out` while a text element is open.
fn push_event_text(out: &mut String, event: &Event<'_>) -> Result<(), String> {
    match event {
        Event::Text(text) => {
            let decoded = text.decode().map_err(|err| err.to_string())?;
            out.push_str(&decoded);
        }
        Event::CData(data) => {
            out.push_str(&String::from_utf8_lossy(data.as_ref()));
        }
        Event::GeneralRef(reference) => {
            push_reference(out, reference);
        }
        _ => {}
    }
    Ok(())
}

fn push_reference(out: &mut String, reference: &BytesRef<'_>) {
    match reference.resolve_char_ref() {
        Ok(Some(ch)) => out.push(ch),
        _ => {
            if let Ok(name) = reference.decode() {
                if let Some(value) = quick_xml::escape::resolve_predefined_entity(&name) {
                    out.push_str(value);
                }
            }
        }
    }
}

/// Collects `<...:t>` text from a Word/PowerPoint XML part; paragraphs end
/// with a newline and table cells with a tab.
fn collect_ooxml_text(xml: &[u8], max_text_bytes: usize) -> Result<String, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(start)) => {
                if start.local_name().as_ref() == b"t" {
                    in_text = true;
                }
            }
            Ok(Event::End(end)) => match end.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => out.push('\n'),
                b"tc" => out.push('\t'),
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(event) => {
                if in_text {
                    push_event_text(&mut out, &event)?;
                }
            }
            Err(err) => return Err(err.to_string()),
        }
        if out.len() > max_text_bytes.saturating_mul(4).max(1024 * 1024) {
            break;
        }
        buf.clear();
    }
    Ok(out)
}

/// Parses `xl/sharedStrings.xml`: concatenates `<t>` text inside each `<si>`.
fn parse_shared_strings(xml: &[u8]) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut strings = Vec::new();
    let mut current = String::new();
    let mut in_text = false;
    let mut in_phonetic = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(start)) => match start.local_name().as_ref() {
                b"si" => {
                    current.clear();
                    in_phonetic = false;
                }
                b"rPh" => in_phonetic = true,
                b"t" if !in_phonetic => in_text = true,
                _ => {}
            },
            Ok(Event::End(end)) => match end.local_name().as_ref() {
                b"t" => in_text = false,
                b"rPh" => in_phonetic = false,
                b"si" => {
                    strings.push(std::mem::take(&mut current));
                    in_phonetic = false;
                }
                _ => {}
            },
            Ok(Event::Empty(start)) => {
                if start.local_name().as_ref() == b"si" {
                    strings.push(String::new());
                }
            }
            Ok(Event::Eof) => break,
            Ok(event) => {
                if in_text {
                    push_event_text(&mut current, &event)?;
                }
            }
            Err(err) => return Err(err.to_string()),
        }
        buf.clear();
    }
    Ok(strings)
}

/// Parses a worksheet XML part: resolves shared/inline strings and values.
fn parse_worksheet(
    xml: &[u8],
    shared_strings: &[String],
    max_text_bytes: usize,
) -> Result<String, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut row = String::new();
    let mut cells_in_row = 0usize;
    let mut cell_type = String::new();
    let mut in_value = false;
    let mut in_inline = false;
    let mut in_text = false;
    let mut value = String::new();
    let mut inline = String::new();

    let finish_cell =
        |row: &mut String, cells_in_row: &mut usize, cell_type: &str, value: &str, inline: &str| {
            let cell = match cell_type {
                "s" => value
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| shared_strings.get(index))
                    .cloned()
                    .unwrap_or_default(),
                "inlineStr" => inline.to_owned(),
                "b" => {
                    if value.trim() == "1" {
                        "TRUE".to_owned()
                    } else if value.trim() == "0" {
                        "FALSE".to_owned()
                    } else {
                        value.to_owned()
                    }
                }
                _ => value.to_owned(),
            };
            if *cells_in_row > 0 {
                row.push('\t');
            }
            row.push_str(&cell);
            *cells_in_row += 1;
        };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(start)) => match start.local_name().as_ref() {
                b"row" => {
                    row.clear();
                    cells_in_row = 0;
                }
                b"c" => {
                    cell_type = start
                        .attributes()
                        .flatten()
                        .find(|attr| attr.key.as_ref() == b"t")
                        .and_then(|attr| String::from_utf8(attr.value.to_vec()).ok())
                        .unwrap_or_default();
                    value.clear();
                    inline.clear();
                    in_value = false;
                    in_inline = false;
                    in_text = false;
                }
                b"v" => in_value = true,
                b"is" => in_inline = true,
                b"t" if in_inline => in_text = true,
                _ => {}
            },
            Ok(Event::Empty(start)) => {
                if start.local_name().as_ref() == b"c" {
                    cell_type = start
                        .attributes()
                        .flatten()
                        .find(|attr| attr.key.as_ref() == b"t")
                        .and_then(|attr| String::from_utf8(attr.value.to_vec()).ok())
                        .unwrap_or_default();
                    finish_cell(&mut row, &mut cells_in_row, &cell_type, "", "");
                    cell_type.clear();
                }
            }
            Ok(Event::End(end)) => match end.local_name().as_ref() {
                b"v" => in_value = false,
                b"t" => in_text = false,
                b"is" => in_inline = false,
                b"c" => {
                    finish_cell(&mut row, &mut cells_in_row, &cell_type, &value, &inline);
                    cell_type.clear();
                    value.clear();
                    inline.clear();
                }
                b"row" => {
                    out.push_str(&row);
                    out.push('\n');
                    row.clear();
                    cells_in_row = 0;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(event) => {
                if in_value {
                    push_event_text(&mut value, &event)?;
                } else if in_text {
                    push_event_text(&mut inline, &event)?;
                }
            }
            Err(err) => return Err(err.to_string()),
        }
        if out.len() > max_text_bytes.saturating_mul(4).max(1024 * 1024) {
            break;
        }
        buf.clear();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn write(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, bytes).expect("write fixture");
        path
    }

    fn extract(path: &Path, file_type: FileType) -> ExtractedText {
        let size = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        extract_text(path, file_type, size, 20 * 1024 * 1024, 256 * 1024)
    }

    #[test]
    fn plain_utf8_and_code_files_are_extracted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let txt = write(&dir, "note.txt", "Привет, мир!\r\nSecond line".as_bytes());
        let result = extract(&txt, FileType::Documents);
        assert_eq!(result.state, ContentState::Ok);
        let text = result.text.expect("text");
        assert!(text.contains("Привет, мир!"));
        assert!(text.contains('\n'));
        assert!(!text.contains('\r'));

        let rs = write(&dir, "main.rs", b"fn main() { println!(\"hi\"); }");
        let result = extract(&rs, FileType::Code);
        assert_eq!(result.state, ContentState::Ok);
        assert!(result.text.expect("text").contains("println"));

        let csv = write(&dir, "table.csv", b"a,b\n1,2\n");
        let result = extract(&csv, FileType::Tables);
        assert_eq!(result.state, ContentState::Ok);
        assert!(result.text.expect("text").contains("a,b"));
    }

    #[test]
    fn encodings_utf8_bom_utf16_and_cp1251_are_detected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sample = "Привет, это тестовый файл на русском языке для проверки автоопределения кодировки Windows-1251.";

        // UTF-8 with BOM
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(sample.as_bytes());
        let path = write(&dir, "utf8bom.txt", &bom);
        let text = extract(&path, FileType::Documents).text.expect("text");
        assert_eq!(text, sample);
        assert!(!text.starts_with('\u{feff}'));

        // UTF-16LE with BOM (encoding_rs can only encode *to* UTF-8 or legacy
        // single-byte encodings, so UTF-16 test bytes are built manually).
        let encoded_le: Vec<u8> = sample
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend_from_slice(&encoded_le);
        let path = write(&dir, "utf16le.txt", &bytes);
        assert_eq!(
            extract(&path, FileType::Documents).text.expect("text"),
            sample
        );

        // UTF-16BE with BOM
        let encoded_be: Vec<u8> = sample
            .encode_utf16()
            .flat_map(|unit| unit.to_be_bytes())
            .collect();
        let mut bytes = vec![0xFE, 0xFF];
        bytes.extend_from_slice(&encoded_be);
        let path = write(&dir, "utf16be.txt", &bytes);
        assert_eq!(
            extract(&path, FileType::Documents).text.expect("text"),
            sample
        );

        // UTF-16LE without BOM (alternating NUL bytes)
        let path = write(&dir, "utf16nobom.txt", &encoded_le);
        assert_eq!(
            extract(&path, FileType::Documents).text.expect("text"),
            sample
        );

        // Windows-1251 (legacy Russian encoding)
        let (encoded, _, had_errors) = encoding_rs::WINDOWS_1251.encode(sample);
        assert!(!had_errors);
        let path = write(&dir, "cp1251.txt", &encoded);
        let decoded = decode_text(&encoded).expect("decoded");
        assert_eq!(decoded, sample);
        let result = extract(&path, FileType::Documents);
        assert_eq!(result.state, ContentState::Ok);
        assert_eq!(result.text.expect("text"), sample);
    }

    #[test]
    fn binary_too_big_empty_and_unsupported_files_are_reported() {
        let dir = tempfile::tempdir().expect("tempdir");

        let binary = write(&dir, "data.bin", &[0x50, 0x4B, 0x00, 0x01, 0x02]);
        assert_eq!(
            extract(&binary, FileType::Other).state,
            ContentState::Skipped
        );
        let fake_txt = write(&dir, "fake.txt", &[0x41, 0x00, 0x42, 0x43]);
        assert_eq!(
            extract(&fake_txt, FileType::Documents).state,
            ContentState::Binary
        );

        let empty = write(&dir, "empty.txt", b"");
        assert_eq!(
            extract(&empty, FileType::Documents).state,
            ContentState::Skipped
        );
        let spaces = write(&dir, "spaces.txt", b"   \n\t ");
        assert_eq!(
            extract(&spaces, FileType::Documents).state,
            ContentState::Skipped
        );

        let big = write(&dir, "big.txt", b"0123456789");
        let result = extract_text(&big, FileType::Documents, 10, 5, 1024);
        assert_eq!(result.state, ContentState::TooBig);
        assert!(result.text.is_none());

        let image = write(&dir, "photo.jpg", b"not really a jpeg");
        assert_eq!(
            extract(&image, FileType::Photo).state,
            ContentState::Skipped
        );
    }

    #[test]
    fn text_is_truncated_on_a_char_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write(&dir, "long.txt", "абвгд".as_bytes()); // 2 bytes per letter
        let result = extract_text(&path, FileType::Documents, 10, 1024, 5);
        assert_eq!(result.state, ContentState::Ok);
        let text = result.text.expect("text");
        assert_eq!(text, "аб");
        assert!(text.len() <= 5);
    }

    fn build_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).expect("start file");
            writer.write_all(data).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }

    #[test]
    fn docx_text_tables_headers_and_entities_are_extracted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("report.docx");
        let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
<w:p><w:r><w:t>Отчёт за декабрь</w:t></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">Hello </w:t></w:r><w:r><w:t>World &amp; friends</w:t></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Ячейка 1</w:t></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:t>Ячейка 2</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
</w:body></w:document>"#;
        let header = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Верхний колонтитул</w:t></w:r></w:p></w:hdr>"#;
        build_zip(
            &path,
            &[
                ("[Content_Types].xml", b"<Types/>"),
                ("word/document.xml", document.as_bytes()),
                ("word/header1.xml", header.as_bytes()),
            ],
        );
        let result = extract(&path, FileType::Documents);
        assert_eq!(result.state, ContentState::Ok, "{result:?}");
        let text = result.text.expect("text");
        assert!(text.contains("Отчёт за декабрь"), "{text}");
        assert!(text.contains("Hello World & friends"), "{text}");
        assert!(text.contains("Ячейка 1"), "{text}");
        assert!(text.contains("Ячейка 2"), "{text}");
        assert!(text.contains("Верхний колонтитул"), "{text}");
    }

    #[test]
    fn xlsx_shared_inline_boolean_and_numeric_cells_are_extracted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("report.xlsx");
        let shared = r#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3" uniqueCount="3">
<si><t>Наименование</t></si>
<si><r><t>Сумма </t></r><r><t>руб.</t></r></si>
<si><t>Итог</t></si>
</sst>"#;
        let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>Товар</t></is></c><c r="B2"><v>42.5</v></c></row>
<row r="3"><c r="A3" t="s"><v>2</v></c><c r="B3" t="b"><v>1</v></c><c r="C3" t="str"><v>ok</v></c></row>
<row r="4"><c r="A4"/></row>
</sheetData></worksheet>"#;
        build_zip(
            &path,
            &[
                ("[Content_Types].xml", b"<Types/>"),
                ("xl/sharedStrings.xml", shared.as_bytes()),
                ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ],
        );
        let result = extract(&path, FileType::Tables);
        assert_eq!(result.state, ContentState::Ok, "{result:?}");
        let text = result.text.expect("text");
        assert!(text.contains("Наименование"), "{text}");
        assert!(text.contains("Сумма руб."), "{text}");
        assert!(text.contains("Товар"), "{text}");
        assert!(text.contains("42.5"), "{text}");
        assert!(text.contains("Итог"), "{text}");
        assert!(text.contains("TRUE"), "{text}");
        assert!(text.contains("ok"), "{text}");
    }

    #[test]
    fn pptx_slides_are_extracted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("slides.pptx");
        let slide = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Первый слайд</a:t></a:r></a:p><a:p><a:r><a:t>Second line</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        build_zip(
            &path,
            &[
                ("[Content_Types].xml", b"<Types/>"),
                ("ppt/slides/slide1.xml", slide.as_bytes()),
            ],
        );
        let result = extract(&path, FileType::Presentations);
        assert_eq!(result.state, ContentState::Ok, "{result:?}");
        let text = result.text.expect("text");
        assert!(text.contains("Первый слайд"), "{text}");
        assert!(text.contains("Second line"), "{text}");
    }

    #[test]
    fn broken_containers_return_error_state_without_panicking() {
        let dir = tempfile::tempdir().expect("tempdir");
        let docx = write(&dir, "broken.docx", b"this is not a zip file");
        let result = extract(&docx, FileType::Documents);
        assert_eq!(result.state, ContentState::Error);
        assert!(result.error.is_some());

        let zip_path = dir.path().join("empty.docx");
        build_zip(&zip_path, &[("other.txt", b"x")]);
        let result = extract(&zip_path, FileType::Documents);
        assert_eq!(result.state, ContentState::Error);
        assert!(result.error.unwrap().contains("word/document.xml"));

        let pdf = write(&dir, "broken.pdf", b"%PDF-1.4 not a real pdf");
        let result = extract(&pdf, FileType::Pdf);
        assert_eq!(result.state, ContentState::Error);
        assert!(result.error.is_some());
    }

    /// Builds a minimal single-page PDF with a standard Helvetica font.
    fn minimal_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 12 Tf 20 100 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }
        let xref_start = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn pdf_text_is_extracted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write(&dir, "sample.pdf", &minimal_pdf("Hello Sorter PDF"));
        let result = extract(&path, FileType::Pdf);
        assert_eq!(result.state, ContentState::Ok, "{result:?}");
        let text = result.text.expect("text");
        assert!(text.contains("Hello Sorter PDF"), "{text}");
    }

    #[test]
    fn actual_file_size_and_symlinks_are_checked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pdf = write(&dir, "big.pdf", &minimal_pdf("Hello Sorter PDF"));
        let actual = fs::metadata(&pdf).expect("metadata").len();
        assert!(actual > 64);
        // A stale size passed by the caller must not bypass the byte limit.
        let result = extract_text(&pdf, FileType::Pdf, 1, 64, 1024);
        assert_eq!(result.state, ContentState::TooBig, "{result:?}");

        #[cfg(unix)]
        {
            let real = write(&dir, "real.txt", b"secret outside content");
            let link = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&real, &link).expect("symlink");
            let result = extract(&link, FileType::Documents);
            assert_eq!(result.state, ContentState::Skipped, "{result:?}");
            assert!(result.text.is_none());
        }
    }

    #[test]
    fn utf16_lookalikes_with_control_bytes_are_binary() {
        let bytes = [0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00];
        assert!(decode_text(&bytes).is_none());

        // Genuine BOM-less UTF-16LE text still decodes.
        let sample = "Hello UTF-16 text without BOM";
        let encoded_le: Vec<u8> = sample
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        assert_eq!(decode_text(&encoded_le).as_deref(), Some(sample));
    }

    #[test]
    fn docx_requires_document_xml_even_with_header() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("header-only.docx");
        let header = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Header only</w:t></w:r></w:p></w:hdr>"#;
        build_zip(
            &path,
            &[
                ("[Content_Types].xml", b"<Types/>"),
                ("word/header1.xml", header),
            ],
        );
        let result = extract(&path, FileType::Documents);
        assert_eq!(result.state, ContentState::Error, "{result:?}");
        assert!(result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("word/document.xml")));
    }

    #[test]
    fn ooxml_parts_are_sorted_naturally() {
        let mut names = vec![
            "ppt/slides/slide10.xml".to_owned(),
            "ppt/slides/slide2.xml".to_owned(),
            "ppt/slides/slide1.xml".to_owned(),
            "word/header10.xml".to_owned(),
            "word/header2.xml".to_owned(),
            "word/document.xml".to_owned(),
        ];
        sort_part_names(&mut names);
        assert_eq!(
            names,
            vec![
                "ppt/slides/slide1.xml",
                "ppt/slides/slide2.xml",
                "ppt/slides/slide10.xml",
                "word/document.xml",
                "word/header2.xml",
                "word/header10.xml",
            ]
        );
    }
}
