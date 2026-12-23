//! Names in old zips. The format says what alphabet a name is in only since 2006, and Windows still
//! writes the one of its own country without a word about it.

use super::*;
use encoding_rs::{BIG5, EUC_KR, Encoding, GBK, IBM866, SHIFT_JIS, WINDOWS_1251, WINDOWS_1252};
use std::borrow::Cow;

/// The upper half of code page 437, which the format names as its default.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// The alphabet of names that are not UTF-8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alphabet(Option<&'static Encoding>);

impl Alphabet {
    pub const ALL: [Alphabet; 8] = [
        Alphabet(None),
        Alphabet(Some(WINDOWS_1252)),
        Alphabet(Some(IBM866)),
        Alphabet(Some(WINDOWS_1251)),
        Alphabet(Some(SHIFT_JIS)),
        Alphabet(Some(EUC_KR)),
        Alphabet(Some(GBK)),
        Alphabet(Some(BIG5)),
    ];

    pub fn label(self) -> &'static str {
        match self.0 {
            None => t!("Western European, DOS"),
            Some(e) if e == WINDOWS_1252 => t!("Western European, Windows"),
            Some(e) if e == IBM866 => t!("Cyrillic, DOS"),
            Some(e) if e == WINDOWS_1251 => t!("Cyrillic, Windows"),
            Some(e) if e == SHIFT_JIS => t!("Japanese"),
            Some(e) if e == EUC_KR => t!("Korean"),
            Some(e) if e == GBK => t!("Chinese, simplified"),
            Some(_) => t!("Chinese, traditional"),
        }
    }

    /// The path as text. In a two-byte character a backslash is no slash of Windows, so those are turned only after.
    pub fn read(self, raw: &[u8]) -> String {
        let text: String = match self.0 {
            Some(e) => e.decode_without_bom_handling(raw).0.into_owned(),
            None => raw.iter().map(|&b| if b < 128 { b as char } else { CP437.chars().nth(usize::from(b) - 128).expect("128 of them") }).collect(),
        };
        text.replace('\\', "/").trim_end_matches('/').into()
    }

    /// Of the bytes beyond ASCII, the share that makes something people write in this alphabet.
    fn fits(self, names: &[Vec<u8>]) -> f32 {
        let (mut good, mut all) = (0, 0);
        let pairs: Option<(std::ops::RangeInclusive<u8>, u8)> = match self.0 {
            Some(e) if e == GBK => Some((0xB0..=0xD7, 0xA1)),
            Some(e) if e == EUC_KR => Some((0xB0..=0xC8, 0xA1)),
            Some(e) if e == BIG5 => Some((0xA4..=0xC6, 0x40)),
            Some(e) if e == SHIFT_JIS => Some((0x88..=0x97, 0x40)),
            _ => None,
        };
        for name in names {
            if self.0.is_some_and(|e| e.decode_without_bom_handling_and_without_replacement(name).is_none()) {
                return 0.0;
            }
            let mut at = 0;
            while at < name.len() {
                if name[at] < 128 {
                    at += 1;
                    continue;
                }
                let run = name[at..].iter().take_while(|&&b| b >= 128).count();
                if let Some((lead, trail)) = &pairs {
                    // The common characters come first in these tables.
                    let (a, b) = (name[at], name.get(at + 1).copied().unwrap_or(0));
                    let kana = self.0 == Some(SHIFT_JIS) && ((a == 0x82 && b >= 0x9F) || (a == 0x83 && b >= 0x40) || (a == 0x81 && b == 0x5B));
                    let alone = self.0 == Some(SHIFT_JIS) && (0xA0..0xE0).contains(&a);
                    let long = if alone { 1 } else { 2 };
                    good += if kana || (lead.contains(&a) && b >= *trail) { long } else { 0 };
                    all += long;
                    at += long;
                } else {
                    let letters = name[at..at + run].iter().filter(|b| match self.0 {
                        None => matches!(b, 0x80..=0x9A | 0xA0..=0xA5 | 0xE1),
                        _ => matches!(b, 0x80..=0xAF | 0xE0..=0xF1),
                    });
                    let beside = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphabetic);
                    let word = beside(at.checked_sub(1).and_then(|p| name.get(p))) || beside(name.get(at + run));
                    // Accents stand alone among plain letters. Cyrillic comes in whole words.
                    let fits = if self.0.is_none() { run <= 2 && word } else { run >= 2 };
                    good += if fits { letters.count() } else { 0 };
                    all += run;
                    at += run;
                }
            }
        }
        if all == 0 { 0.0 } else { good as f32 / all as f32 }
    }
}

