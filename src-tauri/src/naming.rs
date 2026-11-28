//! Works out "band" and "song title" from file names.
//!
//! The main convention is `BAND NAME song name` – the band is written in capitals and the
//! song title is not (e.g. `ALESTORM chomp chomp.mp3`, `THE UNGUIDED force of nature.mp3`).
//! Classic `Artist - Title [youtubeid]` names from yt-dlp are understood as well.
//!
//! Parsing happens in two steps: [`analyze`] looks at one file name on its own, then
//! [`resolve`] looks at the whole library so ambiguous names can be settled by what the
//! other files say (e.g. `SUM 41 fat lip` + `SUM 41 in too deep` → band `SUM 41`).

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Mostly upper-case letters: part of a band name.
    Upper,
    /// Mostly lower-case letters: start of the song title.
    Lower,
    /// No cased letters (numbers, symbols, CJK…): could belong to either.
    Neutral,
    /// A separator such as `-` or `|`.
    Sep,
}

fn classify(word: &str) -> Class {
    if matches!(word, "-" | "–" | "—" | "|" | "｜" | ":" | "：" | "~" | "•" | "_") {
        return Class::Sep;
    }
    let (mut up, mut lo) = (0usize, 0usize);
    for c in word.chars() {
        if c.is_uppercase() {
            up += 1;
        } else if c.is_lowercase() {
            lo += 1;
        }
    }
    if up + lo == 0 {
        Class::Neutral
    } else if up > lo {
        Class::Upper
    } else {
        Class::Lower
    }
}

fn cased_letters(word: &str) -> usize {
    word.chars().filter(|c| c.is_uppercase() || c.is_lowercase()).count()
}

/// Normalised band identity: case-, space- and punctuation-insensitive, so
/// "BEAST IN BLACK" = "BEASTINBLACK" and "AC/DC" = "AC DC".
pub fn band_key(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).collect()
}

/// Removes downloader noise from a file stem: `[videoId]` suffixes, leading track numbers…
pub fn clean_stem(stem: &str) -> String {
    let mut s = stem.trim().to_string();

    // yt-dlp style " [dQw4w9WgXcQ]" suffix.
    if s.ends_with(']') {
        if let Some(open) = s.rfind('[') {
            let inner = &s[open + 1..s.len() - 1];
            if inner.len() == 11
                && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                s.truncate(open);
            }
        }
    }

    // Names without any spaces but with underscores: "alestorm_drink".
    if !s.contains(' ') && s.contains('_') {
        s = s.replace('_', " ");
    }

    let mut s = s.split_whitespace().collect::<Vec<_>>().join(" ");

    // Leading track numbers like "07. ", "01 - ", "3) ".
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=3).contains(&digits) {
        let rest = &s[digits..];
        for prefix in [". ", ") ", " - ", ".", " – "] {
            if let Some(r) = rest.strip_prefix(prefix) {
                if !r.trim().is_empty() {
                    s = r.trim().to_string();
                    break;
                }
            }
        }
    }
    s
}

/// What a single file name tells us on its own.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    pub cleaned: String,
    pub tokens: Vec<String>,
    /// Number of leading tokens forming a capitalised band name (0 = none).
    pub short_len: usize,
    /// Like `short_len` but also swallowing trailing number/symbol tokens ("SUM 41").
    pub long_len: usize,
    /// `Artist - Title` split, if the name has a dash separator.
    pub dash: Option<(String, String)>,
}

fn find_dash_split(s: &str) -> Option<(String, String)> {
    let candidates = [" - ", " – ", " — ", " | ", " ｜ ", "- ", " -"];
    let mut best: Option<(usize, usize)> = None;
    for pat in candidates {
        if let Some(idx) = s.find(pat) {
            // "- " must follow a word ("Nightcore- Glad You Came"), " -" must precede one.
            if pat == "- " && (idx == 0 || s[..idx].ends_with(' ')) {
                continue;
            }
            if pat == " -" && s[idx + pat.len()..].starts_with(' ') {
                continue;
            }
            if best.map_or(true, |(b, _)| idx < b) {
                best = Some((idx, pat.len()));
            }
        }
    }
    let (idx, len) = best?;
    let left = s[..idx].trim().trim_end_matches(['-', '–', '—']).trim();
    let right = s[idx + len..].trim().trim_start_matches(['-', '–', '—']).trim();
    if left.is_empty() || right.is_empty() {
        return None;
    }
    Some((left.to_string(), right.to_string()))
}

