//! Pure formatting helpers for optional OCR (Tesseract, T-014).

use sorter_core::search::ocr::OcrAvailability;

use crate::i18n::Strings;

/// True when Tesseract is available and can serve at least one requested
/// language from the folder's `ocr_languages` list.
pub fn ocr_tool_ready(availability: &OcrAvailability, requested: &str) -> bool {
    match availability {
        OcrAvailability::Available(tool) => !tool.usable_languages(requested).is_empty(),
        _ => false,
    }
}

/// Formats the availability/problem status shown in Settings and Search.
///
/// Returns `(text, tone)` where tone is `0` (ready), `2` (warning: Tesseract
/// unavailable, languages missing, or only part of the requested languages is
/// available). Callers append the time-limit hint only when OCR can run.
pub fn format_ocr_status(
    s: &Strings,
    availability: &OcrAvailability,
    requested: &str,
) -> (String, i32) {
    match availability {
        OcrAvailability::Available(tool) => {
            let usable = tool.usable_languages(requested);
            let missing = tool.missing_languages(requested);
            let version = tool.version();
            switch_languages(s, tool, version, &usable, &missing, requested)
        }
        OcrAvailability::NotFound => (s.text("ocr_status_not_found"), 2),
        OcrAvailability::VersionFailed(message) => (
            s.format("ocr_status_version_failed", &[("msg", message)]),
            2,
        ),
        OcrAvailability::LanguagesFailed(message) => (
            s.format("ocr_status_languages_failed", &[("msg", message)]),
            2,
        ),
    }
}

fn switch_languages(
    s: &Strings,
    tool: &sorter_core::search::ocr::OcrTool,
    version: &str,
    usable: &[String],
    missing: &[String],
    requested: &str,
) -> (String, i32) {
    let available_list = if tool.languages().is_empty() {
        "—".to_owned()
    } else {
        tool.languages().join(", ")
    };
    if usable.is_empty() {
        return (
            s.format(
                "ocr_status_no_languages",
                &[
                    ("version", version),
                    ("requested", requested.trim()),
                    ("available", &available_list),
                ],
            ),
            2,
        );
    }
    if !missing.is_empty() {
        return (
            s.format(
                "ocr_status_missing_languages",
                &[
                    ("version", version),
                    ("missing", &missing.join(", ")),
                    ("usable", &usable.join(", ")),
                ],
            ),
            2,
        );
    }
    (
        s.format(
            "ocr_status_ready",
            &[("version", version), ("languages", &usable.join(", "))],
        ),
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;
    use sorter_core::search::ocr::OcrTool;

    fn tool(languages: &[&str]) -> OcrAvailability {
        OcrAvailability::Available(OcrTool::new(
            "tesseract",
            "tesseract v5.4.0",
            languages.iter().map(|lang| (*lang).to_owned()).collect(),
        ))
    }

    #[test]
    fn ready_tool_reports_version_and_languages() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        let availability = tool(&["eng", "osd", "rus"]);
        assert!(ocr_tool_ready(&availability, "rus+eng"));
        let (text, tone) = format_ocr_status(&ru, &availability, "rus+eng");
        assert_eq!(tone, 0);
        assert!(text.contains("tesseract v5.4.0"), "{text}");
        assert!(text.contains("rus, eng"), "{text}");
        let (text, tone) = format_ocr_status(&en, &availability, "rus+eng");
        assert_eq!(tone, 0);
        assert!(text.contains("languages rus, eng"), "{text}");
    }

    #[test]
    fn partial_and_missing_languages_are_warnings() {
        let en = Strings::load(Language::En);
        let availability = tool(&["eng", "osd"]);
        assert!(ocr_tool_ready(&availability, "rus+eng"));
        let (text, tone) = format_ocr_status(&en, &availability, "rus+eng");
        assert_eq!(tone, 2);
        assert!(text.contains("missing languages rus"), "{text}");
        assert!(text.contains("using eng"), "{text}");

        let availability = tool(&["osd", "fra"]);
        assert!(!ocr_tool_ready(&availability, "rus+eng"));
        let (text, tone) = format_ocr_status(&en, &availability, "rus+eng");
        assert_eq!(tone, 2);
        assert!(text.contains("none of the requested languages"), "{text}");
        assert!(text.contains("osd, fra"), "{text}");
    }

    #[test]
    fn unavailable_tools_are_reported_with_reason() {
        let ru = Strings::load(Language::Ru);
        let en = Strings::load(Language::En);
        let missing = OcrAvailability::NotFound;
        assert!(!ocr_tool_ready(&missing, "rus+eng"));
        let (text, tone) = format_ocr_status(&ru, &missing, "rus+eng");
        assert_eq!(tone, 2);
        assert!(text.contains("Tesseract не найден"), "{text}");

        let failed = OcrAvailability::VersionFailed("timeout".to_owned());
        let (text, tone) = format_ocr_status(&en, &failed, "rus+eng");
        assert_eq!(tone, 2);
        assert!(text.contains("timeout"), "{text}");

        let langs = OcrAvailability::LanguagesFailed("exit code 1".to_owned());
        let (text, tone) = format_ocr_status(&ru, &langs, "rus+eng");
        assert_eq!(tone, 2);
        assert!(text.contains("exit code 1"), "{text}");
    }
}
