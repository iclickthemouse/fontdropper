use std::io::Write;
use std::path::PathBuf;

#[allow(dead_code)]
#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The bundled unrar library uses the Windows crypto API for its random numbers.
    println!("cargo:rustc-link-lib=advapi32");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("FontDropper.ico");
    write_ico(&ico, &[16, 20, 24, 32, 40, 48, 64, 128, 256]).expect("write icon");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().unwrap());
    res.set("ProductName", "FontDropper");
    res.set("FileDescription", "FontDropper - drag-and-drop font installer");
    if let Err(e) = res.compile() {
        // No resource compiler available: the app still works, just without an .exe icon.
        println!("cargo:warning=couldn't embed the app icon: {e}");
    }
}

/// Writes a multi-size .ico using 32-bit BMP images.
fn write_ico(path: &std::path::Path, sizes: &[u32]) -> std::io::Result<()> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bmp_entry(s)).collect();
    let mut f = std::fs::File::create(path)?;
    f.write_all(&[0, 0, 1, 0])?;
    f.write_all(&(sizes.len() as u16).to_le_bytes())?;
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&s, img) in sizes.iter().zip(&images) {
        let dim = if s >= 256 { 0 } else { s as u8 };
        f.write_all(&[dim, dim, 0, 0])?;
        f.write_all(&1u16.to_le_bytes())?;
        f.write_all(&32u16.to_le_bytes())?;
        f.write_all(&(img.len() as u32).to_le_bytes())?;
        f.write_all(&offset.to_le_bytes())?;
        offset += img.len() as u32;
    }
    for img in &images {
        f.write_all(img)?;
    }
    Ok(())
}

fn bmp_entry(size: u32) -> Vec<u8> {
    let rgba = icon::icon_rgba(size);
    let mut v = Vec::new();
    v.extend_from_slice(&40u32.to_le_bytes());
    v.extend_from_slice(&(size as i32).to_le_bytes());
    v.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&32u16.to_le_bytes());
    v.extend_from_slice(&[0u8; 24]);
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            v.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    let mask_row = size.div_ceil(32) * 4;
    v.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    v
}
