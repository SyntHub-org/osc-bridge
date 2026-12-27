use super::*;

#[test]
fn settings_default_to_sharing_and_round_trip() {
    let dir = tempfile::Builder::new()
        .prefix("osc-bridge-settings-")
        .tempdir()
        .unwrap();
    let path = dir.path().join("osc-bridge/settings.toml");
    assert_eq!(
        Settings::load(Some(&path)).unwrap(),
        Settings {
            offline: false,
            private: vec![]
        }
    );
    assert_eq!(Settings::load(None).unwrap(), Settings::default());
    let mine = Settings {
        offline: true,
        private: vec!["korg/minilogue".into()],
    };
    mine.save(&path).unwrap();
    assert_eq!(Settings::load(Some(&path)).unwrap(), mine);
    std::fs::write(&path, "private = [\"arturia/minilab3\"]\n").unwrap();
    assert_eq!(
        Settings::load(Some(&path)).unwrap(),
        Settings {
            offline: false,
            private: vec!["arturia/minilab3".into()]
        }
    );
    let text = mine.render();
    assert!(
        text.contains("# true: do not contact the server") && text.contains("\"korg/minilogue\","),
        "{text}"
    );
    assert_eq!(
        toml::from_str::<Settings>(&text).unwrap(),
        mine,
        "the commented file reads back"
    );
    let fresh = dir.path().join("fresh/settings.toml");
    assert_eq!(
        Settings::load_or_create(&fresh).unwrap(),
        Settings::default()
    );
    assert!(std::fs::read_to_string(&fresh)
        .unwrap()
        .contains("Edit this file freely"));
    let p = vec![
        "korg/*".to_string(),
        "minilab3".to_string(),
        "moog/sub37".to_string(),
    ];
    assert!(Settings::covers(&p, "korg/minilogue", "minilogue"));
    assert!(Settings::covers(
        &p,
        "arturia/minilab3.vendor.fw-1",
        "minilab3"
    ));
    assert!(Settings::covers(&p, "moog/sub37", "sub37"));
    assert!(
        !Settings::covers(&p, "korgish/x", "x")
            && !Settings::covers(&p, "moog/sub37_v2", "sub37_v2")
    );
}

#[test]
fn a_private_entry_holds_hyphen_underscore_and_space_as_one_separator() {
    let covered = [
        (
            "novation/bass_station_ii",
            "novation/bass-station-ii",
            "bs2",
        ),
        (
            "novation/bass-station-ii",
            "novation/bass_station_ii",
            "bs2",
        ),
        (
            "novation/bass station ii",
            "novation/bass_station_ii",
            "bs2",
        ),
        (
            "novation/bass_station_ii",
            "novation/bass-station-ii.fw-1",
            "bs2",
        ),
        ("bass-station-ii", "novation/bass_station_ii", "bs2"),
        ("/bass_station", "acme/other", "bass-station"),
        ("some_maker/*", "some-maker/box", "box"),
        ("some-maker/*", "some_maker/box", "box"),
        ("acme/synth", "Acme/Synth", "Acme/Synth"),
        ("acme/synth", "ACME/synth", "ACME/synth"),
        ("Acme/SYNTH", "acme/synth", "synth"),
        ("ACME/*", "acme/synth", "synth"),
        ("Bass_Station_II", "novation/bass-station-ii", "bs2"),
        (
            "novation/bass_station_ii",
            "Novation/Bass_Station_II.FW-1",
            "bs2",
        ),
    ];
    for (entry, id, slug) in covered {
        assert!(
            Settings::covers(&[entry.to_string()], id, slug),
            "{entry} covers {id} ({slug})"
        );
    }
    let public = [
        (
            "novation/bass_station_ii",
            "novation/bass-station",
            "bass-station",
        ),
        ("novation/bass_station_ii", "novation/summit", "summit"),
        ("novation/bass-station-ii", "novation/bassstation-ii", "bs"),
        ("some_maker/*", "somemaker/box", "box"),
        ("acme/synth", "Acme/Box", "Acme/Box"),
    ];
    for (entry, id, slug) in public {
        assert!(
            !Settings::covers(&[entry.to_string()], id, slug),
            "{entry} does not cover {id} ({slug})"
        );
    }
}

#[test]
fn driver_ids_stay_inside_the_cache() {
    assert!(
        is_driver_id("korg/minilogue")
            && is_driver_id("arturia/microfreak.vendor.fw-freakpatch-0.3.0")
    );
    for bad in [
        "../etc/passwd",
        "/abs",
        "korg/../x",
        "korg//x",
        "a\\b",
        "korg",
        "a/b/c",
        "korg/.hidden",
        "korg/x y",
        "",
    ] {
        assert!(!is_driver_id(bad), "{bad}");
    }
    assert_eq!(
        driver_path(Path::new("/c"), "korg/minilogue"),
        Path::new("/c/korg/minilogue.json")
    );
    assert_eq!(
        driver_path(Path::new("/c"), "arturia/x.fw-1.0"),
        Path::new("/c/arturia/x.fw-1.0.json")
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        etag_path(Path::new("/c/korg/minilogue.json")),
        Path::new("/c/korg/minilogue.json.etag")
    );
}

