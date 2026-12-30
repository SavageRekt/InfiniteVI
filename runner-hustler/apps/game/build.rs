use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest_dir.join("../../../assets/icons/infinite.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    if !ico.is_file() {
        return;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("infinite_hustler_icon.rc");
    let res_path = out_dir.join("infinite_hustler_icon.res");
    let ico_norm = ico.canonicalize().unwrap_or(ico).to_string_lossy().replace('\\', "/");
    if std::fs::write(&rc_path, format!("1 ICON \"{ico_norm}\"\n")).is_err() {
        return;
    }
    let rc_tool = if Command::new("llvm-rc").arg("--version").output().is_ok() {
        Some(("llvm-rc", vec!["/FO".to_string(), res_path.display().to_string(), rc_path.display().to_string()]))
    } else if Command::new("rc.exe").arg("/?").output().is_ok() {
        Some(("rc.exe", vec!["/nologo".to_string(), "/fo".to_string(), res_path.display().to_string(), rc_path.display().to_string()]))
    } else {
        None
    };
    if let Some((tool, args)) = rc_tool
        && Command::new(tool).args(&args).status().is_ok_and(|s| s.success())
        && res_path.is_file()
    {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
