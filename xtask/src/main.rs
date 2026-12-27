//! `cargo xtask web`: builds the console for browsers into `dist/web`, with names
//! that carry a hash of the contents and compressed forms beside them.

use sha2::{Digest, Sha256};
use std::error::Error;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// The version of `wasm-bindgen-cli-support` in this crate's manifest.
const BINDGEN: &str = "0.2.131";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let task = std::env::args().nth(1);
    let done = match task.as_deref() {
        Some("web") => web(),
        _ => Err("usage: cargo xtask web".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> Result<PathBuf> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    Ok(here.parent().ok_or("xtask has no folder above")?.to_owned())
}

/// The bindings must be made by the version that the module was built with.
fn check_version(lock: &str) -> Result<()> {
    let versions: Vec<&str> = lock
        .split("[[package]]")
        .filter(|package| {
            package.contains("name = \"wasm-bindgen\"\n")
                || package.contains("name = \"wasm-bindgen\"\r\n")
        })
        .filter_map(|package| package.split("version = \"").nth(1)?.split('"').next())
        .collect();
    if versions == [BINDGEN] {
        Ok(())
    } else {
        Err(format!(
            "Cargo resolved wasm-bindgen {versions:?}, and xtask has the tool of {BINDGEN}. \
             Set the same version in xtask and crates/relay-web."
        )
        .into())
    }
}

fn hashed(name: &str, ending: &str, contents: &[u8]) -> String {
    let hash: String = Sha256::digest(contents)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{name}.{hash}.{ending}")
}

/// Writes a file with its brotli and gzip forms, and says the three sizes.
fn put(folder: &Path, name: &str, contents: &[u8]) -> Result<()> {
    fs::write(folder.join(name), contents)?;
    let mut br = Vec::new();
    brotli::CompressorWriter::new(&mut br, 4096, 11, 22).write_all(contents)?;
    fs::write(folder.join(format!("{name}.br")), &br)?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(contents)?;
    let gz = gz.finish()?;
    fs::write(folder.join(format!("{name}.gz")), &gz)?;
    println!(
        "{:>10} {:>10} gzip {:>10} brotli  {name}",
        contents.len(),
        gz.len(),
        br.len()
    );
    Ok(())
}

fn web() -> Result<()> {
    let root = root()?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = Command::new(cargo)
        .current_dir(&root)
        .args(["build", "--release", "--locked", "-p", "relay-web"])
        .args(["--target", "wasm32-unknown-unknown"])
        .status()?;
    if !built.success() {
        return Err("the build for wasm32-unknown-unknown failed".into());
    }
    check_version(&fs::read_to_string(root.join("Cargo.lock"))?)?;
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), |dir| root.join(dir));
    let made = target.join("wasm-bindgen");
    let _ = fs::remove_dir_all(&made);
    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(target.join("wasm32-unknown-unknown/release/relay_web.wasm"))
        .out_name("relay_web")
        .web(true)?
        .typescript(false)
        .generate(&made)?;
    if made.join("snippets").exists() {
        return Err("wasm-bindgen wrote snippets, which xtask does not copy yet".into());
    }

    let out = root.join("dist/web");
    fs::create_dir_all(&out)?;
    for entry in fs::read_dir(&out)? {
        fs::remove_file(entry?.path())?;
    }
    let source = root.join("crates/relay-web/web");

    let wasm = fs::read(made.join("relay_web_bg.wasm"))?;
    let wasm_name = hashed("relay_web_bg", "wasm", &wasm);
    put(&out, &wasm_name, &wasm)?;

    let js = fs::read_to_string(made.join("relay_web.js"))?;
    let js = js.replace("relay_web_bg.wasm", &wasm_name);
    let js_name = hashed("relay_web", "js", js.as_bytes());
    put(&out, &js_name, js.as_bytes())?;

    let css = fs::read(source.join("app.css"))?;
    let css_name = hashed("app", "css", &css);
    put(&out, &css_name, &css)?;

    let boot = fs::read_to_string(source.join("boot.js"))?
        .replace("{js}", &js_name)
        .replace("{wasm}", &wasm_name);
    let boot_name = hashed("boot", "js", boot.as_bytes());
    put(&out, &boot_name, boot.as_bytes())?;

    let page = fs::read_to_string(source.join("index.html"))?
        .replace("{css}", &css_name)
        .replace("{js}", &js_name)
        .replace("{wasm}", &wasm_name)
        .replace("{boot}", &boot_name);
    put(&out, "index.html", page.as_bytes())?;
    println!("written to {}", out.display());
    Ok(())
}
