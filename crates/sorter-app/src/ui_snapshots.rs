//! Headless UI snapshot tests (T-018).
//!
//! Uses Slint's official testing backend with the software renderer, so no
//! display server or GPU is required. Rendered PNGs are written to
//! `target/test-tmp/ui-snapshots/`; reference images live in
//! `docs/assets/snapshots/`.
//!
//! Font rasterization differs between Windows and Linux (Segoe UI vs DejaVu /
//! system fallback), so pixel-exact baseline comparison is performed on
//! Windows only. On other platforms the snapshots are still rendered and
//! checked for dimensions, non-blank output and light/dark contrast; this is
//! documented in `docs/DEVELOPMENT.md`.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Once;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::i18n::{apply_language, Language, Strings};
use crate::{
    AppPalette, AppWindow, BatchFolderRow, DuplicateRow, JournalItemRow, JournalRow, OverviewChip,
    OverviewDayRow, OverviewTreeRow, PlanRow, SearchRow,
};

const SNAPSHOT_WIDTH: u32 = 1200;
const SNAPSHOT_HEIGHT: u32 = 760;

static INIT: Once = Once::new();

fn init_backend() {
    INIT.call_once(|| {
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions {
                mock_time: true,
                threading: false,
                renderer_name: Some("software".into()),
            },
        )))
        .expect("initialize Slint testing backend");
    });
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn strings(items: &[&str]) -> ModelRc<SharedString> {
    model(items.iter().map(|item| SharedString::from(*item)).collect())
}

fn baseline_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("docs/assets/snapshots")
}

fn output_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/ui-snapshots")
}

fn set_palette(app: &AppWindow, dark: bool) {
    app.global::<AppPalette>().set_dark(dark);
}

fn build_sort_scene(app: &AppWindow, s: &Strings) {
    app.set_active_tab(0);
    app.set_folder_items(strings(&["D:/Downloads", "D:/Documents"]));
    app.set_selected_folder_text("D:/Downloads".into());
    app.set_has_selection(true);
    app.set_folder_status(s.text("sort_status_ready").into());
    app.set_folder_status_kind(1);
    app.set_analyze_label(s.text("sort_reanalyze").into());
    app.set_execute_label("Выполнить (3)".into());
    app.set_can_analyze(true);
    app.set_can_execute(true);
    app.set_plan_rows(model(vec![
        PlanRow {
            folder: "".into(),
            source: "Отчёт за квартал.pdf".into(),
            target: "2026/12/21/PDF/Отчёт за квартал.pdf".into(),
            kind: "PDF".into(),
            date: "21.12.2026".into(),
            size: "1,2 МБ".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "".into(),
            source: "photo_2026.jpg".into(),
            target: "2026/12/21/Фото/photo_2026.jpg".into(),
            kind: "Фото".into(),
            date: "21.12.2026".into(),
            size: "2,4 МБ".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "".into(),
            source: "Проект".into(),
            target: "2026/12/21/Папки/Проект".into(),
            kind: "Папки".into(),
            date: "21.12.2026".into(),
            size: "14,1 МБ".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "".into(),
            source: "~$report.docx".into(),
            target: "2026/12/21/Документы/~$report.docx".into(),
            kind: "Документы".into(),
            date: "21.12.2026".into(),
            size: "162 Б".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "".into(),
            source: "desktop.ini".into(),
            target: "—".into(),
            kind: "—".into(),
            date: "—".into(),
            size: "—".into(),
            status: format!("{}: системный", s.get("plan_skip")).into(),
            tone: 1,
        },
    ]));
    app.set_summary_to_move_text(format!("{}: 4", s.get("sort_summary_to_move")).into());
    app.set_summary_skipped_text(format!("{}: 1", s.get("sort_summary_skipped")).into());
    app.set_summary_conflicts_text(format!("{}: 0", s.get("sort_summary_conflicts")).into());
    app.set_summary_pending_text(format!("{}: 0", s.get("sort_summary_pending")).into());
    app.set_summary_bytes_text(format!("{}: 17,7 МБ", s.get("sort_summary_bytes")).into());
    app.set_plan_note("".into());
}

