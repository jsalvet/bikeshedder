//! Gives `bs.exe` its icon. Nothing to do on other systems.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/windows.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    embed_resource::compile("assets/windows.rc", embed_resource::NONE).manifest_optional().expect("could not compile assets/windows.rc");
}
