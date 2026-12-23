//! Charts, as the values the program saved with them.

use crate::t;
use super::Rgb;
use super::dml::{self, Theme};
use super::markup::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Columns,
    Bars,
    Lines,
    Area,
    Pie,
    Ring,
    Points,
    Web,
}

#[derive(Clone, Debug)]
pub struct Series {
    pub name: String,
    pub values: Vec<Option<f64>>,
    /// Where the points are across, in a chart of points.
    pub across: Vec<f64>,
    pub colour: Rgb,
    /// Slices of a pie have their own.
    pub each: Vec<Rgb>,
    /// One chart may have lines over its columns.
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub struct Chart {
    pub kind: Kind,
    pub title: String,
    pub names: Vec<String>,
    pub series: Vec<Series>,
    pub stacked: bool,
    /// Stacked to a hundred percent.
    pub shares: bool,
    pub legend: bool,
}

/// More than anyone can tell apart.
const MOST: usize = 4096;

pub fn read(root: &Node, theme: &Theme) -> Option<Chart> {
    let chart = root.kid("chart")?;
    let plot = chart.kid("plotArea")?;
    let mut out = Chart { kind: Kind::Columns, title: String::new(), names: vec![], series: vec![], stacked: false, shares: false, legend: chart.kid("legend").is_some() };
    for part in &plot.kids {
        let kind = match &*part.name {
            "barChart" | "bar3DChart" => if part.val("barDir") == Some("bar") { Kind::Bars } else { Kind::Columns },
            "lineChart" | "line3DChart" | "stockChart" => Kind::Lines,
            "areaChart" | "area3DChart" | "surfaceChart" => Kind::Area,
            "pieChart" | "pie3DChart" | "ofPieChart" => Kind::Pie,
            "doughnutChart" => Kind::Ring,
            "scatterChart" | "bubbleChart" => Kind::Points,
            "radarChart" => Kind::Web,
            _ => continue,
        };
        if out.series.is_empty() {
            out.kind = kind;
        }
        let grouping = part.val("grouping").unwrap_or_default();
        out.stacked |= grouping.to_lowercase().contains("stacked");
        out.shares |= grouping == "percentStacked";
        for s in part.each("ser").take(100) {
            let n = out.series.len();
            let shape = s.kid("spPr");
            // Lines have their colour on the line.
            let paint = shape.and_then(|p| if matches!(kind, Kind::Lines | Kind::Web) { p.kid("ln") } else { Some(p) });
            let own = paint.and_then(|p| p.kid("solidFill")).and_then(|f| dml::colour(f, theme, None)).map(|c| c.0);
            let values = numbers(s.kid("val").or_else(|| s.kid("yVal")));
            let names = words(s.kid("cat"));
            if out.names.len() < names.len() {
                out.names = names;
            }
            let mut each = vec![];
            if matches!(kind, Kind::Pie | Kind::Ring) {
                each = (0..values.len()).map(|i| theme.accent(i)).collect();
                for point in s.each("dPt") {
                    let at = point.val("idx").and_then(|i| i.parse::<usize>().ok());
                    let own = point.at(&["spPr", "solidFill"]).and_then(|f| dml::colour(f, theme, None));
                    if let Some((slot, own)) = at.and_then(|i| each.get_mut(i)).zip(own) {
                        *slot = own.0;
                    }
                }
            }
            out.series.push(Series {
                name: words(s.kid("tx")).into_iter().next().unwrap_or_else(|| t!("Series {number}", number = n + 1)),
                across: numbers(s.kid("xVal")).into_iter().enumerate().map(|(i, v)| v.unwrap_or(i as f64 + 1.0)).collect(),
                values,
                colour: own.unwrap_or_else(|| theme.accent(n)),
                each,
                kind,
            });
        }
    }
    let title = chart.kid("title").map(|t| t.find("rich").map(Node::all_text).unwrap_or_else(|| words(t.kid("tx")).join(" ")));
    out.title = title.filter(|t| !t.trim().is_empty()).unwrap_or_default();
    // A single series lends the chart its name.
    if out.title.is_empty() && out.series.len() == 1 && chart.kid("title").is_some() {
        out.title = out.series[0].name.clone();
    }
    out.series.retain(|s| s.values.iter().any(Option::is_some));
    (!out.series.is_empty()).then_some(out)
}

fn points(of: Option<&Node>) -> Vec<(usize, String)> {
    let Some(of) = of else { return vec![] };
    // Several levels of names: the innermost is the first.
    let cache = ["numCache", "strCache", "lvl", "numLit", "strLit"].iter().find_map(|n| of.find(n));
    let Some(cache) = cache else { return of.kid("v").map(|v| (0, v.all_text())).into_iter().collect() };
    cache.each("pt").take(MOST).filter_map(|p| Some((p.attr("idx")?.parse().ok().filter(|i| *i < MOST)?, p.kid("v")?.all_text()))).collect()
}

fn numbers(of: Option<&Node>) -> Vec<Option<f64>> {
    let all = points(of);
    let mut out = vec![None; all.iter().map(|p| p.0 + 1).max().unwrap_or(0)];
    for (i, v) in all {
        out[i] = v.trim().parse().ok().filter(|n: &f64| n.is_finite());
    }
    out
}

fn words(of: Option<&Node>) -> Vec<String> {
    let dates = of.and_then(|o| o.find("formatCode")).map(|f| super::number::Format::new(&f.all_text()));
    let all = points(of);
    let mut out = vec![String::new(); all.iter().map(|p| p.0 + 1).max().unwrap_or(0)];
    for (i, v) in all {
        out[i] = match (&dates, v.parse::<f64>()) {
            (Some(f), Ok(n)) => f.write(n, false).text,
            _ => v.trim().to_owned(),
        };
    }
    out
}

impl Chart {
    /// The least and the most on the axis of values, and the step of its marks.
    pub fn scale(&self) -> (f64, f64, f64) {
        if self.shares {
            return (0.0, 1.0, 0.25);
        }
        let (mut low, mut high) = (0f64, 0f64);
        if self.stacked {
            for i in 0..self.length() {
                let (mut up, mut down) = (0.0, 0.0);
                for v in self.series.iter().filter_map(|s| s.values.get(i).copied().flatten()) {
                    if v > 0.0 { up += v } else { down += v }
                }
                (low, high) = (low.min(down), high.max(up));
            }
        } else {
            let all = || self.series.iter().flat_map(|s| &s.values).flatten().copied();
            (low, high) = all().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
            // Lines may start higher up when nothing is near zero.
            let lifted = matches!(self.kind, Kind::Lines | Kind::Points) && low > 0.0 && (high - low) < high * 0.16;
            if !lifted {
                (low, high) = (low.min(0.0), high.max(0.0));
            }
        }
        steps(low, high)
    }

    pub fn length(&self) -> usize {
        self.series.iter().map(|s| s.values.len()).max().unwrap_or(0)
    }
}

/// Round marks around two numbers.
pub fn steps(low: f64, high: f64) -> (f64, f64, f64) {
    let span = high - low;
    if !(span.is_finite() && span > 0.0) {
        return (low.min(0.0), low.max(0.0) + 1.0, 1.0);
    }
    let raw = span / 5.0;
    let ten = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().map(|k| k * ten).find(|s| *s >= raw * 0.999).unwrap_or(ten * 10.0);
    let (a, b) = ((low / step).floor() * step, (high / step).ceil() * step);
    if step > 0.0 && ((b - a) / step) < 50.0 { (a, b, step) } else { (low, high, span) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn marks_are_round() {
        assert_eq!(super::steps(0.0, 97.0), (0.0, 100.0, 20.0));
        assert_eq!(super::steps(-3.0, 4.0), (-4.0, 4.0, 2.0));
        assert_eq!(super::steps(5.0, 5.0), (0.0, 6.0, 1.0));
        super::steps(f64::MIN, f64::MAX);
        super::steps(1e-320, 2e-320);
    }
}
