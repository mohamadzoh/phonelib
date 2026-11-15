//! Free-form text extraction: finding phone numbers embedded in prose.
//!
//! The scanner walks the input exactly once, in bytes/chars, and never converts
//! between character and byte indices by counting — every offset it reports is
//! the byte offset it was reading at, so extraction is linear in the length of
//! the input regardless of how many multi-byte characters it contains.
//!
//! ## Algorithm
//!
//! 1. **Start detection.** A candidate may begin at a digit, a `+` or a `(`,
//!    and only when the preceding character does not make it part of something
//!    else (see [`start_is_blocked`]). That keeps numbers out of identifiers,
//!    version strings and e-mail local parts, without hiding the numbers in a
//!    comma-separated list.
//! 2. **Greedy consumption.** From the start the scanner consumes
//!    separator-delimited digit *groups*. It refuses to grow past
//!    [`MAX_DIGITS`] digits or [`max_groups`] groups, and it records every
//!    position where the candidate could legally end (after a digit group, or
//!    after the closing parenthesis that balances it).
//! 3. **Backtracking.** The recorded stops are tried from longest to shortest:
//!    the first one that normalizes wins. This is what makes
//!    `"2025550173 415555"` collapse back to `"2025550173"` while keeping
//!    `"+1 202 555 0173"` whole. If nothing normalizes, the longest stop that
//!    still meets the minimum digit count is reported with `is_valid: false`.
//! 4. **Resume.** Scanning continues at the end of the accepted span, so a
//!    second number immediately after the first is still found.
//!
//! Because a candidate can never exceed [`MAX_DIGITS`] digits, [`MAX_GROUPS`]
//! groups or [`MAX_SEPARATOR_RUN`] consecutive separators, the work done per
//! start position is bounded by a constant — the whole scan is O(n).

use crate::constants::COUNTRIES;
use crate::definitions::Country;

/// Result of extracting a phone number from text
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedPhoneNumber {
    /// The phone number as it appeared in the text
    pub raw: String,
    /// The normalized E.164 format if valid
    pub normalized: Option<String>,
    /// Start position in the original text (byte index)
    pub start: usize,
    /// End position in the original text (byte index)
    pub end: usize,
    /// Whether the extracted number is valid
    pub is_valid: bool,
}

/// Maximum number of digits an E.164 number can carry.
///
/// An *unbroken* run longer than this is skipped rather than truncated into a
/// bogus candidate. Crossing the ceiling by taking one more *separated* group
/// instead stops at the previous boundary — that case is two numbers side by
/// side, which the backtracking below recovers.
///
/// An unmarked candidate may carry an access code or dialling prefix on top
/// (see [`digit_limit`]), so `0062 812 3456 78901` is read whole.
const MAX_DIGITS: usize = 15;

/// Storage capacity for one candidate's groups. See [`max_groups`] for the
/// limit actually applied while scanning.
const MAX_GROUPS: usize = 8;

/// How many separator-delimited digit groups one candidate may span.
///
/// With an explicit `+` the marker itself bounds the number, so a generous cap
/// is safe (`+49 (0) 30 12 34 56 78` is seven groups). Without one, a long run
/// of short groups is more likely two numbers than one — gluing
/// `06 45 34 25 45 06` fabricates a third that was never in the text.
fn max_groups(has_plus: bool) -> usize {
    if has_plus {
        MAX_GROUPS
    } else {
        5
    }
}

/// Maximum run of consecutive separator characters inside a candidate.
/// Three covers `" - "`, `" — "` and a double space.
const MAX_SEPARATOR_RUN: usize = 3;

/// Fewest digits an unhinted candidate written with a `+` must carry to be
/// worth reporting.
///
/// Derived from the table, never hardcoded: with no hint a candidate must spell
/// out its own calling code, so the floor is the smallest `calling code +
/// national number` it allows. A bare run of digits must also clear
/// [`crate::MIN_UNMARKED_DIGITS`], or [`redact`] would start eating order
/// numbers out of prose. With a hint the floor drops to that country's
/// shortest length.
const MIN_DIGITS: usize = shortest_dialable_length();

