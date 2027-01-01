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
able about above abroad absence absent absolute abstract absurd academy accent accept access \
accident accommodate accompany accomplish accord accordance according accordingly account \
accountant accurate accusation accuse achieve acid acquire acquisition acre across act action \
active actual actually acute adapt adaptation adapter adaptive add added addition additional \
address adequate adjust adjustment admin administration administrative administrator admire \
admission admit adopt adoption adult advance advanced advantage adventure advertise \
advertisement advice advise adviser advisor advocate affair affect afford afraid african after \
afternoon again against age agency agenda agent aggressive ago agree agreement agricultural \
agriculture ahead aid aim air aircraft airline airport alarm album alcohol alert algorithm alias \
alien align alignment alike alive all alliance allocate allocation allow allowance ally almost \
alone along alongside already also alter alternative although altogether always am amazing \
ambition ambitious american among amount an analyse analysed analysing analysis analyst analytic \
analytical analyze analyzed analyzing ancestor anchor ancient angel anger angle angry animal \
ankle anniversary announce announcement annoy annual another answer anticipate anxiety anxious \
any anybody anyhow anyone anything anyway anywhere apart apartment apologize apology app \
apparent apparently appeal appear appearance apple application apply appoint appointment \
appreciate appreciation approach appropriate approval approve approximate approximately april \
arabic archive are area aren't argue argument arise arm armed armor armour army around arrange \
arrangement array arrest arrival arrive arrow art article artificial artist artistic as aside \
ask asleep aspect assault assemble assembly assert assess assessment asset assign assignment \
assist assistance assistant associate association assume assumption assure asthma astronaut at \
ate athlete athletic atmosphere attach attachment attack attempt attend attendance attention \
attitude attorney attract attraction attractive attribute audience audio audit august aunt \
author authority authorize auto automate automated automatic automatically automation autonomous \
autonomy autumn availability available avenue average avoid await awake award aware awareness \
away awesome awful awkward axis baby back backbone backdrop background backup backward backwards \
backyard bacon bacteria bad badge badly bag bake baker balance balanced balcony ball balloon \
ballot ban banana band bank banker banking banner bar bare barely bargain bark barn barrel \
barrier base baseball based basement basic basically basin basis basket basketball bat batch \
bath bathroom battery battle bay be beach beam bean bear beard beat beautiful beauty because \
become bed bedroom bee beef been beer before beg began begin beginner beginning begun behalf \
behave behavior behaviour behind being belief believe bell belly belong beloved below belt bench \
benchmark bend beneath beneficial benefit bent beside besides best bet betray better between \
beyond bias bible bicycle bid big bike bill billion bin binary bind binding bio biography \
biological biology bird birth birthday bishop bit bite bitten bitter black blade blame blank \
blanket blast bled bleed blend bless blessing blew blind blink block blockchain blockquote blog \
blood bloody bloom blossom blow blown blue board boat body boil bold bolt bomb bond bone bonus \
book bookmark bookshelf bookstore boolean boom boost boot border bore bored boring born borne \
borrow boss both bother bottle bottom bought bounce bound boundary bow bowl box boy boyfriend \
bracket brain brake branch brand brass brave bread breadth break breakdown breakfast breast \
breath breathe bred breed brick bride bridge brief briefly bright brilliant bring broad \
broadcast broke broken broker bronze brother brought brown browse browser brush bubble bucket \
buddy budget buff buffer bug build builder building built bulb bulk bull bullet bulletin bunch \
bundle burden bureau burn burnt burst bury bus bush business businessman busy but butter \
butterfly button buy buyer buzz by bye byte cab cabin cabinet cable cache cafe cafeteria cage \
cake calculate calculation calendar call callable callback caller callout calm camera camp \
campaign campus can can't canal cancel canceled canceling cancelled cancelling cancer candidate \
candle candy cane cannot canvas cap capability capable capacity cape capital captain caption \
capture car carbon card care careful carefully careless cargo carpet carriage carrier carrot \
carry cart cartoon carve case cash casino cast castle casual cat catalog catalogue catch \
category cater catholic cattle caught cause cautious cave ceiling celebrate celebration \
celebrity cell cellular cement cemetery cent center central centre century ceremony certain \
certainly chain chair chairman challenge chamber champion championship chance change channel \
chaos chapter character characteristic characterize charge charity chart charter chase chat \
cheap cheat check checkbox checker checklist checkout checkpoint checksum cheek cheer cheese \
chef chemical chemistry cherry chest chew chicken chief child childhood children chill chin \
chinese chip chocolate choice choir choose chop chord chorus chose chosen chrome chronic chunk \
church cigarette cinema circle circuit circular circumstance cite citizen city civic civil \
civilian claim clap clarify clarity clash class classic classical classroom clause clay clean \
cleaner cleanup clear clearly clerk clever click client cliff climate climb clinic clinical clip \
clipboard clock clone close closed closely closer closest closet closing closure cloth clothes \
clothing cloud club clue cluster coach coal coast coastal coat code codec coder coffee coin \
coincide cold collaborate collaboration collapse collar colleague collect collection collective \
collector college collision colon colonial colony color colorful colour column comb combat \
combination combine combined combo come comedy comfort comfortable comic coming comma command \
commander comment commentary commerce commercial commission commit commitment committee \
commodity common commonly communicate communication community compact companion company \
comparable compare comparison compartment compass compel compensate compete competition \
competitive competitor compile compiler complain complaint complement complete completely \
complex complexity compliance compliant complicate complicated comply component compose \
composite composition compound comprehensive compress compression comprise compute computer \
computing conceal concede conceive concentrate concentration concept concern concerned \
concerning concert conclude conclusion concrete condemn condition conduct conference confess \
confidence confident confine confirm confirmation conflict confront confuse confusion congress \
connect connected connection conscious consensus consent consequence conservative consider \
considerable consideration consist consistent console consolidate constant constantly constitute \
constitution constitutional constrain constraint construct construction consult consultant \
consultation consume consumer consumption contact contain container contaminate contemplate \
contemporary content contest context continent continue continued continuous contract contrast \
contribute contribution control controversial controversy convenience convenient convention \
conventional conversation convert convey convict convince cook cookie cool cooperate cooperation \
coordinate coordination cop cope copy copyright cord core corn corner corporate corporation \
correct correction correctly correlate correspond corridor corrupt corruption cost costume \
cottage cotton couch cough could couldn't council counsel count counter country countryside \
county couple courage course court courtesy courtroom cousin cover coverage cow crack craft \
crash crawl crazy cream create creation creative creativity creator creature credibility credit \
crept crew crime criminal crisis crisp criteria criterion critical criticism criticize crop \
cross crowd crown crucial cruel cruise crush cry crystal cube cue cultural culture cup cupboard \
curious curl currency current currently curriculum cursor curtain curve curved cushion custom \
customer customize cut cute cycle dad daily dam damage damp dance dancer danger dangerous dare \
dark darken darkness dash dashboard data database date daughter dawn day dead deadline deadly \
deaf deal dealer dealt dear death debate debt debug decade decay december decent decide decision \
deck declaration declare decline decode decorate decrease dedicate deep deeply deer default \
defeat defect defence defend defendant defender defense defensive deficit define definite \
definitely definition degree delay delegate delegation delete deletion deliberate delicate \
delicious delight deliver delivery demand demo democracy democratic demolish demonstrate \
demonstration denial dense density dental deny depart department departure depend dependent \
depending depict deploy deployment deposit depress depression depth deputy derive descend \
describe description desert deserve design designer desire desk desktop desperate despite \
dessert destination destroy destruction detach detail detailed detect detection detective \
detector determine develop developer development device devil devote diabetes diagnose diagnosis \
diagonal diagram dial dialect dialog dialogue diameter diamond diary dictate dictionary did \
didn't die diet differ difference different differently difficult difficulty dig digest digit \
digital dignity dilemma dimension diminish dining dinner dip direct direction directly director \
directory dirt dirty disability disable disabled disagree disappear disaster disc discard \
discipline disclose discount discourage discover discovery discreet discrete discrimination \
discuss discussion disease dish disk dislike dismiss disorder display dispute disrupt dissolve \
distance distant distinct distinction distinguish distribute distribution district disturb dive \
diverse diversity divide dividend divider divine division divorce dizzy dna do doc doctor \
doctrine document documentation dodge does doesn't dog doll dollar dolphin domain domestic \
dominant dominate don't donate donation done donor door doorstep dose dot double doubt dough \
down download downstream downtown dozen draft drag drain drama dramatic dramatically drank draw \
drawer drawing drawn dream dreamt dress drew drift drill drink drive driven driver drop dropdown \
drove drown drug drum drunk dry dual duck due dug dull dumb dump duplicate durable duration \
during dust dusty dutch duty dwell dynamic each eager eagle ear early earn earth earthquake ease \
easily east eastern easy eat eaten echo ecological ecology economic economics economist economy \
ecosystem edge edit editable editing edition editor educate education educational educator \
effect effective effectively efficiency efficient effort eg egg ego eight eighteen eighth eighty \
either eject elaborate elastic elbow elder elderly elect election electric electrical \
electricity electronic electronics elegant element elementary elephant elevate elevator eleven \
eliminate elite else elsewhere email embed embedded embrace emerge emergency emission emit emoji \
emotion emotional emphasis emphasise emphasize empire employ employee employer employment empty \
enable enabled enclose encode encoder encoding encounter encourage end endless endorse enemy \
energetic energy enforce enforcement engage engagement engine engineer engineering english \
enhance enjoy enormous enough enrich ensure enter enterprise entertain entertainment enthusiasm \
entire entirely entitle entity entry enum envelope environment environmental enzyme epic episode \
equal equally equation equip equipment equity equivalent era erase erect error escape escort \
especially essay essence essential essentially establish establishment estate estimate etc \
eternal ethic ethical ethnic euro european evaluate evaluation evaporate eve even evening event \
eventually ever every everybody everyday everyone everything everywhere evidence evident evil \
evoke evolution evolve exact exactly exam examination examine example exceed excellence \
excellent except exception exceptional excess excessive exchange excite excited excitement \
exciting exclude exclusion exclusive excuse execute execution executive exercise exhaust exhibit \
exhibition exile exist existence existing exit exotic expand expansion expect expectation \
expedition expel expense expensive experience experiment experimental expert expertise explain \
explanation explicit explicitly explode exploit explore explorer explosion export expose \
exposure express expression extend extended extension extensive extent external extra extract \
extraordinary extreme extremely eye eyebrow fabric face facilitate facility fact factor factory \
faculty fade fail failure faint fair fairly faith faithful fake fall fallen false fame familiar \
family famous fan fancy fantastic fantasy far fare farm farmer fashion fast fat fatal fate \
father fault favor favorable favorite favour favourite fear feast feather feature february fed \
federal fee feed feedback feel feeling feet fell fellow felt female fence festival fetch fever \
few fiber fibre fiction field fierce fifteen fifth fifty fight fighter figure file filename fill \
film filter final finally finance financial find finding fine finger finish finite fire firm \
firmly first fiscal fish fist fit fitness five fix fixed flag flame flash flat flavor flavour \
flaw fled flee fleet flesh flew flexible flight flip float floor flow flower flown fluid flush \
fly foam focus fog fold folder folk follow follower following fond font food fool foot football \
footer footprint for forbid force forecast forehead foreign foreigner forest forever forget \
forgive forgot forgotten fork form formal format formatter formatting former formula forth \
fortunate fortunately fortune forty forum forward fossil foster fought found foundation founder \
fountain four fourteen fourth fraction fragile fragment frame framework frank frankly fraud free \
freedom freely freeze french frequency frequent frequently fresh friday fridge friend friendly \
friendship frighten frog from front frontier frontmatter frost froze frozen fruit frustrate \
frustration fry fuel fulfil fulfill full fully fun function functional fund fundamental funding \
funeral funny fur furniture further furthermore fury fuse fusion future gain galaxy gallery game \
gang gap garage garden garlic gas gate gather gauge gay gaze gear geese gender gene general \
generally generate generation generic generous genetic genius genre gentle gently genuine \
geography geometry german gesture get ghost giant gift gifted giggle girl girlfriend give given \
glad glance glass gleam glimpse global globe gloom glory glove glow glue glyph go goal goat god \
gold golden golf gone good goodbye goods gorgeous got govern governance government governor grab \
grace graceful grade gradual gradually graduate grain gram grammar grand grandfather grandmother \
grant grape graph graphic graphics grasp grass grateful grave gravity gray great greatly greek \
green greenhouse greet grew grey grid grief grill grin grip grocery gross ground group grow \
grown growth guarantee guard guardian guess guest guidance guide guideline guilty guitar gulf \
gun gutter guy gym habit habitat had hadn't hair half hall halloween hallway halves hammer hand \
handful handle handling hang happen happily happiness happy harbor harbour hard harden hardly \
hardware harm harmful harmony harsh harvest has hasn't hat hate haul have haven haven't hazard \
he he'd he'll he's head header heading headline headquarters heal health healthy heap hear \
hearing heart heat heaven heavily heavy hebrew hedge heel height held helicopter hell hello \
helmet help helpful helpless hence her herb herd here heritage hero heroic hers herself hesitate \
hesitation hi hid hidden hide hierarchy high higher highlight highly highway hike hill him \
himself hindi hint hip hire his historian historic historical history hit hobby hold holder hole \
holiday hollow holy home homeland homeless homework honest honestly honey honor honour hook hope \
hopeful hopefully horizon horizontal horn horrible horror horse hospital host hostage hostile \
hot hotel hour house household housing hover how however huge human humanity humble humor humour \
hundred hung hunger hungry hunt hunter hurdle hurry hurt husband hybrid hydrogen hygiene \
hyperlink hypothesis i'd i'll i'm i've ice icloud icon idea ideal ideally identical \
identification identify identity idle ie if ignore ill illegal illness illustrate illustration \
image imagery imaginary imagination imagine immediate immediately immense immune impact impair \
implement implementation implicit imply import importance important impose impossible impress \
impression impressive improve improvement impulse in inability incentive inch incident include \
included including inclusion income incorporate increase increased increasing increasingly \
incredible indeed indent independent index indian indicate indication indicator indirect \
individual indoor induce industry inevitable infant infect infection infer infinite inflation \
influence info inform informal information ingredient inhabitant inherent inherit initial \
initialise initialize initially initiate initiative inject injection inline inner innocent \
innovation innovative input inquiry insect insert insertion inside insight insist inspect \
inspection inspector inspiration inspire install installation instance instant instead instinct \
institute institution institutional instruct instruction instructor instrument insufficient \
insult insurance insure intact integer integrate integration integrity intellect intellectual \
intelligence intelligent intend intense intensity intent intention interact interaction \
interactive interest interested interesting interface interfere interior internal international \
internet interpret interpretation interrupt interval intervene intervention interview intimate \
into introduce introduction intuition invade invalid invasion invent invention inventor invest \
investigate investigation investigator investment investor invisible invite invoke involve \
involved involvement iron irony irrelevant is island isn't isolate isolated isolation issue it \
it'd it'll it's italian item its itself jacket jail jam january japanese jar jaw jazz jealous \
jeans jelly jet jewel job jog join joint joke journal journalism journey joy judge judgement \
judgment judicial juice july jump june jungle junior junk jurisdiction jury just justice justify \
keen keep keeper kept kernel kettle key keyboard keyword kick kid kidnap kidney kill killer \
killing kind kindness king kingdom kiss kit kitchen kite knee kneel knelt knew knife knight knit \
knives knock knot know knowledge known korean lab label labeled labeling labelled labelling \
labor laboratory labour lack ladder lady laid lake lamb lamp land landing landlord landmark \
landscape lane language lap laptop large largely laser last late lately later latest latin \
latter laugh laughter launch laundry law lawn lawsuit lawyer lay layer layout lazy lead leader \
leadership leading leaf league lean leap learn learner learning learnt lease least leather leave \
leaves lecture led left leg legacy legal legend legendary legislation legislative legislature \
legitimate leisure lemon lend length lens lent less lesson let let's letter level leverage \
liberal liberate liberty library licence license lid lie life lifestyle lifetime lift light \
lighten lightly lightning like likelihood likely limb limit limitation limited line linear linen \
link linked linker lint lion lip liquid list listen listener lit literal literally literary \
literature little live lively liver lives living load loader loading loan loaves lobby local \
locale localhost locate location lock locker log logger logic logical login logo lonely long \
look loop loose lord lose loss lost lot loud lounge love lovely lover low lower loyal loyalty \
luck lucky luggage lump lunch lung luxury machine machinery macro mad madam magazine magic \
magical magnet magnetic magnificent magnitude mail mailbox main mainly maintain maintenance \
major majority make maker makeup making male mall man manage management manager mandate \
mandatory manifest manipulate manner mansion manual manually manufacture manufacturer manuscript \
many map marble march margin marine mark markdown marker market marketing marriage married marry \
mask mass massive master mat match mate material maternal math mathematical mathematics matrix \
matter mature maximum may maybe mayor me meal mean meaning meaningful means meant meanwhile \
measure measurement meat mechanic mechanical mechanism medal media medical medicine medieval \
medium meet meeting melody melt member membership memo memory men mental mention menu merchant \
mercy mere merely merge merger merit mess message messenger met meta metadata metal metaphor \
meter method methodology metre metric mice microphone microscope mid middle midnight midst might \
mightn't mild mile military milk mill million mind mine miner mineral minimal minimise minimize \
minimum mining minister ministry minor minority minute miracle mirror misery miss missile \
missing mission misspelled mistake mix mixed mixture mobile modal mode model modeled modeling \
modelled modelling moderate modern modest modify modular module moist moisture molecule mom \
moment momentum monday money monitor monkey monster month monthly mood moon moral morality more \
moreover morning mortgage mosaic most mostly mother motion motivate motivation motive motor \
mount mountain mouse mouth move movement movie much mud multi multiple multiply murder muscle \
museum music musical musician must mustn't mute mutual my myself mystery myth nail naked name \
narrative narrow nasty nation national native natural naturally nature navigate navigation near \
nearby nearly neat necessarily necessary necessity neck need needle needn't negative neglect \
negotiate negotiation neighbor neighborhood neighbour neither nephew nerve nervous nest nested \
net network neutral never nevertheless new newborn newcomer newline newly news newsletter \
newspaper next nice nickname night nightmare nine nineteen ninety ninth no noble nod node noise \
noisy nominal nominate none nonetheless noon nor norm normal normally north northeast northern \
northwest nose not notable notably note notebook noted nothing notice notify notion noun novel \
november now nowhere nuclear nucleus null number numeric numerous nurse nursery nut nylon oak \
obey object objection objective obligation oblige observation observe observer obsession \
obstacle obtain obvious obviously occasion occasional occasionally occupation occupy occur \
occurrence ocean odd odds odor of off offence offend offense offensive offer office officer \
official offline often oh oil ok okay old olive olympic omission omit on once one ongoing onion \
online only onto open opener opening openly opera operand operate operation operational operator \
opinion opponent opportunity oppose opposite opposition opt optical optimal optimise optimize \
option optional or oral orange orbit orchestrate order ordinary organ organic organisation \
organised organization organize orient orientation origin original originally other others \
otherwise ought our ours ourselves out outcome outdoor outer outfit outgoing outlet outline \
outlook output outside outsider oval oven over overall overcome overflow overhead overlap \
overlay overlook overnight override overseas oversee overview overwhelming owe own owner \
ownership oxen oxygen pace pack package packet pad padding page paid pain painful paint painter \
painting pair palace pale palette palm pan pancake pane panel paneled panelled panic pants paper \
parade paradigm paragraph parallel parameter parcel pardon parent parity park parking parliament \
parse parser part partial partially participant participate participation particular \
particularly partly partner partnership party pass passage passenger passing passion passive \
password past paste pat patch path pathetic patience patient patrol patron pattern pause pave \
pay payload payment payroll pc pea peace peaceful peak peanut pearl peculiar peer pen penalty \
pencil pending penetration penny people pepper per perceive percent percentage perception \
perfect perfectly perform performance performer perhaps period periodic permanent permission \
permit persist persistence persistent person personal personality personally perspective \
persuade persuasion pet petrol phase phenomenon philosophy phone photo photograph photographer \
photography phrase physical physician physics piano pick picture pie piece pier pierce pig pile \
pill pillow pilot pin pinch pink pipe pipeline pit pitch pity pixel pizza place placement plain \
plan plane planet planner planning plant plastic plate platform play player playground plea \
plead pleasant please pleased pleasure plenty plot plug plugin plum plumber plus pocket poem \
poet poetry point pointer poison pole police policeman policy polish polite political politician \
politics poll pollute pollution pond pool poor pop pope popover popular popularity population \
porch pork port portable portal portion portrait portray portuguese pose position positive \
possess possession possibility possible possibly post postal postcard poster pot potato \
potential potentially pottery pound pour poverty powder power powerful practical practically \
practice practise praise pray prayer preach precede precedent precious precise precisely \
precision predict prediction prefer preference prefix pregnant preliminary preload premier \
premise premium preparation prepare presence present presentation preserve presidency president \
presidential press pressure presumably presume pretend pretty prevail prevent prevention preview \
previous previously prey price pride priest primarily primary prime prince princess principal \
principle print printer printing prior priority prison prisoner privacy private privilege prize \
pro probability probable probably probe problem procedure proceed process processing processor \
produce producer product production productive productivity profession professional professor \
profile profit profound program programme programmer programming progress progressive prohibit \
project projection prominent promise promote promotion prompt prone proof proper properly \
property proportion proposal propose proposed proposition prose prosecute prosecution prosecutor \
prospect prosperity protect protection protective protein protest protocol proud prove provide \
provider province provision provoke proxy psychological psychology pub public publication \
publicity publish publisher pudding pull pulse pump pure purely purple purpose purse pursue \
pursuit push put puzzle qualification qualify quality quantitative quantity quarter queen query \
quest question queue quick quickly quiet quietly quit quite quote rabbit race racial racism \
radar radial radiation radical radio radius rail railroad railway rain rainbow raise rally ram \
ran random randomly rang range rank rapid rapidly rare rarely raster rat rate rather ratio \
rational raw reach react reaction read reader readily reading ready real realise realistic \
reality realize really realm rear reason reasonable reasonably rebel rebuild recall receipt \
receive receiver recent recently reception recession recipe recipient recognise recognize \
recommend recommendation reconcile record recorder recording recover recovery recruit red redo \
reduce reduction refer referee reference reflect reflection reform refresh refrigerator refuge \
refugee refund refusal refuse regain regard regardless regime region regional register \
registration regret regular regularly regulate regulation reinforce reject rejection relate \
related relation relationship relative relatively relax relay release relevance relevant \
reliability reliable relief relieve religion religious reload reluctant rely remain remainder \
remaining remark remarkable remedy remember remind reminder remote removal remove rename render \
renderer rendering renew rent repair repeat repeatedly replace replacement replay reply report \
reporter represent representation representative republic republican reputation request require \
requirement rescue research researcher resemble reservation reserve reservoir reset reside \
resident residential resign resist resistance resize resolution resolve resort resource respect \
respective respectively respond response responsibility responsible rest restaurant restore \
restrain restrict restriction result resume retail retain retire retirement retreat retrieve \
retry return reveal revenue reverse review reviewer revise revision revive revolution \
revolutionary reward rhythm rib ribbon rice rich rid ridden ride rider ridge ridiculous rifle \
right rigid ring riot rip ripe rise risen risk risky ritual rival river road roar roast rob \
robot robust rock rocket rod rode role roll romantic roof room root rope rose rot rotate \
rotation rough roughly round route routine row royal rub rubber rubbish rude ruin rule ruler \
rumor run rung runner running runtime rural rush russian sad safe safely safety said sail sailor \
salad salary sale salmon salt same sample sand sandbox sandwich sang sat satellite satisfaction \
satisfy saturday sauce save saving say scale scan scandal scarce scare scared scary scenario \
scene schedule schema scheme scholar scholarship school science scientific scientist scope score \
scratch scream screen script scroll scrollbar sculpture sea seal search season seat second \
secondary secret secretary section sector secure security see seed seek seem segment seize \
seldom select selection selective self sell seller semantic semester senate senator send sender \
senior sensation sense sensible sensitive sensitivity sensor sent sentence sentiment separate \
separately september sequence serial series serious seriously servant serve server service \
session set setting settle settlement setup seven seventeen seventh seventy several severe sew \
shade shadow shake shaken shall shallow shame shan't shape share shareholder sharp she she'd \
she'll she's shed sheep sheet shelf shell shelter shelves shift shine ship shirt shock shoe \
shook shoot shop shopping shore short shortage shortcut shortly shot should shoulder shouldn't \
shout show shower shrank shrink shrunk shut shy sibling sick side sidebar siege sigh sight sign \
signal signature significance significant silence silent silk silly silver similar similarly \
simple simplicity simplify simply simultaneous sin since sincere sing singer single sink sir \
sister sit site situation six sixteen sixth sixty size sketch ski skill skilled skin skip skirt \
skull sky slab slack slam slap slave sleep sleeve slept slice slid slide slider slight slightly \
slim slip slope slot slow slowly small smart smash smell smile smoke smooth snap snapshot snow \
so soap soccer social society sock sodium soft software soil solar sold soldier sole solely \
solid solidarity solution solve some somebody somehow someone something sometime sometimes \
somewhat somewhere son song soon sorry sort sought soul sound soup source south southeast \
southern sovereignty space span spanish spare spark speak speaker special specialist specialize \
specific specifically specify specimen spectacle spectrum speculate sped speech speed spell \
spellcheck spellchecker spellchecking spelt spend spent sphere spice spicy spider spill spilt \
spin spine spirit spiritual spite split spoiled spoke spoken sponsor spoon sport spot sprang \
spray spread spring sprung spun spy squad square squeeze stability stable stack staff stage \
stain stair stake stamp stand standard star stare start startup state statement static station \
statistical statistics statue status stay steady steal steam steel steep steer stem step stereo \
stick sticky stiff still stimulate stir stock stole stolen stomach stone stood stop storage \
store storm story stove straight strain strange stranger strap strategic strategy straw stream \
street strength strengthen stress stretch strict strictly strike string strip stroke strong \
strongly struck struct structural structure struggle stubborn stuck student studio study stuff \
stumble stung stupid style subject subjective submit subordinate subsequent subset subsidy \
substance substantial substitute subtle subtract suburb succeed success successful successfully \
such suck sudden suddenly sue suffer sufficient sugar suggest suggestion suicide suit suitable \
suite sum summarise summarize summary summer summit sun sunday sung sunlight sunny sunset \
sunshine super superb superior supermarket supervise supervision supervisor supplement supply \
support supporter suppose supposed supreme sure surely surface surge surgeon surgery surplus \
surprise surprised surprising surrender surround surrounding survey survival survive survivor \
suspect suspend suspicion sustain sustainable swallow swam swamp swap swatch swear sweat swedish \
sweep sweet swell swept swift swim swing switch sword swore sworn swum swung symbol symbolic \
symmetry sympathetic sympathy symptom sync synchronise synchronize syndrome syntax synthesis \
synthetic system systematic tab table tablet tackle tactic tag tail take taken tale talent \
talented talk tall tank tap tape target task taste taught tax taxi tea teach teacher teaching \
team tear tech technical technique technology teen teenager teeth telephone telescope television \
tell temp temper temperature template temple temporary tempt ten tenant tend tendency tender \
tennis tension tent term terminal termination terms terrace terrible territory terror terrorism \
test testify testimony text textbook textile texture thai than thank thanks that that'd that'll \
that's the theater theatre theft their theirs them theme themselves then theory therapy there \
there'd there'll there's thereby therefore thermal these they they'd they'll they're they've \
thick thief thieves thin thing think thinking third thirst thirsty thirteen thirty this thorough \
thoroughly those though thought thoughtless thousand thread threat threaten three threshold \
threw throat throne through throughout throw thrown thumb thunder thursday thus tick ticket tide \
tidy tie tiger tight tighten tile till tilt timber time timeline timely timer tiny tip tire \
tired tissue title to tobacco today toe together toggle toilet token told tolerance tolerate \
tomato tomorrow tone tongue tonight too took tool toolbar toolkit tooltip top topic torch tore \
torn torture toss total totally touch tough tour tourism tourist tournament toward towards towel \
tower town toxic toy trace track trade trademark tradition traditional traffic tragedy trail \
train trainer training trait trajectory transaction transfer transform transformation transition \
translate translation transmission transmit transparent transport transportation trap trash \
travel traveled traveler traveling travelled traveller travelling tray treasure treat treatment \
treaty tree tremble tremendous trend trial triangle tribe trick trigger trim trip triumph \
trivial troop tropical trouble truck true truly trust truth try tube tuesday tumor tune tunnel \
turkey turkish turn turnover twelve twenty twice twin twist two type typical typically typist \
typography ugly ultimate ultimately umbrella unable unanimous uncertain uncertainty uncle \
uncomfortable unconscious uncover under undergo undergraduate underground underline underlying \
undermine understand understanding understood undertake undo undoubted undoubtedly uneasy \
unemployment unexpected unfair unfortunate unfortunately unhappy uniform unify union unique unit \
unite united unity universal universe university unknown unless unlike unlikely unlock unlucky \
unnecessary unpleasant unprecedented unrealistic unreasonable unreliable unstable until unusual \
unwilling up update upgrade upload upon upper upright upset urban urge urgent us usage use \
useful user usual usually utilise utility utilize vacation vacuum valid validate validation \
valley valuable value valve vanish variable variant variation variety various vary vast vector \
vegetable vehicle vein velocity vendor venture verb verbal verdict verify version versus \
vertical very vessel via vibrant victim victory video vietnamese view viewer village violate \
violation violence violent virtual virtually virtue virus visible vision visit visitor visual \
visualise visualize vital vocabulary vocal voice void volcano volume voluntary volunteer vote \
voter vs vulnerable wage wagon wait waiter wake walk wall wander want war warehouse warm warmth \
warn warning warrant warrior was wash wasn't waste watch watcher water wave way we we'd we'll \
we're we've weak weaken weakness wealth wealthy weapon wear weather weave web website wed \
wednesday week weekend weekly weigh weight weird welcome welfare well went wept were weren't \
west western wet whale what what'd what'll what're what's what've whatever wheat wheel when \
whenever where where'd where'll where's whereas wherever whether which while whip whisper white \
who who'd who'll who're who's who've whoever whole wholly whom whose why why's wide widely widen \
widespread widget width wife wild wildlife will willing win wind window wine wing winner winter \
wipe wire wisdom wise wish witch with withdrawn withdrew within without witness wives wolf \
wolves woman women won won't wonder wonderful wood wooden wool word wore work workbench worker \
workflow workforce working workout workplace workshop workspace world worldwide worn worry worse \
worst worth worthy would wouldn't wound wrap wrapper wrist write writer writing written wrong \
wrote yard yawn yeah year yell yellow yes yesterday yet yield yoga you you'd you'll you're \
you've young younger your yours yourself youth zebra zero zone zoom";
