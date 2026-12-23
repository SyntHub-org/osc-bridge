//! Which names a capture marks as ports of the system, from what the system says of each of its ports.

use crate::detect::{is_iac_driver, system_marks};

fn names(of: &[&str]) -> Vec<String> {
    of.iter().map(|n| n.to_string()).collect()
}

fn marks(ports: &[&str], read: &[(&str, Option<bool>)]) -> Vec<String> {
    let read: Vec<(String, Option<bool>)> = read.iter().map(|(n, s)| (n.to_string(), *s)).collect();
    system_marks(&names(ports), &read).into_iter().collect()
}

#[test]
fn only_apples_iac_driver_owns_a_system_port() {
    assert!(is_iac_driver("com.apple.AppleMIDIIACDriver"));
    for other in [
        "com.apple.AppleMIDIUSBDriver",
        "com.example.IACDriver",
        "IAC Driver",
        "",
    ] {
        assert!(!is_iac_driver(other), "{other}");
    }
}

#[test]
fn a_port_the_system_says_is_its_own_is_marked_by_its_name() {
    let got = marks(
        &["Bus", "Keys"],
        &[("Bus", Some(true)), ("Keys", Some(false))],
    );
    assert_eq!(got, ["Bus"]);
}

#[test]
fn a_name_also_carried_by_a_port_that_is_not_of_the_system_gets_no_mark() {
    for other in [Some(false), None] {
        assert!(
            marks(&["Bus"], &[("Bus", Some(true)), ("Bus", other)]).is_empty(),
            "{other:?}"
        );
    }
}

#[test]
fn an_unreadable_property_marks_nothing() {
    assert!(marks(&["IAC Driver Bus 1"], &[("IAC Driver Bus 1", None)]).is_empty());
    assert!(marks(&["IAC Driver Bus 1"], &[]).is_empty());
}

#[test]
fn a_windows_port_name_cut_at_31_characters_takes_the_mark_of_its_device() {
    let full = "Microsoft GS Wavetable Synth of the system";
    let cut: String = full.chars().take(31).collect();
    assert_eq!(
        marks(&[&cut], &[(full, Some(true))]),
        std::slice::from_ref(&cut)
    );
}
