//! What the index of a catalogue folder says of the folders it could not read, and the run
//! command proposed for a driver, on each system.

use osc_bridge::mcp::{run_command, DeviceIndex};
use std::path::Path;

fn neutral(_: &str) -> u8 { 0 }

#[cfg(unix)]
#[test]
fn an_unreadable_folder_is_named_with_its_cause_and_the_other_cards_are_indexed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut closed = Vec::new();
    for n in 0..4 {
        let card = dir.path().join(format!("open{n}/box.json"));
        std::fs::create_dir(card.parent().unwrap()).unwrap();
        std::fs::write(&card, format!(r#"{{"$schema":"https://w3id.org/osd/0.7/device.schema.json","device":{{"name":"Box {n}","osc_prefix":"/box{n}"}}}}"#)).unwrap();
        let folder = dir.path().join(format!("closed{n}"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        closed.push(folder);
    }
    let index = DeviceIndex::build(dir.path(), neutral);
    for folder in &closed {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut ids: Vec<&str> = index.entries.iter().map(|e| e.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["open0/box", "open1/box", "open2/box", "open3/box"]);
    let mut unread: Vec<&Path> = index.unread().iter().map(|(folder, _)| folder.as_path()).collect();
    unread.sort();
    assert_eq!(unread, closed);
    for (folder, cause) in index.unread() {
        assert!(cause.contains("Permission denied"), "{folder:?}: {cause}");
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_catalogue_folder_is_named_itself() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("cards");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
    let index = DeviceIndex::build(&root, neutral);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(index.entries.is_empty());
    assert_eq!(index.unread().iter().map(|(f, _)| f.clone()).collect::<Vec<_>>(), [root]);
}

#[test]
fn a_catalogue_folder_that_is_absent_gives_an_empty_index_and_nothing_unread() {
    let dir = tempfile::tempdir().unwrap();
    for root in [dir.path().join("absent"), dir.path().join("absent/deeper"), "".into()] {
        let index = DeviceIndex::build(&root, neutral);
        assert!(index.entries.is_empty(), "{root:?}");
        assert!(index.unread().is_empty(), "{root:?}: {:?}", index.unread());
    }
}

#[cfg(unix)]
#[test]
fn a_loop_of_folder_links_is_not_told_as_an_unread_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.path(), dir.path().join("back")).unwrap();
    let index = DeviceIndex::build(dir.path(), neutral);
    assert!(index.unread().is_empty(), "{:?}", index.unread());
}

#[test]
fn the_run_command_for_windows_keeps_a_path_with_a_space_as_one_argument_of_cmd_and_powershell() {
    // Double quotes are the one quoting both cmd and PowerShell read; a backslash stays itself.
    for path in [r"C:\Users\Jo Doe\cards\box.json", r"C:\Program Files (x86)\cards\box.json"] {
        assert_eq!(run_command(path, 0, Some(1), true),
            format!("osc-bridge run --device \"{path}\" --out-port 0 --in-port 1"));
    }
}

#[test]
fn the_run_command_of_a_driver_named_by_its_id_is_written_bare_on_every_system() {
    for windows in [false, true] {
        assert_eq!(run_command("acme/box", 0, Some(0), windows), "osc-bridge run --device acme/box --out-port 0 --in-port 0");
        assert_eq!(run_command("acme/box", 2, None, windows), "osc-bridge run --device acme/box --out-port 2");
    }
}
