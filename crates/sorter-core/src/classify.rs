use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::config::FolderLanguage;

/// File categories. `Folders` is a special type used only for directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileType {
    Photo,
    Video,
    Audio,
    Tables,
    Documents,
    Presentations,
    Pdf,
    Ebooks,
    Archives,
    Code,
    Executables,
    Fonts,
    Databases,
    Design,
    ThreeD,
    Other,
    Folders,
}

impl FileType {
    pub const ALL: [FileType; 17] = [
        FileType::Photo,
        FileType::Video,
        FileType::Audio,
        FileType::Tables,
        FileType::Documents,
        FileType::Presentations,
        FileType::Pdf,
        FileType::Ebooks,
        FileType::Archives,
        FileType::Code,
        FileType::Executables,
        FileType::Fonts,
        FileType::Databases,
        FileType::Design,
        FileType::ThreeD,
        FileType::Other,
        FileType::Folders,
    ];

    /// File-type groups available in folder filters: all file types except the
    /// service `Folders` type (folders are filtered by name globs only).
    pub const FILTER_GROUPS: [FileType; 16] = [
        FileType::Photo,
        FileType::Video,
        FileType::Audio,
        FileType::Tables,
        FileType::Documents,
        FileType::Presentations,
        FileType::Pdf,
        FileType::Ebooks,
        FileType::Archives,
        FileType::Code,
        FileType::Executables,
        FileType::Fonts,
        FileType::Databases,
        FileType::Design,
        FileType::ThreeD,
        FileType::Other,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Tables => "tables",
            Self::Documents => "documents",
            Self::Presentations => "presentations",
            Self::Pdf => "pdf",
            Self::Ebooks => "ebooks",
            Self::Archives => "archives",
            Self::Code => "code",
            Self::Executables => "executables",
            Self::Fonts => "fonts",
            Self::Databases => "databases",
            Self::Design => "design",
            Self::ThreeD => "three_d",
            Self::Other => "other",
            Self::Folders => "folders",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|ty| ty.id() == id)
    }

    /// Name of the target folder on disk (stable for a chosen folder language).
    pub fn folder_name(self, language: FolderLanguage) -> &'static str {
        match (self, language) {
            (Self::Photo, FolderLanguage::Ru) => "Фото",
            (Self::Photo, FolderLanguage::En) => "Photos",
            (Self::Video, FolderLanguage::Ru) => "Видео",
            (Self::Video, FolderLanguage::En) => "Videos",
            (Self::Audio, FolderLanguage::Ru) => "Аудио",
            (Self::Audio, FolderLanguage::En) => "Audio",
            (Self::Tables, FolderLanguage::Ru) => "Таблицы",
            (Self::Tables, FolderLanguage::En) => "Spreadsheets",
            (Self::Documents, FolderLanguage::Ru) => "Текстовые документы",
            (Self::Documents, FolderLanguage::En) => "Documents",
            (Self::Presentations, FolderLanguage::Ru) => "Презентации",
            (Self::Presentations, FolderLanguage::En) => "Presentations",
            (Self::Pdf, FolderLanguage::Ru) => "PDF",
            (Self::Pdf, FolderLanguage::En) => "PDF",
            (Self::Ebooks, FolderLanguage::Ru) => "Книги",
            (Self::Ebooks, FolderLanguage::En) => "Books",
            (Self::Archives, FolderLanguage::Ru) => "Архивы",
            (Self::Archives, FolderLanguage::En) => "Archives",
            (Self::Code, FolderLanguage::Ru) => "Код",
            (Self::Code, FolderLanguage::En) => "Code",
            (Self::Executables, FolderLanguage::Ru) => "Программы",
            (Self::Executables, FolderLanguage::En) => "Programs",
            (Self::Fonts, FolderLanguage::Ru) => "Шрифты",
            (Self::Fonts, FolderLanguage::En) => "Fonts",
            (Self::Databases, FolderLanguage::Ru) => "Базы данных",
            (Self::Databases, FolderLanguage::En) => "Databases",
            (Self::Design, FolderLanguage::Ru) => "Дизайн и графика",
            (Self::Design, FolderLanguage::En) => "Design & graphics",
            (Self::ThreeD, FolderLanguage::Ru) => "3D",
            (Self::ThreeD, FolderLanguage::En) => "3D",
            (Self::Other, FolderLanguage::Ru) => "Прочее",
            (Self::Other, FolderLanguage::En) => "Other",
            (Self::Folders, FolderLanguage::Ru) => "Папки",
            (Self::Folders, FolderLanguage::En) => "Folders",
        }
    }
}

