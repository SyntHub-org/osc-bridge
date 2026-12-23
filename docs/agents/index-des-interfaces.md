# Index des interfaces

Généré depuis les `INTERFACE.md` des crates ; ne pas éditer.
Une ligne par composant ; l'interface donne le détail.

## osc-bridge (application) — interface

**Langage** : cargo (`crates/osc-bridge/docs/INTERFACE.md`)

## synth-core — interface

`synth-core` offers a device compiled from a resolved descriptor, and a session that takes inputs and returns outputs. (`crates/synth-core/docs/INTERFACE.md`)

## synth-mboot — interface

`synth-mboot` offers a question to the device and one installation, both fed by their host: every call returns its outputs or a typed fault, and none performs I/O. (`crates/synth-mboot/docs/INTERFACE.md`)

## (racine) — osc-bridge as published — interface

The repository publishes a program, an installer, a directory entry and crates. (`docs/INTERFACE.md`)
