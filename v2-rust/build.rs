//! Gives the Windows program its icon and version.
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=packaging/app.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let out = std::env::var("OUT_DIR").unwrap();
    let v = std::env::var("CARGO_PKG_VERSION").unwrap();
    let rc = format!("{out}/app.rc");
    let text = format!(
        "1 ICON \"packaging/app.ico\"\n1 VERSIONINFO\nFILEVERSION {n},0\nPRODUCTVERSION {n},0\nBEGIN\nBLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904b0\"\nBEGIN\n\
         VALUE \"FileDescription\", \"CX350 RCP\"\nVALUE \"ProductName\", \"CX350 RCP\"\nVALUE \"FileVersion\", \"{v}\"\nVALUE \"ProductVersion\", \"{v}\"\nEND\nEND\n\
         BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n",
        n = v.replace('.', ",")
    );
    std::fs::write(&rc, text).unwrap();
    let obj = format!("{out}/app.o");
    let ok = Command::new("x86_64-w64-mingw32-windres").args([&rc, "-O", "coff", "-o", &obj]).status().is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bins={obj}");
    } else {
        println!("cargo:warning=windres is missing: the program gets no icon");
    }
}
