//! DrawingML: the colours, fills, lines and forms that Word, Excel and PowerPoint share.

use super::markup::Node;
use super::pack::{Links, Pack};
use super::shape::{self, Fill, Seg, Shape, Stroke};
use super::{Doc, Rgb, Source};
use std::collections::HashMap;

pub const EMU: f32 = 12700.0;

#[derive(Clone, Debug)]
pub struct Theme {
    colours: HashMap<String, Rgb>,
    /// How a master renames them: "tx1" is "dk1".
    pub map: HashMap<String, String>,
    pub major: String,
    pub minor: String,
    fills: Vec<Node>,
    backs: Vec<Node>,
    lines: Vec<Node>,
}

impl Default for Theme {
    fn default() -> Self {
        let colours = [
            ("dk1", 0x000000), ("lt1", 0xFFFFFF), ("dk2", 0x44546A), ("lt2", 0xE7E6E6), ("accent1", 0x4472C4), ("accent2", 0xED7D31),
            ("accent3", 0xA5A5A5), ("accent4", 0xFFC000), ("accent5", 0x5B9BD5), ("accent6", 0x70AD47), ("hlink", 0x0563C1), ("folHlink", 0x954F72),
        ];
        let map = [("tx1", "dk1"), ("bg1", "lt1"), ("tx2", "dk2"), ("bg2", "lt2"), ("text1", "dk1"), ("background1", "lt1"), ("text2", "dk2"), ("background2", "lt2"),
            ("dark1", "dk1"), ("light1", "lt1"), ("dark2", "dk2"), ("light2", "lt2"), ("hyperlink", "hlink"), ("followedHyperlink", "folHlink")];
        Theme {
            colours: colours.map(|(n, c)| (n.to_owned(), rgb(c))).into(),
            map: map.map(|(a, b)| (a.to_owned(), b.to_owned())).into(),
            major: "Calibri Light".into(),
            minor: "Calibri".into(),
            fills: vec![],
            backs: vec![],
            lines: vec![],
        }
    }
}

pub fn rgb(c: u32) -> Rgb {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// "4472C4", or None for "auto" and what is no colour.
pub fn hex(text: &str) -> Option<Rgb> {
    let text = text.trim().trim_start_matches('#');
    let text = if text.len() == 8 { text.get(2..)? } else { text };
    if text.len() == 3 {
        let n = u32::from_str_radix(text, 16).ok()?;
        return Some([(n >> 8 & 15) as u8 * 17, (n >> 4 & 15) as u8 * 17, (n & 15) as u8 * 17]);
    }
    (text.len() == 6).then(|| u32::from_str_radix(text, 16).ok().map(rgb))?
}

impl Theme {
    pub fn read(pack: &mut Pack, part: &str) -> Theme {
        let mut theme = Theme::default();
        let Some(tree) = pack.tree(part) else { return theme };
        let Some(all) = tree.kid("themeElements") else { return theme };
        for c in all.kid("clrScheme").iter().flat_map(|s| &s.kids) {
            let value = c.val("srgbClr").or_else(|| c.kid("sysClr").and_then(|s| s.attr("lastClr")));
            if let Some(c1) = value.and_then(hex) {
                theme.colours.insert((*c.name).into(), c1);
            }
        }
        let face = |kind: &str| all.at(&["fontScheme", kind, "latin"]).and_then(|f| f.attr("typeface")).filter(|f| !f.is_empty()).map(str::to_owned);
        theme.major = face("majorFont").unwrap_or(theme.major);
        theme.minor = face("minorFont").unwrap_or(theme.minor);
        let list = |name: &str| all.at(&["fmtScheme", name]).map(|l| l.kids.iter().filter(|k| !k.is_text()).cloned().collect::<Vec<_>>()).unwrap_or_default();
        theme.fills = list("fillStyleLst");
        theme.backs = list("bgFillStyleLst");
        theme.lines = list("lnStyleLst");
        theme
    }

    pub fn colour(&self, name: &str) -> Option<Rgb> {
        let name = self.map.get(name).map_or(name, String::as_str);
        self.colours.get(name).copied()
    }

    /// Colours for one thing after another; past the sixth they get darker.
    pub fn accent(&self, i: usize) -> Rgb {
        let base = self.colours.get(&format!("accent{}", i % 6 + 1)).copied().unwrap_or([68, 114, 196]);
        let k = [1.0, 0.7, 0.85, 0.55][i / 6 % 4];
        base.map(|c| (c as f32 * k) as u8)
    }

    /// "+mn-lt" and "+mj-lt" stand for the fonts of the theme.
    pub fn font(&self, name: &str) -> String {
        match name.strip_prefix('+') {
            Some(n) if n.starts_with("mj") => self.major.clone(),
            Some(_) => self.minor.clone(),
            None => name.to_owned(),
        }
    }

    /// In sheets the colours have numbers, the first two pairs swapped.
    pub fn numbered(&self, i: usize) -> Option<Rgb> {
        let name = ["lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"].get(i)?;
        self.colours.get(*name).copied()
    }
}

pub fn to_hsl(c: Rgb) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let (high, low) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((high + low) / 2.0, high - low);
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 { d / (2.0 - high - low) } else { d / (high + low) };
    let h = if high == r { (g - b) / d + if g < b { 6.0 } else { 0.0 } } else if high == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h / 6.0, s, l)
}

