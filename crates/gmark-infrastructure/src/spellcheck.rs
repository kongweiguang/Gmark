// @author kongweiguang

//! Local offline English spelling provider. Source text never leaves the process.
//!
//! By default this module uses a fast, zero-ML, lock-free curated English dictionary
//! so default builds do not compile the `harper-core` / `burn` ML stack. Enabling the
//! optional non-default `spellcheck-harper` feature switches to Harper when desired.

use std::ops::Range;

/// UTF-8 byte-range spelling diagnostic produced by the local offline spellchecker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellingDiagnostic {
    pub range: Range<usize>,
    pub original: String,
    pub message: String,
    pub replacements: Vec<String>,
}

/// Stateless handle for local offline spellchecking.
#[derive(Clone, Copy, Debug, Default)]
pub struct HarperSpellchecker;

impl HarperSpellchecker {
    /// Checks `text` locally and returns diagnostics mapped to UTF-8 byte ranges.
    pub fn check_spelling(&self, text: &str) -> Vec<SpellingDiagnostic> {
        check_spelling(text)
    }
}

/// Checks `text` locally and maps every diagnostic range to UTF-8 byte offsets.
///
/// The default zero-ML backend uses an immutable `OnceLock` dictionary without any
/// global `Mutex`, keeping concurrent background spellcheck calls contention-free.
#[cfg(not(feature = "spellcheck-harper"))]
pub fn check_spelling(text: &str) -> Vec<SpellingDiagnostic> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let dict = dictionary();
    let mut diagnostics = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;

    while index < bytes.len() {
        if !bytes[index].is_ascii_alphabetic() {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphabetic()
                || (bytes[index] == b'\''
                    && bytes.get(index + 1).is_some_and(u8::is_ascii_alphabetic)))
        {
            index += 1;
        }
        let end = index;
        let word = &text[start..end];
        if should_skip_token(text, start, end, word) {
            continue;
        }

        let normalized = strip_possessive(word);
        if normalized.len() < 2 {
            continue;
        }
        let lower = normalized.to_ascii_lowercase();
        if dict.contains(&lower) {
            continue;
        }

        let replacements = dict.suggest(&lower, word_casing(normalized), MAX_SUGGESTIONS);
        let message = if let Some(first) = replacements.first() {
            format!("Did you mean `{first}`?")
        } else {
            format!("Unknown word `{word}`.")
        };
        diagnostics.push(SpellingDiagnostic {
            range: start..end,
            original: word.to_owned(),
            message,
            replacements,
        });
    }

    diagnostics
}

#[cfg(feature = "spellcheck-harper")]
pub fn check_spelling(text: &str) -> Vec<SpellingDiagnostic> {
    use std::sync::{Mutex, OnceLock};

    use harper_core::linting::{LintGroup, LintKind, Linter, Suggestion};
    use harper_core::spell::FstDictionary;
    use harper_core::{Dialect, Document};

    static LINTER: OnceLock<Mutex<LintGroup>> = OnceLock::new();

    if text.trim().is_empty() {
        return Vec::new();
    }
    let document = Document::new_plain_english_curated(text);
    let linter = LINTER.get_or_init(|| {
        Mutex::new(LintGroup::new_curated(
            FstDictionary::curated(),
            Dialect::American,
        ))
    });
    let Ok(mut linter) = linter.lock() else {
        return Vec::new();
    };
    let lints = linter.lint(&document);
    let mut char_to_byte = text
        .char_indices()
        .map(|(offset, _)| offset)
        .collect::<Vec<_>>();
    char_to_byte.push(text.len());

    lints
        .into_iter()
        .filter(|lint| lint.lint_kind == LintKind::Spelling)
        .filter_map(|lint| {
            let start = *char_to_byte.get(lint.span.start)?;
            let end = *char_to_byte.get(lint.span.end)?;
            let replacements = lint
                .suggestions
                .into_iter()
                .filter_map(|suggestion| match suggestion {
                    Suggestion::ReplaceWith(chars) => Some(chars.into_iter().collect()),
                    _ => None,
                })
                .take(5)
                .collect();
            Some(SpellingDiagnostic {
                range: start..end,
                original: text[start..end].to_owned(),
                message: lint.message,
                replacements,
            })
        })
        .collect()
}