/// The digit floors a candidate must clear to be reported.
#[derive(Clone, Copy)]
struct Floors {
    /// For a candidate written with a leading `+`.
    marked: usize,
    /// For a bare run of digits.
    bare: usize,
}

// The country table must stay inside the bounds this module assumes.
const _: () = assert!(
    MIN_DIGITS >= crate::MIN_NATIONAL_LEN,
    "the extraction floor cannot be shorter than the shortest national number"
);
const _: () = assert!(
    crate::MAX_NATIONAL_LEN <= MAX_DIGITS,
    "a national number longer than E.164 allows cannot be extracted"
);

/// Number of decimal digits in a country calling code.
const fn prefix_len(prefix: u32) -> usize {
    if prefix >= 1000 {
        4
    } else if prefix >= 100 {
        3
    } else if prefix >= 10 {
        2
    } else {
        1
    }
}

/// The smallest `calling code + national number` digit count in the table.
const fn shortest_dialable_length() -> usize {
    let mut shortest = MAX_DIGITS;
    let mut i = 0;
    while i < COUNTRIES.len() {
        let plen = prefix_len(COUNTRIES[i].prefix);
        let lengths = COUNTRIES[i].phone_lengths;
        let mut j = 0;
        while j < lengths.len() {
            let total = plen + lengths[j] as usize;
            if total < shortest {
                shortest = total;
            }
            j += 1;
        }
        i += 1;
    }
    shortest
}

// ============================================================================
// Character classification
// ============================================================================

/// Decimal value of a digit character. ASCII digits and the fullwidth digits
/// used in CJK typography (U+FF10..U+FF19) are both recognised.
#[inline]
fn digit_value(c: char) -> Option<u8> {
    match c {
        '0'..='9' => Some(c as u8 - b'0'),
        '\u{FF10}'..='\u{FF19}' => Some((c as u32 - 0xFF10) as u8),
        _ => None,
    }
}

/// ASCII or fullwidth plus sign.
#[inline]
fn is_plus(c: char) -> bool {
    c == '+' || c == '\u{FF0B}'
}

/// ASCII or fullwidth opening parenthesis.
#[inline]
fn is_open_paren(c: char) -> bool {
    c == '(' || c == '\u{FF08}'
}

/// ASCII or fullwidth closing parenthesis.
#[inline]
fn is_close_paren(c: char) -> bool {
    c == ')' || c == '\u{FF09}'
}

/// Characters that may sit *between* two digit groups of one phone number.
///
/// Beyond the obvious space/hyphen/dot this covers the separators that real
/// documents are full of: non-breaking and narrow no-break spaces, the several
/// Unicode dashes, the ideographic space, and the fullwidth hyphen/full stop
/// used alongside fullwidth digits. Line breaks and commas are deliberately
/// *not* separators — they terminate a candidate.
#[inline]
fn is_separator(c: char) -> bool {
    matches!(
        c,
        ' '                 // space
            | '\t'          // tab
            | '-'           // hyphen-minus
            | '.'           // full stop
            | '\u{00A0}'    // no-break space
            | '\u{2007}'    // figure space
            | '\u{2009}'    // thin space
            | '\u{202F}'    // narrow no-break space
            | '\u{2010}'    // hyphen
            | '\u{2011}'    // non-breaking hyphen
            | '\u{2012}'    // figure dash
            | '\u{2013}'    // en dash
            | '\u{2014}'    // em dash
            | '\u{2015}'    // horizontal bar
            | '\u{2212}'    // minus sign
            | '\u{3000}'    // ideographic space
            | '\u{FF0D}'    // fullwidth hyphen-minus
            | '\u{FF0E}' // fullwidth full stop
    )
}

/// Characters a phone number may not directly follow.
///
/// A candidate starting right after one of these is a slice out of something
/// else: an identifier, a version, or an e-mail local part
/// (`user+12025550173@example.com` — hence `+` is in the set). Only ASCII
/// letters count, because CJK text routinely runs a label into the number.
#[inline]
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || digit_value(c).is_some() || is_plus(c) || c == '_'
}

