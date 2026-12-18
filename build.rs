//! Embute ícone, manifesto e informações de versão no .exe usando o llvm-windres do LLVM-MinGW.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    for f in ["res/app.rc", "res/app.ico", "res/app.manifest"] {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-env-changed=LLVM_MINGW");

    let Ok(root) = std::env::var("LLVM_MINGW") else {
        println!("cargo:warning=LLVM_MINGW não definido: o .exe sai sem ícone e sem manifesto");
        return;
    };
    let windres = PathBuf::from(root).join("bin").join("llvm-windres.exe");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.res");
    let res_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("res");

    let status = Command::new(&windres)
        .current_dir(&res_dir)
        .args(["--no-preprocess", "-O", "res", "-i", "app.rc", "-o"])
        .arg(&out)
        .status();
    match status {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", out.display()),
        other => println!("cargo:warning=llvm-windres falhou ({other:?}): o .exe sai sem ícone e sem manifesto"),
    }
}