#[test]
fn the_deprecation_link_is_read_from_a_link_header() {
    assert_eq!(
        deprecation_link(r#"<https://x.example/new>; rel="deprecation""#).as_deref(),
        Some("https://x.example/new")
    );
    assert_eq!(deprecation_link(r#"<https://a.example/>; rel="next", <https://x.example/new>; type="text/html"; rel=deprecation"#).as_deref(),
        Some("https://x.example/new"));
    assert_eq!(
        deprecation_link(r#"<https://x.example/new>; rel="alternate deprecation""#).as_deref(),
        Some("https://x.example/new")
    );
    assert_eq!(
        deprecation_link(r#"<https://a.example/>; rel="next""#),
        None
    );
    assert_eq!(deprecation_link("not a link"), None);
}

fn kept_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("osc-bridge-keep-")
        .tempdir()
        .unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// The file the lock of `keep` is taken on.
fn lock_file(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

#[test]
fn a_kept_driver_waits_for_the_lock_then_is_written_with_its_etag() {
    let dir = kept_dir();
    let file = dir.path().join("acme/box.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_file(&file))
        .unwrap();
    lock.lock().unwrap();

    let (done, finished) = std::sync::mpsc::channel();
    let target = file.clone();
    let writer = std::thread::spawn(move || {
        keep(&target, "new text", Some("\"v2\"")).unwrap();
        done.send(()).unwrap();
    });
    assert!(
        finished.recv_timeout(Duration::from_millis(300)).is_err(),
        "keep finished while the lock was held"
    );
    assert!(
        !file.exists() && !etag_path(&file).exists(),
        "keep wrote while the lock was held: {:?}",
        names(file.parent().unwrap())
    );

    lock.unlock().unwrap();
    finished
        .recv_timeout(Duration::from_secs(60))
        .expect("keep ends once the lock is released");
    writer.join().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new text");
    assert_eq!(std::fs::read_to_string(etag_path(&file)).unwrap(), "\"v2\"");
}

#[test]
fn a_kept_file_is_replaced_by_renaming_and_leaves_only_itself_its_etag_and_its_lock() {
    let dir = kept_dir();
    let file = dir.path().join("acme/box.json");
    keep(&file, "old text", Some("\"v1\"")).unwrap();
    let (old_link, old_etag_link) = (
        dir.path().join("acme/old-link"),
        dir.path().join("acme/old-etag-link"),
    );
    std::fs::hard_link(&file, &old_link).unwrap();
    std::fs::hard_link(etag_path(&file), &old_etag_link).unwrap();

    keep(&file, "new text", Some("\"v2\"")).unwrap();

    assert_eq!(
        std::fs::read_to_string(&old_link).unwrap(),
        "old text",
        "the former file stays whole: it was not written in place"
    );
    assert_eq!(
        std::fs::read_to_string(&old_etag_link).unwrap(),
        "\"v1\"",
        "the former ETag file stays whole"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new text");
    assert_eq!(std::fs::read_to_string(etag_path(&file)).unwrap(), "\"v2\"");
    std::fs::remove_file(old_link).unwrap();
    std::fs::remove_file(old_etag_link).unwrap();
    assert_eq!(
        names(file.parent().unwrap()),
        ["box.json", "box.json.etag", "box.json.lock"]
    );
}

#[test]
fn a_file_kept_without_an_etag_drops_the_etag_of_the_former_one() {
    let dir = kept_dir();
    let file = dir.path().join("acme/box.md");
    keep(&file, "old", Some("\"v1\"")).unwrap();
    keep(&file, "new", None).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    assert!(
        !etag_path(&file).exists(),
        "an old ETag never stands for a new file"
    );
    assert_eq!(names(file.parent().unwrap()), ["box.md", "box.md.lock"]);
}

#[test]
fn a_deprecation_date_to_come_does_not_announce_a_withdrawal() {
    let now = 1_800_000_000;
    assert!(!deprecation_announces("@1900000000", now), "a date to come");
    assert!(
        !deprecation_announces("@1800000001", now),
        "one second to come"
    );
    assert!(deprecation_announces("@1700000000", now), "a date past");
    assert!(
        deprecation_announces("@1800000000", now),
        "a date that is now"
    );
    assert!(deprecation_announces("true", now), "not a date");
    assert!(deprecation_announces("", now), "no value");
    assert!(deprecation_announces("@soon", now), "an unreadable date");
}

#[test]
fn a_private_entry_covers_every_name_its_device_goes_by() {
    let list = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let variant = list(&["synthstrom/deluge.vendor.fw-community-1.2.1"]);
    assert!(
        Settings::covers(&variant, "synthstrom/deluge", "synthstrom/deluge"),
        "the bare device"
    );
    assert!(
        Settings::covers(&variant, "synthstrom/deluge.vendor.fw-3", "deluge"),
        "another variant"
    );
    assert!(
        !Settings::covers(&variant, "synthstrom/deluge2", "deluge2")
            && !Settings::covers(&variant, "korg/deluge", "deluge")
    );
    let bare = list(&["synthstrom/deluge"]);
    assert!(Settings::covers(
        &bare,
        "synthstrom/deluge.vendor.fw-1",
        "synthstrom/deluge.vendor.fw-1"
    ));
    assert!(!Settings::covers(
        &bare,
        "synthstrom/deluge2",
        "synthstrom/deluge2"
    ));
    let slug = list(&["deluge"]);
    assert!(
        Settings::covers(&slug, "synthstrom/deluge", "synthstrom/deluge"),
        "a slug covers the id built from maker and model"
    );
    assert!(Settings::covers(
        &slug,
        "synthstrom/deluge.vendor.fw-1",
        "synthstrom/deluge.vendor.fw-1"
    ));
    assert!(!Settings::covers(
        &slug,
        "synthstrom/deluge2",
        "synthstrom/deluge2"
    ));
    let vendor = list(&["synthstrom/*"]);
    assert!(
        Settings::covers(&vendor, "synthstrom/deluge.vendor.fw-1", "deluge")
            && !Settings::covers(&vendor, "korg/deluge", "deluge")
    );
}

#[test]
fn another_account_kept_in_place_of_one_is_told_with_where_the_old_one_is_noted() {
    let dir = kept_dir();
    let path = dir.path().join("osc-bridge/user");
    let (old, new) = (
        "f".repeat(32),
        "0123456789abcdef0123456789abcdef".to_string(),
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &old).unwrap();

    let told = keep_account(&path, &new).expect("the person is told");
    let previous = path.with_file_name("user.previous").display().to_string();
    assert!(
        told.contains("SyntHub") && told.contains("new account") && told.contains(&previous),
        "{told}"
    );
    assert!(
        !told.contains(&old) && !told.contains(&new),
        "no id is shown: {told}"
    );
    assert_eq!(
        keep_account(&path, &new),
        None,
        "the same account says nothing"
    );
    assert_eq!(
        keep_account(&dir.path().join("first/user"), &new),
        None,
        "a first account says nothing"
    );
}

#[test]
fn another_account_that_cannot_be_kept_is_told_without_saying_the_old_one_is_noted() {
    let dir = kept_dir();
    let path = dir.path().join("user");
    let old = "f".repeat(32);
    std::fs::write(&path, &old).unwrap();
    // A folder stands where the old account would be noted.
    std::fs::create_dir(path.with_file_name("user.previous")).unwrap();

    let told = keep_account(&path, &"a".repeat(32)).expect("the person is told");
    assert!(
        told.contains("new account") && told.contains("could not be saved"),
        "{told}"
    );
    assert!(!told.contains("is kept in"), "{told}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
}

#[cfg(unix)]
fn rights(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn open_to_all(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[cfg(unix)]
#[test]
fn the_account_file_is_readable_by_its_owner_alone_from_its_creation() {
    let dir = kept_dir();
    let path = dir.path().join("osc-bridge/user");
    keep_account(&path, &"a".repeat(32));
    assert_eq!(rights(&path), 0o600);
}

#[cfg(unix)]
#[test]
fn an_account_file_open_to_others_is_narrowed_at_its_first_read() {
    let dir = kept_dir();
    let path = dir.path().join("user");
    open_to_all(&path, &"a".repeat(32));
    assert_eq!(read_account(&path), Some("a".repeat(32)));
    assert_eq!(rights(&path), 0o600);
}

#[cfg(unix)]
#[test]
fn the_file_of_the_previous_accounts_is_readable_by_its_owner_alone() {
    let dir = kept_dir();
    let path = dir.path().join("user");
    open_to_all(&path, &"a".repeat(32));
    keep_account(&path, &"b".repeat(32));
    let previous = path.with_file_name("user.previous");
    assert_eq!(rights(&previous), 0o600, "noted when the account changes");
    assert_eq!(rights(&path), 0o600);

    open_to_all(&previous, &format!("{}\n", "a".repeat(32)));
    keep_account(&path, &"c".repeat(32));
    assert_eq!(rights(&previous), 0o600, "one found open is narrowed");
}
