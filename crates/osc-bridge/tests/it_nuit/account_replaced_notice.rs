//! A replaced account is told on standard error, in the same words after a 401 of the service as
//! after another account named by the relay. Each runs in a process of its own, whose standard
//! error is read: the 401 in this test binary run again against a stand-in service (the program
//! only talks to the real one), the relay through `osc-bridge connect`.

use crate::common::{temp, SpeakingRelay};
use osc_bridge::synthub::online::Online;
use std::path::Path;
use std::process::Command;

const STALE: &str = "ffffffffffffffffffffffffffffffff";
const GIVEN: &str = "0123456789abcdef0123456789abcdef";
const BASE: &str = "OSC_BRIDGE_TEST_BASE";
const ACCOUNT: &str = "OSC_BRIDGE_TEST_ACCOUNT";

/// A service that no longer knows `STALE` and delivers `GIVEN`; its base address.
fn service() -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr().to_ip().unwrap());
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let stale = request.headers().iter().any(|h| h.field.equiv("X-Synthub-Id") && h.value.as_str() == STALE);
            let (status, body) = match request.url() {
                "/v1/access/challenge" => (200, r#"{"algorithm":"sha256","challenge":"c1","bits":1,"deliver":"/v1/access"}"#.to_string()),
                "/v1/access" => (200, format!(r#"{{"id":"{GIVEN}"}}"#)),
                _ if stale => (401, "{}".to_string()),
                _ => (200, r#"{"devices":{}}"#.to_string()),
            };
            let _ = request.respond(tiny_http::Response::from_string(body).with_status_code(status));
        }
    });
    base
}

fn told(stderr: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stderr).lines().filter(|l| l.contains("new account")).map(str::to_string).collect()
}

/// The request of the process the next test starts; nothing to do in a run of the suite itself.
#[test]
fn the_request_of_the_process_refused_for_its_account() {
    let (Ok(base), Ok(account)) = (std::env::var(BASE), std::env::var(ACCOUNT)) else { return };
    Online::keeping_account_in(&base, Some(account.into())).trust().unwrap();
}

/// What a process refused for the account kept in `account` says on standard error.
fn told_after_a_401(account: &Path) -> Vec<String> {
    let name = concat!(module_path!(), "::the_request_of_the_process_refused_for_its_account");
    let name = name.split_once("::").unwrap().1;
    let run = Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture"])
        .env(BASE, service())
        .env(ACCOUNT, account)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
    told(&run.stderr)
}

/// What `osc-bridge connect` says on standard error when the relay names `GIVEN` over the account
/// kept under `config`. The ALSA configuration is taken away, so that the machine's MIDI system is
/// never opened: the command ends there, after the account is kept.
fn told_after_the_relay(config: &Path) -> Vec<String> {
    let relay = SpeakingRelay::start(&format!(r#"{{"type":"hello","code":"ABCD","user":"{GIVEN}"}}"#));
    let run = Command::new(env!("CARGO_BIN_EXE_osc-bridge"))
        .args(["connect", "--no-share", "--server", &relay.url])
        .env("XDG_CONFIG_HOME", config)
        .env("APPDATA", config)
        .env("ALSA_CONFIG_PATH", config.join("no-alsa.conf"))
        .output()
        .unwrap();
    relay.stop();
    told(&run.stderr)
}

#[test]
fn a_replaced_account_is_told_on_standard_error_in_the_same_words_after_a_401_and_by_the_relay() {
    let config = temp("account-told");
    let account = config.path().join("osc-bridge/user");
    std::fs::create_dir_all(account.parent().unwrap()).unwrap();

    std::fs::write(&account, STALE).unwrap();
    let refused = told_after_a_401(&account);
    assert_eq!(refused.len(), 1, "told once after a 401: {refused:?}");
    let previous = account.with_file_name("user.previous").display().to_string();
    assert!(refused[0].contains("SyntHub") && refused[0].contains(&previous), "{}", refused[0]);
    assert!(!refused[0].contains(STALE) && !refused[0].contains(GIVEN), "no id is shown: {}", refused[0]);

    std::fs::write(&account, STALE).unwrap();
    assert_eq!(told_after_the_relay(config.path()), refused);
}
