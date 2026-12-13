//! The account kept on this machine is replaced only by an account the relay gives: a door whose
//! relay's first message names none is refused, the kept account left as it was. The refusal comes
//! before any MIDI port is opened.
//!
//! No network: the relay is a fake one on a local port (`common`).

use crate::common::{ConfigHome, SpeakingRelay};

const KEPT: &str = "fedcba9876543210fedcba9876543210";
const WITHOUT_ACCOUNT: [&str; 4] = [
    r#"{"type":"paired"}"#,
    r#"{"type":"hello","code":"ABCD"}"#,
    r#"{"type":"hello","code":"ABCD","user":""}"#,
    "not a frame",
];

#[test]
fn a_first_relay_message_without_an_account_leaves_the_kept_account_and_refuses_the_door() {
    for first in WITHOUT_ACCOUNT {
        for kept in [Some(KEPT), None] {
            let home = ConfigHome::new();
            let account = home.settings().with_file_name("user");
            if let Some(id) = kept {
                std::fs::create_dir_all(account.parent().unwrap()).unwrap();
                std::fs::write(&account, id).unwrap();
            }
            let relay = SpeakingRelay::start(first);
            let ran = osc_bridge::synthub::connect::run(&relay.url, true, false, &[]);
            relay.stop();
            assert_eq!(std::fs::read_to_string(&account).ok().as_deref(), kept, "after {first}");
            assert!(ran.is_err(), "refused after {first}");
        }
    }
}

const GIVEN: &str = "0123456789abcdef0123456789abcdef";

/// Opens the door on a relay that names `given`, over the account file `home` holds, and says what
/// the door was opened with. The door writes the account before it opens any MIDI port: the ALSA
/// configuration is taken away, so that the machine's MIDI system is never opened.
fn open_door(home: &ConfigHome, given: &str) -> String {
    let alsa = std::env::var_os("ALSA_CONFIG_PATH");
    std::env::set_var("ALSA_CONFIG_PATH", home.path().join("no-alsa.conf"));
    let relay = SpeakingRelay::start(&format!(r#"{{"type":"hello","code":"ABCD","user":"{given}"}}"#));
    let _ = osc_bridge::synthub::connect::run(&relay.url, true, false, &[]);
    let asked = relay.asked.lock().unwrap().clone().expect("the door was opened");
    relay.stop();
    match alsa {
        Some(v) => std::env::set_var("ALSA_CONFIG_PATH", v),
        None => std::env::remove_var("ALSA_CONFIG_PATH"),
    }
    asked
}

#[test]
fn another_account_named_by_the_relay_becomes_current_and_the_old_one_is_noted() {
    let home = ConfigHome::new();
    let account = home.account();
    let noted = account.with_file_name("user.previous");
    let older = "e".repeat(32);
    std::fs::create_dir_all(account.parent().unwrap()).unwrap();
    std::fs::write(&account, KEPT).unwrap();
    std::fs::write(&noted, format!("{older}\n")).unwrap();

    let asked = open_door(&home, GIVEN);
    assert_eq!(asked, format!("/relay?user={KEPT}"), "only the current account is presented");
    assert_eq!(std::fs::read_to_string(&account).unwrap(), GIVEN);
    assert_eq!(std::fs::read_to_string(&noted).unwrap(), format!("{older}\n{KEPT}\n"));

    let asked = open_door(&home, GIVEN);
    assert_eq!(asked, format!("/relay?user={GIVEN}"));
    assert_eq!(std::fs::read_to_string(&noted).unwrap(), format!("{older}\n{KEPT}\n"), "the same account notes nothing");
}

#[test]
fn a_first_account_named_by_the_relay_notes_nothing() {
    let home = ConfigHome::new();
    assert_eq!(open_door(&home, GIVEN), "/relay");
    assert_eq!(std::fs::read_to_string(home.account()).unwrap(), GIVEN);
    assert!(!home.account().with_file_name("user.previous").exists());
}
