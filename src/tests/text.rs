//! Unit tests for the text scanner.
//!
//! `src/text.rs` declares this module as `#[cfg(test)] #[path] mod tests;`, so
//! it is a child of `text` and can reach the scanner's private items, which the
//! integration tests under `tests/` cannot.

use super::*;

fn country(code: &str) -> Option<&'static Country> {
    COUNTRIES.iter().find(|c| c.code == code)
}

/// Every reported span must slice back to exactly the reported `raw`, and
/// spans must be strictly ascending and non-overlapping.
fn assert_invariants(text: &str, numbers: &[ExtractedPhoneNumber]) {
    let mut previous_end = 0;
    for number in numbers {
        assert!(
            number.start >= previous_end,
            "overlapping or backwards spans in {:?}: {:?}",
            text,
            numbers
        );
        assert!(number.end > number.start, "empty span in {:?}", text);
        assert_eq!(
            &text[number.start..number.end],
            number.raw,
            "span/raw mismatch in {:?}",
            text
        );
        assert_eq!(number.is_valid, number.normalized.is_some());
        previous_end = number.end;
    }
}

fn extract_checked(text: &str) -> Vec<ExtractedPhoneNumber> {
    let numbers = extract(text);
    assert_invariants(text, &numbers);
    numbers
}

fn raws(numbers: &[ExtractedPhoneNumber]) -> Vec<&str> {
    numbers.iter().map(|n| n.raw.as_str()).collect()
}

// --- baseline behaviour ------------------------------------------------

#[test]
fn extracts_international_numbers() {
    let text = "Call me at +12025550173 or +442079460958 for support.";
    let numbers = extract_checked(text);

    assert_eq!(raws(&numbers), ["+12025550173", "+442079460958"]);
    assert!(numbers.iter().all(|n| n.is_valid));
    assert_eq!(numbers[0].normalized.as_deref(), Some("+12025550173"));
    assert_eq!(numbers[1].normalized.as_deref(), Some("+442079460958"));
}

#[test]
fn extracts_grouped_international_number_whole() {
    let numbers = extract_checked("ring +1 202 555 0173 today");
    assert_eq!(raws(&numbers), ["+1 202 555 0173"]);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+12025550173"));
}

#[test]
fn shortest_length_is_derived_from_the_country_table() {
    // Not hardcoded to 7: it is whatever the table's shortest
    // prefix+national combination happens to be.
    let expected = COUNTRIES
        .iter()
        .flat_map(|c| {
            c.phone_lengths
                .iter()
                .map(move |&len| prefix_len(c.prefix) + len as usize)
        })
        .min()
        .unwrap();
    assert_eq!(MIN_DIGITS, expected);
}

// --- defect 2: space-separated numbers must not merge -------------------

#[test]
fn two_space_separated_numbers_stay_separate() {
    let text = "Call 2025550173 4155552671 now";
    let numbers = extract_checked(text);

    assert_eq!(raws(&numbers), ["2025550173", "4155552671"]);
}

#[test]
fn trailing_short_group_is_backtracked_away() {
    let text = "Call +12025550173 415555 now";
    let numbers = extract_checked(text);

    assert_eq!(numbers[0].raw, "+12025550173");
    assert!(numbers[0].is_valid);
}

#[test]
fn many_numbers_in_one_line_are_all_found() {
    let text = "+12025550173 +12025550174 +12025550175 +12025550176";
    let numbers = extract_checked(text);
    assert_eq!(numbers.len(), 4);
    assert!(numbers.iter().all(|n| n.is_valid));
}

// --- defect 3: redaction must not leak digits ---------------------------

#[test]
fn redaction_does_not_leak_a_second_number() {
    let redacted = redact("Call 2025550173 4155552671 now", 4);
    assert_eq!(redacted, "Call ******0173 ******2671 now");
    assert!(!redacted.contains("5552671"));
}

#[test]
fn redaction_hides_everything_when_asked() {
    assert_eq!(redact("Call +12025550173 now", 0), "Call [PHONE] now");
    assert_eq!(redact("Call +12025550173 now", 99), "Call [PHONE] now");
    assert_eq!(
        redact("Call +12025550173 now", 11),
        "Call [PHONE] now",
        "visible == total collapses to the placeholder"
    );
}

