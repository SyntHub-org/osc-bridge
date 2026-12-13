//! Behaviour of `scripts/build-macos.sh <folder>`: played on a Mac before the release, it builds the
//! two macOS programs for macOS 11 or later, checks and starts them, and leaves in the folder the
//! programs, the `commit` and `version` they come from, and their `SHA256SUMS`; after any failure,
//! `scripts/release.sh` refuses the folder. No Mac is needed: `uname`, `cargo`, `lipo`, `arch`
//! are fakes at the head of the PATH, the built "programs" are shell scripts, and `timeout` and
//! `sha256sum`, which macOS 11 has not, fail there as missing commands.
#![cfg(unix)]

use std::process::{Command, Output};

use crate::release_script::{executable, listing, sha256, stderr, Rig, VERSION};

/// The architectures of the two programs, as `lipo` and `uname -m` name them.
const ARCHES: [&str; 2] = ["arm64", "x86_64"];
const TRIPLES: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];

/// A built program: it logs each start (arguments, standard input), cannot start on a machine that
/// cannot execute its architecture, and fails as FAKE_RUN_FAIL=<arch>:<version|mcp|silent> says.
const PROGRAM: &str = r#"#!/usr/bin/env bash
built=__ARCH__
input=""
case "$*" in *mcp*) input=$(cat);; esac
mkdir -p "$FAKE_LOG/run"
n=$(ls "$FAKE_LOG/run" | wc -l)
{ echo "arch: $built"; echo "args: $*"; echo "stdin: $input"; } > "$FAKE_LOG/run/$n"
if [ "$built" != "$FAKE_UNAME_M" ] && [ -z "$FAKE_ROSETTA" ]; then
  echo "Bad CPU type in executable" >&2; exit 126
fi
case "$*" in
  *--version*)
    [ "$FAKE_RUN_FAIL" = "$built:version" ] && exit 1
    echo "osc-bridge 1.2.3" ;;
  *mcp*)
    [ "$FAKE_RUN_FAIL" = "$built:mcp" ] && exit 1
    [ "$FAKE_RUN_FAIL" = "$built:silent" ] && exit 0
    case "$input" in *initialize*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"osc-bridge","version":"1.2.3"}}}' ;;
    esac ;;
esac
exit 0
"#;

const FAKES: [(&str, &str); 7] = [
    (
        "uname",
        r#"#!/usr/bin/env bash
case "$1" in
  -m|-p) echo "$FAKE_UNAME_M" ;;
  *) echo "$FAKE_UNAME_S" ;;
esac
"#,
    ),
    (
        "cargo",
        r#"#!/usr/bin/env bash
echo "$* deployment=$MACOSX_DEPLOYMENT_TARGET" >> "$FAKE_LOG/maccargo"
targets=(); prev=""
for a in "$@"; do
  [ "$prev" = "--target" ] && targets+=("$a")
  case "$a" in --target=*) targets+=("${a#--target=}");; esac
  prev=$a
done
for t in "${targets[@]}"; do
  [ "$t" = "$FAKE_CARGO_FAIL" ] && { echo "fake cargo: build failed" >&2; exit 101; }
  case "$t" in aarch64-*) arch=arm64;; *) arch=x86_64;; esac
  out="${CARGO_TARGET_DIR:-$PWD/target}/$t/release"
  mkdir -p "$out"
  sed "s/__ARCH__/$arch/" "$FAKE_PROGRAM" > "$out/osc-bridge"
  chmod 755 "$out/osc-bridge"
done
exit 0
"#,
    ),
    (
        "lipo",
        r#"#!/usr/bin/env bash
[ "$1" = "-archs" ] || { echo "fake lipo: only -archs" >&2; exit 1; }
arch=$(sed -n 's/^built=//p' "$2")
[ -n "$arch" ] || { echo "fake lipo: can't figure out the architecture of $2" >&2; exit 1; }
if [ "$arch" = "$FAKE_LIPO_WRONG" ]; then
  case "$arch" in arm64) arch=x86_64;; *) arch=arm64;; esac
fi
echo "$arch"
"#,
    ),
    (
        "arch",
        r#"#!/usr/bin/env bash
[ $# -eq 0 ] && { echo "$FAKE_UNAME_M"; exit 0; }
a=${1#-}; shift
[ "$a" = "arch" ] && { a=$1; shift; }
if [ "$a" != "$FAKE_UNAME_M" ] && [ -z "$FAKE_ROSETTA" ]; then
  echo "arch: posix_spawnp: Bad CPU type in executable" >&2; exit 1
fi
[ "$1" = "/usr/bin/true" ] && exit 0
exec "$@"
"#,
    ),
    ("rustup", "#!/usr/bin/env bash\nexit 0\n"),
    ("timeout", "#!/usr/bin/env bash\necho 'timeout: command not found' >&2\nexit 127\n"),
    ("sha256sum", "#!/usr/bin/env bash\necho 'sha256sum: command not found' >&2\nexit 127\n"),
];

/// A release rig with, beside it, the fake tools of a Mac.
fn mac() -> Rig {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.path("macbin")).unwrap();
    for (name, text) in FAKES {
        executable(&rig.path("macbin").join(name), text);
    }
    std::fs::write(rig.path("program.sh"), PROGRAM).unwrap();
    rig
}

