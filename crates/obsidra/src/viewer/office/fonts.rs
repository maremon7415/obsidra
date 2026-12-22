//! Fonts that documents ask for and few computers with Linux have: others of the same or like widths,
//! so that lines and pages break where their writer saw them break.

use gtk::pango;
use gtk::pango::prelude::*;
use std::collections::{HashMap, HashSet};

/// Name, others with the same widths, the nearest that most systems have, and how much larger or smaller that must be.
const ALIKE: [(&str, &[&str], &str, f32); 34] = [
    ("calibri", &["Carlito"], "Liberation Sans", 0.915),
    ("calibri light", &["Carlito"], "Liberation Sans", 0.91),
    ("cambria", &["Caladea"], "Liberation Serif", 1.05),
    ("cambria math", &["Caladea", "Latin Modern Math", "STIX Two Math"], "Liberation Serif", 1.05),
    ("candara", &["Carlito"], "Liberation Sans", 0.93),
    ("corbel", &["Carlito"], "Liberation Sans", 0.93),
    ("constantia", &[], "Liberation Serif", 1.06),
    ("aptos", &[], "Liberation Sans", 0.96),
    ("aptos display", &[], "Liberation Sans", 0.95),
    ("times new roman", &["Liberation Serif", "Tinos", "Nimbus Roman", "TeX Gyre Termes", "FreeSerif"], "Noto Serif", 0.92),
    ("times", &["Liberation Serif", "Tinos", "Nimbus Roman", "TeX Gyre Termes", "FreeSerif"], "Noto Serif", 0.92),
    ("arial", &["Liberation Sans", "Arimo", "Nimbus Sans", "TeX Gyre Heros", "FreeSans"], "Noto Sans", 0.95),
    ("helvetica", &["Liberation Sans", "Arimo", "Nimbus Sans", "TeX Gyre Heros", "FreeSans"], "Noto Sans", 0.95),
    ("helvetica neue", &["Liberation Sans", "Arimo", "Nimbus Sans"], "Noto Sans", 0.95),
    ("arial narrow", &["Liberation Sans Narrow", "Nimbus Sans Narrow"], "Liberation Sans", 0.82),
    ("arial black", &[], "Liberation Sans", 1.15),
    ("courier new", &["Liberation Mono", "Cousine", "Nimbus Mono PS", "FreeMono"], "Noto Sans Mono", 1.0),
    ("courier", &["Liberation Mono", "Cousine", "Nimbus Mono PS", "FreeMono"], "Noto Sans Mono", 1.0),
    ("consolas", &["Inconsolata"], "Liberation Mono", 0.915),
    ("cascadia code", &["Cascadia Mono"], "Liberation Mono", 0.97),
    ("lucida console", &[], "DejaVu Sans Mono", 1.0),
    ("verdana", &["DejaVu Sans"], "Liberation Sans", 1.13),
    ("tahoma", &["DejaVu Sans Condensed"], "Liberation Sans", 0.98),
    ("segoe ui", &["Selawik", "Open Sans"], "Liberation Sans", 0.97),
    ("trebuchet ms", &["Fira Sans"], "Liberation Sans", 0.96),
    ("georgia", &["Gelasio"], "Liberation Serif", 1.1),
    ("garamond", &["EB Garamond", "Cormorant Garamond"], "Liberation Serif", 0.93),
    ("book antiqua", &["TeX Gyre Pagella", "P052"], "Liberation Serif", 1.06),
    ("palatino linotype", &["TeX Gyre Pagella", "P052"], "Liberation Serif", 1.06),
    ("century gothic", &["TeX Gyre Adventor", "URW Gothic"], "Liberation Sans", 1.08),
    ("century", &["C059", "TeX Gyre Schola"], "Liberation Serif", 1.07),
    ("bookman old style", &["TeX Gyre Bonum", "URW Bookman"], "Liberation Serif", 1.12),
    ("comic sans ms", &["Comic Neue"], "Liberation Sans", 1.02),
    ("impact", &["Anton"], "Liberation Sans Narrow", 1.05),
];

pub struct Fonts {
    here: HashSet<String>,
    known: HashMap<String, (String, f32)>,
}

impl Fonts {
    pub fn new(map: &pango::FontMap) -> Self {
        Fonts { here: map.list_families().iter().map(|f| f.name().to_lowercase()).collect(), known: HashMap::new() }
    }

    /// The families to ask Pango for, and how much larger or smaller to write with them.
    pub fn find(&mut self, name: &str) -> (String, f32) {
        if let Some(known) = self.known.get(name) {
            return known.clone();
        }
        let made = self.choose(name);
        self.known.insert(name.to_owned(), made.clone());
        made
    }

    fn choose(&self, name: &str) -> (String, f32) {
        // Pango reads a comma as the start of the next name.
        let name = name.split(',').next().unwrap_or_default().trim();
        let low = name.to_lowercase();
        let has = |n: &str| self.here.contains(&n.to_lowercase());
        let plain = |kind: &str| {
            let nice: &[&str] = match kind { "monospace" => &["Liberation Mono", "DejaVu Sans Mono", "Noto Sans Mono"], "serif" => &["Liberation Serif", "Noto Serif", "DejaVu Serif"], _ => &["Liberation Sans", "Noto Sans", "DejaVu Sans"] };
            nice.iter().find(|n| has(n)).map_or(kind.to_owned(), |n| format!("{n},{kind}"))
        };
        // A name for a kind of font means the one the reader likes, where that is a font for Latin letters.
        match low.as_str() {
            "sans-serif" | "sans" | "system-ui" | "-apple-system" | "ui-sans-serif" | "" => return (["Adwaita Sans", "Cantarell", "Inter", "Noto Sans"].iter().find(|n| has(n)).map_or(plain("sans"), |n| format!("{n},sans")), 1.0),
            "serif" | "ui-serif" => return (["Noto Serif", "Source Serif 4", "Liberation Serif"].iter().find(|n| has(n)).map_or(plain("serif"), |n| format!("{n},serif")), 1.0),
            "monospace" | "ui-monospace" => return ("monospace".into(), 1.0),
            _ => {}
        }
        if has(name) {
            return (name.into(), 1.0);
        }
        if let Some((_, same, near, k)) = ALIKE.iter().find(|a| a.0 == low) {
            if let Some(same) = same.iter().find(|n| has(n)) {
                return ((*same).into(), 1.0);
            }
            if has(near) {
                return ((*near).into(), *k);
            }
        }
        let any = |words: &[&str]| words.iter().any(|w| low.contains(w));
        let kind = if any(&["mono", "code", "courier", "console", "typewriter"]) {
            "monospace"
        } else if any(&["serif", "roman", "times", "garamond", "book", "georgia", "antiqua", "minion", "caslon", "baskerville", "century"]) && !any(&["sans"]) {
            "serif"
        } else {
            "sans"
        };
        (format!("{name},{}", plain(kind)), 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn others_of_the_same_width() {
        let mut fonts = Fonts { here: ["liberation sans", "carlito", "liberation serif", "my font"].map(String::from).into(), known: HashMap::new() };
        assert_eq!(fonts.find("Calibri"), ("Carlito".into(), 1.0));
        assert_eq!(fonts.find("Cambria"), ("Liberation Serif".into(), 1.05));
        assert_eq!(fonts.find("My Font"), ("My Font".into(), 1.0));
        assert_eq!(fonts.find("Nice Serif"), ("Nice Serif,Liberation Serif,serif".into(), 1.0));
    }
}