pub fn from_hsl(h: f32, s: f32, l: f32) -> Rgb {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let one = |t: f32| {
        let t = t.rem_euclid(1.0);
        let v = if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t } else if t < 0.5 { q } else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 } else { p };
        (v * 255.0).round() as u8
    };
    [one(h + 1.0 / 3.0), one(h), one(h - 1.0 / 3.0)]
}

/// Lighter for a positive tint, darker for a negative one, as sheets write it.
pub fn tinted(c: Rgb, tint: f32) -> Rgb {
    if tint == 0.0 || !tint.is_finite() {
        return c;
    }
    let (h, s, l) = to_hsl(c);
    from_hsl(h, s, if tint < 0.0 { l * (1.0 + tint) } else { l * (1.0 - tint) + tint })
}

/// The colour inside a node, and how solid it is. `own` is what "phClr" stands for.
pub fn colour(node: &Node, theme: &Theme, own: Option<Rgb>) -> Option<(Rgb, f32)> {
    let (c, mut out) = node.kids.iter().find_map(|c| {
        let value = c.attr("val").unwrap_or_default();
        let found = match &*c.name {
            "srgbClr" => hex(value),
            "schemeClr" if value == "phClr" => own,
            "schemeClr" => theme.colour(value),
            "sysClr" => c.attr("lastClr").and_then(hex).or(Some(if value.contains("indow") && !value.contains("Text") { [255; 3] } else { [0; 3] })),
            "prstClr" => named(value),
            "scrgbClr" => Some(["r", "g", "b"].map(|n| (c.num(n).unwrap_or(0.0) / 100_000.0).clamp(0.0, 1.0).powf(1.0 / 2.2).mul_add(255.0, 0.0) as u8)),
            "hslClr" => Some(from_hsl(c.num("hue").unwrap_or(0.0) / 21_600_000.0, c.num("sat").unwrap_or(0.0) / 100_000.0, c.num("lum").unwrap_or(0.0) / 100_000.0)),
            _ => None,
        }?;
        Some((c, found))
    })?;
    let mut solid = 1.0;
    for change in &c.kids {
        let k = change.num("val").unwrap_or(100_000.0) / 100_000.0;
        let (h, s, l) = to_hsl(out);
        out = match &*change.name {
            "alpha" => {
                solid = k.clamp(0.0, 1.0);
                out
            }
            "lumMod" => from_hsl(h, s, l * k),
            "lumOff" => from_hsl(h, s, l + k),
            "satMod" => from_hsl(h, s * k, l),
            "satOff" => from_hsl(h, s + k, l),
            "hueMod" => from_hsl(h * k, s, l),
            "shade" => out.map(|v| (v as f32 * k.clamp(0.0, 1.0)) as u8),
            "tint" => out.map(|v| (255.0 - (255.0 - v as f32) * k.clamp(0.0, 1.0)) as u8),
            "inv" => out.map(|v| 255 - v),
            "gray" => [(l * 255.0) as u8; 3],
            _ => out,
        };
    }
    Some((out, solid))
}