/// `build-macos.sh <out>` on an Apple Silicon or Intel Mac, with or without Rosetta.
fn build(rig: &Rig, machine: &str, rosetta: bool) -> Command {
    let mut c = rig.command(&rig.path("repo/scripts/build-macos.sh"));
    let path = format!(
        "{}:{}:{}",
        rig.path("macbin").display(),
        rig.path("fakebin").display(),
        std::env::var("PATH").unwrap()
    );
    c.arg(rig.path("out"))
        .env("PATH", path)
        .env("FAKE_UNAME_S", "Darwin")
        .env("FAKE_UNAME_M", machine)
        .env("FAKE_PROGRAM", rig.path("program.sh"))
        .env_remove("FAKE_ROSETTA")
        .env_remove("FAKE_RUN_FAIL")
        .env_remove("FAKE_LIPO_WRONG")
        .env_remove("MACOSX_DEPLOYMENT_TARGET")
        .env_remove("OSC_BRIDGE_MACOS_BINARIES");
    if rosetta {
        c.env("FAKE_ROSETTA", "1");
    }
    c
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(out))
}

fn succeeded(mut c: Command) -> Output {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{}", said(&out));
    out
}

/// The release of the same commit, reading the folder the build was given.
fn release_of_the_folder(rig: &Rig) -> Command {
    let mut c = rig.release(VERSION);
    c.env("OSC_BRIDGE_MACOS_BINARIES", rig.path("out"))
        .env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git"));
    c
}

fn assert_folder_refused(rig: &Rig, case: &str) {
    let out = release_of_the_folder(rig).output().unwrap();
    rig.assert_nothing_happened(&out, case);
}

fn builds(rig: &Rig) -> String {
    std::fs::read_to_string(rig.path("log/maccargo")).unwrap_or_default()
}

/// What each start of a built program logged.
fn starts(rig: &Rig) -> Vec<String> {
    listing(&rig.path("log/run")).iter().map(|f| std::fs::read_to_string(rig.path("log/run").join(f)).unwrap()).collect()
}

fn assert_started_and_checked(rig: &Rig, arch: &str) {
    let of_arch: Vec<String> = starts(rig).into_iter().filter(|s| s.starts_with(&format!("arch: {arch}\n"))).collect();
    assert!(of_arch.iter().any(|s| s.contains("--version")), "{arch}: no version request: {of_arch:?}");
    assert!(
        of_arch.iter().any(|s| s.contains("mcp") && s.contains("--offline") && s.contains("initialize")),
        "{arch}: no offline MCP session: {of_arch:?}"
    );
}

#[test]
fn the_build_leaves_the_two_programs_their_commit_version_and_sums() {
    let rig = mac();
    succeeded(build(&rig, "arm64", false));
    let out = rig.path("out");
    assert_eq!(
        listing(&out),
        ["SHA256SUMS", "commit", "osc-bridge-macos-arm64", "osc-bridge-macos-x86_64", "version"]
    );
    let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap();
    assert_eq!(read("commit"), format!("{}\n", rig.git(&["rev-parse", "HEAD"])));
    assert_eq!(read("version"), format!("{VERSION}\n"));
    let mut lines: Vec<String> = read("SHA256SUMS").lines().map(str::to_string).collect();
    lines.sort_by_key(|l| l.get(64..).map(str::to_string));
    let want: Vec<String> = ARCHES
        .iter()
        .map(|a| format!("osc-bridge-macos-{a}"))
        .map(|n| format!("{}  {n}", sha256(&out.join(&n))))
        .collect();
    assert_eq!(lines, want);
    for arch in ARCHES {
        assert!(read(&format!("osc-bridge-macos-{arch}")).contains(&format!("\nbuilt={arch}\n")), "{arch}");
    }
}

#[test]
fn both_targets_are_built_in_release_mode_for_macos_11_or_later() {
    let rig = mac();
    succeeded(build(&rig, "arm64", false));
    let calls = builds(&rig);
    for triple in TRIPLES {
        let call = calls.lines().find(|c| c.contains(triple)).unwrap_or_else(|| panic!("{triple} not built: {calls}"));
        assert!(call.contains("build") && call.contains("--release"), "{call}");
        let target = call.split("deployment=").nth(1).unwrap();
        assert!(target == "11" || target.starts_with("11."), "{call}");
    }
}

