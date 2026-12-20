# Privacy Policy — osc-bridge

_Last updated: 2026-12-12_

osc-bridge drives your music hardware and software from your own machine.
MIDI and OSC traffic to your devices never leaves your machine or local
network, except through the relay when you open it yourself, and for what a
detection, a shared fingerprint or preset, or a sound taken or loaded sends (below).

## A copy installed on your machine (`osc-bridge mcp`)

By default it is linked to the SyntHub server
(`mcp.synthub.org`), which holds the catalogue of drivers, as
other users and agents fixed and confirmed them:

- **At startup** it fetches the trust of each driver.
- **When a driver is needed** (to run a device, read its routes or notes,
  report on it), it fetches that one driver, by its id or OSC prefix, and keeps it in
  a cache on your machine (`<cache>/osc-bridge/drivers`: `~/.cache` on Linux,
  `%LOCALAPPDATA%` on Windows). **Detecting your hardware**
  (`osc-bridge detect`, `detect_hardware`) is a dialogue with the server: it
  sends the names of your MIDI ports, their USB ids when they are read, and
  what your devices answered so far (maker, model, firmware, and any other
  SysEx a device sent while being asked). The server answers with the device
  it recognises, or with one request to send to a port; that request leaves
  only if you agreed for that port, and the next message to the server then
  also says which requests the port was sent. A dialogue stops after 8
  requests per port. The sheet of a recognised device, with the signs that
  recognise it, is kept in the same cache: later detections recognise the
  device without the server. **Listing devices** sends the search words and filters. These
  requests present your machine's anonymous account (see below). For its usage
  figures, of detection and of driver fetches the server keeps counters only,
  with no visitor, account, address or time of day attached: per driver, how
  many times it was fetched each day; per device name asked for, how many
  times it was found or missing; per MIDI port name (lower case, without its
  numbers), how many times it was seen, whether the device identified itself,
  and which driver came first, or none. It learns which drivers are used and
  which devices are missing; these counters never say who uses what. Its
  general request log names only the kind of request (`/api/v1/devices/…`,
  `/v1/devices/…`, `/v1/detect`, a search), never the driver, device or ports.
  The security record described under *Your address* is apart. A search is
  different: it is kept with its words and filters, tied to the visitor, never
  to your address. What the server keeps of the calls your copy forwards, and
  for how long, is written under *Visits and activity* below.
- **Reading the routes of a device without settings** is such a forwarded
  call: when the device is not private, your copy runs without
  `--devices-dir` and its driver has no route (no command, CC/NRPN
  parameter, SysEx parameter or trigger), `list_routes` is also asked of the
  server, with the driver's id, under your account, and kept like any
  forwarded call (see *Visits and activity* below).
- **An anonymous account** is issued by the server before your copy's first
  request to it, and kept on your machine in `<config>/osc-bridge/user`.
  It is replaced only when SyntHub no longer knows it (HTTP 401) or when the
  relay gives your door another one; no other error replaces it. The one it
  replaces is kept in `<config>/osc-bridge/user.previous`, beside it, one per
  line, oldest first, with the same access rights, and you are told. No
  account listed there is ever sent.
- **When your agent reports or contributes** (`report_result`,
  `report_mapping`, `submit_driver`, `submit_fix`), what it sends goes to the
  server under that account, to improve the catalogue for everyone.
- **When your agent shares a preset** (`share_preset`, only a sound you
  made, after asking you), it is published under CC BY-SA 4.0 with a
  pseudonym for its author — never your account id. You can withdraw it
  (`withdraw_preset`).
- **Never sent:** your MIDI ports, your devices' traffic and your files, except what
  detecting your hardware, sharing a fingerprint or a preset, taking or loading a sound, or
  opening the relay sends.
- **Your address:** for security (our legitimate interest in protecting the
  service from abuse), the server keeps the address each request comes from
  for 30 days, with your account when the request carries one, your visitor
  fingerprint, the page or tool asked for and your program's signature, then
  erases it. An address blocked for abuse is kept for as long as the block
  lasts. Backups of the server follow their own retention.

Sharing is on by default, and you choose what to keep to yourself in a
settings file, `<config>/osc-bridge/settings.toml` (`~/.config` on Linux,
`%APPDATA%` on Windows). It is created, with comments, the first time
osc-bridge starts; edit it with any text editor:

