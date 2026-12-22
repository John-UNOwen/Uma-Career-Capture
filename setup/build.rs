use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let workspace = manifest_dir
        .parent()
        .expect("setup package sits inside the workspace")
        .to_path_buf();
    let target = env::var("TARGET").expect("target triple");

    // A separate target directory lets the outer cargo hold the normal target lock while this
    // build script builds the plugin cdylib that gets embedded in the setup exe.
    let nested_target = workspace.join("target").join("setup-plugin");
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(&cargo)
        .arg("build")
        .arg("--release")
        .arg("--package")
        .arg("career-capture")
        .arg("--target")
        .arg(&target)
        .arg("--target-dir")
        .arg(&nested_target)
        .arg("--manifest-path")
        .arg(workspace.join("Cargo.toml"))
        .output()
        .unwrap_or_else(|error| panic!("could not start cargo to build the plugin: {error}"));

    if !output.status.success() {
        panic!(
            "building career-capture failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let artifact = nested_target
        .join(&target)
        .join("release")
        .join("career_capture.dll");
    copy_embedded(&artifact, &env::var("OUT_DIR").expect("out dir"));

    println!("cargo:rerun-if-changed={}", workspace.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("Cargo.toml").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("Cargo.lock").display()
    );
    println!("cargo:rerun-if-changed=build.rs");
}

fn copy_embedded(artifact: &Path, out_dir: &str) {
    let destination = Path::new(out_dir).join("career_capture.dll");
    fs::copy(artifact, &destination).unwrap_or_else(|error| {
        panic!(
            "could not copy {} to {}: {error}",
            artifact.display(),
            destination.display()
        )
    });
}
