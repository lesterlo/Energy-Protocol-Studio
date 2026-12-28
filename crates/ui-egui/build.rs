mod build_version;

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let version = build_version::resolve(&root, env!("CARGO_PKG_VERSION"));
    println!("cargo::rustc-env=EPT_BUILD_VERSION={version}");
}