pub fn analyze(stem: &str) -> Analysis {
    let cleaned = clean_stem(stem);
    let tokens: Vec<String> = cleaned.split_whitespace().map(str::to_string).collect();

    let mut i = 0;
    let mut last_upper: Option<usize> = None;
    while i < tokens.len() {
        match classify(tokens[i].trim_matches(|c| c == '-' || c == ',')) {
            Class::Upper => {
                last_upper = Some(i);
                i += 1;
            }
            Class::Neutral => i += 1,
            Class::Lower | Class::Sep => break,
        }
    }
    let mut short_len = last_upper.map_or(0, |x| x + 1);
    // "ADELE I drink wine": a lone "I"/"A" at the end starts the title. Other single letters
    // belong to the band ("BONEY M", "TENACIOUS D").
    if short_len >= 2 && matches!(tokens[short_len - 1].as_str(), "I" | "A") {
        short_len -= 1;
    }
    let letters: usize = tokens[..short_len].iter().map(|t| cased_letters(t)).sum();
    if letters < 2 {
        short_len = 0;
    }
    let long_len = if short_len == 0 { 0 } else { i.max(short_len) };

    Analysis {
        dash: find_dash_split(&cleaned),
        cleaned,
        tokens,
        short_len,
        long_len,
    }
}

/// Final answer for one file.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// Band as written in the file name (`None` if no band could be found).
    pub band: Option<String>,
    pub title: String,
}

fn join(tokens: &[String]) -> String {
    tokens.join(" ")
}

fn title_after(tokens: &[String], n: usize) -> String {
    let rest: Vec<&String> = tokens[n..]
        .iter()
        .skip_while(|t| classify(t) == Class::Sep)
        .collect();
    let s = rest.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
    s.trim_start_matches(['-', '–', '—', ':', '|']).trim().to_string()
}

/// Case-insensitive search for an ASCII needle; returns a byte offset.
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    hay.as_bytes().windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// "Teminite & Panda Eyes" → "Teminite"
fn first_artist(s: &str) -> Option<&str> {
    [" & ", " feat. ", " feat ", " ft. ", " ft ", " x ", ", ", " and "]
        .iter()
        .filter_map(|sep| find_ci(s, sep))
        .min()
        .map(|i| s[..i].trim())
        .filter(|a| !a.is_empty())
}

/// Tidies a title after a band mention was cut out of it.
fn tidy(s: &str) -> String {
    let mut t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    for empty in ["()", "[]", "【】", "（）"] {
        t = t.replace(empty, "");
    }
    loop {
        let before = t.clone();
        t = t
            .replace(" - - ", " - ")
            .replace(" - [", " [")
            .replace(" - (", " (")
            .replace("( ", "(")
            .replace(" )", ")")
            .replace("[ ", "[")
            .replace(" ]", "]")
            .replace("  ", " ");
        if t == before {
            break;
        }
    }
    t.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | '|' | ':' | '：')).to_string()
}