#[test]
fn redaction_replaces_the_whole_span_including_punctuation() {
    assert_eq!(redact("Call (202) 555-0173 now", 4), "Call ******0173 now");
    assert_eq!(redact("Call (2025550173) now", 0), "Call [PHONE] now");
}

#[test]
fn replacement_rebuilds_surrounding_text() {
    let text = "a +12025550173 b +442079460958 c";
    assert_eq!(replace(text, |_| "[X]".to_string()), "a [X] b [X] c");
    assert_eq!(
        replace("nothing here", |_| "[X]".to_string()),
        "nothing here"
    );
}

// --- defect 4: byte offsets ---------------------------------------------

#[test]
fn offsets_are_exact_around_multibyte_characters() {
    let cases = [
        "📞 +12025550173 приходи",
        "電話：+81 90 1234 5678 です",
        "e\u{0301}mile: +442079460958",
        "🇺🇸🇬🇧 call +12025550173 or +442079460958 🎉",
    ];
    for text in cases {
        let numbers = extract_checked(text);
        assert!(!numbers.is_empty(), "nothing found in {:?}", text);
    }
}

#[test]
fn randomized_multibyte_corpus_preserves_invariants() {
    let fillers = [
        "a", " ", "  ", "\n", "📞", "電話", "é", "\u{00A0}", "-", ".", "(", ")", "+", "ID:",
        "\u{2013}", "，", "\t", "／",
    ];
    let numbers_pool = [
        "+12025550173",
        "(202) 555-0173",
        "202-555-0173",
        "0645342545",
        "＋８１９０１２３４５６７８",
        "2024-01-15",
        "192.168.1.1",
        "1234567890123456789",
        "06 45 34 25 45",
    ];

    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for _ in 0..400 {
        let mut text = String::new();
        for _ in 0..24 {
            if next() % 3 == 0 {
                text.push_str(numbers_pool[(next() % numbers_pool.len() as u64) as usize]);
            } else {
                text.push_str(fillers[(next() % fillers.len() as u64) as usize]);
            }
        }
        let numbers = extract(&text);
        assert_invariants(&text, &numbers);
        // Replacement slices between the spans; a bad span panics here.
        let _ = replace(&text, |n| format!("<{}>", n.raw.len()));
        let _ = redact(&text, 3);
    }
}

// --- defect 5 & 6: parentheses ------------------------------------------

#[test]
fn parenthesized_number_keeps_both_parentheses() {
    let numbers = extract_checked("(2025550173)");
    assert_eq!(raws(&numbers), ["(2025550173)"]);
    assert_eq!(redact("(2025550173)", 0), "[PHONE]");
}

#[test]
fn unmatched_open_parenthesis_is_left_out_of_the_span() {
    let numbers = extract_checked("(2025550173 rest");
    assert_eq!(raws(&numbers), ["2025550173"]);
    assert_eq!(redact("(2025550173 rest", 0), "([PHONE] rest");
}

#[test]
fn area_code_in_parentheses_is_kept_whole() {
    let numbers = extract_checked("Call (202) 555-0173 now");
    assert_eq!(raws(&numbers), ["(202) 555-0173"]);
}

#[test]
fn trailing_parenthesized_digit_is_not_swallowed() {
    let text = "Call 2025550173 (555) is the code";
    let numbers = extract_checked(text);

    assert_eq!(raws(&numbers), ["2025550173"]);
    assert_eq!(
        redact(text, 0),
        "Call [PHONE] (555) is the code",
        "surrounding words and parentheses must survive"
    );
}

#[test]
fn parenthesized_area_code_after_a_country_code_is_kept_whole() {
    let numbers = extract_checked("Call +1 (202) 555-0173 now");
    assert_eq!(raws(&numbers), ["+1 (202) 555-0173"]);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+12025550173"));
}

#[test]
fn interior_trunk_parenthesis_is_kept() {
    let numbers = extract_checked("+44 (0) 20 7946 0958");
    assert_eq!(raws(&numbers), ["+44 (0) 20 7946 0958"]);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+442079460958"));
}