const EXT_GROUPS: &[(FileType, &str)] = &[
    (
        FileType::Photo,
        "jpg, jpeg, jpe, jfif, png, apng, gif, bmp, dib, tif, tiff, webp, avif, heic, heif, hif, jxl, jp2, j2k, jpf, jpx, 3fr, ari, arw, bay, cr2, cr3, crw, dcr, dng, erf, fff, iiq, k25, kdc, mrw, nef, nrw, orf, pef, raf, raw, rw2, rwl, sr2, srw, srf, x3f",
    ),
    (
        FileType::Video,
        "mp4, m4v, mkv, avi, mov, qt, wmv, flv, f4v, webm, mpg, mpeg, mpe, m2v, mts, m2ts, 3gp, 3g2, ogv, vob, ifo, rm, rmvb, asf, divx, xvid, mxf, dv, m1v, m2p, hevc",
    ),
    (
        FileType::Audio,
        "mp3, wav, wave, flac, aac, ogg, oga, opus, wma, m4a, m4b, m4r, aiff, aif, aifc, alac, ape, wv, mpc, tta, dsf, dff, mid, midi, amr, ac3, dts, mka, au, snd, ra, ram",
    ),
    (
        FileType::Tables,
        "xls, xlsx, xlsm, xlsb, xlt, xltx, xltm, ods, ots, csv, tsv, numbers, et, ett, fods, gnumeric, prn, dif, slk, parquet, avro, orc",
    ),
    (
        FileType::Documents,
        "doc, docx, docm, dot, dotx, dotm, rtf, odt, ott, txt, text, md, markdown, rst, tex, latex, pages, wps, wpt, log, nfo",
    ),
    (
        FileType::Presentations,
        "ppt, pptx, pptm, pps, ppsx, ppsm, pot, potx, potm, odp, otp, key, dps, dpt",
    ),
    (FileType::Pdf, "pdf, xps, oxps"),
    (
        FileType::Ebooks,
        "epub, mobi, azw, azw3, kf8, fb2, fbz, ibooks, lit, prc, cbz, cbr, cb7, cbt, cba, djvu, djv",
    ),
    (
        FileType::Archives,
        "zip, zipx, rar, r00, 7z, tar, gz, tgz, bz2, tbz, tbz2, xz, txz, lz, lzma, zst, zstd, cab, arj, lzh, lha, ace, cpio, z, iso, img, wim, esd, jar, war, ear, apk, xapk, ipa, deb, rpm, pkg, dmg, vhd, vhdx, vmdk",
    ),
    (
        FileType::Code,
        "rs, py, pyw, pyi, js, mjs, cjs, ts, tsx, jsx, c, h, cc, cpp, cxx, hpp, hh, hxx, cs, java, kt, kts, go, rb, php, phtml, swift, m, mm, scala, sc, clj, cljs, ex, exs, erl, hrl, hs, lua, pl, pm, r, jl, dart, groovy, gradle, vue, svelte, astro, html, htm, xhtml, css, scss, sass, less, styl, json, jsonc, json5, xml, xsl, xslt, xsd, yaml, yml, toml, ini, cfg, conf, properties, sql, graphql, gql, proto, thrift, avsc, sh, bash, zsh, fish, bat, cmd, ps1, psm1, psd1, vbs, vbe, awk, sed, ipynb, reg, lock, cmake, mk, make, diff, patch, asm, s, vb, vba",
    ),
    (
        FileType::Executables,
        "exe, com, msi, msix, msixbundle, appx, appxbundle, msp, scr, cpl, msc, sys, dll, ocx, drv, so, dylib, efi, bin, run, appimage, a, lib, o, class, pyc, pyo, wasm, elf, ko",
    ),
    (
        FileType::Fonts,
        "ttf, ttc, otf, otc, woff, woff2, eot, pfb, pfm, afm, fon, fnt, bdf, pcf, psf, dfont, suit",
    ),
    (
        FileType::Databases,
        "db, db3, sqlite, sqlite3, sqlitedb, s3db, sl3, mdb, accdb, accde, accdr, accdt, dbf, frm, ibd, myd, myi, mdf, ldf, ndf, realm, mdbx, duckdb",
    ),
    (
        FileType::Design,
        "psd, psb, ai, eps, epsf, indd, indt, idml, cdr, cdrx, cmx, sketch, fig, xd, xcf, afdesign, afphoto, afpub, kra, ora, clip, sai, sai2, svg, svgz, ico, cur, ani, icns, dwg, dxf, dgn, cgm, wmf, emf",
    ),
    (
        FileType::ThreeD,
        "stl, obj, fbx, 3ds, 3mf, blend, dae, gltf, glb, ply, off, amf, step, stp, iges, igs, max, ma, mb, c4d, lwo, lws, skp, usd, usda, usdc, usdz, abc, x3d, x3db, wrl, vrml, 3dm, f3d, sldprt, sldasm, slddrw, ipt, iam, idw, catpart, catproduct, catdrawing",
    ),
];