/// The names of the web, which office programs use too.
pub fn named(name: &str) -> Option<Rgb> {
    const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc bisque ffe4c4 black 000000 blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 cadetblue 5f9ea0 chartreuse 7fff00 chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc crimson dc143c cyan 00ffff darkblue 00008b darkcyan 008b8b darkgoldenrod b8860b darkgray a9a9a9 darkgreen 006400 darkgrey a9a9a9 darkkhaki bdb76b darkmagenta 8b008b darkolivegreen 556b2f darkorange ff8c00 darkorchid 9932cc darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 darkyellow 808000 deeppink ff1493 deepskyblue 00bfff dimgray 696969 dimgrey 696969 dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 fuchsia ff00ff gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 goldenrod daa520 gray 808080 grey 808080 green 008000 greenyellow adff2f honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 ivory fffff0 khaki f0e68c lavender e6e6fa lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 lightcyan e0ffff lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgreen 90ee90 lightgrey d3d3d3 lightpink ffb6c1 lightsalmon ffa07a lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 lightslategrey 778899 lightsteelblue b0c4de lightyellow ffffe0 lime 00ff00 limegreen 32cd32 linen faf0e6 magenta ff00ff maroon 800000 mediumaquamarine 66cdaa mediumblue 0000cd mediumorchid ba55d3 mediumpurple 9370db mediumseagreen 3cb371 mediumslateblue 7b68ee mediumspringgreen 00fa9a mediumturquoise 48d1cc mediumvioletred c71585 midnightblue 191970 mintcream f5fffa mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead navy 000080 oldlace fdf5e6 olive 808000 olivedrab 6b8e23 orange ffa500 orangered ff4500 orchid da70d6 palegoldenrod eee8aa palegreen 98fb98 paleturquoise afeeee palevioletred db7093 papayawhip ffefd5 peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd powderblue b0e0e6 purple 800080 rebeccapurple 663399 red ff0000 rosybrown bc8f8f royalblue 4169e1 saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 seashell fff5ee sienna a0522d silver c0c0c0 skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa springgreen 00ff7f steelblue 4682b4 tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 violet ee82ee wheat f5deb3 white ffffff whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";
    let name = name.to_ascii_lowercase();
    // DrawingML shortens "dark", "light" and "medium".
    let long = ["dk", "lt", "med"].into_iter().zip(["dark", "light", "medium"]).find_map(|(s, l)| Some(format!("{l}{}", name.strip_prefix(s)?)));
    let find = |wanted: &str| {
        let mut words = NAMES.split(' ');
        while let (Some(n), Some(c)) = (words.next(), words.next()) {
            if n == wanted {
                return hex(c);
            }
        }
        None
    };
    find(&name).or_else(|| find(&long?))
}

pub struct Dml<'a> {
    pub theme: &'a Theme,
    pub links: &'a Links,
}

