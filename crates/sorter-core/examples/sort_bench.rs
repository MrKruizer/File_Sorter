//! Synthetic benchmark for planning a sort of 10 000 files (T-018).
//!
//! Run with:
//! `cargo run --release -p sorter-core --example sort_bench`
//!
//! The tree contains 9 000 direct files plus 50 folders with 1 000 nested
//! files (9 050 direct children, 10 000 files total), covering scanning,
//! classification, date resolution, conflict detection and PATH checks
//! (`build_plan`). Execution is not included here: every moved item is
//! persisted to the write-ahead journal, so a 10 000-item move is dominated by
//! intentional safety I/O rather than the planner. The 10 000-file index and
//! search benchmark lives in `examples/search_bench.rs`.
//!
//! Files are created in `target/test-tmp/sort-bench` and removed at the end.
//! Nothing outside the temporary directory is touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use sorter_core::config::{ConflictPolicy, FolderSettings};
use sorter_core::path_guard::PathGuard;
use sorter_core::paths::DataPaths;
use sorter_core::plan::build_plan;

const DIRECT_FILES: usize = 9_000;
const FOLDERS: usize = 50;
const FILES_PER_FOLDER: usize = 20;

fn main() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/sort-bench");
    let root = base.join("Downloads");
    let data = DataPaths::at(base.join("data"));
    if base.exists() {
        fs::remove_dir_all(&base).expect("clean bench dir");
    }
    fs::create_dir_all(&root).expect("create bench root");
    data.ensure_dirs().expect("create bench data dirs");

    let generated = Instant::now();
    generate_files(&root);
    let generated_ms = generated.elapsed().as_millis();
    let (files, dirs, bytes) = tree_stats(&root);
    println!("generated {files} files in {dirs} folders ({bytes} bytes) in {generated_ms} ms");

    let guard = PathGuard::new(data.root.clone());
    let mut settings = FolderSettings::new(&root);
    settings.conflict_policy = ConflictPolicy::Rename;

    let started = Instant::now();
    let plan = build_plan(&root, &settings, &guard).expect("build 10k plan");
    let plan_ms = started.elapsed().as_millis();
    let summary = plan.summary();
    println!(
        "build_plan: {plan_ms} ms | seen {} | items {} | to_move {} | skipped_scan {} | conflicts {} | bytes {}",
        summary.total_seen,
        summary.items,
        summary.to_move,
        summary.skipped_scan,
        summary.conflicts_total,
        summary.bytes
    );
    println!(
        "target sample: {}",
        plan.items
            .iter()
            .find_map(|item| item.final_target.as_ref())
            .map(|path| path
                .strip_prefix(&root)
                .unwrap_or(path)
                .display()
                .to_string())
            .unwrap_or_else(|| "(none)".to_owned())
    );
    assert_eq!(summary.to_move, DIRECT_FILES + FOLDERS);

    drop(plan);
    let cleanup = Instant::now();
    let _ = fs::remove_dir_all(&base);
    println!(
        "bench temp dir removed: {} ({} ms)",
        !base.exists(),
        cleanup.elapsed().as_millis()
    );
}

fn generate_files(root: &Path) {
    let extensions = [
        "txt", "pdf", "jpg", "docx", "xlsx", "zip", "rs", "mp3", "mp4", "exe",
    ];
    let payload = [b'x'; 64];
    for i in 0..DIRECT_FILES {
        let ext = extensions[i % extensions.len()];
        write_file(&root.join(format!("file-{i:05}.{ext}")), &payload);
    }
    for folder in 0..FOLDERS {
        let dir = root.join(format!("Project-{folder:02}"));
        for i in 0..FILES_PER_FOLDER {
            let ext = extensions[(folder + i) % extensions.len()];
            write_file(
                &dir.join(format!("nested-{folder:02}-{i:02}.{ext}")),
                &payload,
            );
        }
    }
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, bytes).expect("write bench file");
}

fn tree_stats(root: &Path) -> (usize, usize, u64) {
    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read bench dir") {
            let entry = entry.expect("bench entry");
            let meta = entry.metadata().expect("bench metadata");
            if meta.is_dir() {
                dirs += 1;
                stack.push(entry.path());
            } else {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (files, dirs, bytes)
}