#[cfg(not(feature = "spellcheck-harper"))]
const MAX_SUGGESTIONS: usize = 5;

#[cfg(not(feature = "spellcheck-harper"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Casing {
    Lower,
    Title,
    Upper,
}

#[cfg(not(feature = "spellcheck-harper"))]
fn word_casing(word: &str) -> Casing {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return Casing::Lower;
    };
    if !first.is_ascii_uppercase() {
        return Casing::Lower;
    }
    if chars.all(|ch| !ch.is_ascii_alphabetic() || ch.is_ascii_uppercase()) {
        Casing::Upper
    } else {
        Casing::Title
    }
}

#[cfg(not(feature = "spellcheck-harper"))]
fn apply_casing(candidate: &str, casing: Casing) -> String {
    match casing {
        Casing::Lower => candidate.to_owned(),
        Casing::Upper => candidate.to_ascii_uppercase(),
        Casing::Title => {
            let mut chars = candidate.chars();
            let Some(first) = chars.next() else {
                return String::new();
            };
            let mut out = String::with_capacity(candidate.len());
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
            out
        }
    }
}

#[cfg(not(feature = "spellcheck-harper"))]
fn strip_possessive(word: &str) -> &str {
    word.strip_suffix("'s")
        .or_else(|| word.strip_suffix("'S"))
        .or_else(|| word.strip_suffix('\''))
        .unwrap_or(word)
}

/// Skips tokens that represent non-English text, code identifiers, URLs, paths, or acronyms
/// so plain-prose English spellchecking produces clean diagnostics without false noise.
#[cfg(not(feature = "spellcheck-harper"))]
fn should_skip_token(text: &str, start: usize, end: usize, word: &str) -> bool {
    let prev = text[..start].chars().next_back();
    let next = text[end..].chars().next();

    // Adjacent to non-ASCII letters (e.g. `café`, `naïve`) or identifier/digit chars.
    if prev.is_some_and(|ch| ch.is_alphabetic() || ch.is_ascii_digit() || ch == '_' || ch == '@') {
        return true;
    }
    if next.is_some_and(|ch| ch.is_alphabetic() || ch.is_ascii_digit() || ch == '_' || ch == '@') {
        return true;
    }
    // Skip URLs, domains, file paths, and scheme-prefixed tokens.
    if matches!(prev, Some('/' | '\\')) {
        return true;
    }
    if text[..start].ends_with("://") || text[end..].starts_with("://") {
        return true;
    }
    if prev == Some('.')
        && text[..start - 1]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
    {
        return true;
    }
    if next == Some('.')
        && text[end + 1..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
    {
        return true;
    }
    if next == Some('/')
        && text[end + 1..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '.')
    {
        return true;
    }
    // Skip short ALL_CAPS acronyms (HTTP, JSON, URL, PDF, API, ...) and camelCase/PascalCase.
    if word.len() <= 6 && word.bytes().all(|b| b.is_ascii_uppercase()) {
        return true;
    }
    if word[1..].bytes().any(|b| b.is_ascii_uppercase()) {
        return true;
    }
    false
}

#[cfg(not(feature = "spellcheck-harper"))]
struct SpellDictionary {
    words: std::collections::HashSet<&'static str>,
    by_len: Vec<Vec<&'static str>>,
}

#[cfg(not(feature = "spellcheck-harper"))]
fn dictionary() -> &'static SpellDictionary {
    use std::sync::OnceLock;

    static DICT: OnceLock<SpellDictionary> = OnceLock::new();
    DICT.get_or_init(SpellDictionary::build)
}

#[cfg(not(feature = "spellcheck-harper"))]
impl SpellDictionary {
    fn build() -> Self {
        let mut words = std::collections::HashSet::with_capacity(2048);
        let mut max_len = 0usize;
        for word in CURATED_ENGLISH_WORDS.split_ascii_whitespace() {
            if words.insert(word) {
                max_len = max_len.max(word.len());
            }
        }
        let mut by_len = vec![Vec::new(); max_len + 1];
        for &word in &words {
            if let Some(bucket) = by_len.get_mut(word.len()) {
                bucket.push(word);
            }
        }
        for bucket in &mut by_len {
            bucket.sort_unstable();
        }
        Self { words, by_len }
    }

