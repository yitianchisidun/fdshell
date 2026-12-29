//! Embed the same icon in Explorer, taskbar shortcuts and the MSI.
use std::{env, path::PathBuf, process::Command};

#[path = "src/symbol_sizes.rs"]
mod symbol_sizes;

// Split the verified source atlas without resizing it. An ordinary window
// should not decode, stage and retain all six DPI levels at startup.
fn split_symbols() -> Result<(), Box<dyn std::error::Error>> {
    use symbol_sizes::{BANDS, COLUMNS};
    println!("cargo:rerun-if-changed=assets/symbols.png");
    println!("cargo:rerun-if-changed=assets/symbols.txt");
    println!("cargo:rerun-if-changed=src/symbol_sizes.rs");
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let rows = std::fs::read_to_string("assets/symbols.txt")?
        .lines()
        .count()
        .div_ceil(COLUMNS);
    let source = image::open("assets/symbols.png")?.into_rgba8();
    let mut y = 0;
    for [lo, hi] in BANDS {
        let width = (hi * COLUMNS) as u32;
        let height = ((lo + hi) * rows) as u32;
        if width > source.width() || y + height > source.height() {
            return Err("Invalid symbol atlas size".into());
        }
        image::imageops::crop_imm(&source, 0, y, width, height)
            .to_image()
            .save(out.join(format!("symbols-{lo}.png")))?;
        y += height;
    }
    if y != source.height() {
        return Err("Unexpected symbol scales".into());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    split_symbols()?;
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/update.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=../../queuebridge");
    println!("cargo:rerun-if-changed=../../scripts/dm_bundle.py");
    println!("cargo:rerun-if-changed=../../bin/dameng-LICENSE.txt");
    println!("cargo:rerun-if-changed=java/DmBridge.java");
    println!("cargo:rerun-if-changed=java/DmTls.java");
    if !Command::new("javac")
        .args(["--release", "17", "-encoding", "UTF-8", "-d"])
        .arg(env::var("OUT_DIR")?)
        .args(["java/DmBridge.java", "java/DmTls.java"])
        .status()?
        .success()
    {
        return Err("DM JDBC bridge build failed".into());
    }
    let driver = PathBuf::from(env::var("OUT_DIR")?).join("dm.jar");
    if !Command::new("python")
        .args(["../../scripts/dm_bundle.py", "--driver"])
        .arg(&driver)
        .status()?
        .success()
    {
        return Err("Unable to verify DM JDBC driver".into());
    }
    let bridge = PathBuf::from(env::var("OUT_DIR")?).join("queuebridge.exe");
    if !Command::new("go")
        .current_dir("../../queuebridge")
        .env("CGO_ENABLED", "0")
        .args([
            "build",
            "-mod=readonly",
            "-trimpath",
            "-buildvcs=false",
            "-ldflags=-s -w",
            "-o",
        ])
        .arg(&bridge)
        .arg(".")
        .status()?
        .success()
    {
        return Err("Queue protocol build failed".into());
    }
    // Keep the embedded executable cold when launching an already extracted
    // helper. The integrity check still covers every byte on every invocation.
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(std::fs::read(&bridge)?);
    std::fs::write(bridge.with_extension("sha256"), digest)?;
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let (mut compiler, resource) = if env::var("CARGO_CFG_TARGET_ENV")? == "msvc" {
        let resource = out.join("app.res");
        let mut rc = Command::new("rc.exe");
        rc.args(["/nologo", "/fo"]).arg(&resource).arg("app.rc");
        (rc, resource)
    } else {
        // MinGW can leave a second, non-loadable COFF symbol table in
        // remapped release builds. Strip at link time, before MSI signing.
        if env::var("PROFILE")? == "release" && env::var("CARGO_CFG_TARGET_ENV")? == "gnu" {
            println!("cargo:rustc-link-arg-bins=-Wl,--strip-all");
        }
        let resource = out.join("app.o");
        let mut rc = Command::new("windres");
        // The static RC file has no includes. The standalone Rust GNU toolchain
        // ships a linker but may not provide a C preprocessor.
        if cfg!(windows) {
            let passthrough = PathBuf::from(env::var("SystemRoot")?).join("System32/findstr.exe");
            rc.arg(format!("--preprocessor={}", passthrough.display()))
                .arg("--preprocessor-arg=ICON");
        }
        rc.args(["-i", "app.rc", "-O", "coff", "-o"]).arg(&resource);
        (rc, resource)
    };
    if !compiler.current_dir("assets").status()?.success() {
        return Err("Cannot compile Windows icon resource".into());
    }
    println!(
        "cargo:rustc-link-arg-bin=fdshell-app={}",
        resource.display()
    );
    Ok(())
}
