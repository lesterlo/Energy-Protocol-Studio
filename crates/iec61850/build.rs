use std::path::Path;

fn main() {
    let source = Path::new("../../third_party/libiec61850");
    assert!(
        source.join("CMakeLists.txt").is_file(),
        "Initialize the pinned library with git submodule update --init third_party/libiec61850"
    );
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed=../../native");
    println!("cargo:rerun-if-changed=src/bridge.rs");

    let dst = cmake::Config::new("../../native").build();
    let mut cpp = cxx_build::bridge("src/bridge.rs");
    cpp.std("c++17")
        .include("../../native")
        .file("../../native/client.cpp")
        .file("../../native/reports.cpp")
        .file("../../native/goose.cpp");
    for dir in [
        "src/common/inc",
        "src/mms/inc",
        "hal/inc",
        "src/iec61850/inc",
        "src/logging",
        "src/goose",
        "src/r_session",
    ] {
        cpp.include(source.join(dir));
    }
    if std::env::var_os("CARGO_FEATURE_FIXTURE").is_some() {
        cpp.file("../../native/fixture.cpp");
    }
    let windows = std::env::var_os("CARGO_CFG_WINDOWS").is_some();
    if windows {
        println!("cargo:rerun-if-env-changed=NPCAP_SDK_DIR");
        let sdk = std::env::var_os("NPCAP_SDK_DIR")
            .expect("Set NPCAP_SDK_DIR to the extracted Npcap SDK directory");
        let headers = Path::new(&sdk).join("Include");
        assert!(
            headers.join("pcap/pcap.h").is_file(),
            "Missing Npcap SDK headers in {}",
            headers.display()
        );
        println!("cargo:rerun-if-changed={}", headers.display());
        cpp.include(headers)
            .file("../../native/npcap.cpp")
            .define("NOMINMAX", None)
            .define("WIN32_LEAN_AND_MEAN", None);
    }
    cpp.compile("mms_bridge");
    println!("cargo:rustc-link-search=native={}/lib", dst.display());
    println!("cargo:rustc-link-lib=static=iec61850");
    println!("cargo:rustc-link-lib=static=hal");
    if windows {
        for library in ["ws2_32", "iphlpapi", "bcrypt"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
}