    fn has_exact(&self, word: &str) -> bool {
        self.words.contains(word)
    }

    /// Checks exact membership and conservative English inflections/prefixes.
    fn contains(&self, word: &str) -> bool {
        if self.has_exact(word) || self.matches_inflection(word) {
            return true;
        }
        const PREFIXES: &[&str] = &["un", "re", "non", "pre", "post", "sub", "auto", "multi"];
        for prefix in PREFIXES {
            if let Some(rest) = word.strip_prefix(prefix)
                && rest.len() >= 4
                && (self.has_exact(rest) || self.matches_inflection(rest))
            {
                return true;
            }
        }
        false
    }

    fn matches_inflection(&self, word: &str) -> bool {
        if let Some(stem) = word.strip_suffix("ies")
            && stem.len() >= 2
            && self.has_stem_plus(stem, "y")
        {
            return true;
        }
        if let Some(stem) = word.strip_suffix("ied")
            && stem.len() >= 2
            && self.has_stem_plus(stem, "y")
        {
            return true;
        }
        if let Some(stem) = word.strip_suffix("ier")
            && stem.len() >= 2
            && self.has_stem_plus(stem, "y")
        {
            return true;
        }
        if let Some(stem) = word.strip_suffix("iest")
            && stem.len() >= 2
            && self.has_stem_plus(stem, "y")
        {
            return true;
        }
        if let Some(stem) = word.strip_suffix("ily")
            && stem.len() >= 2
            && self.has_stem_plus(stem, "y")
        {
            return true;
        }
        if let Some(stem) = word.strip_suffix("ves")
            && stem.len() >= 2
            && (self.has_stem_plus(stem, "f") || self.has_stem_plus(stem, "fe"))
        {
            return true;
        }
        for suffix in [
            "s", "es", "ed", "d", "ing", "er", "est", "ly", "ness", "ment", "ful", "less", "able",
            "ible",
        ] {
            let Some(stem) = word.strip_suffix(suffix) else {
                continue;
            };
            if stem.len() < 2 {
                continue;
            }
            if self.has_exact(stem) {
                return true;
            }
            // Silent-e restoration (e.g. writing -> write, changed -> change, usable -> use).
            if matches!(suffix, "ing" | "er" | "est" | "able" | "ible")
                && self.has_stem_plus(stem, "e")
            {
                return true;
            }
            // Doubled trailing consonant (e.g. running -> run, stopped -> stop).
            if matches!(suffix, "ing" | "ed" | "er" | "est")
                && let Some(dedup) = strip_doubled_tail(stem)
                && self.has_exact(dedup)
            {
                return true;
            }
        }
        false
    }

    fn has_stem_plus(&self, stem: &str, suffix: &str) -> bool {
        let mut candidate = String::with_capacity(stem.len() + suffix.len());
        candidate.push_str(stem);
        candidate.push_str(suffix);
        self.has_exact(candidate.as_str())
    }

    /// Generates up to `limit` deterministic Damerau-Levenshtein suggestions ranked by
    /// edit distance, matching leading letter, length proximity, and dictionary order.
    fn suggest(&self, lower: &str, casing: Casing, limit: usize) -> Vec<String> {
        let max_dist = if lower.len() <= 4 { 1 } else { 2 };
        let min_len = lower.len().saturating_sub(max_dist).max(2);
        let max_len = (lower.len() + max_dist).min(self.by_len.len().saturating_sub(1));
        let first = lower.as_bytes().first().copied();
        let target = lower.as_bytes();

        let mut scored: Vec<(usize, bool, usize, &'static str)> = Vec::new();
        for len in min_len..=max_len {
            let Some(bucket) = self.by_len.get(len) else {
                continue;
            };
            for &candidate in bucket {
                let dist = osa_distance_bounded(target, candidate.as_bytes(), max_dist);
                if dist <= max_dist {
                    let first_mismatch = candidate.as_bytes().first().copied() != first;
                    let len_diff = candidate.len().abs_diff(lower.len());
                    scored.push((dist, first_mismatch, len_diff, candidate));
                }
            }
        }
        scored.sort_unstable();
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, _, word)| apply_casing(word, casing))
            .collect()
    }
}

