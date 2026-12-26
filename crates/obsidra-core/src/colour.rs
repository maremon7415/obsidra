//! Colours for people who work with them: how they are written, which ones a picture is made of, how often each brightness
//! is in it.

use crate::retouch::Pixels;
use rayon::prelude::*;

pub type Rgb = [u8; 3];

/// The ways to write a colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Form {
    #[default]
    Hex,
    Rgb,
    Hsl,
    Oklch,
}

impl Form {
    pub const ALL: [Form; 4] = [Form::Hex, Form::Rgb, Form::Hsl, Form::Oklch];

    pub fn label(self) -> &'static str {
        match self { Form::Hex => "HEX", Form::Rgb => "RGB", Form::Hsl => "HSL", Form::Oklch => "OKLCH" }
    }

    /// As CSS has it, which every program for design understands.
    pub fn write(self, [r, g, b, a]: [u8; 4]) -> String {
        let clear = |text: String| if a == 255 { format!("{text})") } else { format!("{text} / {}%)", (u32::from(a) * 100 + 127) / 255) };
        match self {
            Form::Hex if a == 255 => format!("#{r:02X}{g:02X}{b:02X}"),
            Form::Hex => format!("#{r:02X}{g:02X}{b:02X}{a:02X}"),
            Form::Rgb => clear(format!("rgb({r} {g} {b}")),
            Form::Hsl => {
                let (h, s, l) = hsl([r, g, b]);
                clear(format!("hsl({h:.0} {:.0}% {:.0}%", s * 100.0, l * 100.0))
            }
            Form::Oklch => {
                let [l, x, y] = oklab([r, g, b]);
                let c = x.hypot(y);
                // Grey has no hue, only what is left over from rounding.
                let h = if c < 0.0005 { 0.0 } else { y.atan2(x).to_degrees().rem_euclid(360.0) };
                clear(format!("oklch({}% {} {}", trim(format!("{:.1}", l * 100.0)), trim(format!("{:.3}", if c < 0.0005 { 0.0 } else { c })), trim(format!("{h:.1}"))))
            }
        }
    }
}

fn trim(number: String) -> String {
    number.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Hue in degrees, the others from 0 to 1.
fn hsl(c: Rgb) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((most + least) / 2.0, most - least);
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let h = if most == r { (g - b) / d } else if most == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    ((h * 60.0).rem_euclid(360.0), d / (1.0 - (2.0 * l - 1.0).abs()), l)
}

fn light(v: u8) -> f32 {
    let v = f32::from(v) / 255.0;
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// In here two colours are as far from each other as they look.
pub fn oklab(c: Rgb) -> [f32; 3] {
    let [r, g, b] = c.map(light);
    let l = (0.412_221_47 * r + 0.536_332_5 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s, 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s, 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s]
}

fn from_oklab([l, a, b]: [f32; 3]) -> Rgb {
    let x = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let y = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let z = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [4.076_741_7 * x - 3.307_711_6 * y + 0.230_969_94 * z, -1.268_438 * x + 2.609_757_4 * y - 0.341_319_4 * z, -0.004_196_086 * x - 0.703_418_6 * y + 1.707_614_7 * z].map(crate::raster::from_light)
}

fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
    // A little less for brightness: shades of one colour are one colour.
    let [l, x, y] = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    0.5 * l * l + x * x + y * y
}

/// Whether black can be read on it better than white.
pub fn is_bright(c: Rgb) -> bool {
    oklab(c)[0] > 0.65
}

/// "#rgb", "#rrggbb" or "#rrggbbaa" as channels; the alpha is let go.
pub fn hex(text: &str) -> Option<Rgb> {
    let text = text.strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(text.get(i..i + 2)?, 16).ok();
    let digit = |i: usize| u8::from_str_radix(text.get(i..i + 1)?, 16).ok().map(|d| d * 17);
    match text.len() {
        3 | 4 => Some([digit(0)?, digit(1)?, digit(2)?]),
        6 | 8 => Some([byte(0)?, byte(2)?, byte(4)?]),
        _ => None,
    }
}

/// `part` of the way from `a` toward `b`, channel by channel.
pub fn towards(a: Rgb, b: Rgb, part: f32) -> Rgb {
    std::array::from_fn(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * part).round() as u8)
}