fn build_batch_sort_scene(app: &AppWindow, s: &Strings) {
    app.set_active_tab(0);
    app.set_folder_items(strings(&["D:/Downloads", "D:/Documents", "D:/Archive"]));
    app.set_selected_folder_text("D:/Downloads".into());
    app.set_has_selection(true);
    app.set_batch_mode(true);
    app.set_batch_folder_rows(model(vec![
        BatchFolderRow {
            path: "D:/Downloads".into(),
            selected: true,
            note: "Переместить: 2".into(),
            tone: 0,
        },
        BatchFolderRow {
            path: "D:/Documents".into(),
            selected: true,
            note: "Переместить: 1 · Конфликты: 1".into(),
            tone: 2,
        },
        BatchFolderRow {
            path: "D:/Archive".into(),
            selected: false,
            note: "".into(),
            tone: 0,
        },
    ]));
    app.set_batch_selected_text(
        s.format("sort_batch_selected", &[("selected", "2"), ("total", "3")])
            .into(),
    );
    app.set_folder_status(
        s.format(
            "sort_batch_status_plan",
            &[("ready", "2"), ("total", "2"), ("failed", "0")],
        )
        .into(),
    );
    app.set_folder_status_kind(1);
    app.set_analyze_label(s.text("sort_reanalyze").into());
    app.set_execute_label("Выполнить (3)".into());
    app.set_can_analyze(true);
    app.set_can_execute(true);
    app.set_plan_rows(model(vec![
        PlanRow {
            folder: "Downloads".into(),
            source: "Отчёт за квартал.pdf".into(),
            target: "2026/12/21/PDF/Отчёт за квартал.pdf".into(),
            kind: "PDF".into(),
            date: "21.12.2026".into(),
            size: "1,2 МБ".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "Downloads".into(),
            source: "photo_2026.jpg".into(),
            target: "2026/12/21/Фото/photo_2026.jpg".into(),
            kind: "Фото".into(),
            date: "21.12.2026".into(),
            size: "2,4 МБ".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "Documents".into(),
            source: "notes.txt".into(),
            target: "2026/12/20/Документы/notes.txt".into(),
            kind: "Документы".into(),
            date: "20.12.2026".into(),
            size: "4,2 КБ".into(),
            status: s.text("plan_move").into(),
            tone: 0,
        },
        PlanRow {
            folder: "Documents".into(),
            source: "desktop.ini".into(),
            target: "—".into(),
            kind: "—".into(),
            date: "—".into(),
            size: "—".into(),
            status: format!("{}: системный", s.get("plan_skip")).into(),
            tone: 1,
        },
    ]));
    app.set_summary_to_move_text(format!("{}: 3", s.get("sort_summary_to_move")).into());
    app.set_summary_skipped_text(format!("{}: 1", s.get("sort_summary_skipped")).into());
    app.set_summary_conflicts_text(format!("{}: 1", s.get("sort_summary_conflicts")).into());
    app.set_summary_pending_text(format!("{}: 0", s.get("sort_summary_pending")).into());
    app.set_summary_bytes_text(format!("{}: 18,2 МБ", s.get("sort_summary_bytes")).into());
    app.set_plan_note("".into());
}

