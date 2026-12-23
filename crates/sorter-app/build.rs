use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    slint_build::compile("ui/app.slint").expect("failed to compile Slint UI");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=i18n");
    println!("cargo:rerun-if-env-changed=RC");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

/// Embeds the application icon and VERSIONINFO into `sorter.exe` using the
/// Windows SDK resource compiler (no extra Rust build dependency).
fn embed_windows_resources() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let icon = manifest_dir.join("../../assets/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if !icon.is_file() {
        panic!(
            "application icon not found at {} (run scripts/gen_icon.py)",
            icon.display()
        );
    }
    let rc = find_rc().unwrap_or_else(|| {
        panic!(
            "rc.exe from the Windows SDK was not found; install the Windows SDK or set RC to its path"
        )
    });
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let numeric = numeric_version(&version);
    let icon_for_rc = icon.to_string_lossy().replace('\\', "/");
    let rc_path = out_dir.join("sorter.rc");
    let res_path = out_dir.join("sorter.res");
    let script = format!(
        "1 ICON \"{icon_for_rc}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {numeric}\r\n\
         PRODUCTVERSION {numeric}\r\n\
         FILEOS 0x40004L\r\n\
         FILETYPE 0x1L\r\n\
         BEGIN\r\n\
           BLOCK \"StringFileInfo\"\r\n\
           BEGIN\r\n\
             BLOCK \"040904B0\"\r\n\
             BEGIN\r\n\
               VALUE \"CompanyName\", \"Sorter contributors\"\r\n\
               VALUE \"FileDescription\", \"Sorter - file organizer\"\r\n\
               VALUE \"FileVersion\", \"{version}\"\r\n\
               VALUE \"InternalName\", \"sorter\"\r\n\
               VALUE \"LegalCopyright\", \"License: GPL-3.0-only\"\r\n\
               VALUE \"OriginalFilename\", \"sorter.exe\"\r\n\
               VALUE \"ProductName\", \"Sorter\"\r\n\
               VALUE \"ProductVersion\", \"{version}\"\r\n\
             END\r\n\
           END\r\n\
           BLOCK \"VarFileInfo\"\r\n\
           BEGIN\r\n\
             VALUE \"Translation\", 0x0409, 1200\r\n\
           END\r\n\
         END\r\n"
    );
    fs::write(&rc_path, script).expect("write generated resource script");
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .current_dir(&manifest_dir)
        .status()
        .unwrap_or_else(|err| panic!("failed to run {}: {err}", rc.display()));
    if !status.success() {
        panic!("rc.exe failed with status {status}");
    }
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

fn numeric_version(version: &str) -> String {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts: Vec<u32> = core
        .split('.')
        .take(3)
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect();
    while parts.len() < 3 {
        parts.push(0);
    }
    format!("{},{},{},0", parts[0], parts[1], parts[2])
}

fn find_rc() -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("RC") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
        if let Some(base) = env::var_os(var) {
            roots.push(
                PathBuf::from(base)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path().join("x64").join("rc.exe");
            if path.is_file() {
                candidates.push(path);
            }
        }
    }
    candidates.sort_by(|a, b| b.cmp(a));
    candidates.into_iter().next()
}