const NAME_RULES_CODE: &[&str] = &[
    "dockerfile",
    "containerfile",
    "makefile",
    "gnumakefile",
    "cmakelists.txt",
    "justfile",
    "rakefile",
    "gemfile",
    "podfile",
    "vagrantfile",
    "procfile",
    "brewfile",
    ".gitignore",
    ".gitattributes",
    ".gitmodules",
    ".editorconfig",
    ".env",
    ".npmrc",
    ".yarnrc",
    ".prettierrc",
    ".eslintrc",
    ".babelrc",
    ".dockerignore",
    ".gitkeep",
];

fn extension_map() -> &'static HashMap<&'static str, FileType> {
    static MAP: OnceLock<HashMap<&'static str, FileType>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for (ty, list) in EXT_GROUPS {
            for ext in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let previous = map.insert(ext, *ty);
                debug_assert!(previous.is_none(), "duplicate extension .{ext}");
            }
        }
        map
    })
}

fn lookup_override(overrides: &BTreeMap<String, String>, ext: &str) -> Option<FileType> {
    let value = overrides.get(ext)?;
    let ty = FileType::from_id(&value.trim().to_lowercase())?;
    (ty != FileType::Folders).then_some(ty)
}

/// Classifies a file by its name (not a path). Hidden/system/temp handling is done by the scanner.
pub fn classify_name(name: &str, overrides: &BTreeMap<String, String>) -> FileType {
    let lower = name.to_lowercase();
    if let Some(ty) = lookup_override(overrides, &extension_of(&lower)) {
        return ty;
    }
    if NAME_RULES_CODE.contains(&lower.as_str()) {
        return FileType::Code;
    }
    let ext = extension_of(&lower);
    if !ext.is_empty() {
        if let Some(ty) = extension_map().get(ext.as_str()) {
            return *ty;
        }
    }
    FileType::Other
}

/// Classifies a path by its file name.
pub fn classify_path(path: &Path, overrides: &BTreeMap<String, String>) -> FileType {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => classify_name(name, overrides),
        None => FileType::Other,
    }
}

fn extension_of(lower_name: &str) -> String {
    // Dotfiles such as `.gitignore` have no extension.
    let Some(dot) = lower_name.rfind('.') else {
        return String::new();
    };
    if dot == 0 || dot + 1 >= lower_name.len() {
        return String::new();
    }
    lower_name[dot + 1..].to_owned()
}

