use std::time::Instant;

use synth_mboot::{admitted, FaultKind, Install, Job, Probe, State, STAGE_NOTICE};

use crate::common;

/// The sum of the list of the 343 firmwares admitted, one `sum, version, identity, date` a line.
const LIST: &str = "c1cd6675ac0f96b7812f8432f0442179ea9395c83f47726f01b743672dfcc344";

#[test]
fn the_admitted_firmwares_are_the_343_of_the_list() {
    let tsv: String = admitted()
        .iter()
        .map(|a| format!("{}\t{}\t{}\t{}\n", a.sha256, a.version, a.identity, a.date))
        .collect();
    assert_eq!(admitted().len(), 343);
    assert_eq!(common::sha(tsv.as_bytes()), LIST);
}

#[test]
fn the_notice_of_the_stage_gives_the_sums_of_its_two_packages() {
    for sum in [
        "b00d99269bc2e96a8b50b7e12ceb4cd559b8e6caec46c26d1f8a3f657bbaee07",
        "7a725a5972b0110bd041d25386a510c0d4a506ab647f86a2709bdbe9881393df",
    ] {
        assert!(STAGE_NOTICE.contains(sum), "{sum}");
    }
    assert!(STAGE_NOTICE.contains("MIT") && STAGE_NOTICE.contains("Apache-2.0"));
}

#[test]
fn a_package_that_is_not_in_the_delivered_list_is_refused() {
    let now = Instant::now();
    let mut device = common::Device::v15();
    let (mut probe, out) = Probe::start(now);
    let reply = device.hear(&out.messages[0].0).expect("its identity");
    let mut out = probe.receive(&reply, now);
    while out.found.is_none() {
        out = probe.poll(out.wake.expect("a time to wake"));
    }
    let package = common::package("plain");
    let job = Job::Firmware {
        sha256: common::sha(&package),
        package,
        model: "FM-1".into(),
    };
    let fault = Install::start(job, &out.found.unwrap(), now)
        .err()
        .expect("refused");
    assert_eq!(fault.kind, FaultKind::FirmwareNotAdmitted);
    assert_eq!(fault.state, State::NothingSent);
}
