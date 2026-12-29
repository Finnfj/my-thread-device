//! The Platform build setup: mandatory Build Secret and test-binary linker scripts.

use identity::parse_build_secret;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const BUILD_SECRET_ENV: &str = "DEVICE_BUILD_SECRET";
const BUILD_SECRET_FILE: &str = "build-secret.hex";

fn main() {
    println!("cargo:rerun-if-env-changed={BUILD_SECRET_ENV}");

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .expect("platform crate lives below the repository root");
    let secret_path = root.join(BUILD_SECRET_FILE);
    println!("cargo:rerun-if-changed={}", secret_path.display());

    let build_secret =
        read_build_secret(root, &secret_path).unwrap_or_else(|message| panic!("{message}"));
    let output_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let generated = format!("pub const BUILD_SECRET: [u8; 32] = {build_secret:?};\n");
    fs::write(output_dir.join("build_secret.rs"), generated)
        .expect("write generated Build Secret constant");

    // embedded-test's script first: linkall.x must be the last one.
    println!("cargo::rustc-link-arg=-Tembedded-test.x");
    println!("cargo::rustc-link-arg=-Tlinkall.x");
    // embedded-test's macros check `cfg(rust_analyzer)`.
    println!("cargo::rustc-check-cfg=cfg(rust_analyzer)");
}

fn read_build_secret(root: &Path, secret_path: &Path) -> Result<[u8; 32], String> {
    let (secret_text, source) = match env::var_os(BUILD_SECRET_ENV) {
        Some(value) => (
            value
                .into_string()
                .map_err(|_| format!("{BUILD_SECRET_ENV} must contain hexadecimal text"))?,
            BUILD_SECRET_ENV,
        ),
        None => match fs::read_to_string(secret_path) {
            Ok(value) => (value, BUILD_SECRET_FILE),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(format!(
                    "Missing Build Secret: set {BUILD_SECRET_ENV} to 64 hexadecimal \
                     characters or create {} (gitignored).",
                    root.join(BUILD_SECRET_FILE).display()
                ));
            }
            Err(error) => {
                return Err(format!(
                    "Cannot read Build Secret from {}: {error}",
                    secret_path.display()
                ));
            }
        },
    };

    parse_build_secret(secret_text.trim())
        .map_err(|error| format!("Invalid Build Secret in {source}: {error}"))
}