// --- defect 7 & 11: word boundaries -------------------------------------

#[test]
fn plus_inside_a_word_does_not_start_a_candidate() {
    assert!(extract_checked("user+12025550173@example.com").is_empty());
    assert!(extract_checked("abc+12025550173").is_empty());
}

#[test]
fn digits_inside_a_word_do_not_start_a_candidate() {
    assert!(extract_checked("abc2025550173").is_empty());
    assert!(extract_checked("build1202555017399").is_empty());
    assert!(extract_checked("v1.2025550173").is_empty());
}

/// `.` and `,` block a candidate only when a digit sits in front of them,
/// i.e. when they are acting as a decimal point or a thousands separator.
/// Treating them as word characters unconditionally hid every number in a
/// comma-separated list or a CSV column — and [`redact`] therefore left
/// those numbers in the clear.
#[test]
fn a_dot_or_comma_blocks_only_after_a_digit() {
    // Directly, so both halves of the rule are pinned rather than inferred.
    assert!(!start_is_blocked(Some(','), None));
    assert!(!start_is_blocked(Some(','), Some(' ')));
    assert!(!start_is_blocked(Some(','), Some('e')));
    assert!(start_is_blocked(Some(','), Some('1')));
    assert!(!start_is_blocked(Some('.'), Some('v')));
    assert!(start_is_blocked(Some('.'), Some('1')));
    // Letters, digits, '_' and '+' still block unconditionally.
    for blocker in ['a', 'Z', '7', '_', '+'] {
        assert!(start_is_blocked(Some(blocker), None), "{blocker:?}");
    }
    // Nothing before the candidate never blocks.
    assert!(!start_is_blocked(None, None));

    // And the same rule seen through the extractor.
    assert_eq!(
        raws(&extract_checked("name,+12025550173,x")),
        ["+12025550173"]
    );
    assert_eq!(redact("name,+12025550173,x", 0), "name,[PHONE],x");
    assert_eq!(raws(&extract_checked("a,b,2025550173,c")), ["2025550173"]);
    assert!(extract_checked("1,2025550173").is_empty());
    assert!(extract_checked("v1.2025550173").is_empty());
    assert!(extract_checked("user+12025550173@example.com").is_empty());
}

/// The group cap is `+`-aware. A flat cap of [`MAX_GROUPS`] glued the six
/// groups of `06 45 34 25 45 06` — two French-style numbers side by side —
/// into a twelve-digit run that normalized to a number never present in the
/// text.
#[test]
fn the_group_cap_is_lower_without_an_explicit_plus() {
    assert_eq!(max_groups(true), MAX_GROUPS);
    assert_eq!(max_groups(false), 5);
    assert!(max_groups(false) < max_groups(true));

    // Six bare groups: the sixth is left out rather than folded in.
    let pair = extract_checked("06 45 34 25 45 06");
    assert_eq!(raws(&pair), ["06 45 34 25 45"]);
    assert_eq!(pair[0].normalized, None);
    assert_eq!(
        extract_with_hint("06 45 34 25 45 06", country("FR"))[0]
            .normalized
            .as_deref(),
        Some("+33645342545")
    );

    // Five bare groups still form one candidate…
    let french = extract_with_hint("06 12 34 56 78", country("FR"));
    assert_eq!(raws(&french), ["06 12 34 56 78"]);
    assert_eq!(french[0].normalized.as_deref(), Some("+33612345678"));

    // …and with a '+' the author has marked where the number begins, so
    // eight groups are allowed.
    let german = extract_checked("+49 (0) 30 12 34 56 78");
    assert_eq!(raws(&german), ["+49 (0) 30 12 34 56 78"]);
    assert_eq!(german[0].normalized.as_deref(), Some("+493012345678"));
}

