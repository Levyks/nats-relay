//! Gives the program for Windows its icon.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=icon/relay.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("icon/relay.ico")
        .set("ProductName", "Relay")
        .set("FileDescription", "Relay")
        .compile()
        .expect("the resource compiler of the Windows SDK runs");
}