/// The best guess from the names themselves; the language of the desktop only tips the scale.
fn guess(names: &[Vec<u8>], language: &str) -> Alphabet {
    let home = match language {
        l if l.starts_with("ja") => Some(SHIFT_JIS),
        l if l.starts_with("ko") => Some(EUC_KR),
        l if ["zh_TW", "zh_HK", "zh_MO"].iter().any(|z| l.starts_with(z)) => Some(BIG5),
        l if l.starts_with("zh") => Some(GBK),
        l if ["ru", "uk", "be", "bg", "kk", "ky", "mk"].iter().any(|c| l.starts_with(c)) => Some(IBM866),
        _ => None,
    };
    let mut best = (Alphabet(None), 0.0);
    // Of equals the first wins: all Korean could be Chinese, but Chinese is hardly ever all Korean.
    for one in [None, Some(IBM866), Some(SHIFT_JIS), Some(EUC_KR), Some(GBK), Some(BIG5)].map(Alphabet) {
        let fits = one.fits(names);
        let score = fits + if fits > 0.0 && one.0.is_some() && one.0 == home { 0.15 } else { 0.0 };
        if fits > 0.6 && score > best.1 {
            best = (one, score);
        }
    }
    best.0
}

/// One name by itself.
pub(super) fn one(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(text) => text.replace('\\', "/").trim_end_matches('/').into(),
        Err(_) => guess(&[raw.to_vec()], "").read(raw),
    }
}

/// What the person said the names of an archive are in.
static CHOSEN: Mutex<Vec<(PathBuf, Alphabet)>> = Mutex::new(vec![]);

/// Reads the names of `file` this way until Obsidra closes.
pub fn read_names_as(file: &Path, alphabet: Alphabet) {
    let real = file.canonicalize().unwrap_or_else(|_| file.into());
    let mut chosen = CHOSEN.lock().unwrap();
    chosen.retain(|(f, _)| *f != real);
    chosen.push((real, alphabet));
    super::forget(file);
}

/// The names of an open zip, 7z or rar as people wrote them.
#[derive(Default)]
pub(super) struct Names {
    /// None when all of them are UTF-8.
    pub alphabet: Option<Alphabet>,
    /// Some that are not.
    pub odd: Vec<Vec<u8>>,
}

fn is_odd(e: &rarchive::Entry) -> bool {
    // Read as anything else, something beside the name says it better.
    !e.raw_name.is_ascii() && std::str::from_utf8(&e.raw_name).is_err() && e.name == Alphabet(None).read(&e.raw_name)
}

impl Names {
    pub fn new(file: &Path, archive: &rarchive::Archive) -> Names {
        let odd: Vec<Vec<u8>> = archive.entries().iter().filter(|e| is_odd(e)).take(500).map(|e| e.raw_name.clone()).collect();
        if odd.is_empty() {
            return Names::default();
        }
        let real = file.canonicalize().unwrap_or_else(|_| file.into());
        let chosen = CHOSEN.lock().unwrap().iter().find(|(f, _)| *f == real).map(|(_, a)| *a);
        let language = ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default();
        Names { alphabet: Some(chosen.unwrap_or_else(|| guess(&odd, &language))), odd }
    }

    pub fn of<'a>(&self, e: &'a rarchive::Entry) -> Cow<'a, str> {
        match self.alphabet {
            Some(a) if a.0.is_some() && is_odd(e) => a.read(&e.raw_name).into(),
            _ => e.name.as_str().into(),
        }
    }
}

#[test]
fn guesses_what_names_are_written_in() {
    assert_eq!(CP437.chars().count(), 128);
    let raw = |e: &'static Encoding, names: &[&str]| -> Vec<Vec<u8>> { names.iter().map(|n| e.encode(n).0.into_owned()).collect() };
    let check = |e: &'static Encoding, names: &[&str]| assert_eq!(guess(&raw(e, names), "en_US.UTF-8"), Alphabet(Some(e)), "{names:?}");
    check(SHIFT_JIS, &["写真/夏休み.jpg", "テスト.txt"]);
    check(SHIFT_JIS, &["新しいフォルダー/"]);
    check(SHIFT_JIS, &["資料.pdf", "予定表.xlsx"]);
    check(GBK, &["新建文件夹/文档.txt"]);
    check(GBK, &["照片.jpg", "说明书.doc"]);
    check(BIG5, &["新增資料夾/說明.txt"]);
    check(EUC_KR, &["새 폴더/사진.jpg"]);
    check(EUC_KR, &["문서.hwp"]);
    check(IBM866, &["Документы/Отчёт за год.doc"]);
    check(IBM866, &["привет.txt"]);
    let dos = |name: &str| name.chars().map(|c| if c.is_ascii() { c as u8 } else { 128 + CP437.chars().position(|d| d == c).unwrap() as u8 }).collect::<Vec<u8>>();
    for name in ["Übergröße.txt", "résumé.doc", "Fördermittel für 2004.xls", "año nuevo.jpg", "smörgåsbord"] {
        let raw = dos(name);
        assert_eq!(guess(std::slice::from_ref(&raw), "en_US.UTF-8"), Alphabet(None), "{name}");
        assert_eq!(Alphabet(None).read(&raw), name);
    }
    // Nothing that random bytes say is worth believing, and none of them may break it.
    let mut seed = 7u32;
    for _ in 0..2000 {
        let bytes: Vec<u8> = (0..12).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 24) as u8 }).collect();
        guess(std::slice::from_ref(&bytes), "ja_JP");
        Alphabet::ALL.iter().for_each(|a| _ = a.read(&bytes));
    }
}