fn build_overview_scene(app: &AppWindow, s: &Strings) {
    app.set_active_tab(1);
    app.set_folder_items(strings(&["D:/Downloads", "D:/Documents"]));
    app.set_selected_folder_text("D:/Downloads".into());
    app.set_has_selection(true);
    app.set_overview_has_folders(true);
    app.set_overview_can_refresh(true);
    app.set_overview_status_text("D:/Downloads".into());
    app.set_overview_stats_text("2026 · 1 284 файла · 3,4 ГБ".into());
    app.set_overview_has_tree(true);
    app.set_overview_tree_rows(model(vec![
        OverviewTreeRow {
            label: "2026".into(),
            count: "(1 284)".into(),
            size: "3,4 ГБ".into(),
            depth: 0,
            expanded: true,
            selected: false,
            kind: 0,
        },
        OverviewTreeRow {
            label: "12".into(),
            count: "(312)".into(),
            size: "820 МБ".into(),
            depth: 1,
            expanded: true,
            selected: false,
            kind: 1,
        },
        OverviewTreeRow {
            label: "21".into(),
            count: "(14)".into(),
            size: "52 МБ".into(),
            depth: 2,
            expanded: false,
            selected: true,
            kind: 2,
        },
        OverviewTreeRow {
            label: "20".into(),
            count: "(9)".into(),
            size: "31 МБ".into(),
            depth: 2,
            expanded: false,
            selected: false,
            kind: 2,
        },
        OverviewTreeRow {
            label: "11".into(),
            count: "(289)".into(),
            size: "740 МБ".into(),
            depth: 1,
            expanded: false,
            selected: false,
            kind: 1,
        },
        OverviewTreeRow {
            label: "2025".into(),
            count: "(2 115)".into(),
            size: "5,8 ГБ".into(),
            depth: 0,
            expanded: false,
            selected: false,
            kind: 0,
        },
    ]));
    app.set_overview_crumbs(strings(&["2026", "12", "21"]));
    app.set_overview_has_day(true);
    app.set_overview_day_totals_text(
        s.format("overview_day_totals", &[("items", "14"), ("size", "52 МБ")])
            .into(),
    );
    app.set_overview_type_chips(model(vec![
        OverviewChip {
            label: "Все (14)".into(),
            width: 84,
        },
        OverviewChip {
            label: "Фото (8)".into(),
            width: 84,
        },
        OverviewChip {
            label: "Документы (4)".into(),
            width: 128,
        },
        OverviewChip {
            label: "Папки (2)".into(),
            width: 88,
        },
    ]));
    app.set_overview_chips_width(430.0);
    app.set_overview_type_filter(0);
    app.set_overview_day_rows(model(vec![
        OverviewDayRow {
            name: "Отчёт за квартал.pdf".into(),
            kind: "PDF".into(),
            size: "1,2 МБ".into(),
            modified: "21.12.2026 10:42".into(),
            tone: 0,
        },
        OverviewDayRow {
            name: "photo_2026.jpg".into(),
            kind: "Фото".into(),
            size: "2,4 МБ".into(),
            modified: "21.12.2026 10:35".into(),
            tone: 0,
        },
        OverviewDayRow {
            name: "Проект".into(),
            kind: "Папки".into(),
            size: "14,1 МБ".into(),
            modified: "21.12.2026 09:58".into(),
            tone: 1,
        },
        OverviewDayRow {
            name: "Заметки.txt".into(),
            kind: "Документы".into(),
            size: "4 КБ".into(),
            modified: "21.12.2026 09:12".into(),
            tone: 0,
        },
    ]));
    app.set_overview_selected_index(0);
    app.set_overview_has_selected(true);
}

fn build_search_scene(app: &AppWindow) {
    app.set_active_tab(2);
    app.set_folder_items(strings(&["D:/Downloads", "D:/Documents"]));
    app.set_selected_folder_text("D:/Downloads".into());
    app.set_has_selection(true);
    app.set_search_has_folders(true);
    app.set_search_input_enabled(true);
    app.set_search_can_index(true);
    app.set_search_can_run(true);
    app.set_search_can_clear(true);
    app.set_search_index_status("Индекс: 1 284 файла · с текстом 1 042 · обновлён 10:42".into());
    app.set_search_query_text("отчёт".into());
    app.set_search_mode_index(2);
    app.set_search_match_index(0);
    app.set_search_extensions_text("pdf, docx".into());
    app.set_search_type_items(strings(&["Все типы"]));
    app.set_search_type_text("Все типы".into());
    app.set_search_results_title("Результаты (2)".into());
    app.set_search_ocr_ready(true);
    app.set_search_include_ocr(true);
    app.set_search_ocr_hint("OCR: Tesseract 5.4.0 · rus, eng".into());
    app.set_search_ocr_hint_kind(0);
    app.set_search_rows(model(vec![
        SearchRow {
            name0: "Отчёт".into(),
            name1: " за квартал".into(),
            name2: ".pdf".into(),
            name3: "".into(),
            name4: "".into(),
            path: "…/2026/12/21/PDF/Отчёт за квартал.pdf".into(),
            kind: "PDF".into(),
            size: "1,2 МБ".into(),
            snippet0: "…итоги квартала и ".into(),
            snippet1: "отчёт".into(),
            snippet2: " по продажам за 2026 год…".into(),
            snippet3: "".into(),
            snippet4: "".into(),
        },
        SearchRow {
            name0: "quarterly_".into(),
            name1: "report".into(),
            name2: ".docx".into(),
            name3: "".into(),
            name4: "".into(),
            path: "…/2026/12/21/Документы/quarterly_report.docx".into(),
            kind: "Документы".into(),
            size: "84 КБ".into(),
            snippet0: "…подготовить ".into(),
            snippet1: "отчёт".into(),
            snippet2: " до пятницы и отправить…".into(),
            snippet3: "".into(),
            snippet4: "".into(),
        },
    ]));
    app.set_search_selected_index(0);
    app.set_search_has_selected(true);
    app.set_search_note_text("Показано: 2 / 2".into());
    app.set_search_empty_text("".into());
}

