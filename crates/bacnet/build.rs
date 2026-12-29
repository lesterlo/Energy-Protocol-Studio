use std::path::Path;

fn main() {
    let source = Path::new("../../third_party/bacnet-stack/src");
    assert!(
        source.join("bacnet/whois.h").is_file(),
        "Initialize bacnet-stack with git submodule update --init third_party/bacnet-stack"
    );
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-changed=src/bridge.rs");

    let dst = cmake::Config::new("native").build();
    cxx_build::bridge("src/bridge.rs")
        .std("c++17")
        .include(source)
        .include("native")
        .define("BACNET_STACK_STATIC_DEFINE", None)
        .define("BACDL_NONE", None)
        .define("MAX_APDU", "1476")
        .file("native/bridge.cpp")
        .file("native/mstp.cpp")
        .compile("bacnet_bridge");
    println!("cargo:rustc-link-search=native={}/lib", dst.display());
    println!("cargo:rustc-link-lib=static=bacnet_core");
}
