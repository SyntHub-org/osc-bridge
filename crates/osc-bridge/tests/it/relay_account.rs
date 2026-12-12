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