fn build_settings_scene(app: &AppWindow, s: &Strings, theme_index: i32) {
    app.set_active_tab(3);
    app.set_folder_items(strings(&["D:/Downloads", "D:/Documents"]));
    app.set_selected_folder_text("D:/Downloads".into());
    app.set_has_selection(true);
    app.set_settings_general(true);
    app.set_settings_folder_count(2);
    app.set_settings_folder_index(0);
    app.set_settings_language_index(0);
    app.set_settings_theme_index(theme_index);
    app.set_settings_log_level_index(2);
    app.set_settings_data_dir_text("C:\\Users\\demo\\AppData\\Roaming\\Sorter".into());
    app.set_settings_log_hint_text(
        s.format(
            "settings_log_hint",
            &[(
                "path",
                "C:\\Users\\demo\\AppData\\Roaming\\Sorter\\logs\\sorter.log",
            )],
        )
        .into(),
    );
    app.set_settings_about_text(
        s.format(
            "settings_about_text",
            &[("version", sorter_core::CORE_VERSION)],
        )
        .into(),
    );
}

fn build_journal_scene(app: &AppWindow, s: &Strings) {
    app.set_active_tab(4);
    app.set_folder_items(strings(&["D:/Downloads", "D:/Documents"]));
    app.set_selected_folder_text("D:/Downloads".into());
    app.set_has_selection(true);
    app.set_journal_filter_items(strings(&["Все папки", "D:/Downloads", "D:/Documents"]));
    app.set_journal_filter_index(0);
    app.set_journal_filter_text("Все папки".into());
    let counts = s.format(
        "journal_counts_sort",
        &[("moved", "4"), ("skipped", "1"), ("failed", "0")],
    );
    app.set_journal_rows(model(vec![
        JournalRow {
            when: "21.12 10:42".into(),
            folder: "D:/Downloads".into(),
            status: s.text("journal_status_completed").into(),
            counts: counts.clone().into(),
            tone: 0,
        },
        JournalRow {
            when: "20.12 18:05".into(),
            folder: "D:/Documents".into(),
            status: s.text("journal_status_partial").into(),
            counts: "перемещено 3 · пропущено 0 · ошибок 1".into(),
            tone: 1,
        },
    ]));
    app.set_journal_selected_index(0);
    app.set_journal_has_detail(true);
    app.set_journal_detail_title("21.12.2026 10:42".into());
    app.set_journal_detail_folder(
        s.format("journal_folder_line", &[("path", "D:/Downloads")])
            .into(),
    );
    app.set_journal_detail_status(s.text("journal_status_completed").into());
    app.set_journal_detail_tone(0);
    app.set_journal_detail_counts(counts.into());
    app.set_journal_can_undo(true);
    app.set_journal_item_rows(model(vec![
        JournalItemRow {
            source: "Отчёт за квартал.pdf".into(),
            target: "2026/12/21/PDF/Отчёт за квартал.pdf".into(),
            status: "перемещён".into(),
            reason: "".into(),
            tone: 0,
        },
        JournalItemRow {
            source: "photo_2026.jpg".into(),
            target: "2026/12/21/Фото/photo_2026.jpg".into(),
            status: "перемещён".into(),
            reason: "".into(),
            tone: 0,
        },
        JournalItemRow {
            source: "desktop.ini".into(),
            target: "—".into(),
            status: "пропущен".into(),
            reason: "системный".into(),
            tone: 1,
        },
    ]));
    app.set_journal_items_note("".into());
}