impl Dml<'_> {
    fn picture(&self, blip: &Node, doc: &mut Doc) -> Option<u32> {
        // A drawing in SVG has a picture beside it for programs that can't draw it, and we can't always either.
        let part = self.links.part(blip.attr("embed")?)?;
        Some(doc.picture(Source::Zip(part.into())))
    }

    /// The fill that is a child of this node. None when nothing is said about it.
    pub fn fill(&self, node: &Node, own: Option<Rgb>, doc: &mut Doc) -> Option<Fill> {
        node.kids.iter().find_map(|f| self.one_fill(f, own, doc))
    }

    fn one_fill(&self, f: &Node, own: Option<Rgb>, doc: &mut Doc) -> Option<Fill> {
        Some(match &*f.name {
            "noFill" => Fill::None,
            "solidFill" => colour(f, self.theme, own).map_or(Fill::None, |(c, a)| Fill::Solid(c, a)),
            "pattFill" => {
                let (a, b) = (f.kid("fgClr").and_then(|c| colour(c, self.theme, own)), f.kid("bgClr").and_then(|c| colour(c, self.theme, own)));
                let (a, b) = (a.unwrap_or(([0; 3], 1.0)), b.unwrap_or(([255; 3], 1.0)));
                Fill::Solid(std::array::from_fn(|i| ((a.0[i] as u16 + 2 * b.0[i] as u16) / 3) as u8), a.1.max(b.1))
            }
            "gradFill" => {
                let mut stops: Vec<(f32, Rgb, f32)> = f.kid("gsLst").iter().flat_map(|l| l.each("gs")).take(32).filter_map(|s| colour(s, self.theme, own).map(|(c, a)| ((s.num("pos").unwrap_or(0.0) / 100_000.0).clamp(0.0, 1.0), c, a))).collect();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                match stops.len() {
                    0 => Fill::None,
                    1 => Fill::Solid(stops[0].1, stops[0].2),
                    _ => Fill::Gradient(stops, if f.kid("path").is_some() { None } else { Some(f.kid("lin").and_then(|l| l.num("ang")).unwrap_or(0.0) / 60_000.0) }),
                }
            }
            "blipFill" => Fill::Picture(self.picture(f.kid("blip")?, doc)?),
            _ => return None,
        })
    }

    pub fn line(&self, node: &Node, own: Option<Rgb>) -> Option<Option<Stroke>> {
        let ln = node.kid("ln")?;
        self.one_line(ln, own, None)
    }

    fn one_line(&self, ln: &Node, own: Option<Rgb>, base: Option<Stroke>) -> Option<Option<Stroke>> {
        if ln.kid("noFill").is_some() {
            return Some(None);
        }
        let paint = ln.kid("solidFill").or_else(|| ln.at(&["gradFill", "gsLst", "gs"])).and_then(|f| colour(f, self.theme, own));
        let (c, solid) = paint.or(base.map(|b| (b.colour, b.solid)))?;
        let width = ln.num("w").map(|w| (w / EMU).clamp(0.0, 200.0)).or(base.map(|b| b.width)).unwrap_or(0.75);
        let dash = match ln.val("prstDash") {
            None | Some("solid") => None,
            Some(d) if d.contains("ysDot") || d == "dot" => Some((1.0, 2.0)),
            Some(d) if d.contains("lg") => Some((8.0, 3.0)),
            Some(_) => Some((4.0, 3.0)),
        };
        let arrow = |end: &str| ln.kid(end).and_then(|e| e.attr("type")).is_some_and(|t| t != "none");
        Some(Some(Stroke { width: width.max(0.25), colour: c, solid, dash, arrows: (arrow("headEnd"), arrow("tailEnd")) }))
    }

    /// What `spPr` and `style` say about a shape.
    pub fn dress(&self, props: &Node, style: Option<&Node>, shape: &mut Shape, doc: &mut Doc) {
        let mut line_form = false;
        if let Some(g) = props.kid("prstGeom") {
            let name = g.attr("prst").unwrap_or("rect");
            let adjust: Vec<f32> = g.kid("avLst").iter().flat_map(|l| l.each("gd")).filter_map(|gd| Some(gd.attr("fmla")?.strip_prefix("val ")?.trim().parse::<f32>().ok()? / 100_000.0)).collect();
            shape.form = shape::preset(name, shape.w, shape.h, &adjust);
            line_form = shape::is_line(name);
        } else if let Some(g) = props.kid("custGeom") {
            shape.form = custom(g, shape.w, shape.h);
        }
        let reference = |name: &str| {
            let r = style?.kid(name)?;
            Some((r.attr("idx")?.parse::<usize>().ok()?, colour(r, self.theme, None).map(|c| c.0)))
        };
        let styled = |doc: &mut Doc| {
            let (i, own) = reference("fillRef")?;
            let list = if i > 1000 { &self.theme.backs } else { &self.theme.fills };
            let of = list.get((i % 1000).checked_sub(1)?)?;
            self.one_fill(of, own, doc)
        };
        if let Some(fill) = self.fill(props, None, doc).or_else(|| styled(doc)) {
            shape.fill = fill;
        }
        if line_form {
            shape.fill = Fill::None;
        }
        let base = reference("lnRef").and_then(|(i, own)| {
            let of = self.theme.lines.get(i.checked_sub(1)?);
            of.and_then(|l| self.one_line(l, own, None).flatten()).or_else(|| own.map(|colour| Stroke { width: 0.75, colour, solid: 1.0, dash: None, arrows: (false, false) }))
        });
        match props.kid("ln") {
            Some(ln) => shape.line = self.one_line(ln, None, base.or(shape.line)).unwrap_or(base.or(shape.line)),
            None => shape.line = base.or(shape.line),
        }
    }

    /// The background a slide refers to by number.
    pub fn back(&self, i: usize, own: Option<Rgb>, doc: &mut Doc) -> Option<Fill> {
        let list = if i > 1000 { &self.theme.backs } else { &self.theme.fills };
        self.one_fill(list.get((i % 1000).checked_sub(1)?)?, own, doc)
    }

    /// The picture of a `blipFill`, with its crop.
    pub fn blip(&self, fill: &Node, shape: &mut Shape, doc: &mut Doc) {
        shape.picture = fill.kid("blip").and_then(|b| self.picture(b, doc));
        if let Some(r) = fill.kid("srcRect") {
            shape.crop = ["t", "r", "b", "l"].map(|n| (r.num(n).unwrap_or(0.0) / 100_000.0).clamp(0.0, 0.99));
        }
    }
}

