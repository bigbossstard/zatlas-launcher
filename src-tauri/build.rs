use std::{env, fs, path::{Path, PathBuf}};

fn main() {
    // Steamworks-rs dynamically loads this library at runtime. A Windows build must never
    // succeed without staging the exact redistributable supplied by steamworks-sys.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        copy_steam_api();
    }

    tauri_build::build();
}

fn copy_steam_api() {
    println!("cargo:rerun-if-env-changed=DEP_STEAM_API_LIB_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_HOME");
    println!("cargo:rerun-if-env-changed=USERPROFILE");

    // Newer steamworks-sys releases export DEP_STEAM_API_LIB_DIR. Version 0.13.0,
    // currently pinned by Zatlas, does not, but its build script copies the same DLL
    // into its OUT_DIR. Prefer that build output, then the exact crate source as fallback.
    let source = find_steam_api().unwrap_or_else(|| {
        panic!(
            "Required steam_api64.dll was not found in the steamworks-sys build output or crate source. \
             Refusing to produce an installer without the Steamworks runtime dependency."
        )
    });
    let source_bytes = fs::read(&source).unwrap_or_else(|error| {
        panic!(
            "Required Steamworks runtime DLL cannot be read at {}: {error}",
            source.display()
        )
    });
    assert!(
        is_x64_pe(&source_bytes),
        "The steam_api64.dll supplied by steamworks-sys is not a valid x64 PE DLL: {}",
        source.display()
    );

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo did not provide CARGO_MANIFEST_DIR"),
    );
    let destination = manifest_dir.join("steam_api64.dll");
    fs::copy(&source, &destination).unwrap_or_else(|error| {
        panic!(
            "Failed to stage steam_api64.dll beside the Tauri bundle config at {}: {error}",
            destination.display()
        )
    });

    let staged_bytes = fs::read(&destination)
        .expect("steam_api64.dll was copied but could not be read back");
    assert!(
        is_x64_pe(&staged_bytes),
        "Staged steam_api64.dll failed the x64 PE verification: {}",
        destination.display()
    );
    assert_eq!(
        source_bytes.len(),
        staged_bytes.len(),
        "Staged steam_api64.dll has a different size from the steamworks-sys redistributable"
    );

    println!("cargo:rerun-if-changed={}", source.display());
    println!(
        "cargo:warning=Verified Steamworks x64 runtime DLL from {} and staged it at {}",
        source.display(),
        destination.display()
    );
}

fn find_steam_api() -> Option<PathBuf> {
    if let Some(library_dir) = env::var_os("DEP_STEAM_API_LIB_DIR").map(PathBuf::from) {
        let candidate = library_dir.join("steam_api64.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    from_dependency_build_output().or_else(from_crate_source)
}

/// Cargo's build directory contains sibling outputs for every build-script dependency.
/// The crate directory name may use either a hyphen or underscore, depending on Cargo.
fn from_dependency_build_output() -> Option<PathBuf> {
    let out = PathBuf::from(env::var_os("OUT_DIR")?);
    let build_root = out.ancestors().nth(2)?;
    for entry in fs::read_dir(build_root).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().replace('_', "-");
        if !name.starts_with("steamworks-sys-") {
            continue;
        }
        let candidate = entry.path().join("out").join("steam_api64.dll");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Fallback to the redistributable bundled in the exact steamworks-sys crate source.
fn from_crate_source() -> Option<PathBuf> {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|home| Path::new(&home).join(".cargo")))
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".cargo")))?;
    let registries = fs::read_dir(cargo_home.join("registry").join("src")).ok()?;
    for registry in registries.flatten() {
        for krate in fs::read_dir(registry.path()).ok()?.flatten() {
            if !krate.file_name().to_string_lossy().starts_with("steamworks-sys-0.13.") {
                continue;
            }
            let candidate = krate
                .path()
                .join("lib")
                .join("steam")
                .join("redistributable_bin")
                .join("win64")
                .join("steam_api64.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_x64_pe(bytes: &[u8]) -> bool {
    if bytes.get(0..2) != Some(&b"MZ"[..]) {
        return false;
    }

    let Some(offset_bytes) = bytes.get(0x3c..0x40) else {
        return false;
    };
    let pe_offset = u32::from_le_bytes(offset_bytes.try_into().expect("four-byte PE offset")) as usize;
    let Some(header) = pe_offset.checked_add(6).and_then(|end| bytes.get(pe_offset..end)) else {
        return false;
    };

    header[0] == b'P'
        && header[1] == b'E'
        && header[2] == 0
        && header[3] == 0
        && u16::from_le_bytes([header[4], header[5]]) == 0x8664
}
