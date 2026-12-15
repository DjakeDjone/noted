//! Downloads the German rules and dictionary src/grammar.rs embeds, once per build folder, checked against their
//! published hashes.

use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let folder = PathBuf::from(env::var("OUT_DIR").unwrap());
    // nlprule's German grammar rules, built from LanguageTool for exactly this nlprule version.
    for (file, hash) in [
        ("de_tokenizer.bin.gz", "7bcc9f6fdef01c0204a3afdda8af69ea7e7ee29561190e737b5a8db68cfe7516"),
        ("de_rules.bin.gz", "2685ed4879dea8e0961b84ea63c31988abaaee6396139c98c83e3ef623561dda"),
    ] {
        download(&format!("https://github.com/bminixhofer/nlprule/releases/download/0.6.4/{file}"), &folder.join(file), hash);
    }
    // The German Hunspell dictionary (igerman98), in UTF-8 as spellbook needs.
    for (file, hash) in [
        ("aff", "57fdd1b16aac2131003c91e0cf2a488becb970382a402a9ce089307301cb3ef0"),
        ("dic", "b5c781a0cf6f285fb6b9b8ab02fbea104b987104a1efdda8a835837e89e3ec77"),
    ] {
        let url = format!("https://raw.githubusercontent.com/wooorm/dictionaries/8cfea406b505e4d7df52d5a19bce525df98c54ab/dictionaries/de/index.{file}");
        download(&url, &folder.join(format!("de.{file}")), hash);
    }
}

/// Downloads `url` to `path` unless a file with the published `hash` is already there.
fn download(url: &str, path: &Path, hash: &str) {
    if sha256(path).as_deref() == Some(hash) {
        return;
    }
    let part = path.with_extension("part");
    let status = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--output"])
        .arg(&part)
        .arg(url)
        .status()
        .expect("can't run curl");
    assert!(status.success(), "can't download {url}");
    assert_eq!(sha256(&part).as_deref(), Some(hash), "{url} is not the published file");
    fs::rename(part, path).unwrap();
}

fn sha256(path: &Path) -> Option<String> {
    let digest = Sha256::digest(fs::read(path).ok()?);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}