/// Finds a well-known band mentioned in brackets, as a ` - ` segment, as the last word or glued
/// to the first word: "Beautiful Mystery - Nightcore", "Everywhere (Nightcore)",
/// "Rasputin nightcore", "Nightcore-Sound of The Underground".
/// Returns (band as written, title without the mention).
fn find_mention(cleaned: &str, min: usize, known: &dyn Fn(&str) -> usize) -> Option<(String, String)> {
    // (byte range to cut, candidate text)
    let mut cands: Vec<(usize, usize, String)> = Vec::new();
    let pairs = [('(', ')'), ('[', ']'), ('【', '】'), ('（', '）')];
    for (i, c) in cleaned.char_indices() {
        let Some(&(_, close)) = pairs.iter().find(|(o, _)| *o == c) else { continue };
        let inner_start = i + c.len_utf8();
        let Some(rel) = cleaned[inner_start..].find(close) else { continue };
        let inner = &cleaned[inner_start..inner_start + rel];
        cands.push((i, inner_start + rel + close.len_utf8(), inner.trim().to_string()));
        let first = inner.split(|ch: char| ch.is_whitespace() || "/⧸|,".contains(ch)).next().unwrap_or("");
        if !first.is_empty() && first != inner.trim() {
            let mut cut_end = inner_start + first.len();
            while let Some(ch) = cleaned[cut_end..].chars().next() {
                if " /⧸|,".contains(ch) {
                    cut_end += ch.len_utf8();
                } else {
                    break;
                }
            }
            cands.push((inner_start, cut_end, first.to_string()));
        }
    }
    let mut pos = 0;
    for seg in cleaned.split(" - ") {
        let (start, end) = (pos, pos + seg.len());
        pos = end + 3;
        cands.push((start, end, seg.trim().to_string()));
        if let Some(b) = seg.find(['[', '(']) {
            if b > 0 {
                cands.push((start, start + b, seg[..b].trim().to_string()));
            }
        }
    }
    if let Some(i) = cleaned.rfind(' ') {
        cands.push((i, cleaned.len(), cleaned[i + 1..].to_string()));
    }
    if let Some(first) = cleaned.split_whitespace().next() {
        if let Some(d) = first.find('-').filter(|&d| d > 0 && d + 1 < first.len()) {
            cands.push((0, d + 1, first[..d].to_string()));
        }
    }
    for (start, end, text) in cands {
        let key = band_key(&text);
        if key.chars().count() < 3 || known(&key) < min {
            continue;
        }
        let title = tidy(&format!("{} {}", &cleaned[..start], &cleaned[end..]));
        if !title.is_empty() {
            return Some((text, title));
        }
    }
    None
}

/// Where a "series" name ends: `One Piece 11` → 2, `The Living Tombstone fnaf 2` → 3.
fn series_prefix(a: &Analysis) -> Option<usize> {
    let idx = a.tokens.iter().position(|t| t.chars().any(|c| c.is_ascii_digit()))?;
    let mut p = idx;
    while p > 1 && a.tokens[p - 1].chars().next().is_some_and(char::is_lowercase) {
        p -= 1;
    }
    (p >= 1).then_some(p)
}

fn series_name(tokens: &[String]) -> String {
    join(tokens).trim_end_matches(|c: char| matches!(c, ':' | '：' | '-' | '–' | ',') || c.is_whitespace()).to_string()
}