/// The two characters immediately before `pos`, nearest first.
fn preceding(text: &str, pos: usize) -> (Option<char>, Option<char>) {
    let mut back = text[..pos].chars().rev();
    (back.next(), back.next())
}

/// Whether a candidate starting at a position preceded by `prev` (itself
/// preceded by `prev2`) is really a slice out of the middle of something else.
///
/// `.` and `,` are deliberately *not* blanket blockers. They only block when a
/// digit sits before them, i.e. when they are acting as a decimal point or a
/// thousands separator (`1.2025550173`, `1,2025550173`). Treating them as
/// word-like unconditionally made every number in a comma-separated list or a
/// CSV column invisible, which meant [`redact`] left them in the clear.
fn start_is_blocked(prev: Option<char>, prev2: Option<char>) -> bool {
    let Some(p) = prev else {
        return false;
    };
    if is_word_char(p) {
        return true;
    }
    if p == '.' || p == ',' {
        return prev2.is_some_and(|q| digit_value(q).is_some());
    }
    false
}

/// The character starting at byte offset `pos`, if any.
///
/// `pos` is always a character boundary: every offset in this module comes from
/// stepping over whole characters.
#[inline]
fn char_at(text: &str, pos: usize) -> Option<char> {
    if pos >= text.len() {
        None
    } else {
        text[pos..].chars().next()
    }
}

/// Length of the maximal digit run starting at `pos`, as `(end_offset, count)`.
fn measure_digits(text: &str, pos: usize) -> (usize, usize) {
    let mut end = pos;
    let mut count = 0;
    while let Some(c) = char_at(text, end) {
        if digit_value(c).is_none() {
            break;
        }
        count += 1;
        end += c.len_utf8();
    }
    (end, count)
}

// ============================================================================
// Candidate scanning
// ============================================================================

/// A position at which a candidate may legally end: just past a digit group, or
/// just past the parenthesis that balances the group.
#[derive(Clone, Copy, Debug)]
struct Stop {
    /// Byte offset one past the last character of the span.
    end: usize,
    /// Digits accumulated up to this point.
    digits: usize,
    /// Digit groups accumulated up to this point.
    groups: usize,
}

/// Everything the scanner learned about one candidate span.
struct Candidate {
    /// Digits normalized to ASCII, in source order.
    digits: [u8; MAX_DIGITS + crate::MAX_DIALLED_PREFIX_LEN],
    digit_count: usize,
    /// Whether the span opened with a `+`.
    has_plus: bool,
    /// Digit count of each group.
    group_len: [u8; MAX_GROUPS],
    /// Whether group `i` was opened by a parenthesis.
    group_paren: [bool; MAX_GROUPS],
    /// The separator preceding group `i`, when the gap was exactly one
    /// separator character and contained no parenthesis; `'\0'` otherwise.
    group_sep: [char; MAX_GROUPS],
    group_count: usize,
    stops: [Stop; MAX_GROUPS],
    stop_count: usize,
}

impl Candidate {
    fn new() -> Self {
        Candidate {
            digits: [0; MAX_DIGITS + crate::MAX_DIALLED_PREFIX_LEN],
            digit_count: 0,
            has_plus: false,
            group_len: [0; MAX_GROUPS],
            group_paren: [false; MAX_GROUPS],
            group_sep: ['\0'; MAX_GROUPS],
            group_count: 0,
            stops: [Stop {
                end: 0,
                digits: 0,
                groups: 0,
            }; MAX_GROUPS],
            stop_count: 0,
        }
    }

    /// The digits to hand to the parser for a given span: everything collected
    /// up to that stop, minus a parenthesized trunk marker such as the `(0)` of
    /// `+44 (0) 20 7946 0958`, which is a dialing instruction rather than part
    /// of the number.
    fn dialable(&self, stop: Stop) -> String {
        let mut dialable = String::with_capacity(stop.digits);
        let mut offset = 0;
        for group in 0..stop.groups {
            let len = self.group_len[group] as usize;
            let trunk_marker =
                group > 0 && self.group_paren[group] && len == 1 && self.digits[offset] == b'0';
            if !trunk_marker {
                dialable.push_str(
                    std::str::from_utf8(&self.digits[offset..offset + len]).unwrap_or(""),
                );
            }
            offset += len;
        }
        dialable
    }