/// Total number of built-in extensions (for diagnostics and tests).
pub fn builtin_extension_count() -> usize {
    extension_map().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_has_479_unique_extensions() {
        assert_eq!(builtin_extension_count(), 479);
        let mut all = Vec::new();
        for (ty, list) in EXT_GROUPS {
            for ext in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                assert!(
                    !all.contains(&ext),
                    "duplicate extension .{ext} in {}",
                    ty.id()
                );
                all.push(ext);
            }
        }
        assert_eq!(all.len(), 479);
    }

    #[test]
    fn each_type_has_expected_extension_count() {
        let expected = [
            (FileType::Photo, 48),
            (FileType::Video, 31),
            (FileType::Audio, 32),
            (FileType::Tables, 22),
            (FileType::Documents, 21),
            (FileType::Presentations, 14),
            (FileType::Pdf, 3),
            (FileType::Ebooks, 17),
            (FileType::Archives, 41),
            (FileType::Code, 102),
            (FileType::Executables, 30),
            (FileType::Fonts, 17),
            (FileType::Databases, 23),
            (FileType::Design, 35),
            (FileType::ThreeD, 43),
        ];
        for (ty, count) in expected {
            let actual = EXT_GROUPS
                .iter()
                .find(|(t, _)| *t == ty)
                .map(|(_, list)| list.split(',').filter(|s| !s.trim().is_empty()).count())
                .unwrap_or(0);
            assert_eq!(actual, count, "count mismatch for {}", ty.id());
        }
    }

    #[test]
    fn all_types_have_ids_and_folder_names() {
        for ty in FileType::ALL {
            assert_eq!(FileType::from_id(ty.id()), Some(ty));
            assert!(!ty.folder_name(FolderLanguage::Ru).is_empty());
            assert!(!ty.folder_name(FolderLanguage::En).is_empty());
        }
        assert_eq!(FileType::Folders.folder_name(FolderLanguage::Ru), "Папки");
        assert_eq!(FileType::Folders.folder_name(FolderLanguage::En), "Folders");
        assert_eq!(FileType::Photo.folder_name(FolderLanguage::Ru), "Фото");
        assert_eq!(
            FileType::Documents.folder_name(FolderLanguage::Ru),
            "Текстовые документы"
        );
    }

    #[test]
    fn classifies_common_extensions_case_insensitively() {
        let none = BTreeMap::new();
        assert_eq!(classify_name("Photo.JPG", &none), FileType::Photo);
        assert_eq!(classify_name("clip.MP4", &none), FileType::Video);
        assert_eq!(classify_name("song.flac", &none), FileType::Audio);
        assert_eq!(classify_name("report.pdf", &none), FileType::Pdf);
        assert_eq!(classify_name("data.XLSX", &none), FileType::Tables);
        assert_eq!(classify_name("book.epub", &none), FileType::Ebooks);
        assert_eq!(classify_name("archive.tar.gz", &none), FileType::Archives);
        assert_eq!(classify_name("main.rs", &none), FileType::Code);
        assert_eq!(classify_name("app.exe", &none), FileType::Executables);
        assert_eq!(classify_name("font.woff2", &none), FileType::Fonts);
        assert_eq!(classify_name("db.sqlite3", &none), FileType::Databases);
        assert_eq!(classify_name("logo.svg", &none), FileType::Design);
        assert_eq!(classify_name("model.stl", &none), FileType::ThreeD);
    }

    #[test]
    fn ambiguous_extensions_follow_design_decisions() {
        let none = BTreeMap::new();
        assert_eq!(classify_name("app.ts", &none), FileType::Code);
        assert_eq!(classify_name("transport.m2ts", &none), FileType::Video);
        assert_eq!(classify_name("script.m", &none), FileType::Code);
        assert_eq!(classify_name("plot.r", &none), FileType::Code);
        assert_eq!(classify_name("vector.eps", &none), FileType::Design);
        assert_eq!(classify_name("scan.djvu", &none), FileType::Ebooks);
        assert_eq!(classify_name("disk.iso", &none), FileType::Archives);
        assert_eq!(classify_name("mesh.obj", &none), FileType::ThreeD);
        assert_eq!(classify_name("tool.bin", &none), FileType::Executables);
        assert_eq!(classify_name("paper.tex", &none), FileType::Documents);
        assert_eq!(classify_name("settings.reg", &none), FileType::Code);
        assert_eq!(classify_name("Cargo.lock", &none), FileType::Code);
        assert_eq!(classify_name("table.parquet", &none), FileType::Tables);
    }

    #[test]
    fn name_rules_and_dotfiles() {
        let none = BTreeMap::new();
        assert_eq!(classify_name("Dockerfile", &none), FileType::Code);
        assert_eq!(classify_name("Makefile", &none), FileType::Code);
        assert_eq!(classify_name("CMakeLists.txt", &none), FileType::Code);
        assert_eq!(classify_name(".gitignore", &none), FileType::Code);
        assert_eq!(classify_name(".env", &none), FileType::Code);
        assert_eq!(classify_name(".unknown-dotfile", &none), FileType::Other);
        assert_eq!(classify_name("no_extension", &none), FileType::Other);
    }

    #[test]
    fn overrides_take_precedence_and_ignore_invalid_values() {
        let mut overrides = BTreeMap::new();
        overrides.insert("ts".to_owned(), "video".to_owned());
        overrides.insert("svg".to_owned(), "photo".to_owned());
        overrides.insert("txt".to_owned(), "unknown_type".to_owned());
        overrides.insert("rs".to_owned(), "folders".to_owned());
        assert_eq!(classify_name("app.ts", &overrides), FileType::Video);
        assert_eq!(classify_name("logo.svg", &overrides), FileType::Photo);
        assert_eq!(classify_name("notes.txt", &overrides), FileType::Documents);
        assert_eq!(classify_name("main.rs", &overrides), FileType::Code);
    }
}