/// Resolves every file of the library at once so names can vote on band boundaries.
pub fn resolve(items: &[Analysis]) -> Vec<Parsed> {
    let mut short_counts: HashMap<String, usize> = HashMap::new();
    let mut long_counts: HashMap<String, usize> = HashMap::new();
    let mut series_counts: HashMap<String, usize> = HashMap::new();
    for a in items {
        if a.short_len > 0 && a.short_len < a.tokens.len() {
            *short_counts.entry(band_key(&join(&a.tokens[..a.short_len]))).or_default() += 1;
        }
        if a.long_len > a.short_len && a.long_len < a.tokens.len() {
            *long_counts.entry(band_key(&join(&a.tokens[..a.long_len]))).or_default() += 1;
        }
        if a.short_len == 0 {
            match &a.dash {
                Some((band, _)) => *short_counts.entry(band_key(band)).or_default() += 1,
                None => {
                    if let Some(p) = series_prefix(a) {
                        *series_counts.entry(band_key(&join(&a.tokens[..p]))).or_default() += 1;
                    }
                }
            }
        }
    }
    let known = |key: &str| short_counts.get(key).copied().unwrap_or(0);

    // Longest prefix of `tokens` (shorter than `max`) that is a band other files agree on.
    let known_prefix = |tokens: &[String], max: usize, min_count: usize| -> Option<usize> {
        (1..max.min(tokens.len())).rev().find(|&p| {
            let key = band_key(&join(&tokens[..p]));
            classify(&tokens[p - 1]) != Class::Sep && key.chars().count() >= 2 && known(&key) >= min_count
        })
    };

    items
        .iter()
        .map(|a| {
            let n = a.tokens.len();
            if a.short_len > 0 {
                if a.short_len >= n {
                    // Whole name is capitals ("ALESTORM P.A.R.T.Y."): need another file to tell us.
                    if let Some(p) = known_prefix(&a.tokens, n, 1) {
                        return Parsed { band: Some(join(&a.tokens[..p])), title: title_after(&a.tokens, p) };
                    }
                    return Parsed { band: None, title: a.cleaned.clone() };
                }
                let mut len = a.short_len;
                if a.long_len > a.short_len && a.long_len < n {
                    let long_key = band_key(&join(&a.tokens[..a.long_len]));
                    if long_counts.get(&long_key).copied().unwrap_or(0) >= 2 {
                        len = a.long_len;
                    }
                }
                if len == a.short_len && known(&band_key(&join(&a.tokens[..len]))) <= 1 {
                    // One-off capital run: maybe it's a known band plus a capitalised title word.
                    if let Some(p) = known_prefix(&a.tokens, len, 2) {
                        len = p;
                    }
                }
                let title = title_after(&a.tokens, len);
                if title.is_empty() {
                    return Parsed { band: None, title: a.cleaned.clone() };
                }
                return Parsed { band: Some(join(&a.tokens[..len])), title };
            }
            if let Some((left, right)) = &a.dash {
                if known(&band_key(left)) <= 1 {
                    // "🎵Nightcore🎵 DEAMN - Rendezvous", "{39.4} Nightcore (Yellowcard) - Way Away":
                    // a well-known band hiding among other words on the left.
                    if let Some(word) = left
                        .split_whitespace()
                        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
                        .find(|w| band_key(w).chars().count() >= 3 && known(&band_key(w)) >= 3)
                    {
                        return Parsed { band: Some(word.to_string()), title: right.clone() };
                    }
                    // "Beautiful Mystery - Nightcore": the well-known band is on the right.
                    if let Some((band, title)) = find_mention(&a.cleaned, 3, &known) {
                        return Parsed { band: Some(band), title };
                    }
                    // "Teminite & Panda Eyes - Highscore": credit the artist other files know.
                    if let Some(first) = first_artist(left) {
                        if known(&band_key(first)) >= 1 {
                            return Parsed { band: Some(first.to_string()), title: right.clone() };
                        }
                    }
                }
                return Parsed { band: Some(left.clone()), title: right.clone() };
            }
            // No capitals and no dash: maybe it starts with a band other files established
            // ("Nightcore I Want My Tears Back").
            if let Some(p) = known_prefix(&a.tokens, n, 2) {
                if band_key(&join(&a.tokens[..p])).chars().count() >= 4 {
                    return Parsed { band: Some(join(&a.tokens[..p])), title: title_after(&a.tokens, p) };
                }
            }
            // ...or mentions one ("Rasputin nightcore").
            if let Some((band, title)) = find_mention(&a.cleaned, 3, &known) {
                return Parsed { band: Some(band), title };
            }
            // Numbered series such as anime openings: "One Piece 11", "Naruto 13", "JoJo overdrive".
            let series_known = |key: &str| series_counts.get(key).copied().unwrap_or(0) >= 2;
            if let Some(p) = series_prefix(a).filter(|&p| series_known(&band_key(&join(&a.tokens[..p])))) {
                return Parsed { band: Some(series_name(&a.tokens[..p])), title: a.cleaned.clone() };
            }
            if let Some(p) = (1..n).rev().find(|&p| series_known(&band_key(&join(&a.tokens[..p])))) {
                return Parsed { band: Some(series_name(&a.tokens[..p])), title: a.cleaned.clone() };
            }
            Parsed { band: None, title: a.cleaned.clone() }
        })
        .collect()
}

/// Convenience for one-off parsing (no library context).
#[allow(dead_code)]
pub fn parse_single(stem: &str) -> Parsed {
    resolve(&[analyze(stem)]).remove(0)
}

