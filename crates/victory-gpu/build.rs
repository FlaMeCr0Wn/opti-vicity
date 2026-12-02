//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything.

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// `Cargo.lock` without the entries of the programs (the launcher, the
/// engine's command line, xtask): what those depend on is not the
/// translator, and a dependency they gained (the launcher carrying the
/// engine) made everyone prepare again.
fn without_apps(lock: &[u8]) -> Vec<u8> {
    const APPS: [&str; 3] = ["opti-vicity", "victory", "xtask"];
    let text = String::from_utf8_lossy(lock);
    let mut out = String::with_capacity(text.len());
    for (k, block) in text.split("\n[[package]]\n").enumerate() {
        let app = APPS.iter().any(|a| block.starts_with(&format!("name = \"{a}\"\n")));
        if app {
            continue;
        }
        if k > 0 {
            out.push_str("\n[[package]]\n");
        }
        out.push_str(block);
    }
    out.into_bytes()
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let crates = here.join("..");
    let root = crates.join("..");
    // The translator, what it is built from, and the form entries are kept in.
    let mut all = vec![
        crates.join("victory-shader/Cargo.toml"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("victory-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        if name == "Cargo.lock" {
            bytes = without_apps(&bytes);
        }
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    // The short commit, for the performance overlay's build label (`src/overlay.rs`).
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=VICTORY_BUILD={commit}");
    // Looked at again when the commit changes: HEAD, the branch it names, and
    // the packed refs (where a branch can be instead).
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]).map(PathBuf::from) {
        let branch = git(&["symbolic-ref", "-q", "HEAD"]).map(|r| dir.join(r));
        for path in [Some(dir.join("HEAD")), branch, Some(dir.join("packed-refs"))].into_iter().flatten() {
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    let translator = hash.finalize().to_hex();
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={translator}");
    // What the launcher's Prepare depends on (`victory prepare-key`): the
    // translator above and how pipelines are made from its shaders
    // (`src/pipeline.rs`, `src/pipeline/`). Not the engine file's size and
    // date: those changed with every build (an overlay change, a counter),
    // and each one ran the first-load session and the Prepare again.
    let mut pipeline = vec![here.join("src/pipeline.rs")];
    let pipeline_dir = here.join("src/pipeline");
    println!("cargo:rerun-if-changed={}", pipeline_dir.display());
    files(&pipeline_dir, &mut pipeline);
    pipeline.sort();
    let mut key = blake3::Hasher::new();
    key.update(translator.as_bytes());
    for path in &pipeline {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        key.update(name.as_bytes());
        key.update(&(bytes.len() as u64).to_le_bytes());
        key.update(&bytes);
    }
    println!("cargo:rustc-env=VICTORY_PREPARE_KEY={}", &key.finalize().to_hex()[..32]);
}