    /// The digits of group `idx`.
    fn group_digits(&self, idx: usize) -> &str {
        let mut offset = 0;
        for i in 0..idx {
            offset += self.group_len[i] as usize;
        }
        let len = self.group_len[idx] as usize;
        std::str::from_utf8(&self.digits[offset..offset + len]).unwrap_or("")
    }

    /// Numeric value of group `idx`; `u32::MAX` if it cannot be represented
    /// (only reachable for groups far longer than any heuristic inspects).
    fn group_value(&self, idx: usize) -> u32 {
        self.group_digits(idx).parse().unwrap_or(u32::MAX)
    }

    /// True when every gap up to `groups` was exactly the single character `sep`.
    fn separated_only_by(&self, groups: usize, sep: char) -> bool {
        (1..groups).all(|i| self.group_sep[i] == sep)
    }
}

/// Most digits `cand` may hold: E.164's fifteen, plus the access code an
/// unmarked candidate opens with — or, with a hint, any of the hint's access
/// codes and dialling prefixes — which [`validate`] strips before parsing.
/// Without that allowance `0062 812 3456 78901` would be cut to a different,
/// shorter number and [`redact`] would leave its tail in the clear.
fn digit_limit(cand: &Candidate, hint: Option<&'static Country>) -> usize {
    if cand.has_plus {
        return MAX_DIGITS;
    }
    let digits = &cand.digits[..cand.digit_count];
    let idd = std::str::from_utf8(digits)
        .ok()
        .and_then(strip_idd_prefix)
        .map_or(0, |rest| digits.len() - rest.len());
    let hinted = hint.map_or(0, |country| crate::hint_prefix_len(country, digits));
    MAX_DIGITS + idd.max(hinted)
}

/// What the scanner decided about one start position.
enum Outcome {
    /// A number was accepted; the outer scan resumes at its `end`.
    Found(ExtractedPhoneNumber),
    /// Nothing was accepted; resume at this byte offset (never before `start`).
    Skip(usize),
}