fn new_app(language: Language, dark: bool) -> AppWindow {
    let app = AppWindow::new().expect("create AppWindow");
    apply_language(&app, language);
    set_palette(&app, dark);
    app
}

fn make_scene(name: &str) -> AppWindow {
    let s = Strings::load(Language::Ru);
    match name {
        "sort_light" => {
            let app = new_app(Language::Ru, false);
            build_sort_scene(&app, &s);
            app
        }
        "sort_dark" => {
            let app = new_app(Language::Ru, true);
            build_sort_scene(&app, &s);
            app
        }
        "sort_batch_light" => {
            let app = new_app(Language::Ru, false);
            build_batch_sort_scene(&app, &s);
            app
        }
        "overview_light" => {
            let app = new_app(Language::Ru, false);
            build_overview_scene(&app, &s);
            app
        }
        "search_light" => {
            let app = new_app(Language::Ru, false);
            build_search_scene(&app);
            app
        }
        "settings_light" => {
            let app = new_app(Language::Ru, false);
            build_settings_scene(&app, &s, 1);
            app
        }
        "settings_dark" => {
            let app = new_app(Language::Ru, true);
            build_settings_scene(&app, &s, 2);
            app
        }
        "journal_light" => {
            let app = new_app(Language::Ru, false);
            build_journal_scene(&app, &s);
            app
        }
        "duplicates_light" => {
            let app = new_app(Language::Ru, false);
            app.set_active_tab(2);
            app.set_folder_items(strings(&["D:/Downloads"]));
            app.set_selected_folder_text("D:/Downloads".into());
            app.set_has_selection(true);
            app.set_search_has_folders(true);
            app.set_search_input_enabled(true);
            app.set_search_mode_duplicates(true);
            app.set_duplicates_can_scan(true);
            app.set_duplicates_scan_label("Повторить поиск".into());
            app.set_duplicates_can_export(true);
            app.set_duplicates_title_text("Группы дубликатов (1)".into());
            app.set_duplicates_summary_text(
                "Файлов-дубликатов: 2 · можно освободить: 2,4 МБ".into(),
            );
            app.set_duplicates_rows(model(vec![
                DuplicateRow {
                    name: "Группа 1 · 1,2 МБ · файлов: 3".into(),
                    path: "SHA-256: 3f7a…9c21".into(),
                    size: "1,2 МБ".into(),
                    header: true,
                },
                DuplicateRow {
                    name: "Отчёт за квартал.pdf".into(),
                    path: "D:/Downloads/2026/12/21/PDF/Отчёт за квартал.pdf".into(),
                    size: "1,2 МБ".into(),
                    header: false,
                },
                DuplicateRow {
                    name: "Отчёт (копия).pdf".into(),
                    path: "D:/Downloads/2025/11/03/PDF/Отчёт (копия).pdf".into(),
                    size: "1,2 МБ".into(),
                    header: false,
                },
            ]));
            app.set_duplicates_selected_index(1);
            app.set_duplicates_has_selected(true);
            app
        }
        other => panic!("unknown snapshot scene: {other}"),
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let file = File::create(path).map_err(|err| err.to_string())?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
    writer
        .write_image_data(rgba)
        .map_err(|err| err.to_string())?;
    Ok(())
}

fn read_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let file = File::open(path).map_err(|err| err.to_string())?;
    let decoder = png::Decoder::new(BufReader::new(file));
    let mut reader = decoder.read_info().map_err(|err| err.to_string())?;
    let buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG buffer size is unavailable".to_owned())?;
    let mut buffer = vec![0u8; buffer_size];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|err| err.to_string())?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "reference snapshot must be 8-bit RGBA, got {:?}/{:?}",
            info.color_type, info.bit_depth
        ));
    }
    buffer.truncate(info.buffer_size());
    Ok((info.width, info.height, buffer))
}