/// Place and size out of an `xfrm`.
pub fn place(xfrm: &Node, shape: &mut Shape) {
    let get = |kid: &str, name: &str| xfrm.kid(kid).and_then(|n| n.num(name)).unwrap_or(0.0) / EMU;
    (shape.x, shape.y, shape.w, shape.h) = (get("off", "x"), get("off", "y"), get("ext", "cx").max(0.0), get("ext", "cy").max(0.0));
    shape.turn = xfrm.num("rot").unwrap_or(0.0) / 60_000.0;
    let yes = |name| matches!(xfrm.attr(name), Some("1" | "true"));
    shape.flip = (yes("flipH"), yes("flipV"));
}

/// A drawn path. Guides that are not plain numbers are few, and taken as 0.
fn custom(g: &Node, w: f32, h: f32) -> Vec<Seg> {
    let mut out = vec![];
    // Named places: only the simple formulas.
    let mut known: HashMap<&str, f32> = [("l", 0.0), ("t", 0.0), ("r", w * EMU), ("b", h * EMU), ("w", w * EMU), ("h", h * EMU), ("hc", w * EMU / 2.0), ("vc", h * EMU / 2.0)].into();
    for gd in ["avLst", "gdLst"].iter().filter_map(|l| g.kid(l)).flat_map(|l| l.each("gd")).take(2000) {
        let Some((name, f)) = gd.attr("name").zip(gd.attr("fmla")) else { continue };
        let words: Vec<&str> = f.split_whitespace().collect();
        let n = |i: usize| words.get(i).and_then(|w| w.parse().ok().or_else(|| known.get(w).copied())).unwrap_or(0.0);
        let value = match words.first().copied().unwrap_or_default() {
            "val" => n(1),
            "*/" => if n(3) == 0.0 { 0.0 } else { n(1) * n(2) / n(3) },
            "+-" => n(1) + n(2) - n(3),
            "+/" => if n(3) == 0.0 { 0.0 } else { (n(1) + n(2)) / n(3) },
            "max" => n(1).max(n(2)),
            "min" => n(1).min(n(2)),
            "abs" => n(1).abs(),
            "sqrt" => n(1).max(0.0).sqrt(),
            "?:" => if n(1) > 0.0 { n(2) } else { n(3) },
            "pin" => n(2).max(n(1)).min(n(3)),
            _ => 0.0,
        };
        known.insert(name, value);
    }
    for path in g.kid("pathLst").iter().flat_map(|l| l.each("path")).take(500) {
        let (pw, ph) = (path.num("w").filter(|w| *w > 0.0).unwrap_or(w * EMU), path.num("h").filter(|h| *h > 0.0).unwrap_or(h * EMU));
        let (kx, ky) = (w / pw.max(1.0), h / ph.max(1.0));
        let number = |t: Option<&str>| t.and_then(|t| t.parse().ok().or_else(|| known.get(t).copied())).unwrap_or(0.0);
        let mut now = (0.0, 0.0);
        for step in path.kids.iter().take(100_000) {
            let p: Vec<(f32, f32)> = step.each("pt").map(|p| (number(p.attr("x")) * kx, number(p.attr("y")) * ky)).collect();
            match (&*step.name, &p[..]) {
                ("moveTo", [a]) => out.push(Seg::Move(a.0, a.1)),
                ("lnTo", [a]) => out.push(Seg::Line(a.0, a.1)),
                ("cubicBezTo", [a, b, c]) => out.push(Seg::Curve(a.0, a.1, b.0, b.1, c.0, c.1)),
                ("quadBezTo", [a, b]) => out.push(shape::quadratic(now, *a, *b)),
                ("close", _) => out.push(Seg::Close),
                ("arcTo", _) => {
                    let get = |n: &str| number(step.attr(n));
                    let (rx, ry, from, sweep) = (get("wR") * kx, get("hR") * ky, get("stAng") / 60_000.0, get("swAng") / 60_000.0);
                    let (cx, cy) = (now.0 - rx * from.to_radians().cos(), now.1 - ry * from.to_radians().sin());
                    let arc = shape::arc(cx, cy, rx, ry, from, sweep.clamp(-360.0, 360.0), false);
                    if let Some(Seg::Curve(.., x, y)) = arc.last() {
                        now = (*x, *y);
                    }
                    out.extend(arc);
                }
                _ => {}
            }
            now = p.last().copied().unwrap_or(now);
        }
    }
    out
}

