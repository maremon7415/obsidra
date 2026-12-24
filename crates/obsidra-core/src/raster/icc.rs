//! Colour profiles: what they are called, and pictures brought into the colours of a screen.

use moxcms::{ColorProfile, DataColorSpace, Layout, ProfileText, TransformExecutor, TransformOptions};
use rayon::prelude::*;
use std::sync::Arc;

/// From the colours of one profile to sRGB.
pub struct Change(Arc<dyn TransformExecutor<u8> + Send + Sync>, Arc<dyn TransformExecutor<u8> + Send + Sync>);

impl Change {
    /// None when the colours are those of a screen already, or the profile is of no use.
    pub fn to_screen(profile: &[u8]) -> Option<Self> {
        let from = ColorProfile::new_from_slice(profile).ok()?;
        if from.color_space != DataColorSpace::Rgb || is_srgb(&from) {
            return None;
        }
        let to = ColorProfile::new_srgb();
        let make = |layout| from.create_transform_8bit(layout, &to, layout, TransformOptions::default()).ok();
        Some(Change(make(Layout::Rgb)?, make(Layout::Rgba)?))
    }

    /// Four inks to red, green and blue.
    pub fn from_inks(profile: &[u8]) -> Option<Self> {
        let from = ColorProfile::new_from_slice(profile).ok()?;
        if from.color_space != DataColorSpace::Cmyk {
            return None;
        }
        let change = from.create_transform_8bit(Layout::Rgba, &ColorProfile::new_srgb(), Layout::Rgb, TransformOptions::default()).ok()?;
        Some(Change(change.clone(), change))
    }

    /// Changes rows of pixels where they are: how long a row is, how much of it is pixels, and 3 or 4 bytes for each.
    pub fn apply(&self, bytes: &mut [u8], row: usize, used: usize, deep: usize) {
        let change = if deep == 4 { &self.1 } else { &self.0 };
        bytes.par_chunks_mut(row).filter(|r| r.len() >= used).for_each(|line| {
            let from = line[..used].to_vec();
            if change.transform(&from, &mut line[..used]).is_err() {
                line[..used].copy_from_slice(&from);
            }
        });
    }

    pub fn inks(&self, inks: &[u8]) -> Vec<u8> {
        let mut out = vec![0; inks.len() / 4 * 3];
        if self.0.transform(inks, &mut out).is_err() {
            out.clear();
        }
        out
    }
}

/// Most pictures carry this one, under many names, and changing nothing would take its time.
fn is_srgb(p: &ColorProfile) -> bool {
    let srgb = ColorProfile::new_srgb();
    let near = |a: moxcms::Xyzd, b: moxcms::Xyzd| (a.x - b.x).abs() < 0.002 && (a.y - b.y).abs() < 0.002 && (a.z - b.z).abs() < 0.002;
    let curve = |trc: &Option<moxcms::ToneReprCurve>| match trc {
        Some(moxcms::ToneReprCurve::Lut(all)) if all.len() >= 256 => {
            // Half of the way up is about a fifth of the light.
            let middle = f32::from(all[all.len() / 2]) / 65535.0;
            (0.208..0.220).contains(&middle)
        }
        Some(moxcms::ToneReprCurve::Parametric(p)) => p.first().is_some_and(|g| (2.39..2.41).contains(g)) && p.len() > 3,
        _ => false,
    };
    near(p.red_colorant, srgb.red_colorant) && near(p.green_colorant, srgb.green_colorant) && near(p.blue_colorant, srgb.blue_colorant) && curve(&p.red_trc) && p.lut_a_to_b_perceptual.is_none()
}

/// What the profile calls itself, such as "Display P3".
pub fn name(profile: &[u8]) -> Option<String> {
    let read = ColorProfile::new_from_slice(profile).ok()?;
    let text = match read.description? {
        ProfileText::PlainString(s) => s,
        ProfileText::Localizable(all) => all.iter().find(|l| l.language == "en").or(all.first())?.value.clone(),
        ProfileText::Description(d) => if d.ascii_string.is_empty() { d.unicode_string } else { d.ascii_string },
    };
    let text: String = text.trim_matches(['\0', ' ']).chars().filter(|c| !c.is_control()).take(80).collect();
    (!text.is_empty()).then_some(text)
}
