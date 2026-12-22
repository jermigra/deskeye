use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/icons");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux")
        || env::var_os("CARGO_FEATURE_LINUX_DESKTOP").is_none()
    {
        return;
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"))
        .join("deskeye-icons.gresource");
    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir=assets/icons")
        .arg("--target")
        .arg(output)
        .arg("assets/icons/icons.gresource.xml")
        .status()
        .expect("glib-compile-resources is required for Linux desktop builds (install GLib development tools)");
    assert!(
        status.success(),
        "could not compile DeskEye's icon resources"
    );
}
