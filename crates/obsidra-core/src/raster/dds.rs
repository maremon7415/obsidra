//! The textures of games: DDS, plain or in the blocks that graphics cards read.

use super::*;
use rayon::prelude::*;

/// Bytes of a block of 4 by 4 pixels, and which way they are packed.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// Which of the seven, and whether its numbers may be below zero.
    Bc(u8, bool),
    /// Bits, and where red, green, blue and alpha are in them.
    Plain(usize, [u32; 4]),
    /// Four halves.
    Light,
}

pub fn read(file: &mut (impl Read + Seek), want: usize) -> Option<Raster> {
    let head: [u8; 128] = array(file)?;
    let number = |at| le(&head, at, 4);
    let (high, wide) = (number(12)? as usize, number(16)? as usize);
    let flags = number(80)?;
    let way = match &head[84..88] {
        _ if flags & 4 == 0 => {
            let bits = number(88)? as usize;
            let mut masks = [number(92)? as u32, number(96)? as u32, number(100)? as u32, if flags & 1 != 0 { number(104)? as u32 } else { 0 }];
            // Only grey, or only alpha.
            if flags & 0x20000 != 0 || masks[1] == 0 && masks[2] == 0 {
                masks = [masks[0], masks[0], masks[0], masks[3]];
            }
            Way::Plain(bits, masks)
        }
        b"DXT1" => Way::Bc(1, false),
        b"DXT2" | b"DXT3" => Way::Bc(2, false),
        b"DXT4" | b"DXT5" | b"RXGB" => Way::Bc(3, false),
        b"ATI1" | b"BC4U" => Way::Bc(4, false),
        b"BC4S" => Way::Bc(4, true),
        b"BC5S" => Way::Bc(5, true),
        b"ATI2" | b"BC5U" => Way::Bc(5, false),
        [113, 0, 0, 0] => Way::Light,
        b"DX10" => {
            let more: [u8; 20] = array(file)?;
            match le(&more, 0, 4)? {
                70..=72 => Way::Bc(1, false),
                73..=75 => Way::Bc(2, false),
                76..=78 => Way::Bc(3, false),
                79 | 80 => Way::Bc(4, false),
                81 => Way::Bc(4, true),
                84 => Way::Bc(5, true),
                96 => Way::Bc(6, true),
                82 | 83 => Way::Bc(5, false),
                94 | 95 => Way::Bc(6, false),
                97..=99 => Way::Bc(7, false),
                10 => Way::Light,
                27..=29 => Way::Plain(32, [0xff, 0xff00, 0xff_0000, 0xff00_0000]),
                87 | 90 | 91 => Way::Plain(32, [0xff_0000, 0xff00, 0xff, 0xff00_0000]),
                88 | 92 | 93 => Way::Plain(32, [0xff_0000, 0xff00, 0xff, 0]),
                85 => Way::Plain(16, [0xf800, 0x7e0, 0x1f, 0]),
                61 => Way::Plain(8, [0xff, 0xff, 0xff, 0]),
                _ => return None,
            }
        }
        _ => return None,
    };
    let mut out = Shrink::new(wide, high, 4, want)?;
    let light = Light::new();
    let mut row = vec![0u8; wide * 4];
    match way {
        Way::Bc(kind, signed) => {
            let one = if matches!(kind, 1 | 4) { 8 } else { 16 };
            let across = wide.div_ceil(4);
            // Several rows of blocks at once.
            const BAND: usize = 16;
            for first in (0..high.div_ceil(4)).step_by(BAND) {
                let rows = BAND.min(high.div_ceil(4) - first);
                let mut packed = vec![0; across * one * rows];
                let got = fill(file, &mut packed);
                if got == 0 {
                    return (first > 0).then(|| out.done().plain());
                }
                let mut pixels = vec![0u8; across * 16 * 4 * rows];
                pixels.par_chunks_exact_mut(across * 64).zip(packed.par_chunks_exact(across * one)).for_each(|(to, from)| {
                    from.chunks_exact(one).enumerate().for_each(|(i, b)| unpack((kind, signed), b, &mut to[i * 16..], across * 16, &light));
                });
                for (k, line) in pixels.chunks_exact(across * 16).enumerate() {
                    if first * 4 + k < high {
                        out.row(first * 4 + k, &line[..wide * 4]);
                    }
                }
            }
        }
        Way::Plain(bits, masks) => {
            let bytes = bits / 8;
            if !matches!(bits, 8 | 16 | 24 | 32) {
                return None;
            }
            let mut line = vec![0; wide * bytes];
            for y in 0..high {
                if fill(file, &mut line) == 0 {
                    break;
                }
                for (p, o) in line.chunks_exact(bytes).zip(row.as_chunks_mut::<4>().0) {
                    let v = le(p, 0, bytes)? as u32;
                    let part = |m: u32| if m == 0 { 0 } else { (u64::from((v & m) >> m.trailing_zeros()) * 255 / u64::from(m >> m.trailing_zeros())) as u8 };
                    *o = [part(masks[0]), part(masks[1]), part(masks[2]), if masks[3] == 0 { 255 } else { part(masks[3]) }];
                }
                out.row(y, &row);
            }
        }
        Way::Light => {
            let mut line = vec![0; wide * 8];
            for y in 0..high {
                if fill(file, &mut line) == 0 {
                    break;
                }
                for (p, o) in line.as_chunks::<8>().0.iter().zip(row.as_chunks_mut::<4>().0) {
                    let v: [f32; 4] = std::array::from_fn(|i| half(u16::from_le_bytes([p[i * 2], p[i * 2 + 1]])));
                    *o = [light.of(v[0]), light.of(v[1]), light.of(v[2]), (v[3].clamp(0.0, 1.0) * 255.0) as u8];
                }
                out.row(y, &row);
            }
        }
    }
    Some(out.done().plain())
}

