//! Builds the C shim against a locally installed RTI Connext, only with `--features connext`.
//!
//! Inputs (never stored in this repository):
//!   NDDSHOME  root of the installed RTI Connext DDS (headers + libraries)
//!   NDDS_ARCH optional architecture directory under `lib/` (defaults per target OS)

#[cfg(not(feature = "connext"))]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}

#[cfg(feature = "connext")]
fn main() {
    use std::path::PathBuf;

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shim/sf_dds_shim.c");
    println!("cargo:rerun-if-env-changed=NDDSHOME");
    println!("cargo:rerun-if-env-changed=NDDS_ARCH");

    let home = std::env::var("NDDSHOME").unwrap_or_else(|_| {
        panic!(
            "feature `connext` needs NDDSHOME to point at an installed RTI Connext DDS. \
             Build without `--features connext` if you do not have the SDK."
        )
    });
    let home = PathBuf::from(home);
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = std::env::var("NDDS_ARCH").unwrap_or_else(|_| match os.as_str() {
        "windows" => "x64Win64VS2017".into(),
        "linux" => "x64Linux4gcc7.3.0".into(),
        other => panic!("set NDDS_ARCH for target os `{other}`"),
    });
    let lib_dir = home.join("lib").join(&arch);
    assert!(
        lib_dir.is_dir(),
        "RTI library directory not found: {}",
        lib_dir.display()
    );
    assert!(
        home.join("include").join("ndds").is_dir(),
        "RTI headers not found under {}",
        home.display()
    );

    let mut build = cc::Build::new();
    build
        .file("shim/sf_dds_shim.c")
        .include(home.join("include"))
        .include(home.join("include").join("ndds"))
        .define("NDDS_DLL_VARIABLE", None)
        .warnings(false);
    if os == "windows" {
        build
            .define("RTI_WIN32", None)
            .define("RTI_WIN64", None)
            .define("WIN32_LEAN_AND_MEAN", None);
    } else {
        build
            .define("RTI_UNIX", None)
            .define("RTI_LINUX", None)
            .define("RTI_64BIT", None);
    }
    build.compile("sf_dds_shim");

    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=dylib=nddsc");
    println!("cargo:rustc-link-lib=dylib=nddscore");
}