#[cfg(not(feature = "spellcheck-harper"))]
fn strip_doubled_tail(stem: &str) -> Option<&str> {
    let bytes = stem.as_bytes();
    let len = bytes.len();
    if len >= 3 && bytes[len - 1] == bytes[len - 2] && bytes[len - 1].is_ascii_alphabetic() {
        Some(&stem[..len - 1])
    } else {
        None
    }
}

/// Optimal String Alignment (Damerau-Levenshtein with adjacent transposition cost 1)
/// bounded by `max_dist` for fast zero-allocation candidate scoring.
#[cfg(not(feature = "spellcheck-harper"))]
fn osa_distance_bounded(a: &[u8], b: &[u8], max_dist: usize) -> usize {
    let m = a.len();
    let n = b.len();
    if m.abs_diff(n) > max_dist {
        return max_dist + 1;
    }
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    // Stack buffer avoids heap allocation for typical English word lengths.
    const STACK_CAP: usize = 48;
    let mut heap_buf;
    let mut stack_buf = [0usize; STACK_CAP * 3];
    let stride = n + 1;
    let rows = if stride <= STACK_CAP {
        &mut stack_buf[..stride * 3]
    } else {
        heap_buf = vec![0usize; stride * 3];
        &mut heap_buf[..]
    };
    let (mut prev2_off, mut prev_off, mut curr_off) = (0, stride, stride * 2);
    for j in 0..=n {
        rows[prev_off + j] = j;
    }
    for i in 1..=m {
        rows[curr_off] = i;
        let mut row_min = i;
        let ai = a[i - 1];
        for j in 1..=n {
            let bj = b[j - 1];
            let cost = usize::from(ai != bj);
            let mut val = (rows[prev_off + j] + 1)
                .min(rows[curr_off + j - 1] + 1)
                .min(rows[prev_off + j - 1] + cost);
            if i > 1 && j > 1 && ai == b[j - 2] && a[i - 2] == bj {
                val = val.min(rows[prev2_off + j - 2] + 1);
            }
            rows[curr_off + j] = val;
            row_min = row_min.min(val);
        }
        if row_min > max_dist {
            return max_dist + 1;
        }
        let next_prev2 = prev_off;
        let next_prev = curr_off;
        curr_off = prev2_off;
        prev2_off = next_prev2;
        prev_off = next_prev;
    }
    rows[prev_off + n]
}