fn rgb(bytes: &[u8]) -> Vec<[u8; 3]> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect()
}

fn differing_ratio(reference: &[u8], rendered: &[u8]) -> f64 {
    let a = rgb(reference);
    let b = rgb(rendered);
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    let mut differing = 0usize;
    for (left, right) in a.iter().zip(b.iter()) {
        let delta = left
            .iter()
            .zip(right.iter())
            .map(|(x, y)| (*x as i32 - *y as i32).abs())
            .max()
            .unwrap_or(0);
        if delta > 12 {
            differing += 1;
        }
    }
    differing as f64 / a.len() as f64
}

fn average_luma(bytes: &[u8]) -> f64 {
    let pixels = rgb(bytes);
    if pixels.is_empty() {
        return 0.0;
    }
    let total: u64 = pixels
        .iter()
        .map(|[r, g, b]| 2126 * *r as u64 + 7152 * *g as u64 + 722 * *b as u64)
        .sum();
    total as f64 / (pixels.len() as f64 * 10_000.0)
}

fn unique_colors(bytes: &[u8]) -> usize {
    let mut colors = std::collections::BTreeSet::new();
    for pixel in rgb(bytes) {
        colors.insert(pixel);
    }
    colors.len()
}

#[test]
fn ui_snapshots_render_and_match_baselines() {
    init_backend();
    let update = std::env::var_os("UPDATE_UI_SNAPSHOTS").is_some();
    let out_dir = output_dir();
    let baseline_dir = baseline_dir();
    let names = [
        "sort_light",
        "sort_dark",
        "sort_batch_light",
        "overview_light",
        "search_light",
        "settings_light",
        "settings_dark",
        "journal_light",
        "duplicates_light",
    ];

    let mut rendered: Vec<(String, Vec<u8>)> = Vec::new();
    for name in names {
        let app = make_scene(name);
        app.show().expect("show snapshot window");
        let snapshot = app.window().take_snapshot().expect("take snapshot");
        assert_eq!(
            (snapshot.width(), snapshot.height()),
            (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT),
            "unexpected snapshot size for {name}"
        );
        let bytes = snapshot.as_bytes().to_vec();
        assert!(
            unique_colors(&bytes) >= 16,
            "snapshot {name} looks blank (only {} colours)",
            unique_colors(&bytes)
        );
        let out_path = out_dir.join(format!("{name}.png"));
        write_png(&out_path, snapshot.width(), snapshot.height(), &bytes)
            .expect("write rendered snapshot");
        let baseline_path = baseline_dir.join(format!("{name}.png"));
        if update {
            write_png(&baseline_path, snapshot.width(), snapshot.height(), &bytes)
                .expect("write baseline snapshot");
        } else if cfg!(windows) {
            let (w, h, reference) = read_png(&baseline_path)
                .unwrap_or_else(|err| panic!("read baseline {baseline_path:?}: {err}"));
            assert_eq!((w, h), (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT));
            let ratio = differing_ratio(&reference, &bytes);
            assert!(
                ratio <= 0.005,
                "snapshot {name} differs from baseline: {:.3}% pixels changed",
                ratio * 100.0
            );
        } else {
            let baseline_path = baseline_dir.join(format!("{name}.png"));
            if let Ok((w, h, _)) = read_png(&baseline_path) {
                assert_eq!((w, h), (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT));
            }
        }
        rendered.push((name.to_owned(), bytes));
    }

    if !update {
        let find = |name: &str| {
            rendered
                .iter()
                .find(|(candidate, _)| candidate == name)
                .map(|(_, bytes)| bytes.as_slice())
                .expect("scene rendered")
        };
        let light = average_luma(find("sort_light"));
        let dark = average_luma(find("sort_dark"));
        assert!(
            dark < light * 0.55,
            "dark theme should be clearly darker: light={light:.1}, dark={dark:.1}"
        );
        let settings_light = average_luma(find("settings_light"));
        let settings_dark = average_luma(find("settings_dark"));
        assert!(
            settings_dark < settings_light * 0.55,
            "dark settings should be clearly darker: light={settings_light:.1}, dark={settings_dark:.1}"
        );
    }
}