/// `validate` treats an IDD prefix as an international marker only when the
/// digits behind it actually parse; otherwise the whole run is read as
/// written. Stripping unconditionally would mangle every national number
/// that merely begins with those digits.
#[test]
fn an_idd_prefix_only_counts_when_the_remainder_parses() {
    assert_eq!(strip_idd_prefix("00442079460958"), Some("442079460958"));
    assert_eq!(strip_idd_prefix("011442079460958"), Some("442079460958"));
    assert_eq!(strip_idd_prefix("0011442079460958"), Some("442079460958"));
    assert_eq!(strip_idd_prefix("00"), None, "nothing behind the prefix");
    assert_eq!(strip_idd_prefix("0111234567"), Some("1234567"));
    assert_eq!(strip_idd_prefix("2025550173"), None);

    // The remainder parses: the number behind the prefix is the answer.
    assert_eq!(
        validate("00442079460958", false, None).as_deref(),
        Some("+442079460958")
    );
    assert_eq!(
        validate("011442079460958", false, None).as_deref(),
        Some("+442079460958")
    );
    // It does not parse — `011` here is the Turin area code — so nothing is
    // claimed rather than a different number being invented.
    assert_eq!(validate("0111234567", false, None), None);
    // With the Italian hint the same digits are Turin, zero and all.
    assert_eq!(
        validate("0111234567", false, country("IT")).as_deref(),
        Some("+390111234567")
    );
}

/// E.164's fifteen digits do not count the access code: a full-length
/// number written with one is read whole, never cut to a shorter number
/// that happens to be valid and that would leave its tail unredacted.
#[test]
fn an_access_code_does_not_count_toward_the_digit_limit() {
    let text = "call 0062 812 3456 78901 now";
    let found = extract_checked(text);
    assert_eq!(raws(&found), ["0062 812 3456 78901"]);
    assert_eq!(found[0].normalized.as_deref(), Some("+62812345678901"));
    assert_eq!(redact(text, 0), "call [PHONE] now");

    for (text, e164) in [
        ("00878101234567890", "+878101234567890"),
        ("011 62 812 3456 78901", "+62812345678901"),
        ("0011 62 812 3456 78901", "+62812345678901"),
    ] {
        let found = extract_checked(text);
        assert_eq!(raws(&found), [text]);
        assert_eq!(found[0].normalized.as_deref(), Some(e164));
    }
    // The allowance is the access code's, not a blanket one.
    assert!(extract_checked("4412345678901234567").is_empty());
    assert_eq!(
        raws(&extract_checked("+62 812 3456 78901 2")),
        ["+62 812 3456 78901"]
    );

    // A hint brings its own access codes and dialling prefixes.
    for (text, hint, e164) in [
        ("810 62 812 3456 78901", "RU", "+62812345678901"),
        ("010 62 812 3456 78901", "JP", "+62812345678901"),
        ("0037680 3 1234 5678", "JP", "+81312345678"),
        ("17951 138 1234 5678", "CN", "+8613812345678"),
        ("18002 020 7946 0958", "GB", "+442079460958"),
    ] {
        let found = extract_with_hint(text, country(hint));
        assert_eq!(raws(&found), [text], "{text:?} with hint {hint}");
        assert_eq!(found[0].normalized.as_deref(), Some(e164), "{text:?}");
    }
    // Only the hint's: Germany has no `17951`.
    assert_ne!(
        raws(&extract_with_hint("17951 138 1234 5678", country("DE"))),
        ["17951 138 1234 5678"]
    );
}

#[test]
fn word_boundaries_still_allow_normal_punctuation() {
    assert_eq!(raws(&extract_checked("tel:+12025550173")), ["+12025550173"]);
    assert_eq!(raws(&extract_checked("[+12025550173]")), ["+12025550173"]);
    assert_eq!(
        raws(&extract_checked("お電話は+12025550173です")),
        ["+12025550173"],
        "CJK labels run straight into the number"
    );
}

// --- defect 8: digit cap -------------------------------------------------

#[test]
fn fifteen_digits_is_the_maximum_accepted() {
    let numbers = extract_checked("id +123456789012345 end");
    assert_eq!(raws(&numbers), ["+123456789012345"]);
}