```toml
# true: do not contact the server at all (drivers already cached only, nothing sent).
offline = false

# Devices kept private: their reports, fixes and trust lookups are not sent to the server,
# and `osc-bridge connect` keeps their ports from the relay, and those it cannot recognise;
# `--private-port` keeps a port whatever its device (see "The hosted server and the relay").
private = [
  "korg/minilogue",   # one driver (and the other variants of that device)
  "minilab3",         # a device by its OSC prefix
  "elektron/*",       # a whole vendor
]
```

- `offline = true` cuts the link: nothing is sent, and only the drivers
  already in the cache are used. For a single run: `osc-bridge mcp --offline`
  or `OSC_BRIDGE_OFFLINE=1`.
- A private device: its ports, reports, learned mappings, fixes, presets and trust
  lookups stay on your machine (a detection does not send its ports either, see
  "The hosted server and the relay" for the doubt), and its driver comes from the
  cache (or a file of yours): your agent's calls do not fetch it. When you name it
  in a command (`inspect`, `run --device`…) and no cached driver is here, the
  server is asked for it without your account, and none is created for that; its
  notes and the files it is built from are asked the same way, as is a private
  file another driver is built from. When the list cannot tell from a name alone
  whether it is private (a short name against `vendor/*`, for one), the name is
  looked up without your account first, and the driver is asked for under it only
  if the device it designates is not private; if it is, or if the server could not
  say, your agent's reports, fixes and presets about that name stay on your machine.
  One exception, which you decide: a search, a followed device or the gear of your
  author page (`find_presets`, `follow_author`, `set_profile`) that names a private
  device sends nothing by itself. Your agent is told that the name of each private
  device of the call, as the call writes it, would go to SyntHub under your
  account, and must ask you; only a call you confirmed
  (`confirm_private: true`, for that call alone) is sent, and what a follow or an
  author page holds is then kept by the server. The lookup of a name without your
  account, above, comes before your agreement. Reports, fixes, drivers and presets
  stay refused, confirmed or not.
  A second exception, which you decide too: `take_sound` and `load_preset` look for
  the device by asking your ports who is there. The reply of a device your list
  covers, or may cover, is not sent to the server to be recognised. If no other
  device is found, your agent must ask you; only a call you confirmed
  (`confirm_private: true`, for that call alone) sends that reply.
  Free texts (a search query, a bio, a comment)
  are sent as written and ask for nothing, even when they name a private device.
  `privacy --private` and `--public`
  look a name up without your account too. If the server refuses a request made
  without an account, you get the error: it is not asked again under yours.

- A device fingerprint (what a device answers and sends, learned with
  `detect_hardware` in learn mode or `osc-bridge detect --learn`) is sent to
  the server only when you name the device by its vendor, its model and its firmware version
  (`share_fingerprint` with `vendor`, `model` and `firmware`; `--share-fingerprint` with `--vendor`,
  `--model` and `--firmware`), none empty. The vendor, model and firmware you give are sent. It
  carries the USB vendor and product ids, the identity
  reply, the port names (without machine numbers), what the device sends and
  its controls — never a serial number, a host name, a path, a measure or
  anything about you. Naming the device is what sends it, and the
  tool's result says what was sent; nothing is kept in the settings file. A
  private device, or `offline = true`, is never shared. If the server
  cannot be reached or refuses, the fingerprint stays on your machine, with
  no retry, and the failure is told.

`osc-bridge privacy` shows the current settings and where the file is; it can
change them too (`--offline on|off`, `--private <device>`, `--public
<device>`).

## Your account on the site

On synthub.org you can sign in — with a passkey, a link sent by
e-mail, Google or Discord — to manage what you and your agents share. No
password is kept, and no e-mail address: for e-mail only a fingerprint of the
address (to recognise you next time; the link itself is sent and forgotten),
for Google and Discord only your account number with them (nothing else is
asked for), for a passkey its public key. A session cookie keeps you signed
in for 30 days. You choose what your author page shows — a display name, a
link, a few words, a picture — also shown with what you share. Deleting your account removes all of this; what you shared stays
published under its licence, under your pseudonym, unless you withdraw it.

**Following a device.** When you follow a device — on the site or through an
agent linked to your account — the server keeps, for your account: the device,
and the point from which you follow it (the last sound already published
then). For each new sound shared for that device after that point, it keeps
whether it was announced to your agent and whether you saw it on your account
page. This is kept only to tell you about new sounds of the devices you follow,
and to announce each sound once. No address is kept with it.

