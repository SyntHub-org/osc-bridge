// @lit-source: PRIVACY.md is the published text; its owner-approved wording is what is held
//! PRIVACY.md says what the service keeps of a local copy's forwarded calls
//! (OB-vch.1.3): the call, its outcome, a clipped error message, its
//! duration, the search words with or without an account; the 6 months of
//! detail; the daily totals that stay, without visitor or account. And of the
//! address of each request: what is kept with it, why and how long, in the
//! wording the owner approved. And of a followed device, under the account
//! on the site: what is kept, why, how long, and how to stop.

use std::path::Path;

fn read(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(name),
    )
    .unwrap()
}

/// The text under the heading `## <title>`, up to the next `## `.
fn section(doc: &str, title: &str) -> String {
    let start = doc
        .find(&format!("## {title}"))
        .unwrap_or_else(|| panic!("PRIVACY.md has no section `{title}`"));
    let rest = &doc[start + 3..];
    let end = rest.find("\n## ").unwrap_or(rest.len());
    rest[..end]
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_all(text: &str, words: &[&str]) {
    for w in words {
        assert!(text.contains(w), "missing `{w}` in:\n{text}");
    }
}

#[test]
fn criterion_1_forwarded_calls_keep_outcome_clipped_error_and_duration() {
    let s = section(&read("PRIVACY.md"), "Visits and activity");
    has_all(&s, &["tool call", "outcome", "error", "duration"]);
    assert!(
        s.contains("shortened") || s.contains("clipped") || s.contains("truncated"),
        "the error message is said to be clipped:\n{s}"
    );
}

#[test]
fn criterion_1_says_with_what_the_calls_are_tied() {
    let s = section(&read("PRIVACY.md"), "Visits and activity");
    has_all(&s, &["fingerprint", "visitor"]);
}

#[test]
fn criterion_1_search_words_are_kept_with_or_without_an_account() {
    let s = section(&read("PRIVACY.md"), "Visits and activity");
    assert!(
        s.contains("search") && (s.contains("words") || s.contains("terms")),
        "the words of a search are named:\n{s}"
    );
    assert!(
        s.contains("with or without an account"),
        "the search words are said kept with or without an account:\n{s}"
    );
    assert!(
        !s.contains("only with an account") && !s.contains("only when an account"),
        "the words are not said kept only with an account:\n{s}"
    );
}

#[test]
fn criterion_1_the_local_copy_section_no_longer_promises_search_words_are_never_kept() {
    let s = section(&read("PRIVACY.md"), "A copy installed on your machine");
    let mut from = 0;
    while let Some(i) = s[from..].find("search words") {
        let at = from + i;
        let before = &s[at.saturating_sub(80)..at];
        assert!(
            !before.contains("never") && !before.contains("no "),
            "the section promises the search words are not kept:\n{s}"
        );
        from = at + 1;
    }
    assert!(
        s.contains("visits and activity"),
        "the section points to what is kept of forwarded calls:\n{s}"
    );
}

#[test]
fn criterion_2_detail_is_kept_six_months_then_deleted() {
    let s = section(&read("PRIVACY.md"), "Visits and activity");
    assert!(s.contains("6 months") || s.contains("six months"), "{s}");
    assert!(
        s.contains("delete"),
        "the detail is said to be deleted:\n{s}"
    );
}

#[test]
fn criterion_2_only_daily_totals_remain_without_visitor_or_account() {
    let s = section(&read("PRIVACY.md"), "Visits and activity");
    assert!(
        s.contains("totals") || s.contains("counts"),
        "each day's totals are named:\n{s}"
    );
    assert!(
        s.contains("each day") || s.contains("daily") || s.contains("per day"),
        "{s}"
    );
    assert!(
        s.contains("no visitor")
            || s.contains("without visitor")
            || s.contains("without any visitor"),
        "{s}"
    );
    assert!(
        s.contains("no account")
            || s.contains("without account")
            || s.contains("without any account"),
        "{s}"
    );
}

/// `text` with its line wrapping flattened: the wording is held, not the layout.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The list item of PRIVACY.md that opens with `- **<label>:**`, flattened: it
/// ends at the next item or at the first blank line.
fn item(doc: &str, label: &str) -> String {
    let marker = format!("\n- **{label}:**");
    let start = doc
        .find(&marker)
        .unwrap_or_else(|| panic!("PRIVACY.md has no item `{label}`"));
    let rest = &doc[start + 1..];
    let end = [rest.find("\n\n"), rest.find("\n- ")]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(rest.len());
    flat(&rest[..end])
}

#[test]
fn never_sent_names_ports_traffic_and_files_and_not_the_address() {
    assert_eq!(
        item(&read("PRIVACY.md"), "Never sent"),
        "- **Never sent:** your MIDI ports, your devices' traffic and your files, except what \
         detecting your hardware, sharing a fingerprint or a preset, taking or loading a sound, \
         or opening the relay sends."
    );
}

#[test]
fn the_address_of_each_request_is_said_kept_with_its_reason_its_companions_and_its_duration() {
    assert_eq!(
        item(&read("PRIVACY.md"), "Your address"),
        "- **Your address:** for security (our legitimate interest in protecting the service \
         from abuse), the server keeps the address each request comes from for 30 days, with \
         your account when the request carries one, your visitor fingerprint, the page or tool \
         asked for and your program's signature, then erases it. An address blocked for abuse \
         is kept for as long as the block lasts. Backups of the server follow their own \
         retention."
    );
}

#[test]
fn the_address_item_follows_never_sent() {
    let doc = flat(&read("PRIVACY.md"));
    assert!(
        doc.contains("or opening the relay sends. - **Your address:** for security"),
        "{doc}"
    );
}

#[test]
fn activity_records_are_tied_to_the_visitor_and_the_address_is_kept_apart_for_30_days() {
    let doc = flat(&read("PRIVACY.md"));
    let passage = "Each of these records is tied to the visitor — the fingerprint below — and \
         never to your address. You appear in it only as a **fingerprint of your address**, \
         computed with a secret key kept on the server: the same address always gives the same \
         fingerprint, so visits that come back can be counted, but the address is not written \
         in these records and cannot be read back from the fingerprint. The address itself is \
         kept apart, for 30 days, for security (see *Your address* above). An IPv6 address is \
         fingerprinted by its network";
    assert!(doc.contains(passage), "missing:\n{passage}\nin:\n{doc}");
}

#[test]
fn the_counters_only_promise_is_limited_to_the_usage_figures() {
    let doc = flat(&read("PRIVACY.md"));
    let opening = "For its usage figures, of detection and of driver fetches the server keeps \
         counters only, with no visitor, account, address or time of day attached:";
    assert!(doc.contains(opening), "missing:\n{opening}\nin:\n{doc}");
    assert!(!doc.contains("Of detection and of driver fetches"), "{doc}");
}

#[test]
fn never_saying_who_uses_what_is_said_of_the_counters() {
    let doc = flat(&read("PRIVACY.md"));
    let sentence = "It learns which drivers are used and which devices are missing; these \
         counters never say who uses what.";
    assert!(doc.contains(sentence), "missing:\n{sentence}\nin:\n{doc}");
    assert!(!doc.contains("never who uses what"), "{doc}");
}

#[test]
fn the_security_record_is_said_apart_from_the_general_request_log() {
    let doc = flat(&read("PRIVACY.md"));
    let passage = "never the driver, device or ports. The security record described under \
         *Your address* is apart. A search is different:";
    assert!(doc.contains(passage), "missing:\n{passage}\nin:\n{doc}");
}

#[test]
fn no_sentence_says_the_address_is_never_kept_or_never_written() {
    let doc = flat(&read("PRIVACY.md")).to_lowercase();
    for sentence in doc.split(". ").filter(|s| s.contains("address")) {
        for claim in [
            "never kept",
            "never written",
            "never recorded",
            "never stored",
            "never saved",
        ] {
            assert!(
                !sentence.contains(claim),
                "the address is said `{claim}`:\n{sentence}"
            );
        }
    }
}

/// The paragraphs of `## Your account on the site` that come after the one on
/// signing in, each flattened.
fn account_paragraphs_after_sign_in() -> Vec<String> {
    let doc = read("PRIVACY.md");
    let (_, rest) = doc
        .split_once("\n## Your account on the site\n")
        .expect("PRIVACY.md has no section `Your account on the site`");
    let body = rest.split("\n## ").next().unwrap();
    let mut paragraphs = body.split("\n\n").map(flat).filter(|p| !p.is_empty());
    let sign_in = paragraphs.next().unwrap_or_default();
    assert!(
        sign_in.starts_with("On synthub.org you can sign in")
            && sign_in.ends_with("unless you withdraw it."),
        "the paragraph on signing in opens the section:\n{sign_in}"
    );
    paragraphs.collect()
}

fn assert_account_paragraph(index: usize, expected: &str) {
    let paragraphs = account_paragraphs_after_sign_in();
    assert_eq!(
        paragraphs.get(index).map(String::as_str),
        Some(expected),
        "{paragraphs:#?}"
    );
}

#[test]
fn a_follow_is_said_to_keep_the_device_and_its_marks_to_announce_each_sound_once() {
    assert_account_paragraph(
        0,
        "**Following a device.** When you follow a device — on the site or through an agent \
         linked to your account — the server keeps, for your account: the device, and the point \
         from which you follow it (the last sound already published then). For each new sound \
         shared for that device after that point, it keeps whether it was announced to your \
         agent and whether you saw it on your account page. This is kept only to tell you about \
         new sounds of the devices you follow, and to announce each sound once. No address is \
         kept with it.",
    );
}

#[test]
fn a_follow_and_its_marks_are_said_kept_until_stop_or_deletion_with_their_exceptions() {
    assert_account_paragraph(
        1,
        "The subscription is kept until you stop following the device or delete your account. \
         When you stop following a device, the marks of its sounds are erased at once, except \
         those of sounds that another device you still follow also covers: they stay, so that \
         the sound is not announced to you twice. If the server cannot tell what one of your \
         remaining devices covers (its sheet is unknown), all your marks stay until a later stop \
         where it can, or until you delete your account.",
    );
}

#[test]
fn following_and_unfollowing_are_said_recorded_as_tool_calls_under_visits_and_activity() {
    assert_account_paragraph(
        2,
        "Each call that follows or stops following a device is also a tool call, recorded as \
         described under *Visits and activity*.",
    );
}

#[test]
fn the_page_says_how_to_stop_following_and_that_deleting_the_account_erases_it_all() {
    assert_account_paragraph(
        3,
        "To stop following a device, stop it on the site or ask your agent. Deleting your \
         account erases your subscriptions and all their marks.",
    );
}

#[test]
fn the_account_section_adds_nothing_else_about_follows() {
    assert_eq!(account_paragraphs_after_sign_in().len(), 4);
}
