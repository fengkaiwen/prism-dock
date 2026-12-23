use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=PRISMDOCK_EMBED_VENDOR_PROFILE");
    println!("cargo:rerun-if-changed=vendor-profile.embed.json");
    println!("cargo:rerun-if-changed=../../vendor-profile.embed.json");

    generate_embedded_vendor_module();
}

/// Optional compile-time vendor profile embedding for customized customer installers.
/// Default open-source builds leave `EMBEDDED_VENDOR_PROFILE_JSON = None`.
fn generate_embedded_vendor_module() {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = out_dir.join("embedded_vendor.rs");

    let candidate_path = std::env::var("PRISMDOCK_EMBED_VENDOR_PROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let local = PathBuf::from("vendor-profile.embed.json");
            if local.exists() {
                return Some(local);
            }
            let root = PathBuf::from("../../vendor-profile.embed.json");
            root.exists().then_some(root)
        });

    let code = if let Some(path) = candidate_path {
        println!("cargo:rerun-if-changed={}", path.display());
        match std::fs::read_to_string(&path) {
            Ok(json) if !json.trim().is_empty() => {
                format!(
                    "pub const EMBEDDED_VENDOR_PROFILE_JSON: Option<&str> = Some({:?});\n",
                    json
                )
            }
            Ok(_) => "pub const EMBEDDED_VENDOR_PROFILE_JSON: Option<&str> = None;\n".to_string(),
            Err(e) => {
                println!(
                    "cargo:warning=PRISMDOCK_EMBED_VENDOR_PROFILE ({}) unreadable: {}",
                    path.display(),
                    e
                );
                "pub const EMBEDDED_VENDOR_PROFILE_JSON: Option<&str> = None;\n".to_string()
            }
        }
    } else {
        "pub const EMBEDDED_VENDOR_PROFILE_JSON: Option<&str> = None;\n".to_string()
    };

    std::fs::write(&dest, code).expect("write embedded_vendor.rs");
}