/// Scan one candidate beginning at `start` and decide what to do with it.
fn scan(text: &str, start: usize, hint: Option<&'static Country>, floors: Floors) -> Outcome {
    let mut cand = Candidate::new();
    let mut pos = start;
    let mut depth = 0usize;

    if let Some(c) = char_at(text, pos) {
        if is_plus(c) {
            cand.has_plus = true;
            pos += c.len_utf8();
        }
    }

    loop {
        if cand.group_count == max_groups(cand.has_plus) {
            break;
        }

        // --- the gap before the next group: separators and at most one '(' ---
        let mut cursor = pos;
        let mut sep_count = 0usize;
        let mut sep_char = '\0';
        let mut opened = false;
        while let Some(c) = char_at(text, cursor) {
            // Separators only make sense once something has been consumed;
            // a bare candidate always starts on '(' or a digit.
            if is_separator(c)
                && sep_count < MAX_SEPARATOR_RUN
                && (cand.group_count > 0 || cand.has_plus)
            {
                sep_count += 1;
                sep_char = c;
                cursor += c.len_utf8();
            } else if is_open_paren(c) && !opened {
                opened = true;
                cursor += c.len_utf8();
            } else if is_plus(c) && cand.group_count == 0 && !cand.has_plus {
                // A parenthesised calling code, `(+44) 20 7946 0958`.
                cand.has_plus = true;
                cursor += c.len_utf8();
            } else {
                break;
            }
        }

        // --- the group itself ---
        let (group_end, group_len) = measure_digits(text, cursor);
        if group_len == 0 {
            break;
        }
        let before = cand.digit_count;
        let fits = before + group_len <= cand.digits.len();
        if fits {
            let mut digit_pos = cursor;
            while digit_pos < group_end {
                let c = char_at(text, digit_pos).unwrap_or('\0');
                if let Some(v) = digit_value(c) {
                    cand.digits[cand.digit_count] = b'0' + v;
                    cand.digit_count += 1;
                }
                digit_pos += c.len_utf8();
            }
        }
        if !fits || cand.digit_count > MAX_DIGITS && cand.digit_count > digit_limit(&cand, hint) {
            // Longer than E.164 permits: not a phone number. If this is the
            // first group the whole run is skipped, otherwise the groups
            // already accepted stand on their own.
            if cand.group_count == 0 {
                return Outcome::Skip(group_end);
            }
            cand.digit_count = before;
            break;
        }

        if cand.group_count > 0 {
            cand.group_sep[cand.group_count] = if sep_count == 1 && !opened {
                sep_char
            } else {
                '\0'
            };
        }
        cand.group_len[cand.group_count] = group_len as u8;
        cand.group_paren[cand.group_count] = opened;
        cand.group_count += 1;
        if opened {
            depth += 1;
        }
        pos = group_end;

        // --- closing parentheses that balance an opener inside the span ---
        while depth > 0 {
            match char_at(text, pos) {
                Some(c) if is_close_paren(c) => {
                    depth -= 1;
                    pos += c.len_utf8();
                }
                _ => break,
            }
        }

        // A span may only end with its parentheses balanced, so an unmatched
        // '(' can never leak into `raw`. A parenthesised group may only end the
        // span when it is the first: real formatting brackets a leading area
        // code, never a trailing group, so `"2025550173 (555)"` falls back.
        let parenthetical_tail = cand.group_paren[cand.group_count - 1] && cand.group_count > 1;
        if depth == 0 && !parenthetical_tail && cand.stop_count < MAX_GROUPS {
            cand.stops[cand.stop_count] = Stop {
                end: pos,
                digits: cand.digit_count,
                groups: cand.group_count,
            };
            cand.stop_count += 1;
        }
    }

    // --- backtrack: try the longest span first, dropping one group at a time ---
    let min_digits = if cand.has_plus {
        floors.marked
    } else {
        floors.bare
    };
    let mut fallback: Option<Stop> = None;
    for idx in (0..cand.stop_count).rev() {
        let stop = cand.stops[idx];
        if stop.digits < min_digits {
            break;
        }
        // Dates and ISBNs match on a precise shape, so they are rejected up
        // front: with a hint an ISO date often does normalize to a real number.
        if is_structured_data(&cand, stop) {
            return Outcome::Skip(stop.end);
        }
        if let Some(normalized) = validate(&cand.dialable(stop), cand.has_plus, hint) {
            return Outcome::Found(build(text, start, stop.end, Some(normalized)));
        }
        // The dotted-quad shape is far less discriminating — plenty of real
        // European numbers are written as four dot-separated groups — so it
        // only applies to a candidate that failed to normalize.
        if looks_like_dotted_quad(&cand, stop) {
            return Outcome::Skip(stop.end);
        }
        if fallback.is_none() {
            fallback = Some(stop);
        }
    }

    match fallback {
        Some(stop) => Outcome::Found(build(text, start, stop.end, None)),
        None => Outcome::Skip(start),
    }
}

/// Assemble a result. `raw` is sliced straight out of the source, so
/// `&text[start..end] == raw` holds by construction.
fn build(text: &str, start: usize, end: usize, normalized: Option<String>) -> ExtractedPhoneNumber {
    ExtractedPhoneNumber {
        raw: text[start..end].to_string(),
        is_valid: normalized.is_some(),
        normalized,
        start,
        end,
    }
}

// ============================================================================
// Validation
// ============================================================================

