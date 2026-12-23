use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_windres() -> Option<PathBuf> {
    if Command::new("windres").arg("--version").output().is_ok() {
        return Some(PathBuf::from("windres"));
    }
    if Path::new(r"C:\msys64\mingw64\bin\windres.exe").exists() {
        return Some(PathBuf::from(r"C:\msys64\mingw64\bin\windres.exe"));
    }
    if let Ok(local_app) = env::var("LOCALAPPDATA") {
        let pkgs = Path::new(&local_app).join("Microsoft").join("WinGet").join("Packages");
        if let Ok(entries) = fs::read_dir(pkgs) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with("BrechtSanders.WinLibs.POSIX.MSVCRT") {
                    if let Ok(sub) = fs::read_dir(entry.path()) {
                        for s in sub.flatten() {
                            let cand = s.path().join("bin").join("windres.exe");
                            if cand.exists() {
                                return Some(cand);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn find_msvc_rc() -> Option<PathBuf> {
    if Command::new("rc").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc"));
    }
    for root in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ] {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/rustcloud.rc");
    println!("cargo:rerun-if-changed=assets/rustcloud.ico");
    println!("cargo:rerun-if-changed=assets/icon_64.rgba");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    // Compile Windows .rc icon and VERSIONINFO resource into binary
    let rc_path = Path::new("assets").join("rustcloud.rc");
    let ico_path = Path::new("assets").join("rustcloud.ico");
    if rc_path.exists() && ico_path.exists() {
        if target_env == "msvc" {
            if let Some(rc_exe) = find_msvc_rc() {
                let res_file = out_dir.join("rustcloud.res");
                let status = Command::new(&rc_exe)
                    .args([
                        "/nologo",
                        "/I",
                        "assets",
                        "/fo",
                        res_file.to_str().unwrap(),
                        rc_path.to_str().unwrap(),
                    ])
                    .status();
                if matches!(status, Ok(s) if s.success()) {
                    println!("cargo:rustc-link-arg-bin=rustcloud={}", res_file.display());
                } else {
                    println!("cargo:warning=rc.exe failed to compile assets/rustcloud.rc");
                }
            } else if let Some(windres) = find_windres() {
                let res_obj = out_dir.join("rustcloud_res.o");
                let status = Command::new(&windres)
                    .args([
                        rc_path.to_str().unwrap(),
                        "-I",
                        "assets",
                        "-F",
                        "pe-x86-64",
                        "-O",
                        "coff",
                        "-o",
                        res_obj.to_str().unwrap(),
                    ])
                    .status();
                if matches!(status, Ok(s) if s.success()) {
                    println!("cargo:rustc-link-arg-bin=rustcloud={}", res_obj.display());
                } else {
                    println!("cargo:warning=windres failed to compile assets/rustcloud.rc");
                }
            }
        } else if let Some(windres) = find_windres() {
            let res_obj = out_dir.join("rustcloud_res.o");
            let status = Command::new(&windres)
                .args([
                    rc_path.to_str().unwrap(),
                    "-I",
                    "assets",
                    "-O",
                    "coff",
                    "-o",
                    res_obj.to_str().unwrap(),
                ])
                .status();
            if matches!(status, Ok(s) if s.success()) {
                println!("cargo:rustc-link-arg-bin=rustcloud={}", res_obj.display());
            } else {
                println!("cargo:warning=windres failed to compile assets/rustcloud.rc");
            }
        } else {
            println!("cargo:warning=windres not found; exe icon resource skipped");
        }
    }

    // Copy WebView2Loader.dll alongside target/<profile>/rustcloud.exe
    let Some(target_profile_dir) = out_dir.ancestors().nth(3) else {
        return;
    };
    let build_root = target_profile_dir.join("build");
    if let Ok(entries) = fs::read_dir(&build_root) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("out").join("x64").join("WebView2Loader.dll");
            if candidate.exists() {
                let dest = target_profile_dir.join("WebView2Loader.dll");
                let _ = fs::copy(&candidate, &dest);
                break;
            }
        }
    }
}
