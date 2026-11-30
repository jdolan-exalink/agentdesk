//! Compila libopus (vendor/libopus, versión en `package_version`) con `cc`, sin CMake: así
//! compila igual con MinGW, MSVC, clang de macOS y gcc de Linux.
//!
//! Se usa la versión de punto flotante sin SIMD específico ni DNN: para voz y audio del
//! equipo a 16–48 kHz sobra, y evita detectar CPU en tiempo de ejecución.

use std::path::{Path, PathBuf};

fn mk_list(root: &Path, file: &str, var: &str) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let l = line.trim();
        if !inside {
            if let Some(rest) = l.strip_prefix(var) {
                if rest.trim_start().starts_with('=') {
                    inside = true;
                    let after = rest.trim_start()[1..].trim().trim_end_matches('\\').trim();
                    if !after.is_empty() {
                        out.push(root.join(after));
                    }
                    if !l.ends_with('\\') {
                        break;
                    }
                }
            }
            continue;
        }
        let item = l.trim_end_matches('\\').trim();
        if !item.is_empty() {
            out.push(root.join(item));
        }
        if !l.ends_with('\\') {
            break;
        }
    }
    assert!(!out.is_empty(), "{var} vacío en {file}");
    out
}

fn main() {
    // Sin canonicalize(): en Windows devuelve rutas \\?\ que el gcc de MinGW no entiende.
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .expect("raíz del workspace")
        .join("vendor")
        .join("libopus");
    assert!(root.is_dir(), "falta vendor/libopus en {}", root.display());
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-changed=build.rs");

    let mut files = Vec::new();
    files.extend(mk_list(&root, "celt_sources.mk", "CELT_SOURCES"));
    files.extend(mk_list(&root, "silk_sources.mk", "SILK_SOURCES"));
    files.extend(mk_list(&root, "silk_sources.mk", "SILK_SOURCES_FLOAT"));
    files.extend(mk_list(&root, "opus_sources.mk", "OPUS_SOURCES"));
    files.extend(mk_list(&root, "opus_sources.mk", "OPUS_SOURCES_FLOAT"));

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let mut b = cc::Build::new();
    b.files(&files)
        .include(root.join("include"))
        .include(root.join("celt"))
        .include(root.join("silk"))
        .include(root.join("silk/float"))
        .include(root.join("src"))
        .include(&root)
        .define("OPUS_BUILD", None)
        .define("USE_ALLOCA", None)
        .define("HAVE_LRINT", Some("1"))
        .define("HAVE_LRINTF", Some("1"))
        .define("PACKAGE_VERSION", Some("\"agentdesk\""))
        .warnings(false)
        .opt_level(2);
    if target_env == "msvc" {
        b.flag_if_supported("/wd4244").flag_if_supported("/wd4305");
    } else {
        b.flag_if_supported("-fno-math-errno");
    }
    b.compile("agentdesk_opus");
}
