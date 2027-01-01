// SPDX-License-Identifier: GPL-3.0-only
use std::{env, io};

#[path = "src/SpaceClarity/Controls/symbols.rs"]
mod symbols;

const UI_DIRS: [&str; 3] = [
    "src/SpaceClarity/Controls",
    "src/SpaceClarity/MainWindow",
    "uninstaller",
];
const MAIN_WINDOW: &str = "src/SpaceClarity/MainWindow/MainWindow.slint";
const UNINSTALLER: &str = "uninstaller/window.slint";

fn main() {
    if let Err(error) = build() {
        eprintln!("SpaceClarity build failed — {error}");
        std::process::exit(1);
    }
}

// Every dictionary in Languages, which the packages install as a whole. The
// tests load each one, so a new language is tested without a code change.
fn shipped_languages() -> io::Result<()> {
    println!("cargo:rerun-if-changed=Languages");
    let root = env::var_os("CARGO_MANIFEST_DIR")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| io::Error::other("Cargo did not supply CARGO_MANIFEST_DIR"))?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(root.join("Languages"))? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| io::Error::other("Expected a Unicode name in Languages"))?;
        if name.ends_with(".axn2") {
            names.push(name);
        }
    }
    names.sort();
    let mut list = String::from("&[\n");
    for name in names {
        let path = root.join("Languages").join(&name);
        println!("cargo:rerun-if-changed={}", path.display());
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::other("Expected a Unicode source path"))?;
        list.push_str(&format!("    ({name:?}, include_str!({path:?})),\n"));
    }
    list.push_str("]\n");
    let out = env::var_os("OUT_DIR")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| io::Error::other("Cargo did not supply OUT_DIR"))?;
    std::fs::write(out.join("shipped_languages.rs"), list)
}

fn build() -> Result<(), Box<dyn std::error::Error>> {
    shipped_languages()?;
    println!("cargo:rerun-if-changed=assets/logo.png");
    println!("cargo:rerun-if-changed=assets/logo.svg");
    println!("cargo:rerun-if-changed=assets/axon-next.png");
    println!("cargo:rerun-if-changed=assets/rust-logo.svg");
    println!("cargo:rerun-if-changed=assets/gpl-v3-logo.svg");
    check_assets()?;
    for (index, svg) in symbols::DRAWINGS.iter().enumerate() {
        check_icon(&format!("drawing {index}"), svg)?;
    }
    for dir in UI_DIRS {
        println!("cargo:rerun-if-changed={dir}");
    }
    let config = || slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config(MAIN_WINDOW, config())
        .map_err(|e| io::Error::other(format!("Compiling {MAIN_WINDOW} failed — {e}")))?;
    // `include_modules` only knows one window. The uninstaller includes its own
    // by name.
    let folder = |name| env::var_os(name).map(std::path::PathBuf::from);
    let (Some(root), Some(out)) = (folder("CARGO_MANIFEST_DIR"), folder("OUT_DIR")) else {
        return Err(io::Error::other("Cargo did not supply its folders").into());
    };
    let made = out.join("uninstaller.rs");
    slint_build::compile_with_output_path(root.join(UNINSTALLER), made, config())
        .map_err(|e| io::Error::other(format!("Compiling {UNINSTALLER} failed — {e}")))?;
    Ok(())
}

// Check the app's own drawings and every Slint SVG asset before compilation.
// This icon vocabulary has no references, scripting, styles or embedded images.
fn check_icon(name: &str, svg: &str) -> io::Result<()> {
    let invalid = |reason: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid SVG {name} — {reason}"),
        )
    };
    if svg.len() > 16 * 1024 {
        return Err(invalid("icon exceeds 16 KiB"));
    }
    let doc = resvg::usvg::roxmltree::Document::parse(svg).map_err(|e| invalid(&e.to_string()))?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg"
        || ["width", "height"].iter().any(|key| {
            !root
                .attribute(*key)
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|n| (1..=256).contains(&n))
        })
    {
        return Err(invalid(
            "expected an SVG with dimensions from 1 to 256 pixels",
        ));
    }
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().namespace() != Some("http://www.w3.org/2000/svg")
            || !(node == root || matches!(node.tag_name().name(), "path" | "rect" | "circle"))
        {
            return Err(invalid("unsupported drawing element"));
        }
        for attr in node.attributes() {
            if attr.namespace().is_some()
                || !matches!(
                    attr.name(),
                    "width"
                        | "height"
                        | "viewBox"
                        | "d"
                        | "x"
                        | "y"
                        | "cx"
                        | "cy"
                        | "rx"
                        | "r"
                        | "stroke"
                        | "stroke-width"
                        | "stroke-linecap"
                        | "stroke-linejoin"
                        | "fill"
                )
                || attr.value().contains(['(', ')'])
            {
                return Err(invalid("unsupported attribute or resource reference"));
            }
        }
    }
    Ok(())
}

fn check_assets() -> io::Result<()> {
    use std::io::Read;
    use std::path::PathBuf;

    // Check parent directories as well as nested assets before following any path.
    fn asset_metadata(path: &std::path::Path) -> io::Result<std::fs::Metadata> {
        let meta = std::fs::symlink_metadata(path)?;
        if meta.is_symlink() || !(meta.is_file() || meta.is_dir()) {
            return Err(io::Error::other(format!(
                "Unexpected linked or special UI asset at {}",
                path.display()
            )));
        }
        Ok(meta)
    }

    for parent in ["src", "src/SpaceClarity"] {
        asset_metadata(std::path::Path::new(parent))?;
    }
    let mut pending = Vec::from(UI_DIRS.map(PathBuf::from));
    while let Some(path) = pending.pop() {
        let meta = asset_metadata(&path)?;
        if meta.is_dir() {
            for item in std::fs::read_dir(&path)? {
                pending.push(item?.path());
            }
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        {
            let mut svg = String::new();
            std::fs::File::open(&path)?
                .take(16 * 1024 + 1)
                .read_to_string(&mut svg)?;
            check_icon(&path.display().to_string(), &svg)?;
        }
    }
    Ok(())
}
