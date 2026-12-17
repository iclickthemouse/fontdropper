//! Writes the app icon as a macOS .icns (for the .app bundle) or a .png.
//!
//!     cargo run --release --example make_icns -- FontDropper.icns
//!     cargo run --release --example make_icns -- icon.png [size]

use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;

/// macOS icons sit inside a margin: the artwork is 824 of 1024 pixels.
const MAC_ARTWORK_SCALE: f32 = 824.0 / 1024.0;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(out) = args.first() else {
        eprintln!("usage: make_icns OUT.icns | OUT.png [SIZE]");
        std::process::exit(2);
    };
    let bytes = if out.to_lowercase().ends_with(".png") {
        let size = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(512);
        png(size, &fontdropper::icon::icon_rgba(size))
    } else {
        icns()
    };
    std::fs::write(out, bytes).expect("write icon");
}

/// The icon at `size`, with the margin macOS icons use.
fn mac_icon(size: u32) -> Vec<u8> {
    let inner = ((size as f32 * MAC_ARTWORK_SCALE).round() as u32).max(1);
    let art = fontdropper::icon::icon_rgba(inner);
    let offset = (size - inner) / 2;
    let mut px = vec![0u8; (size * size * 4) as usize];
    for y in 0..inner {
        let src = (y * inner * 4) as usize;
        let dst = (((y + offset) * size + offset) * 4) as usize;
        px[dst..dst + (inner * 4) as usize].copy_from_slice(&art[src..src + (inner * 4) as usize]);
    }
    px
}

fn icns() -> Vec<u8> {
    // PNG-backed icon types and their pixel sizes.
    let types: [(&[u8; 4], u32); 10] = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic07", 128),
        (b"ic13", 256),
        (b"ic08", 256),
        (b"ic14", 512),
        (b"ic09", 512),
        (b"ic10", 1024),
    ];
    let mut body = Vec::new();
    for (ty, size) in types {
        let data = png(size, &mac_icon(size));
        body.extend_from_slice(ty);
        body.extend_from_slice(&(data.len() as u32 + 8).to_be_bytes());
        body.extend_from_slice(&data);
    }
    let mut out = b"icns".to_vec();
    out.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// A minimal RGBA PNG encoder.
fn png(size: u32, rgba: &[u8]) -> Vec<u8> {
    let row = (size * 4) as usize;
    let mut raw = Vec::with_capacity((row + 1) * size as usize);
    for line in rgba.chunks(row) {
        raw.push(0); // no filter
        raw.extend_from_slice(line);
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
    z.write_all(&raw).unwrap();
    let idat = z.finish().unwrap();

    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(ty);
    out.extend_from_slice(data);
    let mut crc = crc32fast::Hasher::new();
    crc.update(ty);
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}
