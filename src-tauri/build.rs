fn main() {
    if std::env::var_os("CARGO_FEATURE_RDP_FREERDP").is_some() {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
            panic!("rdp-freerdp currently requires Windows");
        }
        let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let native = root.join("target/rdp-native/bin");
        let dll = native.join("seance-rdp.dll");
        assert!(
            dll.is_file(),
            "Run scripts/build-rdp-native.ps1 (in the client directory) first"
        );
        println!("cargo:rustc-link-search=native={}", native.display());
        println!("cargo:rustc-link-lib=dylib=seance-rdp");
        println!("cargo:rerun-if-changed={}", dll.display());
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let profile = out.ancestors().nth(3).unwrap();
        std::fs::copy(&dll, profile.join("seance-rdp.dll")).expect("copy native RDP library");
        std::fs::copy(&dll, profile.join("deps/seance-rdp.dll"))
            .expect("copy native RDP test library");
        let notices = native.join("rdp-licenses");
        println!("cargo:rerun-if-changed={}", notices.display());
        for destination in [
            profile.join("rdp-licenses"),
            profile.join("deps/rdp-licenses"),
        ] {
            std::fs::create_dir_all(&destination).expect("create native notices directory");
            for entry in std::fs::read_dir(&notices)
                .expect("native dependency notices missing; rebuild native adapter")
            {
                let entry = entry.expect("read native notice");
                std::fs::copy(entry.path(), destination.join(entry.file_name()))
                    .expect("copy native notice");
            }
        }
    }
    tauri_build::build()
}
