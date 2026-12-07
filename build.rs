//! Links the Cactus engine (https://huggingface.co/Cactus-Compute/cactus) that runs the captioning model in
//! src/caption.rs: a prebuilt library, downloaded once per build folder and checked against its published hash.

use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, path::PathBuf, process::Command};

/// Engine 4.2.2, the one Mirage's own Python package pins.
const REVISION: &str = "7a7cdaecce37d83bea9060a1b8be81daba02c00c";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = env::var("TARGET").unwrap();
    // From the release's manifest.json.
    let (platform, hash) = match target.as_str() {
        "x86_64-unknown-linux-gnu" => ("linux-x86_64", "293170536a490f556aceb51834244d88572366236c7bc8554af1523f6a1b9b63"),
        "aarch64-unknown-linux-gnu" => ("linux-arm64", "bf2e51e8bd31376b86486d815f897cf5b6a2d72dd04ca65d6e1fbfb66e4c6b89"),
        "aarch64-apple-darwin" => ("macos-arm64", "752bbc33ebe4ddf0028d0aaec20f006800c79f90e96248aa888017823f4870d5"),
        _ => panic!("no prebuilt Cactus engine for {target}: see https://huggingface.co/Cactus-Compute/cactus"),
    };
    let folder = PathBuf::from(env::var("OUT_DIR").unwrap());
    let library = folder.join("libcactus.a");
    if sha256(&library).as_deref() != Some(hash) {
        let part = folder.join("libcactus.a.part");
        let url = format!("https://huggingface.co/Cactus-Compute/cactus/resolve/{REVISION}/releases/4.2.2/{platform}/libcactus.a");
        let status = Command::new("curl")
            .args(["--fail", "--silent", "--show-error", "--location", "--output"])
            .arg(&part)
            .arg(&url)
            .status()
            .expect("can't run curl to download the Cactus engine");
        assert!(status.success(), "can't download {url}");
        assert_eq!(sha256(&part).as_deref(), Some(hash), "{url} is not the published file");
        fs::rename(part, &library).unwrap();
    }
    println!("cargo:rustc-link-search=native={}", folder.display());
    println!("cargo:rustc-link-lib=static=cactus");
    // The engine is C++ built against LLVM's libc++: macOS ships it, Linux links it in (the libc++ package).
    if platform.starts_with("linux") {
        println!("cargo:rustc-link-lib=static=c++");
        println!("cargo:rustc-link-lib=static=c++abi");
    } else {
        println!("cargo:rustc-link-lib=dylib=c++");
    }
}

fn sha256(path: &Path) -> Option<String> {
    let digest = Sha256::digest(fs::read(path).ok()?);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}
