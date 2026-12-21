use std::io::Write;
use std::path::Path;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(embedded_pdfium)");
    println!("cargo:rerun-if-changed=libs/pdfium.dll");
    println!("cargo:rerun-if-changed=libs/libpdfium.so");
    println!("cargo:rerun-if-changed=assets/app_icon.ico");

    // Compress & embed platform PDFium library into the single standalone executable
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let lib_src = if target_os == "windows" {
        Path::new("libs/pdfium.dll")
    } else {
        Path::new("libs/libpdfium.so")
    };
    if lib_src.is_file() {
        let raw = std::fs::read(lib_src).expect("failed to read libs/pdfium library");
        let hash = format!("{:016x}", fnv1a_64(&raw));
        let mut encoder = flate2::write::ZlibEncoder::new(
            Vec::with_capacity(raw.len() / 2),
            flate2::Compression::best(),
        );
        encoder
            .write_all(&raw)
            .expect("failed to compress pdfium library");
        let compressed = encoder
            .finish()
            .expect("failed to finish pdfium compression");

        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR not set");
        let out_path = Path::new(&out_dir).join("pdfium.zlib");
        std::fs::write(&out_path, &compressed).expect("failed to write OUT_DIR/pdfium.zlib");

        println!("cargo:rustc-cfg=embedded_pdfium");
        println!("cargo:rustc-env=EMBEDDED_PDFIUM_LEN={}", raw.len());
        println!("cargo:rustc-env=EMBEDDED_PDFIUM_HASH={hash}");
    }

    #[cfg(windows)]
    {
        // GPUI debug builds require more than Windows MSVC's default 1 MB main thread stack.
        println!("cargo:rustc-link-arg=/STACK:8388608");
        if Path::new("assets/app_icon.ico").exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon("assets/app_icon.ico");
            res.set("ProductName", "Tron PDF Viewer");
            res.set("FileDescription", "Tron PDF Viewer & Editor v1.6 (GPUI Pure Rust)");
            res.set("CompanyName", "Tron");
            res.set("LegalCopyright", "Copyright (c) 2026 Tron");
            res.set("ProductVersion", "1.6.0.0");
            res.set("FileVersion", "1.6.0.0");
            if let Err(e) = res.compile() {
                println!("cargo:warning=Failed to compile Windows resources: {e}");
            }
        }
    }
}