/// Puts what is grouped into the space of the group's parent.
pub fn regroup(group: &Node, shape: &mut Shape, kids: &mut [Shape]) {
    let Some(xfrm) = group.kid("xfrm") else { return };
    let get = |kid: &str, name: &str| xfrm.kid(kid).and_then(|n| n.num(name)).map(|v| v / EMU);
    let (cx, cy) = (get("chOff", "x").unwrap_or(0.0), get("chOff", "y").unwrap_or(0.0));
    let ratio = |real: f32, inner: Option<f32>| inner.filter(|i| *i > 0.0).map_or(1.0, |i| real / i);
    let (kx, ky) = (ratio(shape.w, get("chExt", "cx")), ratio(shape.h, get("chExt", "cy")));
    for kid in kids {
        stretch(kid, kx, ky);
        (kid.x, kid.y) = (kid.x - cx * kx, kid.y - cy * ky);
    }
}

/// Makes a shape larger with all that is drawn in it; its text keeps its size.
pub fn stretch(s: &mut Shape, kx: f32, ky: f32) {
    (s.x, s.y, s.w, s.h) = (s.x * kx, s.y * ky, s.w * kx, s.h * ky);
    shape::scale(&mut s.form, kx, ky, 0.0, 0.0);
    for kid in &mut s.kids {
        stretch(std::sync::Arc::make_mut(kid), kx, ky);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::markup::Markup;

    #[test]
    fn colours() {
        let theme = Theme::default();
        let read = |s: &str| colour(&Markup::new(s.as_bytes()).root(), &theme, Some([1, 2, 3]));
        assert_eq!(read("<f><a:srgbClr val='FF8000'><a:alpha val='50000'/></a:srgbClr></f>"), Some(([255, 128, 0], 0.5)));
        assert_eq!(read("<f><a:schemeClr val='tx1'><a:lumMod val='50000'/><a:lumOff val='50000'/></a:schemeClr></f>"), Some(([128, 128, 128], 1.0)));
        assert_eq!(read("<f><a:schemeClr val='phClr'/></f>"), Some(([1, 2, 3], 1.0)));
        assert_eq!((named("dkRed"), named("LightGray"), named("nope")), (Some([139, 0, 0]), Some([211, 211, 211]), None));
        assert_eq!((hex("abc"), hex("auto"), hex("é12345")), (Some([0xaa, 0xbb, 0xcc]), None, None));
        let (h, s, l) = to_hsl([200, 100, 50]);
        assert_eq!(from_hsl(h, s, l), [200, 100, 50]);
        assert_eq!(tinted([0, 0, 0], 0.5), [128, 128, 128]);
    }
}
