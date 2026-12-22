//! Synthetic benchmark for the search index (T-011): ~10 000 files.
//!
//! Run with:
//! `cargo run --release -p sorter-core --example search_bench`
//!
//! Files are created in `target/test-tmp/search-bench` and removed at the end.
//! Nothing outside the temporary directory is touched.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use sorter_core::paths::DataPaths;
use sorter_core::search::index::{IndexOptions, SearchIndex};
use sorter_core::search::query::{MatchMode, SearchMode, SearchQuery};

const TOTAL_FILES: usize = 10_000;

fn main() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/search-bench");
    let root = base.join("Downloads");
    let data = DataPaths::at(base.join("data"));
    if base.exists() {
        fs::remove_dir_all(&base).expect("clean bench dir");
    }
    fs::create_dir_all(&root).expect("create bench root");

    let generated = Instant::now();
    generate_files(&root);
    let generated_ms = generated.elapsed().as_millis();
    let (files, bytes) = dir_stats(&root);
    println!("files: {files} (target {TOTAL_FILES}), disk size: {bytes} bytes, generated in {generated_ms} ms");

    let mut index = SearchIndex::open(&data, &root).expect("open index");
    let cancel = AtomicBool::new(false);

    let first = Instant::now();
    let report = index
        .reindex(&IndexOptions::default(), &cancel, |_| {})
        .expect("first reindex");
    let first_ms = first.elapsed().as_millis();
    println!(
        "first index: {first_ms} ms | total {} | updated {} | extracted {} | errors {} | unchanged {}",
        report.total_files, report.added_or_updated, report.extracted, report.errors, report.unchanged
    );

    let second = Instant::now();
    let report = index
        .reindex(&IndexOptions::default(), &cancel, |_| {})
        .expect("incremental reindex");
    let second_ms = second.elapsed().as_millis();
    println!(
        "incremental index (nothing changed): {second_ms} ms | unchanged {} | extracted {}",
        report.unchanged, report.extracted
    );

    let stats = index.stats().expect("stats");
    println!(
        "index stats: files {} | with content {} | sqlite+wal {} bytes",
        stats.files,
        stats.with_content,
        index_disk_size(index.index_path())
    );

    bench_search(
        &index,
        "name (file-0123.txt)",
        SearchQuery {
            text: "file-00123".to_owned(),
            mode: SearchMode::Name,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "name regex (^file-0012[0-9])",
        SearchQuery {
            text: r"^file-0012[0-9]\.txt$".to_owned(),
            mode: SearchMode::Name,
            regex: true,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "content FTS (needle)",
        SearchQuery {
            text: "needle".to_owned(),
            mode: SearchMode::Content,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "content FTS AND (needle report)",
        SearchQuery {
            text: "needle report".to_owned(),
            mode: SearchMode::Content,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "content FTS OR (needle редкоеслово)",
        SearchQuery {
            text: "needle редкоеслово".to_owned(),
            mode: SearchMode::Content,
            match_mode: MatchMode::Any,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "both FTS (needle)",
        SearchQuery {
            text: "needle".to_owned(),
            mode: SearchMode::Both,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "content regex on-the-fly (needle\\s+token)",
        SearchQuery {
            text: r"needle\s+token".to_owned(),
            mode: SearchMode::Content,
            regex: true,
            ..SearchQuery::default()
        },
    );
    bench_search(
        &index,
        "content case-sensitive on-the-fly (needle)",
        SearchQuery {
            text: "needle".to_owned(),
            mode: SearchMode::Content,
            case_sensitive: true,
            ..SearchQuery::default()
        },
    );

    drop(index);
    println!(
        "index size after close: {} bytes",
        index_disk_size(&data.indexes_dir())
    );
    let _ = fs::remove_dir_all(&base);
    println!("bench temp dir removed: {}", !base.exists());
}

fn bench_search(index: &SearchIndex, label: &str, query: SearchQuery) {
    let started = Instant::now();
    let mut progress_calls = 0usize;
    let results = index
        .search(&query, &AtomicBool::new(false), &mut |_| {
            progress_calls += 1;
        })
        .expect("search");
    println!(
        "{label}: {} ms | total matches {} | returned {} | truncated {} | progress calls {}",
        started.elapsed().as_millis(),
        results.total_matches,
        results.hits.len(),
        results.truncated,
        progress_calls
    );
}

fn generate_files(root: &Path) {
    let words = [
        "alpha",
        "beta",
        "gamma",
        "delta",
        "report",
        "invoice",
        "project",
        "notes",
        "скачать",
        "документ",
        "отчёт",
        "письмо",
        "архив",
        "фотография",
        "таблица",
        "список",
        "важно",
        "срочно",
        "клиент",
        "договор",
        "счёт",
        "план",
        "встреча",
        "итоги",
    ];
    let mut written = 0usize;
    // 7000 text documents spread over dates; every 50th has "needle token".
    for i in 0..7000 {
        let day = 1 + (i % 28);
        let month = 1 + ((i / 28) % 12);
        let year = 2022 + (i / 336) % 4;
        let rel = format!("{year}/{month:02}/{day:02}/Документы/file-{i:05}.txt");
        let mut text = String::new();
        for line in 0..10 {
            text.push_str(&format!(
                "{} {} {} {} ",
                words[(i + line) % words.len()],
                words[(i * 3 + line * 7) % words.len()],
                words[(i * 7 + line * 11) % words.len()],
                words[(i + line * 5) % words.len()]
            ));
        }
        if i % 50 == 0 {
            text.push_str(" needle token ");
        }
        if i % 500 == 1 {
            text.push_str(" редкоеслово ");
        }
        write_file(&root.join(&rel), text.as_bytes());
        written += 1;
    }
    // 1500 code / markdown / csv / json files.
    for i in 0..1500 {
        let (folder, name, body) = match i % 4 {
            0 => (
                "Код",
                format!("module-{i:04}.rs"),
                format!("fn function_{i}() {{ println!(\"search benchmark {i}\"); }}"),
            ),
            1 => (
                "Документы",
                format!("readme-{i:04}.md"),
                format!("# Notes {i}\n\nMarkdown text about project {i} and report.\n"),
            ),
            2 => (
                "Таблицы",
                format!("table-{i:04}.csv"),
                format!("id,name,value\n{i},item {i},42\n"),
            ),
            _ => (
                "Код",
                format!("data-{i:04}.json"),
                format!("{{\"id\": {i}, \"name\": \"item {i}\", \"tags\": [\"alpha\", \"beta\"]}}"),
            ),
        };
        let rel = format!("2024/{:02}/15/{folder}/{name}", 1 + (i % 12));
        write_file(&root.join(rel), body.as_bytes());
        written += 1;
    }
    // 800 binary files (not text -> skipped).
    for i in 0..800 {
        let rel = format!("2023/05/10/Программы/tool-{i:04}.bin");
        let mut bytes = vec![0u8; 512];
        for (j, byte) in bytes.iter_mut().enumerate() {
            *byte = ((i + j * 31) % 256) as u8;
        }
        bytes[0] = 0;
        write_file(&root.join(rel), &bytes);
        written += 1;
    }
    // 200 fake images (binary, skipped).
    for i in 0..200 {
        let rel = format!("2023/06/20/Фото/image-{i:04}.jpg");
        write_file(
            &root.join(rel),
            &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, 0x4A, 0x46],
        );
        written += 1;
    }
    // 200 minimal DOCX and 100 minimal XLSX archives.
    let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Benchmark document content with report and needle token 42</w:t></w:r></w:p></w:body></w:document>"#;
    for i in 0..200 {
        let rel = format!("2024/03/05/Документы/doc-{i:04}.docx");
        write_zip(
            &root.join(rel),
            &[("word/document.xml", doc_xml.as_bytes())],
        );
        written += 1;
    }
    let shared = r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Benchmark report value</t></si><si><t>needle token 42</t></si></sst>"#;
    let sheet = r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1"><v>12345</v></c></row></sheetData></worksheet>"#;
    for i in 0..100 {
        let rel = format!("2024/03/06/Таблицы/sheet-{i:04}.xlsx");
        write_zip(
            &root.join(rel),
            &[
                ("xl/sharedStrings.xml", shared.as_bytes()),
                ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ],
        );
        written += 1;
    }
    // 100 minimal PDFs.
    for i in 0..100 {
        let rel = format!("2024/04/01/PDF/manual-{i:04}.pdf");
        write_file(
            &root.join(rel),
            &minimal_pdf(&format!("Benchmark PDF report {i} needle")),
        );
        written += 1;
    }
    // 100 empty files (skipped as empty).
    for i in 0..100 {
        let rel = format!("2025/01/01/Прочее/empty-{i:04}.dat");
        write_file(&root.join(rel), b"");
        written += 1;
    }
    debug_assert_eq!(written, TOTAL_FILES);
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, bytes).expect("write bench file");
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    let file = File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        writer.start_file(*name, options).expect("start zip entry");
        writer.write_all(data).expect("write zip entry");
    }
    writer.finish().expect("finish zip");
}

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

fn dir_stats(root: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (files, bytes)
}

fn index_disk_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if path.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    } else {
        for suffix in ["", "-wal", "-shm"] {
            let file = if suffix.is_empty() {
                path.to_path_buf()
            } else {
                PathBuf::from(format!("{}{suffix}", path.display()))
            };
            if let Ok(meta) = fs::metadata(&file) {
                total += meta.len();
            }
        }
    }
    total
}
