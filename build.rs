use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, root, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    // Glyph sources live outside assets/ so Dioxus' asset_dir copy doesn't
    // bundle them — runtime glyph ranges come from fonts.pak instead.
    let mut glyph_files = Vec::new();
    collect(&root.join("assets-src/fonts"), &root, &mut glyph_files);
    glyph_files.retain(|rel| rel.ends_with(".pbf"));
    glyph_files.sort();
    let mut files = Vec::new();
    for dir in ["assets/sprites"] {
        collect(&root.join(dir), &root, &mut files);
    }
    files.retain(|rel| rel.ends_with(".json") || rel.ends_with(".png"));
    files.sort();
    // Pack every glyph range into one blob — the localmap protocol then
    // serves ~20 glyph requests from a single in-memory buffer instead of
    // ~20 separate asset-scheme fetches.
    let mut pak = Vec::new();
    let mut idx = String::from("{");
    let mut first = true;
    for rel in &glyph_files {
        let bytes = fs::read(root.join(rel)).unwrap();
        let off = pak.len();
        pak.extend_from_slice(&bytes);
        if !first {
            idx.push(',');
        }
        first = false;
        // Keep the logical "fonts/<range>.pbf" keys the JS index lookup uses.
        let logical = rel
            .strip_prefix("assets-src/")
            .unwrap_or(rel);
        idx.push_str(&format!("{logical:?}:[{off},{}]", bytes.len()));
    }
    idx.push('}');
    // Skip rewrites when unchanged — fonts.pak lives in the source tree so
    // the asset pipeline can reach it; touching it every build would spin
    // Cargo's change detection in circles.
    let write_if_changed = |path: &Path, bytes: &[u8]| {
        if fs::read(path).map_or(true, |old| old != bytes) {
            fs::write(path, bytes).unwrap();
        }
    };
    write_if_changed(&root.join("assets/fonts.pak"), &pak);
    write_if_changed(&root.join("assets/fonts-idx.json"), idx.as_bytes());
    let mut body = String::from("static LOCAL_MAP_ASSETS: &[(&str, manganis::Asset)] = &[");
    for rel in &files {
        let logical = rel.strip_prefix("assets/").unwrap_or(&rel);
        body.push_str(&format!(
            "({logical:?}, asset!(\"/{rel}\")),",
            logical = logical,
            rel = rel
        ));
    }
    body.push_str("];\n");
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("map_assets.rs"),
        body,
    )
    .unwrap();
    println!("cargo:rerun-if-changed=assets-src/fonts");
    println!("cargo:rerun-if-changed=assets/sprites");
}
