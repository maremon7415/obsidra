//! The names of languages, as those who speak them write them. Films tell the language of a track as a short code.

const NAMES: &[(&str, &str)] = &[
    ("ar ara", "العربية"), ("bg bul", "Български"), ("bn ben", "বাংলা"), ("ca cat", "Català"), ("cs cze ces", "Čeština"), ("da dan", "Dansk"),
    ("de ger deu", "Deutsch"), ("el gre ell", "Ελληνικά"), ("en eng", "English"), ("es spa", "Español"), ("et est", "Eesti"), ("eu baq eus", "Euskara"),
    ("fa per fas", "فارسی"), ("fi fin", "Suomi"), ("fr fre fra", "Français"), ("gl glg", "Galego"), ("gu guj", "ગુજરાતી"), ("he heb iw", "עברית"),
    ("hi hin", "हिन्दी"), ("hr hrv", "Hrvatski"), ("hu hun", "Magyar"), ("id ind", "Bahasa Indonesia"), ("is ice isl", "Íslenska"), ("it ita", "Italiano"),
    ("ja jpn", "日本語"), ("kn kan", "ಕನ್ನಡ"), ("ko kor", "한국어"), ("lt lit", "Lietuvių"), ("lv lav", "Latviešu"), ("ml mal", "മലയാളം"), ("mr mar", "मराठी"),
    ("ms may msa", "Bahasa Melayu"), ("nb nob no nor", "Norsk"), ("ne nep", "नेपाली"), ("nl dut nld", "Nederlands"), ("pa pan", "ਪੰਜਾਬੀ"), ("pl pol", "Polski"),
    ("pt por", "Português"), ("ro rum ron", "Română"), ("ru rus", "Русский"), ("si sin", "සිංහල"), ("sk slo slk", "Slovenčina"), ("sl slv", "Slovenščina"),
    ("sr srp", "Српски"), ("sv swe", "Svenska"), ("ta tam", "தமிழ்"), ("te tel", "తెలుగు"), ("th tha", "ไทย"), ("tl tgl fil", "Filipino"), ("tr tur", "Türkçe"),
    ("uk ukr", "Українська"), ("ur urd", "اردو"), ("vi vie", "Tiếng Việt"), ("zh chi zho", "中文"),
];

/// "eng", "en" and "en-GB" are "English"; anything unknown stays as it is.
pub fn name(code: &str) -> String {
    let main = code.split(['-', '_']).next().unwrap_or_default().to_lowercase();
    NAMES.iter().find(|(codes, _)| codes.split(' ').any(|c| c == main)).map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert_eq!(["eng", "en-GB", "bn", "GER", "English", "xx"].map(super::name), ["English", "English", "বাংলা", "Deutsch", "English", "xx"]);
    }
}