/// Normalize a candidate, optionally interpreting it as a national number of
/// the hint country. Priority, highest first:
///
/// 1. A candidate carrying an **explicit international marker** — a leading `+`
///    (or fullwidth `＋`), or an IDD prefix (`00`, `011`, `0011`) whose
///    remainder parses — is already a global number. It is parsed as written
///    and *never* given a second calling code, so `"+12025550173"` stays
///    American under a German hint.
/// 2. Otherwise the hint wins: a single leading trunk zero is dropped, the
///    hint's calling code is prepended, and that reading is used if it
///    validates. The hint deliberately beats an incidental self-parse, since a
///    bare national number often happens to fit some unrelated country's plan.
/// 3. Failing that, the digits are parsed exactly as they appear.
fn validate(digits: &str, has_plus: bool, hint: Option<&'static Country>) -> Option<String> {
    if digits.is_empty() {
        return None;
    }

    if has_plus {
        let mut with_plus = String::with_capacity(digits.len() + 1);
        with_plus.push('+');
        with_plus.push_str(digits);
        return crate::normalize_phone_number(&with_plus);
    }

    if let Some(country) = hint {
        // Delegate rather than reimplement: the hinted parser knows each
        // country's trunk digit, which plans keep a significant leading zero,
        // and how NANP numbers are dialled.
        return crate::PhoneNumber::try_parse_with_country(digits, country.code)
            .ok()
            .map(|parsed| parsed.e164().to_string());
    }

    // An access code only counts when what follows it parses, so a national
    // number merely starting with those digits (Italian `011`) survives.
    if let Some(rest) = strip_idd_prefix(digits) {
        if let Some(normalized) = crate::normalize_phone_number(&format!("+{}", rest)) {
            return Some(normalized);
        }
    }

    crate::normalize_phone_number(digits)
}