#[test]
fn over_long_runs_are_rejected_not_truncated() {
    for text in [
        "id 1234567890123456 end",  // 16 digits
        "id 12345678901234567 end", // 17 digits
        "id 1234567890123456789012345 end",
    ] {
        let numbers = extract_checked(text);
        assert!(
            numbers.is_empty(),
            "over-long run must not produce a truncated candidate: {:?} -> {:?}",
            text,
            raws(&numbers)
        );
    }
}

#[test]
fn a_number_after_an_over_long_run_is_still_found() {
    let numbers = extract_checked("ref 1234567890123456789 tel +12025550173");
    assert_eq!(raws(&numbers), ["+12025550173"]);
}

// --- defect 9: separators -------------------------------------------------

#[test]
fn unusual_separators_are_understood() {
    let cases = [
        "+1\u{00A0}202\u{00A0}555\u{00A0}0173", // no-break space
        "+1\u{202F}202\u{202F}555\u{202F}0173", // narrow no-break space
        "+1\u{2013}202\u{2013}555\u{2013}0173", // en dash
        "+1\u{2014}202\u{2014}555\u{2014}0173", // em dash
        "+1\u{2012}202\u{2012}555\u{2012}0173", // figure dash
        "+1\t202\t555\t0173",                   // tab
        "+1  202  555  0173",                   // double spaces
        "+1 - 202 - 555 - 0173",                // spaced hyphens
        "+1\u{3000}202\u{3000}555\u{3000}0173", // ideographic space
    ];
    for text in cases {
        let numbers = extract_checked(text);
        assert_eq!(numbers.len(), 1, "no number found in {:?}", text);
        assert_eq!(
            numbers[0].normalized.as_deref(),
            Some("+12025550173"),
            "wrong parse for {:?}",
            text
        );
        assert_eq!(numbers[0].raw, text);
    }
}

#[test]
fn newlines_and_commas_terminate_a_candidate() {
    let numbers = extract_checked("+12025550173\n+442079460958");
    assert_eq!(raws(&numbers), ["+12025550173", "+442079460958"]);

    let listed = extract_checked("2025550173, 4155552671");
    assert_eq!(raws(&listed), ["2025550173", "4155552671"]);
}

// --- defect 10: fullwidth characters ---------------------------------------

#[test]
fn fullwidth_digits_and_plus_are_extracted() {
    let text = "お電話は＋８１９０１２３４５６７８までどうぞ";
    let numbers = extract_checked(text);

    assert_eq!(numbers.len(), 1);
    assert_eq!(numbers[0].raw, "＋８１９０１２３４５６７８");
    assert_eq!(numbers[0].normalized.as_deref(), Some("+819012345678"));
}

#[test]
fn fullwidth_separators_and_parentheses_are_understood() {
    let numbers = extract_checked("＋８１（０）９０－１２３４－５６７８");
    assert_eq!(numbers.len(), 1);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+819012345678"));
}

#[test]
fn fullwidth_digits_redact_to_ascii_mask() {
    assert_eq!(redact("＋８１９０１２３４５６７８", 4), "********5678");
}

// --- defect 12: minimum length ---------------------------------------------

#[test]
fn short_national_numbers_are_reachable_with_a_hint() {
    let numbers = extract_with_hint("849338", country("AD"));
    assert_eq!(numbers.len(), 1);
    assert!(numbers[0].is_valid);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+376849338"));
}

#[test]
fn hint_shortens_the_minimum_only_for_that_country() {
    // Six digits is below the global floor, so without the hint there is
    // nothing to report.
    assert!(extract("849338").is_empty());
}

// --- defect 13: the hint must not re-prefix international numbers -----------

#[test]
fn hinted_extraction_never_reprefixes_an_international_number() {
    for (text, code) in [
        ("Call +12025550173", "DE"),
        ("Call +12025550173", "FR"),
        ("Call ＋１２０２５５５０１７３", "DE"),
    ] {
        let numbers = extract_with_hint(text, country(code));
        assert_eq!(numbers.len(), 1, "nothing found in {:?}", text);
        assert_eq!(
            numbers[0].normalized.as_deref(),
            Some("+12025550173"),
            "hint {} was prepended to an international number in {:?}",
            code,
            text
        );
    }
}

