//! A picture of a model, drawn without the help of a graphics card: first which triangle is seen at each pixel,
//! then the light on those. All of it on every core, in bands from top to bottom.

use super::{Model, Point, dot, unit};
use rayon::prelude::*;

/// From where it is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Around the upright axis, and up from the ground, in radians.
    pub turn: f32,
    pub tilt: f32,
    /// 1 shows all of it.
    pub zoom: f32,
}

impl Default for View {
    fn default() -> Self {
        View { turn: -0.6, tilt: 0.45, zoom: 1.0 }
    }
}

const NOTHING: u32 = u32::MAX;
/// How far away the eye is, in sizes of the model.
const EYE: f32 = 4.0;

/// RGBA, premultiplied, clear where nothing is.
pub fn draw(model: &Model, view: &View, w: usize, h: usize, colour: [u8; 3]) -> Vec<u8> {
    let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
    let (st, ct) = view.turn.sin_cos();
    let (sp, cp) = view.tilt.sin_cos();
    // To the right, up, and towards the eye.
    let axes: [Point; 3] = [[ct, st, 0.0], [-st * sp, ct * sp, cp], [st * cp, -ct * cp, sp]];
    let scale = w.min(h) as f32 * 0.46 * view.zoom.clamp(0.05, 200.0);
    let (mx, my) = (w as f32 / 2.0, h as f32 / 2.0);
    let points: Vec<Point> = model.points.par_iter().with_min_len(4096).map(|p| {
        let p: Point = std::array::from_fn(|k| (p[k] - model.middle[k]) / model.reach);
        let near = dot(p, axes[2]);
        // The nearer, the larger.
        let k = scale * EYE / (EYE - near).max(0.1);
        [mx + dot(p, axes[0]) * k, my - dot(p, axes[1]) * k, near]
    }).collect();

    // Each band gets the triangles that touch it, in lists made side by side.
    let tall = (h / 48).max(16);
    let bands = h.div_ceil(tall);
    let step = (model.faces.len() / 64).max(8192);
    let lists: Vec<Vec<Vec<u32>>> = model.faces.par_chunks(step).enumerate().map(|(c, faces)| {
        let mut out = vec![vec![]; bands];
        for (i, face) in faces.iter().enumerate() {
            let [a, b, c2] = face.map(|i| points[i as usize]);
            let (left, right) = (a[0].min(b[0]).min(c2[0]), a[0].max(b[0]).max(c2[0]));
            let (top, bottom) = (a[1].min(b[1]).min(c2[1]), a[1].max(b[1]).max(c2[1]));
            // Most triangles of a large model lie between the middles of the pixels.
            let (y0, y1) = ((top - 0.5).ceil().max(0.0), (bottom - 0.5).floor().min(h as f32 - 1.0));
            let (x0, x1) = ((left - 0.5).ceil().max(0.0), (right - 0.5).floor().min(w as f32 - 1.0));
            if y0 <= y1 && x0 <= x1 {
                (y0 as usize / tall..=y1 as usize / tall).for_each(|b| out[b].push((c * step + i) as u32));
            }
        }
        out
    }).collect();

    let base = colour.map(|c| (f32::from(c) / 255.0).powf(2.2));
    let light = unit([-0.45, 0.65, 0.75]);
    let fill = unit([0.8, -0.1, 0.45]);
    let half = unit([light[0], light[1], light[2] + 1.0]);
    let mut out = vec![0u8; w * h * 4];
    out.par_chunks_mut(w * 4 * tall).enumerate().for_each(|(band, out)| {
        let first = band * tall;
        let rows = out.len() / 4 / w;
        let mut seen = vec![(f32::MIN, NOTHING); w * rows];
        for &i in lists.iter().flat_map(|l| &l[band]) {
            let [a, b, c] = model.faces[i as usize].map(|i| points[i as usize]);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if area == 0.0 {
                continue;
            }
            // How near it is, as a plane over the picture.
            let dx = ((b[2] - a[2]) * (c[1] - a[1]) - (c[2] - a[2]) * (b[1] - a[1])) / area;
            let dy = ((c[2] - a[2]) * (b[0] - a[0]) - (b[2] - a[2]) * (c[0] - a[0])) / area;
            let (top, bottom) = (a[1].min(b[1]).min(c[1]), a[1].max(b[1]).max(c[1]));
            let y0 = ((top - 0.5).ceil().max(first as f32)) as usize;
            let y1 = (bottom - 0.5).floor().min((first + rows - 1) as f32);
            if y1 < y0 as f32 {
                continue;
            }
            for y in y0..=y1 as usize {
                let at = y as f32 + 0.5;
                // Where the line through the middles of this row goes in and out.
                let (mut from, mut to) = (f32::MAX, f32::MIN);
                for (p, q) in [(a, b), (b, c), (c, a)] {
                    if (p[1] <= at) != (q[1] <= at) {
                        // Always from the same end, or two neighbours leave a gap between them.
                        let (p, q) = if p[1] < q[1] { (p, q) } else { (q, p) };
                        let x = p[0] + (at - p[1]) * (q[0] - p[0]) / (q[1] - p[1]);
                        (from, to) = (from.min(x), to.max(x));
                    }
                }
                let x0 = (from - 0.5).ceil().max(0.0);
                let x1 = (to - 0.5).ceil().min(w as f32);
                if x0 >= x1 {
                    continue;
                }
                let row = &mut seen[(y - first) * w..][x0 as usize..x1 as usize];
                let mut near = a[2] + dx * (x0 + 0.5 - a[0]) + dy * (at - a[1]);
                for pixel in row {
                    if near > pixel.0 {
                        *pixel = (near, i);
                    }
                    near += dx;
                }
            }
        }
        for (n, (pixel, (_, i))) in out.as_chunks_mut::<4>().0.iter_mut().zip(&seen).enumerate() {
            if *i == NOTHING {
                continue;
            }
            let [a, b, c] = model.faces[*i as usize].map(|i| points[i as usize]);
            let (x, y) = ((n % w) as f32 + 0.5, (n / w + first) as f32 + 0.5);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            let v = (((x - a[0]) * (c[1] - a[1]) - (y - a[1]) * (c[0] - a[0])) / area).clamp(0.0, 1.0);
            let u = (((b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])) / area).clamp(0.0, 1.0);
            let normals = &model.normals[*i as usize];
            let normal: Point = std::array::from_fn(|k| f32::from(normals[0][k]) * (1.0 - u - v) + f32::from(normals[1][k]) * v + f32::from(normals[2][k]) * u);
            let mut n = unit(axes.map(|axis| dot(normal, axis)));
            // Seen from inside, or the file has it the wrong way round.
            if n[2] < 0.0 {
                n = n.map(|v| -v);
            }
            let key = dot(n, light).max(0.0);
            let shine = dot(n, half).max(0.0).powi(40) * 0.22;
            let lit = 0.2 + 0.12 * n[1] + 0.85 * key + 0.16 * dot(n, fill).max(0.0);
            pixel.copy_from_slice(&[0, 1, 2, 3].map(|k| if k == 3 { 255 } else { ((base[k] * lit + shine).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8 }));
        }
    });
    out
}

