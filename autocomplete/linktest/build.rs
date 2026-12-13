// Links the Cactus engine exactly as Noted's build.rs does. CACTUS_DIR: the folder with libcactus.a, e.g.
// ../../target/release/build/noted-*/out after building Noted once.
fn main() {
    println!("cargo:rerun-if-env-changed=CACTUS_DIR");
    let dir = std::env::var("CACTUS_DIR").expect("set CACTUS_DIR to the folder holding Noted's libcactus.a");
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=static=cactus");
    println!("cargo:rustc-link-lib=static=c++");
    println!("cargo:rustc-link-lib=static=c++abi");
}