// Curated offline English lexicon covering common prose, writing, Markdown, UI, and software terms.
// Intentionally excludes common typos (e.g. `sentnce`, `mispelled`, `funciton`, `ths`, `teh`).
#[cfg(not(feature = "spellcheck-harper"))]
const CURATED_ENGLISH_WORDS: &str = "\
about above absent accept access account accurate achieve across act action active actual add \
address adjust admin advance advice affect afford afraid after again against age agency agenda \
agent ago agree ahead aid aim air album alert algorithm align all allow almost alone along already \
also alter although always among amount analysis anchor angle animal announce another answer any \
anyone anything apart appeal appear apply approach approve archive area argue arise arm around \
arrange array arrow article artist aside ask aspect assert assess asset assign assist assume \
attach attack attempt attend attention audio audit author auto automatic available average avoid \
aware away back background backup badge balance band bar base basic basis batch battery beam bear \
beat beauty because become bed before begin behavior behind belief believe belong below bench \
benchmark benefit beside best better between beyond big binary bind bit black blank blend block \
blockquote blog blue board body bold bond book bookmark boolean border both bottom bound box brain \
branch brand brave bread break bridge brief bright bring broad broken browser brush budget buffer \
bug build builder bullet bundle busy button buy byte cache calculate call callout calm camera \
cancel candidate cannot canvas capable capacity capital capture card care careful carry case cast \
catalog catch category cause cell center central century certain chain chair challenge chance \
change channel chapter character charge chart chat check checkbox checklist checksum cherry child \
choice choose circle cite city claim class classic clean clear click client clip clipboard clock \
close cloud cluster code collapse collect collection color column combine come comfort command \
comment commit common compact compare compile complete complex component compose compress compute \
concept concern confirm conflict connect consent consider consist console constant constrain \
consume contact contain content context continue contrast control convert cookie cool copy core \
corner correct cost could count counter country couple course court cover crash create credit \
critical crop cross crowd crown crucial current cursor curve custom cut cycle daily damage dark \
data database date day dead deadline deal debug decade decide decision declare decode default \
define definite definitely degree delay delete deliver demand demo dense deny depend \
depth derive describe design desktop detail detect determine develop device diagram dialog diary \
dictionary did didn't difference different difficult digit direct direction directory disable \
discard discover discuss display distance distinct divide divider do doc document does doesn't \
dollar domain done don't dot double down download draft drag draw dream drink drive drop dropdown \
dual due duplicate during dynamic each eager early earn earth ease easy echo edge edit editor \
effect effort eight either eject element else email embed emit emoji empty enable encode \
encoding end engine enhance enjoy enough ensure enter entire entry enum environment equal equip \
error escape essay essential establish estimate even evening event ever every everybody everyone \
everything exact example exceed except excess exchange exclude execute exist exit expand expect \
expense expert explain explicit explore export expose express extend extension extra extract \
eye face fact factor fail failure fair fall false family famous far fast fatal fault favor \
feature feed feedback feel fence few field fifth figure file filename fill filter final find \
fine finger finish fire firm first fit five fix flag flame flash flat flip float floor flow \
fluid flush focus fold folder follow font food foot footer for forbid force foreign forest \
forever forget fork form format formula forward found foundation four frame framework free fresh \
friend from front frontmatter full function fund funny future gain game gap garden gate gather \
general generate generation generic genre gentle get gift give glad glass global glyph go goal \
gold good govern government grab grade grain grand grant graph graphic grasp grass gray great \
green grid ground group grow guarantee guard guess guest guide gutter habit half hall hand handle \
hang happen happy hard hardware harm harsh has hasn't have haven't head header heading health \
hear heart heat heavy height help here hero hidden hide high highlight hint history hit hold home \
honor hook hope horizontal host hot hour house hover how however huge human humor hundred \
hyperlink icon idea ideal identity idle ignore image impact implement implicit imply import \
important improve include income increase indeed indent index indicate indirect info inherit \
initial inject inline input insert inside inspect install instance instead intact integer \
integrate intent interact interest interface internal interpret interval into introduce invalid \
investigate invite involve iron island isolated issue it item its itself it's join joint journal \
journey judge jump just justify keep kernel key keyboard keyword kind king kit kitchen knee \
know knowledge label lack ladder lamp land language large last late later latest launch law \
layer layout lazy lead leaf league learn least leave left legacy legal legend length less lesson \
let let's letter level library license lie life lift light like likely limit line linear link \
lint list listen literal live load local locale locate location lock log logic login logo long \
look loop loose lose loss lost lot loud love low lower lucky lunch machine macro magic mail \
main maintain major make manage manager manual many map margin mark markdown marker market \
mask mass master match material math matrix matter maximum maybe mean meaning measure media \
medium meet member memo memory menu merge merit message meta metadata metal meter method middle \
might mild mile milk mind minimal minimum minor minute mirror miss missing misspelled mistake \
mix mobile modal mode model modern modify module moment money monitor month mood more morning \
most mostly mother motion mount mouse move much multi multiple music must mute mutual my myself \
name narrow native natural nature near nearly neat necessary need negative neighbor neither \
nested net network neutral never new newline news next nice night nine noble node noise none \
normal north nose not note notebook nothing notice notify noun novel now null number numeric \
object observe obvious occur ocean odd off offer office offline often old omit once one online \
only onto open operand operate operation operator opinion option optional orange order ordinary \
origin other otherwise ought our out outcome outer outline output outside over overall \
overflow overlay override overview own owner pack package pad padding page paint pair palette \
pan pane panel paper paragraph parallel parameter parent parity parse parser part partial \
particular partly partner party pass paste patch path pattern pause pay payload peak peer pen \
pending people per percent perfect perform perhaps period permit persist person phase phone \
photo phrase pick picture piece pin pinch pipe pixel place plain plan plane planet plant plate \
platform play player please plenty plot plug plugin plus pocket poem point pointer policy polish \
polite pool poor pop popover popular port portal portion pose position positive possible post \
potential pound pour power practical practice praise prefer preference prefix preload prepare \
present preserve press pretty prevent preview previous price primary prime print prior priority \
private prize probably problem process produce product profile profit program progress project \
promise promote prompt proof proper property propose protect protocol proud prove provide \
provider proxy public publish pull pulse pump pure purpose push put puzzle quality quarter \
query question quick quiet quit quite quote radial radio radius rail rain raise random range \
rank rapid rare raster rate rather ratio reach react read reader ready real realize really reason \
rebuild recall receive recent recognize record recover recovery red redo reduce refer reference \
reflect refresh region register regular reject relate relation relative release relevant \
reliable relief reload rely remain remember remind remote remove rename render repair repeat \
replace replay reply report request require rescue research reserve reset resize resolve \
resource respect respond response rest restore result resume retail retain retry return reveal \
reverse review revision reward rhythm rich ride right rigid ring rise risk road rock role roll \
room root rotate rough round route routine row royal rubber rule run runtime safe safety said \
same sample sandbox sand save scale scan scene schedule schema scheme scope score scratch \
screen script scroll scrollbar seal search season second secret section secure security seed \
seek seem segment select selection self sell semantic send senior sense sensitive sentence \
separate sequence serial series serious serve server service session set setting setup seven \
several severe shade shadow shake shall shape share sharp she sheet shell shift shine ship \
shock shoe shop short shortcut should shouldn't show shrink shut side sidebar sight sign signal \
silent silver similar simple since single sink site size sketch skill skin skip slab slack sleep \
slice slide slider slight slim slip slot slow small smart smell smile smooth snap snapshot snow \
so soft software solid solution solve some somebody somehow someone something sometime soon \
sorry sort soul sound source south space span spare spark speak special specific specify speed \
spell spellcheck spellchecker spellchecking spend spin split sponsor spot spread spring square \
stability stable stack staff stage stair stake stamp stand standard star start state static \
status stay steady steel steep stem step stick sticky still stock stone stop storage store \
storm story straight strange strategy stream street strength stress strict strike string strip \
stroke strong struct structure struggle studio study stuff style subject submit subset subtract \
succeed success such sudden suffer suggest suite sum summary summer sun super supply support \
suppose sure surface surge surprise surround survey survive suspect swap swatch sweat sweet \
swift swim swing switch symbol symmetry sync syntax system tab table tablet tag tail take talk \
tall tap target task taste tax team tear tech technical technique tell temp template temporary \
ten tend tender tension term terminal terms test text texture than thank that that's the their \
them theme then theory there there's therefore these they they're thick thin thing think third \
this those though thought thousand thread threat three threshold through throw thumb tick \
ticket tide tidy tight tile tilt time timeline timer tiny tip title today together toggle token \
tone too tool toolbar toolkit tooltip top topic total touch tough tour toward tower town trace \
track trade traffic trail train trait transfer transform transition translate transmit trash \
travel tray treat tree trend trial triangle trick trigger trim trip trivial true truly trust \
truth try tube tune tunnel turn twelve twenty twice twin two type typography ugly unable undo \
unify union unique unit unite universe unknown unless unlike unlock until up update upgrade \
upload upon upper upright upset urban urge urgent usage use useful user usual utility valid \
validate value valve vanish variable variant vary vast vector vendor verb verify version \
vertical very via view viewer virtual visible visit visual voice void volume vote wait wake \
walk wall want warm warn warning was wasn't waste watch watcher water wave way we weak wealth \
wear web website week weekly weight welcome well went were weren't west wet what what's wheel \
when where whereas whether which while white who whole whom whose why wide widget width will \
win wind window winter wire wisdom wise wish with within without won't wood word work workbench \
worker workflow workspace world worry worse worst worth would wouldn't wrap wrapper write \
writer writing wrong yard year yellow yes yet you young your yours yourself you're you've zero \
zone zoom";