#[test]
fn idd_prefixes_count_as_international_markers() {
    let numbers = extract_with_hint("Call 0012025550173", country("DE"));
    assert_eq!(numbers.len(), 1);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+12025550173"));

    let nanp_idd = extract_with_hint("Call 011442079460958", country("US"));
    assert_eq!(nanp_idd.len(), 1);
    assert_eq!(nanp_idd[0].normalized.as_deref(), Some("+442079460958"));
}

#[test]
fn hint_beats_an_incidental_self_parse() {
    // The hint is the whole point of the hinted API: it must win over
    // whatever country a bare national number happens to collide with.
    let numbers = extract_with_hint("Call (202) 555-0173", country("US"));
    assert_eq!(numbers.len(), 1);
    assert_eq!(numbers[0].normalized.as_deref(), Some("+12025550173"));
}

#[test]
fn hinted_extraction_still_reads_national_numbers() {
    let cases = [
        ("0645342545", "FR", "+33645342545"),
        ("645342545", "FR", "+33645342545"),
        ("06 45 34 25 45", "FR", "+33645342545"),
        ("07911123456", "GB", "+447911123456"),
        ("030 12345678", "DE", "+493012345678"),
        ("0412345678", "AU", "+61412345678"),
        ("(202) 555-0173", "US", "+12025550173"),
        ("202.555.0173", "US", "+12025550173"),
        ("2025550173", "US", "+12025550173"),
    ];
    for (text, code, expected) in cases {
        let numbers = extract_with_hint(text, country(code));
        assert_eq!(numbers.len(), 1, "nothing found for {:?}", text);
        assert_eq!(
            numbers[0].normalized.as_deref(),
            Some(expected),
            "wrong normalization for {:?} with hint {}",
            text,
            code
        );
    }
}