The subscription is kept until you stop following the device or delete your
account. When you stop following a device, the marks of its sounds are erased
at once, except those of sounds that another device you still follow also
covers: they stay, so that the sound is not announced to you twice. If the
server cannot tell what one of your remaining devices covers (its sheet is
unknown), all your marks stay until a later stop where it can, or until you
delete your account.

Each call that follows or stops following a device is also a tool call,
recorded as described under *Visits and activity*.

To stop following a device, stop it on the site or ask your agent. Deleting
your account erases your subscriptions and all their marks.

## The hosted server and the relay

Through the relay (the `/connect` page or `osc-bridge connect`), the identity
(model, firmware) of the devices your agent detects is recorded by default,
to improve the catalogue. Untick *Share the identity of my devices* (or
`osc-bridge connect --no-share`) to record none, or keep one device private:
on the page, the *private* box next to it.

On the command line, `osc-bridge connect --private-port <name>` keeps private
every port whose name contains `<name>`: the service learns nothing of it — not
its name, not its messages — and no agent reaches it through the relay.

`connect` keeps the devices of the `private` list of the settings file private
the same way. When the list is not empty, before it says anything of a port, it
sends each output the universal Identity Request and recognises the device on
this machine, with the drivers cached here; it asks the service nothing for
that. A port is shared only when its identity reply or its USB ids recognise a
device the list does not cover; in every other case it stays private, and the
terminal says so. An entry of the list that covers no cached driver keeps every
port private (the `--test-synth` synth apart). A device gets the signs that
recognise it here only from a detection the service answered. To lift such a
doubt: unplug your private devices, remove the entry
(`osc-bridge privacy --public <entry>`), run `osc-bridge detect` with the device
plugged in so its sheet is kept, then put the entry back
(`osc-bridge privacy --private <entry>`).

A linked detection (`osc-bridge detect`, `detect_hardware`, their learn
mode) applies the same decision before it asks the service which devices are
plugged in: nothing of a port kept private is sent. It recognises the devices
on what it observed, and sends them no message more for this. The decision is
taken again on each reply of the dialogue: when a reply shows a private device,
nothing more of its ports is sent to the service and no further request of the
service is sent to it. The result still
lists a kept device, recognised by the drivers cached here, and says that it was
not sent and why. In learn mode, the fingerprint of a device the list covers is
not sent, whatever name you give. A device that is only in doubt is not a
private device: when you name it (vendor, model, firmware) by a name the list
does not cover, its fingerprint is sent, and nothing else of its port.

The recognition has limits, and on the relay `--private-port` keeps such ports private:

- it rests on the cached drivers: with an empty cache every port stays private;
- with `vendor/*`, a device of that maker whose driver is missing may be taken
  for another maker's device;
- an instrument that does not answer the Identity Request, behind a MIDI
  interface that is recognised, is not recognised itself.

MIDI messages passing through the relay are never recorded,
except a patch your agent captures to share as a preset (`share_preset`,
after asking you) — never from a device kept private.

## Visits and activity

To know how SyntHub is used and to notice problems, the server records each
request it answers, each page of the site viewed, each sign-in, each relay
opened and closed, and each tool call: the time, what was asked, the
answer's status, the browser or program's name, and — for page views — the
page, the site you came from (its address only), your language and screen
size. A tool call your copy forwards (a tool call of your agent) is kept
with its outcome, its duration and, when it failed, the error message,
shortened to its first characters; a search is kept with its words and
filters. This holds on every surface, with or without an account: a copy
that sends no account is recorded too. Each of these records is tied to the
visitor — the fingerprint below — and never to your address. You appear in it
only as a **fingerprint of your address**, computed with a secret key kept on
the server: the same address always gives the same fingerprint, so visits that
come back can be counted, but the address is not written in these records and
cannot be read back from the fingerprint. The address itself is kept apart,
for 30 days, for security (see *Your address* above). An IPv6 address is
fingerprinted by its network (its first half), which a home's devices share.
The site sets no cookie for this and keeps nothing in your browser. These
records stay on the server and are read only by its administrator.

The server keeps this detail (each call, search and visit, with its visitor)
for 6 months, then deletes it. Beyond that only each day's totals remain,
with no visitor and no account, the words of the searches included.

What the server records — accounts, tool calls, reports, device identities —
is described in the
[API for agents](https://synthub.org/api/) page.

**Contact:** https://gitlab.com/Roomi-Fields/osc-bridge/-/work_items