/// The same with soft edges: four pixels are made for each.
pub fn fine(model: &Model, view: &View, w: usize, h: usize, colour: [u8; 3]) -> Vec<u8> {
    let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
    let large = draw(model, view, w * 2, h * 2, colour);
    let mut out = vec![0; w * h * 4];
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for (i, value) in row.iter_mut().enumerate() {
            let at = |dx: usize, dy: usize| u16::from(large[((y * 2 + dy) * w * 2 + i / 4 * 2 + dx) * 4 + i % 4]);
            *value = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_from_the_front() {
        let (points, faces) = super::super::tests::cube();
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("a.stl");
        std::fs::write(&path, super::super::tests::stl_of(&points, &faces)).unwrap();
        let model = super::super::read(&path).unwrap();
        let picture = draw(&model, &View { turn: 0.0, tilt: 0.0, zoom: 1.0 }, 100, 100, [90, 140, 180]);
        let row = |y: usize| picture[y * 400..][..400].chunks(4).filter(|p| p[3] == 255).count();
        // As wide as it is, without holes: 2 of a ball of √29, a little larger as it is nearer.
        let wide = 100.0 * 0.46 * 2.0 / (29f32.sqrt() / 2.0) * 4.0 / (4.0 - 1.5 / (29f32.sqrt() / 2.0));
        assert!((row(50) as f32 - wide).abs() < 2.0, "{} {wide}", row(50));
        assert_eq!((row(1), row(50)), (0, row(40)));
        // All of it is seen from everywhere, and nothing goes wrong from inside.
        for turn in 0..12 {
            let view = View { turn: turn as f32, tilt: turn as f32 / 4.0 - 1.5, zoom: 1.0 };
            let one = fine(&model, &view, 60, 60, [255; 3]);
            assert!((0..60).all(|x| one[x * 4 + 3] == 0 && one[(59 * 60 + x) * 4 + 3] == 0));
            draw(&model, &View { zoom: 1e9, ..view }, 60, 7, [255; 3]);
        }
    }
}