/// The digits after an international direct-dialing prefix, if one is present.
fn strip_idd_prefix(digits: &str) -> Option<&str> {
    for prefix in ["0011", "011", "00"] {
        if let Some(rest) = digits.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

// ============================================================================
// False-positive heuristics
// ============================================================================

/// Shapes precise enough to reject before even trying to normalize: ISO and
/// European dates, and ISBN-13. Dotted quads are handled separately, after
/// validation, because that shape also matches real numbers.
///
/// A candidate written with an explicit `+` is exempt. Everything else numeric
/// — account numbers, order ids, ISBN-10, year ranges — is still reported,
/// usually with `is_valid: false`; no metadata here separates them.
fn is_structured_data(cand: &Candidate, stop: Stop) -> bool {
    if cand.has_plus {
        return false;
    }
    looks_like_date(cand, stop) || looks_like_isbn13(cand, stop)
}

fn looks_like_date(cand: &Candidate, stop: Stop) -> bool {
    if stop.groups < 2 || stop.groups > 3 || !cand.separated_only_by(stop.groups, '-') {
        return false;
    }
    let len = |i: usize| cand.group_len[i] as usize;
    let value = |i: usize| cand.group_value(i);

    // YYYY-MM[-DD]
    if len(0) == 4
        && (1900..=2199).contains(&value(0))
        && len(1) <= 2
        && (1..=12).contains(&value(1))
    {
        if stop.groups == 2 {
            return true;
        }
        if len(2) <= 2 && (1..=31).contains(&value(2)) {
            return true;
        }
    }

    // DD-MM-YYYY
    stop.groups == 3
        && len(0) <= 2
        && len(1) <= 2
        && len(2) == 4
        && (1..=31).contains(&value(0))
        && (1..=12).contains(&value(1))
        && (1900..=2199).contains(&value(2))
}

fn looks_like_dotted_quad(cand: &Candidate, stop: Stop) -> bool {
    !cand.has_plus
        && stop.groups == 4
        && stop.digits <= 12
        && cand.separated_only_by(stop.groups, '.')
        && (0..4).all(|i| cand.group_len[i] <= 3 && cand.group_value(i) <= 255)
}

fn looks_like_isbn13(cand: &Candidate, stop: Stop) -> bool {
    stop.digits == 13
        && stop.groups >= 4
        && cand.separated_only_by(stop.groups, '-')
        && matches!(cand.group_digits(0), "978" | "979")
}

// ============================================================================
// Public entry points
// ============================================================================

/// Extract every phone number candidate from free-form text.
///
/// Numbers that could not be normalized are still reported, with
/// `is_valid: false` and `normalized: None`. The returned spans are strictly
/// ascending and never overlap.
pub(crate) fn extract(text: &str) -> Vec<ExtractedPhoneNumber> {
    extract_with_hint(text, None)
}

/// Extract phone numbers, optionally reading unprefixed candidates as national
/// numbers of `hint`.
///
/// The hint takes priority over parsing the digits as they stand (see
/// [`validate`]), but it is never applied to a candidate that already carries an
/// international marker, so an international number cannot be given a second
/// calling code. A hint also lowers the minimum digit count to the shortest
/// national number that country accepts, which is what makes six-digit plans
/// such as Andorra's reachable at all.
pub(crate) fn extract_with_hint(
    text: &str,
    hint: Option<&'static Country>,
) -> Vec<ExtractedPhoneNumber> {
    let floors = match hint {
        Some(country) => {
            let shortest = country
                .phone_lengths
                .iter()
                .map(|&len| len as usize)
                .min()
                .unwrap_or(MIN_DIGITS)
                .min(MIN_DIGITS);
            Floors {
                marked: shortest,
                bare: shortest,
            }
        }
        None => Floors {
            marked: MIN_DIGITS,
            bare: MIN_DIGITS.max(crate::MIN_UNMARKED_DIGITS),
        },
    };

    let mut results = Vec::new();
    let mut pos = 0usize;

    while let Some(c) = char_at(text, pos) {
        let can_start = digit_value(c).is_some() || is_plus(c) || is_open_paren(c);
        let (prev, prev2) = preceding(text, pos);
        if can_start && !start_is_blocked(prev, prev2) {
            match scan(text, pos, hint, floors) {
                Outcome::Found(number) => {
                    let end = number.end;
                    results.push(number);
                    pos = end;
                    continue;
                }
                Outcome::Skip(resume) if resume > pos => {
                    pos = resume;
                    continue;
                }
                Outcome::Skip(_) => {}
            }
        }
        pos += c.len_utf8();
    }

    results
}

/// Replace every extracted phone number with the string produced by
/// `replacement`, leaving the rest of the text untouched.
pub(crate) fn replace<F>(text: &str, replacement: F) -> String
where
    F: Fn(&ExtractedPhoneNumber) -> String,
{
    let numbers = extract(text);
    if numbers.is_empty() {
        return text.to_string();
    }

    let mut result = String::with_capacity(text.len());
    let mut last_end = 0;
    for number in &numbers {
        result.push_str(&text[last_end..number.start]);
        result.push_str(&replacement(number));
        last_end = number.end;
    }
    result.push_str(&text[last_end..]);
    result
}

/// Mask phone numbers for privacy.
///
/// The contract is deliberately blunt, because a partial mask is a leak:
///
/// * the **entire** matched span is replaced — separators, parentheses and all,
///   so nothing of the original formatting survives to be reassembled;
/// * with `visible_digits == 0`, or when `visible_digits` is at least the
///   number of digits in the span, the span becomes `[PHONE]`;
/// * otherwise the span becomes one `*` per hidden digit followed by the last
///   `visible_digits` digits of the span, rendered as ASCII digits
///   (`+1 (202) 555-0173` has 11 digits, so with 4 visible it becomes
///   `*******0173` — one `*` per *hidden digit*, not per replaced character).
///
/// Because spans never overlap, no digit of a second number can survive inside
/// the mask of a first one.
pub(crate) fn redact(text: &str, visible_digits: usize) -> String {
    replace(text, |number| {
        let total = number.raw.chars().filter_map(digit_value).count();

        if visible_digits == 0 || visible_digits >= total {
            return "[PHONE]".to_string();
        }

        let hidden = total - visible_digits;
        let mut masked = String::with_capacity(total);
        for _ in 0..hidden {
            masked.push('*');
        }
        for value in number.raw.chars().filter_map(digit_value).skip(hidden) {
            masked.push((b'0' + value) as char);
        }
        masked
    })
}

#[cfg(test)]
#[path = "tests/text.rs"]
mod tests;