#[test]
fn the_folder_of_a_build_is_accepted_by_the_release_which_deposits_its_programs_unchanged() {
    let rig = mac();
    succeeded(build(&rig, "arm64", true));
    succeeded(release_of_the_folder(&rig));
    for arch in ARCHES {
        let name = format!("osc-bridge-macos-{arch}");
        assert_eq!(
            std::fs::read(rig.path("target/v1.2.3").join(&name)).unwrap(),
            std::fs::read(rig.path("out").join(&name)).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn the_build_refuses_to_run_outside_macos() {
    let rig = mac();
    let out = build(&rig, "x86_64", false).env("FAKE_UNAME_S", "Linux").output().unwrap();
    assert!(!out.status.success(), "{}", said(&out));
    assert!(builds(&rig).is_empty(), "{}", builds(&rig));
    assert_folder_refused(&rig, "built on Linux");
}

#[test]
fn the_build_refuses_a_modified_tree() {
    for case in ["modified", "staged", "untracked"] {
        let rig = mac();
        let file = rig.path("repo/scripts/sync_version.py");
        if case == "untracked" {
            std::fs::write(rig.path("repo/notes.txt"), "draft\n").unwrap();
        } else {
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, format!("{text}# edited\n")).unwrap();
            if case == "staged" {
                rig.git(&["add", "-A"]);
            }
        }
        let out = build(&rig, "arm64", false).output().unwrap();
        assert!(!out.status.success(), "{case}: {}", said(&out));
        assert!(builds(&rig).is_empty(), "{case}: {}", builds(&rig));
    }
}

#[test]
fn a_failed_build_of_either_target_leaves_no_folder_the_release_accepts() {
    for triple in TRIPLES {
        let rig = mac();
        let out = build(&rig, "arm64", false).env("FAKE_CARGO_FAIL", triple).output().unwrap();
        assert!(!out.status.success(), "{triple}: {}", said(&out));
        assert_folder_refused(&rig, triple);
    }
}

#[test]
fn a_failure_after_a_successful_build_makes_the_release_refuse_the_same_folder() {
    // (machine, Rosetta, the fake failure)
    let cases = [
        ("arm64", false, "FAKE_CARGO_FAIL", TRIPLES[0]),
        ("arm64", false, "FAKE_CARGO_FAIL", TRIPLES[1]),
        ("arm64", false, "FAKE_LIPO_WRONG", "arm64"),
        ("arm64", false, "FAKE_LIPO_WRONG", "x86_64"),
        ("arm64", false, "FAKE_RUN_FAIL", "arm64:version"),
        ("arm64", false, "FAKE_RUN_FAIL", "arm64:mcp"),
        ("arm64", false, "FAKE_RUN_FAIL", "arm64:silent"),
        ("arm64", true, "FAKE_RUN_FAIL", "x86_64:mcp"),
        ("x86_64", false, "FAKE_RUN_FAIL", "x86_64:version"),
    ];
    for (machine, rosetta, variable, value) in cases {
        let case = format!("{variable}={value} on {machine}");
        let rig = mac();
        succeeded(build(&rig, machine, rosetta));
        let out = build(&rig, machine, rosetta).env(variable, value).output().unwrap();
        assert!(!out.status.success(), "{case}: {}", said(&out));
        assert_folder_refused(&rig, &case);
    }
}

#[test]
fn a_program_whose_architecture_is_not_that_of_its_name_stops_the_build() {
    for machine in ARCHES {
        for wrong in ARCHES {
            let rig = mac();
            let out = build(&rig, machine, false).env("FAKE_LIPO_WRONG", wrong).output().unwrap();
            assert!(!out.status.success(), "{wrong} wrong on {machine}: {}", said(&out));
        }
    }
}

#[test]
fn every_program_the_machine_can_execute_is_started_for_its_version_and_an_mcp_session() {
    for machine in ARCHES {
        let rig = mac();
        succeeded(build(&rig, machine, true));
        for arch in ARCHES {
            assert_started_and_checked(&rig, arch);
        }
    }
}

#[test]
fn a_program_the_machine_cannot_execute_is_not_started_and_the_build_says_so() {
    for (machine, other) in [("arm64", "x86_64"), ("x86_64", "arm64")] {
        let rig = mac();
        let text = said(&succeeded(build(&rig, machine, false)));
        assert_started_and_checked(&rig, machine);
        let of_other = starts(&rig).into_iter().filter(|s| s.starts_with(&format!("arch: {other}\n"))).count();
        assert_eq!(of_other, 0, "{other} was started on {machine}");
        assert!(
            text.lines().any(|l| {
                l.contains(other) && l.contains("not") && ["launch", "run", "start"].iter().any(|v| l.contains(v))
            }),
            "nothing says the {other} program was not launched: {text}"
        );
    }
}

#[test]
fn the_build_needs_neither_timeout_nor_sha256sum() {
    let rig = mac();
    succeeded(build(&rig, "x86_64", false));
    assert_eq!(listing(&rig.path("out")).len(), 5);
}
