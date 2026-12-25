use std::{env, fs, path::PathBuf};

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

    // steamworks-sys declares the steam_api links key and exports its output directory
    // through cargo:lib_dir. Cargo exposes it as DEP_STEAM_API_LIB_DIR to direct dependents.
    let library_dir = env::var_os("DEP_STEAM_API_LIB_DIR")
        .map(PathBuf::from)
        .expect(
            "steamworks-sys did not export DEP_STEAM_API_LIB_DIR; refusing to build Zatlas without Steamworks runtime files",
        );
    let source = library_dir.join("steam_api64.dll");
    let source_bytes = fs::read(&source).unwrap_or_else(|error| {
        panic!(
            "Required Steamworks runtime DLL is missing at {}: {error}",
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
    println!("cargo:warning=Verified Steamworks x64 runtime DLL staged at {}", destination.display());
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
