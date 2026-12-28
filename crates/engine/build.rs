//! Puts what frame generation needs next to the built program: onnxruntime.dll and DirectML.dll (the same versions the
//! C# app ships, from the NuGet cache) and the RIFE model. A release package needs the same files next to Nitid.exe.

use std::path::{Path, PathBuf};

const ORT: &str = "microsoft.ml.onnxruntime.directml/1.24.4/runtimes/win-x64/native/onnxruntime.dll";
const DML: &str = "microsoft.ai.directml/1.15.4/bin/x64-win/DirectML.dll";
const MODEL: &str = "rife422lite_flowt_960x544.onnx";

fn copy(from: &Path, to: &Path) {
    println!("cargo:rerun-if-changed={}", from.display());
    let Ok(src) = std::fs::metadata(from) else {
        println!("cargo:warning=frame generation will not run from here, missing {}", from.display());
        return;
    };
    if std::fs::metadata(to).is_ok_and(|dst| dst.len() == src.len()) {
        return;
    }
    if let Err(e) = std::fs::copy(from, to) {
        println!("cargo:warning=could not copy {}: {e}", from.display());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // OUT_DIR = <target>/<profile>/build/.../out
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let Some(profile) = out.ancestors().find(|p| p.ends_with("build")).and_then(Path::parent) else { return };
    let packages = std::env::var_os("NUGET_PACKAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".nuget/packages"));
    copy(&packages.join(ORT), &profile.join("onnxruntime.dll"));
    copy(&packages.join(DML), &profile.join("DirectML.dll"));
    let models = profile.join("models");
    let _ = std::fs::create_dir_all(&models);
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../models");
    copy(&root.join(MODEL), &models.join(MODEL));
}
