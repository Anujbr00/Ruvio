# Parser probe fixtures (frozen)

Golden-output capture for the Kotlin manifest/stream/meta/catalog
parsers, used to verify the Rust ports (`ruvio-addons`)
field-for-field:

- `inputs/<case>.json` — synthetic parser inputs.
- `expected/<case>.json` — canonical outputs captured by running
  the verbatim Kotlin parsers over those inputs.

Consumed by `crates/ruvio-addons/tests/probe.rs`, which parses the
same inputs with the Rust parsers and diffs the canonical JSON
against `expected/`.

The Kotlin capture harness (`probe/harness/`, the `probe-capture`
CI workflow, and the `SOURCES.sha256` drift check) was removed in
the cleanup after phase 6: inputs and expected outputs are frozen
test data now. Never edit `expected/` by hand to make a Rust
failure pass — fix the Rust side, or re-derive the expectation
manually from the Kotlin source and note it here.