/// A block into four rows of `pitch` bytes.
fn unpack((kind, signed): (u8, bool), b: &[u8], to: &mut [u8], pitch: usize, light: &Light) {
    let mut put = |x: usize, y: usize, c: [u8; 4]| to[y * pitch + x * 4..][..4].copy_from_slice(&c);
    // Those with a sign have nothing in the middle.
    let from_zero = |v: u8| if signed { v.wrapping_add(128) } else { v };
    match kind {
        4 => {
            let mut grey = [0; 16];
            bcdec_rs::bc4(b, &mut grey, 4, signed);
            grey = grey.map(from_zero);
            (0..16).for_each(|i| put(i % 4, i / 4, [grey[i], grey[i], grey[i], 255]));
        }
        5 => {
            let mut two = [0; 32];
            bcdec_rs::bc5(b, &mut two, 8, signed);
            two = two.map(from_zero);
            // The third side of a direction follows from the other two.
            for i in 0..16 {
                let (x, y) = (f32::from(two[i * 2]) / 127.5 - 1.0, f32::from(two[i * 2 + 1]) / 127.5 - 1.0);
                let z = (1.0 - x * x - y * y).max(0.0).sqrt();
                put(i % 4, i / 4, [two[i * 2], two[i * 2 + 1], ((z + 1.0) * 127.5) as u8, 255]);
            }
        }
        6 => {
            let mut wide = [0f32; 48];
            bcdec_rs::bc6h_float(b, &mut wide, 12, signed);
            (0..16).for_each(|i| put(i % 4, i / 4, [light.of(wide[i * 3]), light.of(wide[i * 3 + 1]), light.of(wide[i * 3 + 2]), 255]));
        }
        _ => {
            let made = match kind { 1 => bcdec_rs::bc1, 2 => bcdec_rs::bc2, 3 => bcdec_rs::bc3, _ => bcdec_rs::bc7 };
            made(b, to, pitch);
        }
    }
}
