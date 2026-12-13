# osc-bridge as published — interface

The repository publishes a program, an installer, a directory entry and crates. What crosses each crate is described in its own `INTERFACE.md` under `crates/<name>/docs/`; the command line, the MCP tools and the OSC addresses are in `crates/osc-bridge/docs/INTERFACE.md`.

## Overview

| Published thing | Where | Who takes it |
|---|---|---|
| the `osc-bridge` program, one file per platform | `https://synthub.org/downloads/osc-bridge/v<version>/` with its `SHA256SUMS` (`<sha256>  <file>` per line): `osc-bridge-linux-x86_64`, `osc-bridge-windows-x86_64.exe`, `osc-bridge-macos-arm64`, `osc-bridge-macos-x86_64` (macOS 11 or later; not signed by Apple) | people, the npm installer |
| the installer | npm, `@roomi-fields/osc-bridge` (`npx @roomi-fields/osc-bridge`) | people, agents' MCP clients |
| the directory entry | the MCP registry (`server.json`, under `org.synthub/osc-bridge`), the Claude plugin (`.claude-plugin/plugin.json`), the bundle (`mcpb/manifest.json`) | MCP clients and directories |
| the crates `synth-core`, `synth-io`, `synthhub-protocol`, `osc-bridge` | the git tag `v<version>` of this repository | the SyntHub service and site |
| the changelog | `CHANGELOG.md`, one entry per version, breaking changes under their own heading | everyone above |

The version is written once, in `[workspace.package]` of the root `Cargo.toml`; `python3 scripts/sync_version.py` copies it to the mirrors, and `--check` refuses a difference.

## A release

| Step | Done by | Result |
|---|---|---|
| the owner asks for a version | the owner | the version and its changelog entry on main |
| build for macOS | `scripts/build-macos.sh <folder>`, on a Mac | the two macOS programs, their `commit`, `version` and `SHA256SUMS` in the folder |
| build and deposit | `scripts/release.sh`, on the owner's machines | the four programs and their `SHA256SUMS` on synthub.org |
| tag | `scripts/release.sh`, after the deposit | the tag `v<version>` on the built commit, in the repository `OSC_BRIDGE_RELEASE_REMOTE` names |
| publish | the GitLab flow `.gitlab-ci.yml`, on that tag | the npm package of the same version, with provenance, then the registry entry `org.synthub/osc-bridge` at that version |

`scripts/build-macos.sh <folder>` runs on macOS only, on a clean tree, and builds both targets for macOS 11 or later. It checks each program with `lipo -archs` and starts those the machine can execute (version request and offline MCP session); it says which program it did not launch. After any failure, `release.sh` refuses the folder. The release machine reads the folder through `OSC_BRIDGE_MACOS_BINARIES`.

`scripts/release.sh <version>` stops before any build when `<version>` is not that of `npm/package.json`, when a version mirror differs, when the tree has uncommitted or untracked files, or when the folder of the macOS programs is not given, lacks a file, comes from another commit or version, or holds a program that does not have its listed sum. Without `OSC_BRIDGE_RELEASE_REMOTE`, it pushes nothing and prints the command that pushes the tag.

The repository is hosted on GitLab.com (`Roomi-Fields/osc-bridge`), which npm trusts as the package's publisher: the job proves its identity with a short-lived token, and no npm token is stored. The job runs `scripts/publish-npm.sh v<version>`, which publishes `npm/` once the `SHA256SUMS` of that version lists the four programs, waiting a bounded time for a deposit not visible yet. It does nothing when npm already holds the version.

The job `publish-registry` runs after the npm publication, as `scripts/publish-registry.sh v<version>`: it publishes `server.json` once npm serves that version, waiting a bounded time for it, with the registry's `mcp-publisher` tool, of which the version and the SHA-256 are pinned. It publishes nothing when the tag is not the version of `server.json`, and does nothing when the registry already holds the version. The former entry `io.github.roomi-fields/osc-bridge` stays frozen: withdrawing it needs a GitHub sign-in.

### Replaying a failed publication

A failed publication is replayed without depositing again: run the job or a pipeline of the tag again on GitLab. When the push of the tag failed, push it by hand with the command `scripts/release.sh` printed.

### Settings outside the repository

The owner makes them:

1. On npmjs.com, package `@roomi-fields/osc-bridge`: add the trusted publisher GitLab CI/CD with Namespace `Roomi-Fields`, Project `osc-bridge`, file `.gitlab-ci.yml`, no environment, and tick the action `npm publish`. The first publication must succeed within 2 days or the configuration expires, so create it just before the release.
2. On GitLab.com, existing project: check that the shared runners are enabled, and protect the tags `v*`.
3. On the release machine: set `OSC_BRIDGE_RELEASE_REMOTE` to this project, with write access.
4. After the first publication, on npmjs.com: disallow publishing with a token.

The registry accepts the name `org.synthub/osc-bridge` from whoever proves the domain `synthub.org`. Before the first version published under that name, the owner also does:

1. Outside the repository, make the key: `openssl genpkey -algorithm Ed25519 -out key.pem`.
2. At the apex of `synthub.org`, add a TXT record beside the existing ones: `v=MCPv1; k=ed25519; p=<public key>`, the public key being the output of `openssl pkey -in key.pem -pubout -outform DER | tail -c 32 | base64`.
3. In GitLab, add the CI variable `MCP_PRIVATE_KEY`, masked and protected (the tags `v*`), with the value of `openssl pkey -in key.pem -noout -text | sed -n '/priv:/,/pub:/p' | sed '1d;$d' | tr -d ' :\n'`.

This key publishes any name `org.synthub/*`, not this one alone. To withdraw it, remove the TXT record and the CI variable.

## The faults

- `no prebuilt binary for platform` — the installer runs on a platform no release covers; it names the four platforms covered, linux-x64, win32-x64, darwin-x64 and darwin-arm64 (macOS 11 or later), and points to building from source.
- a version mirror that differs — `sync_version.py --check` fails and names the file.
- an old form of a published surface — an explicit error naming the current form and asking to install the current version (frame, R15).

## The guard

- The CI of each branch builds the program and runs the tests of every crate before main moves.
- `sync_version.py --check` holds the mirrors equal.
- `scripts/publish-npm.sh` publishes nothing when the tag is not the version of `npm/package.json`, or when the deposit is missing a program.
- `scripts/publish-registry.sh` publishes nothing when the tag is not the version of `server.json`, when the key is missing, when npm does not serve the version, or when the downloaded tool does not have its pinned SHA-256.
- `cargo-deny` holds the dependencies' licences and advisories (`deny.toml`).
- The snapshot of the MCP tools list (application interface) shows any change of a published surface before a release.

## Consumers

- People and agents on their machine (the program, the installer).
- MCP directories (the registry entry).
- The SyntHub service and site (the crates, by tag).

## Risks

- The installer's file names and the release's are written in two places (`npm/scripts/postinstall.js`, `scripts/release.sh`); a platform added in one and not the other fails only at install.
- MIDI has not been tried on macOS, and the Apple Silicon program has not been launched.
- No program is built for Linux ARM or Windows ARM; a person there builds from source.