#[test]
fn hinted_extraction_keeps_foreign_international_numbers() {
    let numbers = extract_with_hint("+33645342545 and +12025550173", country("FR"));
    assert_eq!(
        numbers
            .iter()
            .map(|n| n.normalized.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["+33645342545", "+12025550173"]
    );
}

#[test]
fn missing_hint_behaves_like_plain_extraction() {
    assert_eq!(
        extract_with_hint("+12025550173", None),
        extract("+12025550173")
    );
}

// --- defect 14: false positives ---------------------------------------------

#[test]
fn iso_dates_are_not_phone_numbers() {
    for text in [
        "2024-01-15",
        "on 2024-01-15 we met",
        "1999-12-31",
        "15-01-2024",
    ] {
        let numbers = extract_checked(text);
        assert!(numbers.is_empty(), "date extracted from {:?}", text);
    }
    // Even a hint whose national lengths would accept the digits.
    assert!(extract_with_hint("2024-01-15", country("DE")).is_empty());
}

#[test]
fn dotted_quads_are_not_phone_numbers() {
    for text in [
        "192.168.1.1",
        "10.0.0.138",
        "255.255.255.0",
        "ping 172.16.254.1 now",
    ] {
        let numbers = extract_checked(text);
        assert!(numbers.is_empty(), "ip extracted from {:?}", text);
    }
    // A dotted US number keeps working: the last group is four digits.
    assert_eq!(raws(&extract_checked("202.555.0173")), ["202.555.0173"]);
}

#[test]
fn isbn13_is_not_a_phone_number() {
    assert!(extract_checked("ISBN 978-3-16-148410-0").is_empty());
    assert!(extract_checked("979-8-6024-9013-0").is_empty());
}

#[test]
fn a_number_after_a_date_is_still_found() {
    let numbers = extract_checked("On 2024-01-15 call +12025550173");
    assert_eq!(raws(&numbers), ["+12025550173"]);
}

#[test]
fn an_explicit_plus_exempts_a_candidate_from_the_shape_filters() {
    let numbers = extract_checked("+2024-01-15");
    assert_eq!(raws(&numbers), ["+2024-01-15"]);
}

// --- structural guarantees ---------------------------------------------------

#[test]
fn spans_never_include_trailing_separators() {
    for text in ["+12025550173 - ", "+12025550173.", "(202) 555-0173 -- x"] {
        let numbers = extract_checked(text);
        assert!(!numbers.is_empty());
        let raw = &numbers[0].raw;
        let last = raw.chars().next_back().unwrap();
        assert!(
            digit_value(last).is_some() || is_close_paren(last),
            "span {:?} ends on a separator",
            raw
        );
    }
}

#[test]
fn empty_and_degenerate_inputs_are_handled() {
    assert!(extract("").is_empty());
    assert!(extract("+").is_empty());
    assert!(extract("()").is_empty());
    assert!(extract("(((((").is_empty());
    assert!(extract("+++++").is_empty());
    assert!(extract("- . -").is_empty());
    assert_eq!(replace("", |_| "x".to_string()), "");
    assert_eq!(redact("", 4), "");
}

#[test]
fn spaced_single_digits_do_not_form_a_candidate() {
    assert!(extract_checked("1 2 3 4 5 6 7 8 9").is_empty());
}

/// The scan is linear in the length of the input: spans are byte offsets
/// sliced straight out of the source rather than recomputed by counting
/// characters, and a candidate can never exceed [`MAX_DIGITS`] digits,
/// [`MAX_GROUPS`] groups or [`MAX_SEPARATOR_RUN`] separators, so the work per
/// starting position is bounded.
///
/// Complexity is only observable from outside as wall-clock time, so this
/// runs by default but is deliberately generous. Over an eight-fold increase
/// in input size a linear scan takes about 8x longer and a quadratic one
/// about 64x; the bound sits between them with a wide margin, and each size
/// is measured three times with the fastest run kept, which is what makes
/// the ratio survive a loaded machine. Run with `--nocapture` to see the
/// per-doubling figures.
///
/// The output-size assertion is the deterministic half of the test: a scan
/// that quietly stopped early would keep the timings linear.
#[test]
fn extraction_is_linear() {
    use std::time::Instant;

    /// One repetition is ~165 bytes, so 200 of them is ~33 KB and the
    /// largest size below is ~264 KB.
    const UNIT: &str =
        "Contact +1 202 555 0173 or (415) 555-2671, ref 2024-01-15, ip 192.168.1.1. \
         Lorem ipsum dolor sit amet, 電話 ＋８１３１２３４５６７８ 📞 padding text. ";
    const BASE_REPEATS: usize = 200;
    const GROWTH: usize = 8;

    /// Fastest of three runs, in milliseconds, plus how many numbers were
    /// found.
    fn measure(text: &str) -> (f64, usize) {
        let mut best = f64::INFINITY;
        let mut found = 0;
        for _ in 0..3 {
            let started = Instant::now();
            let numbers = extract(text);
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            best = best.min(elapsed);
            found = numbers.len();
        }
        (best, found)
    }

    // Warm the caches so the first measurement is not the slowest by
    // accident.
    let _ = extract(&UNIT.repeat(4));

    let mut measurements = Vec::new();
    let mut repeats = BASE_REPEATS;
    while repeats <= BASE_REPEATS * GROWTH {
        let text = UNIT.repeat(repeats);
        let (elapsed, found) = measure(&text);
        println!(
            "{:>7} bytes -> {:>6} numbers in {:>8.3} ms",
            text.len(),
            found,
            elapsed
        );
        measurements.push((repeats, text.len(), elapsed, found));
        repeats *= 2;
    }

    let (base_repeats, _, base_ms, base_found) = measurements[0];
    for &(repeats, bytes, elapsed, found) in &measurements[1..] {
        let factor = repeats / base_repeats;
        // Every repetition contributes the same numbers, so the output grows
        // exactly in step with the input.
        assert_eq!(
            found,
            base_found * factor,
            "{bytes} bytes produced {found} numbers, not {} — the scan did not \
             cover the whole input",
            base_found * factor
        );
        let ratio = elapsed / base_ms;
        assert!(
            ratio < factor as f64 * 2.5,
            "{factor}x the input took {ratio:.2}x the time; linear is ~{factor}x and \
             quadratic ~{}x",
            factor * factor
        );
    }
}
