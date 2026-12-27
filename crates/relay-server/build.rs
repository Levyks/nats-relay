//! Puts what `cargo xtask web` left in `dist/web` into the program. Without it the
//! table is empty and the server says so on the page.

use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let web = manifest.join("../../dist/web");
    // Made when missing, so that cargo can watch it and a later build of the
    // console is taken in.
    let _ = std::fs::create_dir_all(&web);
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", web.display());
    let mut names: Vec<String> = std::fs::read_dir(&web)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    let mut table = "&[\n".to_owned();
    // A debug build reads the folder while it runs.
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        for name in names {
            let path = web.join(&name).canonicalize().expect("it is there");
            let _ = writeln!(table, "({name:?}, include_bytes!({path:?})),");
        }
    }
    table.push(']');
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo"));
    std::fs::write(out.join("assets.rs"), table).expect("the table is written");
}