/// Builds a file name (without extension) from artist/title using a naming style.
pub fn format_name(artist: &str, title: &str, style: &str) -> String {
    let artist = artist.trim();
    let title = title.trim();
    match (artist.is_empty(), style) {
        (true, _) => title.to_string(),
        (false, "band_dash_title") => format!("{artist} - {title}"),
        (false, "title") => title.to_string(),
        // Default house style: "ALESTORM drink".
        (false, _) => format!("{} {}", artist.to_uppercase(), title.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib(names: &[&str]) -> Vec<Parsed> {
        resolve(&names.iter().map(|n| analyze(n)).collect::<Vec<_>>())
    }

    fn p(band: Option<&str>, title: &str) -> Parsed {
        Parsed { band: band.map(str::to_string), title: title.to_string() }
    }

    #[test]
    fn caps_convention() {
        assert_eq!(parse_single("ALESTORM chomp chomp"), p(Some("ALESTORM"), "chomp chomp"));
        assert_eq!(parse_single("THE UNGUIDED force of nature"), p(Some("THE UNGUIDED"), "force of nature"));
        assert_eq!(parse_single("ANGUS McSIX fireflies of doom"), p(Some("ANGUS McSIX"), "fireflies of doom"));
        assert_eq!(parse_single("DÄMMERLAND was muss das muss"), p(Some("DÄMMERLAND"), "was muss das muss"));
        assert_eq!(parse_single("SOILWORK stålfågel"), p(Some("SOILWORK"), "stålfågel"));
        assert_eq!(parse_single("BEETHOVEN Virus"), p(Some("BEETHOVEN"), "Virus"));
        assert_eq!(parse_single("BATTLE BEAST push It to the limit"), p(Some("BATTLE BEAST"), "push It to the limit"));
        assert_eq!(
            parse_single("SHIRO SAGISU stand up be strong REMIX"),
            p(Some("SHIRO SAGISU"), "stand up be strong REMIX")
        );
        assert_eq!(parse_single("MJ smooth criminal"), p(Some("MJ"), "smooth criminal"));
        assert_eq!(parse_single("POWERWOLF sacred & wild"), p(Some("POWERWOLF"), "sacred & wild"));
        assert_eq!(parse_single("3 DOORS DOWN kryptonite"), p(Some("3 DOORS DOWN"), "kryptonite"));
        assert_eq!(parse_single("SYSTEM OF A DOWN toxicity"), p(Some("SYSTEM OF A DOWN"), "toxicity"));
        assert_eq!(parse_single("ADELE I drink wine"), p(Some("ADELE"), "I drink wine"));
        assert_eq!(parse_single("BONEY M ma baker"), p(Some("BONEY M"), "ma baker"));
        assert_eq!(parse_single("TENACIOUS D wonderboy"), p(Some("TENACIOUS D"), "wonderboy"));
    }

    #[test]
    fn well_known_band_mentioned_elsewhere() {
        let names = [
            "Nightcore - Miracle",
            "Nightcore - Warriors",
            "Nightcore - Rise Again",
            "Beautiful Mystery - Nightcore",
            "Everytime we touch - Nightcore - HD",
            "Fleetwood Mac - Everywhere (Nightcore)",
            "My Cherie Amour (Nightcore⧸Sped Up)",
            "Rasputin nightcore",
            "Nightcore-Sound of The Underground",
            "Thunderstruck - Nightcore [Owl City feat. Sarah Russell]",
            "Teminite - Ascent",
            "Teminite & Panda Eyes - Highscore",
        ];
        let r = lib(&names);
        assert_eq!(r[3], p(Some("Nightcore"), "Beautiful Mystery"));
        assert_eq!(r[4], p(Some("Nightcore"), "Everytime we touch - HD"));
        assert_eq!(r[5], p(Some("Nightcore"), "Fleetwood Mac - Everywhere"));
        assert_eq!(r[6], p(Some("Nightcore"), "My Cherie Amour (Sped Up)"));
        assert_eq!(r[7], p(Some("nightcore"), "Rasputin"));
        assert_eq!(r[8], p(Some("Nightcore"), "Sound of The Underground"));
        assert_eq!(r[9], p(Some("Nightcore"), "Thunderstruck [Owl City feat. Sarah Russell]"));
        assert_eq!(r[11], p(Some("Teminite"), "Highscore"));
        let r = lib(&["Nightcore - A", "Nightcore - B", "Nightcore - C", "🎵Nightcore🎵 DEAMN - Rendezvous ♪",
            "{39.4} Nightcore (Yellowcard) - Way Away (with lyrics)", "Nightcore _ Dynasty (lyrics)"]);
        assert_eq!(r[3], p(Some("Nightcore"), "Rendezvous ♪"));
        assert_eq!(r[4], p(Some("Nightcore"), "Way Away (with lyrics)"));
        assert_eq!(r[5], p(Some("Nightcore"), "Dynasty (lyrics)"));
    }

    #[test]
    fn numbered_series() {
        let r = lib(&["One Piece 11", "One Piece 6", "JoJo 2", "JoJo 9", "JoJo overdrive", "Fire Force 1", "Soul Eater 1",
            "The Living Tombstone fnaf 2", "The Living Tombstone fnaf 4", "Polish Cow Chill"]);
        assert_eq!(r[0], p(Some("One Piece"), "One Piece 11"));
        assert_eq!(r[4], p(Some("JoJo"), "JoJo overdrive"));
        assert_eq!(r[5], p(None, "Fire Force 1"));
        assert_eq!(r[6], p(None, "Soul Eater 1"));
        assert_eq!(r[7], p(Some("The Living Tombstone"), "The Living Tombstone fnaf 2"));
        assert_eq!(r[9], p(None, "Polish Cow Chill"));
    }

    #[test]
    fn no_band() {
        assert_eq!(parse_single("Lord of the Dance"), p(None, "Lord of the Dance"));
        assert_eq!(parse_single("Sweet Dreams Are Made Of This"), p(None, "Sweet Dreams Are Made Of This"));
        assert_eq!(parse_single("JoJo 2"), p(None, "JoJo 2"));
        assert_eq!(parse_single("I want out"), p(None, "I want out"));
    }

    #[test]
    fn dash_and_ytdlp_names() {
        assert_eq!(parse_single("Nightcore - Miracle [oa79GczkcPs]"), p(Some("Nightcore"), "Miracle"));
        assert_eq!(
            parse_single("Persona 3 OST - Burn My Dread [AcCoPQE6g10]"),
            p(Some("Persona 3 OST"), "Burn My Dread")
        );
        assert_eq!(parse_single("Nightcore- Glad You Came [vu5Q5Fox2ng]"), p(Some("Nightcore"), "Glad You Came"));
        assert_eq!(
            parse_single("07. Pokemon The Movie 2000： Flying Without Wing [uES6qMgGucE]"),
            p(None, "Pokemon The Movie 2000： Flying Without Wing")
        );
    }

    #[test]
    fn library_votes() {
        let r = lib(&["SUM 41 fat lip", "SUM 41 in too deep", "TOOL schism", "TOOL 46 & 2"]);
        assert_eq!(r[0], p(Some("SUM 41"), "fat lip"));
        assert_eq!(r[1], p(Some("SUM 41"), "in too deep"));
        assert_eq!(r[3], p(Some("TOOL"), "46 & 2"));

        let r = lib(&["ALESTORM drink", "ALESTORM keelhauled", "ALESTORM P.A.R.T.Y."]);
        assert_eq!(r[2], p(Some("ALESTORM"), "P.A.R.T.Y."));

        let r = lib(&["NEKONOMICON scp173", "NEKONOMICON cats", "NEKONOMICON SCP-049 doctor"]);
        assert_eq!(r[2], p(Some("NEKONOMICON"), "SCP-049 doctor"));

        let r = lib(&["Nightcore - Miracle", "Nightcore - Warriors", "Nightcore  I Want My Tears Back"]);
        assert_eq!(r[2], p(Some("Nightcore"), "I Want My Tears Back"));
    }

    #[test]
    fn keys_merge_case_variants() {
        assert_eq!(band_key("ANGUS McSIX"), band_key("ANGUS  MCSIX"));
        assert_eq!(band_key("BEAST IN BLACK"), band_key("BEASTINBLACK"));
        assert_eq!(band_key("AC/DC"), band_key("ac dc"));
    }

    #[test]
    fn formats_names() {
        assert_eq!(format_name("Alestorm", "Drink", "band_title"), "ALESTORM drink");
        assert_eq!(format_name("Alestorm", "Drink", "band_dash_title"), "Alestorm - Drink");
        assert_eq!(format_name("", "Drink", "band_title"), "Drink");
    }
}

#[cfg(test)]
mod corpus {
    /// Prints how a real library would be grouped: `PLAYR_NAMES=names.txt cargo test corpus -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_corpus() {
        let Ok(path) = std::env::var("PLAYR_NAMES") else { return };
        let text = std::fs::read_to_string(path).unwrap();
        let names: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let parsed = super::resolve(&names.iter().map(|n| super::analyze(n)).collect::<Vec<_>>());
        let mut bands: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for (n, p) in names.iter().zip(parsed) {
            let key = p.band.as_deref().map(super::band_key).unwrap_or_else(|| "~NO BAND".into());
            bands.entry(key).or_default().push(format!("{n}  =>  [{}] {}", p.band.unwrap_or_default(), p.title));
        }
        for (band, files) in &bands {
            println!("{band} ({})", files.len());
            if band == "~NO BAND" || files.len() == 1 {
                for f in files {
                    println!("      {f}");
                }
            }
        }
        println!("TOTAL BANDS: {}", bands.len());
    }
}
