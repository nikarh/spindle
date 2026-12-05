//! Sets `SPINDLE_VERSION` (the package version plus `SPINDLE_VERSION_SUFFIX`, e.g. `-dev.205+abc1234` for builds of main: the commits up to it, and the commit)
//! and embeds the built frontend (`web/dist`) into the binary. Without it, the binary still builds and serves a
//! placeholder page, so that the backend can be developed without node.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rerun-if-env-changed=SPINDLE_VERSION_SUFFIX");
    // `sqlx::migrate!` embeds the migrations: with a build script, a new one is only seen when cargo is told to look.
    println!("cargo::rerun-if-changed=migrations");
    let suffix = std::env::var("SPINDLE_VERSION_SUFFIX").unwrap_or_default();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    println!("cargo::rustc-env=SPINDLE_VERSION={version}{suffix}");

    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist = root.join("..").join("..").join("web").join("dist");
    println!("cargo::rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    if dist.is_dir() {
        collect(&dist, &dist, &mut files);
    }
    files.sort();

    // Each file with its brotli and gzip copies (`name.br`, `name.gz`), when the build made them. A file with a gzip
    // copy isn't embedded as it is: the server unpacks the copy for the rare client that accepts neither encoding.
    let include = |path: &Path| format!("include_bytes!({:?})", path.display().to_string());
    let variant = |path: &Path, ext: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(ext);
        let path = PathBuf::from(name);
        if path.is_file() {
            format!("Some({})", include(&path))
        } else {
            "None".to_owned()
        }
    };
    // An array rather than a slice: a static can't borrow a temporary that holds a `OnceLock`.
    let mut out =
        String::from("use std::sync::OnceLock;\n\npub static FILES: [Asset; COUNT] = [\n");
    let mut count = 0;
    for (name, path) in &files {
        // The copies themselves, which the build names with these exact extensions.
        if path
            .extension()
            .is_some_and(|ext| ext == "br" || ext == "gz")
        {
            continue;
        }
        let gzip = variant(path, ".gz");
        let identity = if gzip == "None" {
            format!("Some({})", include(path))
        } else {
            "None".to_owned()
        };
        let _ = writeln!(
            out,
            "    Asset {{ name: {name:?}, identity: {identity}, br: {}, gzip: {gzip}, unpacked: OnceLock::new() }},",
            variant(path, ".br"),
        );
        count += 1;
    }
    out.push_str("];\n");
    let _ = writeln!(out, "const COUNT: usize = {count};");

    let target = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("assets.rs");
    if let Err(e) = std::fs::write(&target, out) {
        panic!("writing {}: {e}", target.display());
    }
}

fn collect(dist: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(dist, &path, files);
        } else if let Ok(name) = path.strip_prefix(dist) {
            let name = name
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            files.push((name, path));
        }
    }
}
