use super::*;
use std::cell::RefCell;

fn names(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }
fn id(name: &str, rank: usize) -> PortId { PortId { name: name.into(), rank } }
fn all_open(_: &PortId) -> Result<(), String> { Ok(()) }

#[test]
fn a_port_is_identified_by_its_rank_among_the_ports_of_the_same_name() {
    let list = PortId::list(&names(&["USB MIDI Interface", "Synth", "USB MIDI Interface"]));
    assert_eq!(list, vec![id("USB MIDI Interface", 0), id("Synth", 0), id("USB MIDI Interface", 1)]);
}

#[test]
fn a_rank_never_depends_on_the_position_in_the_system_list() {
    let list = PortId::list(&names(&["B", "A", "B", "A", "A"]));
    assert_eq!(list, vec![id("B", 0), id("A", 0), id("B", 1), id("A", 1), id("A", 2)]);
    assert!(PortId::list(&[]).is_empty());
}

#[test]
fn two_ports_of_one_name_have_two_identities_and_a_removed_one_changes_the_ranks_left() {
    let two = PortId::list(&names(&["Box", "Box"]));
    assert_ne!(two[0], two[1]);
    assert_eq!(PortId::list(&names(&["Box"])), vec![two[0].clone()]);
}

#[test]
fn every_client_name_the_program_creates_is_a_program_port() {
    for name in [
        "osc-bridge-take", "osc-bridge-take-in", "osc-bridge-learn-in", "osc-bridge-learn-out",
        "osc-bridge-detect", "osc-bridge-detect-in", "osc-bridge-detect-out", "osc-bridge-connect",
        "osc-bridge-take:osc-bridge-take 130:0", "osc-bridge-take-in:osc-bridge-take-in 130:1",
        "osc-bridge-learn-in:osc-bridge-learn-in 131:0", "osc-bridge-connect:osc-bridge-connect 132:0",
    ] {
        assert!(is_program_port(name), "{name}");
    }
}

#[test]
fn a_device_port_is_not_a_program_port() {
    for name in ["USB MIDI Interface", "Midi Through:Midi Through Port-0 14:0", "minilogue xd MIDI 1", TEST_SYNTH_PORT, ""] {
        assert!(!is_program_port(name), "{name}");
    }
}

#[test]
fn a_survey_names_each_port_with_its_identity_outputs_first_then_inputs() {
    let seen = RefCell::new(Vec::new());
    let open = |p: &PortId| { seen.borrow_mut().push(p.clone()); Ok(()) };
    let got = survey(&names(&["Box", "Box"]), &names(&["Box", "Pad"]), &open);
    let ids: Vec<PortId> = got.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(ids, vec![id("Box", 0), id("Box", 1), id("Box", 0), id("Pad", 0)]);
    assert!(got.iter().all(|(_, s)| matches!(s, PortState::Opened)));
    assert_eq!(*seen.borrow(), ids, "each port is opened once, in that order");
}

#[test]
fn a_port_that_fails_to_open_is_named_with_its_cause_and_the_others_open() {
    let open = |p: &PortId| if *p == id("USB MIDI Interface", 1) { Err("held by another application".to_string()) } else { Ok(()) };
    let got = survey(&names(&["USB MIDI Interface", "USB MIDI Interface", "Synth"]), &[], &open);
    assert_eq!(got.len(), 3);
    for (p, s) in &got {
        match (p, s) {
            (p, PortState::Failed { cause }) => { assert_eq!(*p, id("USB MIDI Interface", 1)); assert_eq!(cause, "held by another application"); }
            (p, PortState::Opened) => assert_ne!(*p, id("USB MIDI Interface", 1)),
        }
    }
    assert_eq!(got.iter().filter(|(_, s)| matches!(s, PortState::Failed { .. })).count(), 1);
}

#[test]
fn every_failing_port_is_reported_not_only_the_first() {
    let open = |p: &PortId| if p.name == "Pad" { Err(format!("busy {}", p.rank)) } else { Ok(()) };
    let got = survey(&names(&["Pad", "Pad"]), &names(&["Pad", "Synth"]), &open);
    let failed: Vec<_> = got.iter().filter_map(|(p, s)| match s { PortState::Failed { cause } => Some((p.rank, cause.clone())), _ => None }).collect();
    assert_eq!(failed, vec![(0, "busy 0".to_string()), (1, "busy 1".to_string()), (0, "busy 0".to_string())]);
}

#[test]
fn a_survey_leaves_out_the_ports_of_the_program_and_never_opens_them() {
    let seen = RefCell::new(Vec::new());
    let open = |p: &PortId| { seen.borrow_mut().push(p.name.clone()); Ok(()) };
    let got = survey(
        &names(&["osc-bridge-take:osc-bridge-take 130:0", "Synth", "osc-bridge-connect"]),
        &names(&["osc-bridge-take-in:osc-bridge-take-in 130:1", "osc-bridge-learn-in", "osc-bridge-learn-out", "Synth"]),
        &open,
    );
    let ids: Vec<PortId> = got.into_iter().map(|(p, _)| p).collect();
    assert_eq!(ids, vec![id("Synth", 0), id("Synth", 0)]);
    assert_eq!(*seen.borrow(), vec!["Synth".to_string(), "Synth".to_string()]);
}

#[test]
fn a_survey_of_no_port_is_empty() {
    assert!(survey(&[], &[], &all_open).is_empty());
}
