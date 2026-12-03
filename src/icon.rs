//! Draws the app icon (a power symbol) and encodes it as an uncompressed PNG,
//! so the iOS home-screen icons need no image tooling or binary files.

const BACKGROUND: [f32; 3] = [27.0, 31.0, 42.0];
const FOREGROUND: [f32; 3] = [255.0, 145.0, 64.0];

/// Coverage of the power symbol at a point in unit coordinates (0..1, y down).
fn inside(x: f32, y: f32) -> bool {
    let (dx, dy) = (x - 0.5, y - 0.53);
    let r = (dx * dx + dy * dy).sqrt();
    // The ring, open at the top where the bar goes.
    let gap = dy < 0.0 && dx.abs() < 0.13;
    let ring = (0.22..=0.29).contains(&r) && !gap;
    let bar = (x - 0.5).abs() <= 0.035 && (0.17..=0.5).contains(&y);
    ring || bar
}

pub fn pixels(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let mut out = Vec::with_capacity((size * size * 3) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    hits += u32::from(inside(x, y));
                }
            }
            let t = hits as f32 / (SAMPLES * SAMPLES) as f32;
            for c in 0..3 {
                out.push((BACKGROUND[c] + (FOREGROUND[c] - BACKGROUND[c]) * t).round() as u8);
            }
        }
    }
    out
}

pub fn png(size: u32) -> Vec<u8> {
    encode(size, size, &pixels(size))
}

/// 8-bit RGB PNG using stored (uncompressed) deflate blocks.
pub fn encode(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let row = width as usize * 3;
    assert_eq!(rgb.len(), row * height as usize);
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks(row) {
        raw.push(0); // Filter: none.
        raw.extend_from_slice(line);
    }

    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(0xffff).peekable();
    if blocks.peek().is_none() {
        zlib.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [
        (b"IHDR", &ihdr[..]),
        (b"IDAT", &zlib[..]),
        (b"IEND", &[][..]),
    ] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    }
    png
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    }

    #[test]
    fn encodes_a_well_formed_png() {
        let png = png(180);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 180);
        assert!(png.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]));
        // Every chunk's CRC covers its type and data.
        let mut at = 8;
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let crc = u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap());
            assert_eq!(crc32(&png[at + 4..at + 8 + len]), crc);
            at += 12 + len;
        }
        assert_eq!(at, png.len());
    }

    #[test]
    fn draws_the_symbol_over_the_background() {
        let size = 64;
        let px = pixels(size);
        let at = |x: u32, y: u32| &px[((y * size + x) * 3) as usize..][..3];
        assert_eq!(at(0, 0), [27, 31, 42]);
        assert_eq!(at(32, 20), [255, 145, 64]); // The bar.
    }
}