/// The colours a picture is made of, at most `count`, and how much of it each covers. The largest comes first.
pub fn main(picture: &Pixels, count: usize) -> Vec<(Rgb, f32)> {
    const LOOKS: usize = 24_000;
    let step = ((picture.wide * picture.high / LOOKS) as f64).sqrt().ceil().max(1.0) as usize;
    let seen: Vec<[f32; 3]> = (0..picture.high).step_by(step).flat_map(|y| (0..picture.wide).step_by(step).map(move |x| (x, y))).filter_map(|(x, y)| picture.colour(x, y)).filter(|c| c[3] > 127).map(|[r, g, b, _]| oklab([r, g, b])).collect();
    let Some(first) = seen.first() else { return vec![] };
    // Each new middle is the colour that is farthest from all others, but only one that is there more than once: the
    // share of a colour counts as well as its distance.
    let mut middles = vec![*first];
    let mut nearest = vec![f32::MAX; seen.len()];
    let more = count * 2;
    while middles.len() < more {
        let last = *middles.last().unwrap_or(first);
        nearest.iter_mut().zip(&seen).for_each(|(n, c)| *n = n.min(apart(*c, last)));
        // Without chance, so that the same picture always has the same colours: the middle of the far half.
        let whole: f32 = nearest.iter().sum();
        if whole < 1e-4 {
            break;
        }
        let mut left = whole * 0.61 * (middles.len() as f32 * 0.37 + 0.2).fract().max(0.1);
        let at = nearest.iter().position(|n| {
            left -= n;
            left <= 0.0
        });
        middles.push(seen[at.unwrap_or(0)]);
    }
    let mut parts = vec![0usize; middles.len()];
    for _ in 0..12 {
        let mut sums = vec![[0f32; 3]; middles.len()];
        parts.fill(0);
        for c in &seen {
            let at = (0..middles.len()).min_by(|a, b| apart(*c, middles[*a]).total_cmp(&apart(*c, middles[*b]))).unwrap_or(0);
            (0..3).for_each(|i| sums[at][i] += c[i]);
            parts[at] += 1;
        }
        for (i, m) in middles.iter_mut().enumerate().filter(|(i, _)| parts[*i] > 0) {
            *m = sums[i].map(|s| s / parts[i] as f32);
        }
    }
    let mut all: Vec<_> = middles.into_iter().zip(parts).filter(|(_, n)| *n > 0).collect();
    all.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    // What looks the same is said once.
    let mut out: Vec<([f32; 3], usize)> = vec![];
    for (c, n) in all {
        match out.iter_mut().find(|(o, _)| apart(*o, c) < 0.008) {
            Some((_, all)) => *all += n,
            None => out.push((c, n)),
        }
    }
    // Small spots of a strong colour are what people remember of a picture.
    let weight = |(c, n): &([f32; 3], usize)| (*n as f32 / seen.len() as f32).sqrt() * (0.5 + c[1].hypot(c[2]) * 3.0);
    out.sort_by(|a, b| weight(b).total_cmp(&weight(a)));
    out.truncate(count);
    out.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    out.into_iter().map(|(c, n)| (from_oklab(c), n as f32 / seen.len() as f32)).collect()
}

/// How many pixels have each value: red, green, blue, and how bright they are.
pub fn counts(picture: &Pixels) -> [[u32; 256]; 4] {
    // A few million pixels say as much as all.
    let step = (picture.wide * picture.high / 4_000_000).max(1);
    let one = || [[0u32; 256]; 4];
    let row = |mut sum: [[u32; 256]; 4], y: usize| {
        for [r, g, b, a] in (0..picture.wide).step_by(step).filter_map(|x| picture.colour(x, y)) {
            if a > 0 {
                let bright = (u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8;
                [r, g, b, bright as u8].iter().zip(&mut sum).for_each(|(v, s)| s[usize::from(*v)] += 1);
            }
        }
        sum
    };
    (0..picture.high).into_par_iter().fold(one, row).reduce(one, |mut a, b| {
        a.iter_mut().flatten().zip(b.iter().flatten()).for_each(|(a, b)| *a += b);
        a
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_css_writes_them() {
        let all = |c| Form::ALL.map(|f| f.write(c));
        assert_eq!(all([255, 0, 0, 255]), ["#FF0000", "rgb(255 0 0)", "hsl(0 100% 50%)", "oklch(62.8% 0.258 29.2)"]);
        assert_eq!(all([51, 102, 204, 128]), ["#3366CC80", "rgb(51 102 204 / 50%)", "hsl(220 60% 50% / 50%)", "oklch(53.2% 0.168 262.3 / 50%)"]);
        assert_eq!(all([128, 128, 128, 255])[2..], ["hsl(0 0% 50%)", "oklch(60% 0 0)"]);
        for c in [[1, 2, 3], [250, 128, 7], [0, 255, 255], [90, 10, 200]] {
            assert_eq!(from_oklab(oklab(c)), c);
        }
        assert!(is_bright([255, 220, 0]) && !is_bright([0, 0, 255]));
    }

    #[test]
    fn hex_and_towards() {
        assert_eq!(hex("#2F9C86"), Some([0x2f, 0x9c, 0x86]));
        assert_eq!(hex("#abc"), Some([0xaa, 0xbb, 0xcc]));
        assert_eq!(hex("#3366cc80"), Some([0x33, 0x66, 0xcc]));
        assert_eq!(hex("3366cc"), None);
        assert_eq!(hex("#12"), None);
        assert_eq!(hex("#gggggg"), None);
        assert_eq!(towards([0, 0, 0], [255, 255, 255], 0.5), [128, 128, 128]);
        assert_eq!(towards([10, 20, 30], [20, 40, 60], 0.0), [10, 20, 30]);
        assert_eq!(towards([10, 20, 30], [20, 40, 60], 1.0), [20, 40, 60]);
    }

    #[test]
    fn what_a_picture_is_made_of() {
        // Three quarters blue, nearly a quarter grey, a small red spot, and parts that can't be seen.
        let bytes = (0..10_000).flat_map(|i| match i { 0..7300 => [20, 60, 200, 255], 7300..9600 => [128, 128, 128, 255], 9600..9800 => [230, 20, 20, 255], _ => [0, 255, 0, 0] }).collect();
        let picture = Pixels::new(bytes, (100, 100), 400, 4, 1).unwrap();
        let found = main(&picture, 6);
        assert_eq!(found.iter().map(|f| f.0).collect::<Vec<_>>(), [[20, 60, 200], [128, 128, 128], [230, 20, 20]]);
        assert!((found[0].1 - 0.745).abs() < 0.01);
        let counts = counts(&picture);
        assert_eq!((counts[0][20], counts[1][128], counts[2][20], counts[1][255]), (7300, 2300, 200, 0));
        assert!(main(&Pixels::new(vec![0; 16], (2, 2), 8, 4, 1).unwrap(), 5).is_empty());
    }
}
