use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/cinder.rc");
    println!("cargo:rerun-if-changed=assets/cinder.ico");
    println!("cargo:rerun-if-changed=assets/cinder-icon.png");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let obj_path = out_dir.join("cinder_res.o");
    let obj_str = obj_path.to_str().expect("invalid OUT_DIR path");

    let run_windres = |bin: &str| {
        Command::new(bin)
            .args(["assets/cinder.rc", "-O", "coff", "-o", obj_str])
            .status()
    };

    let status = match run_windres("windres") {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            run_windres("x86_64-w64-mingw32-windres")
        }
        other => other,
    };

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bin=cinder={}", obj_path.display());
        }
        Ok(s) => {
            println!("cargo:warning=windres exited with status {s}; exe will have no custom icon");
        }
        Err(e) => {
            println!("cargo:warning=windres not available ({e}); exe will have no custom icon");
        }
    }
}
