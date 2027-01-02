# Parity fixtures (frozen)

`fixtures/<module>/<case>.json` — golden input/output pairs captured
from the verbatim Kotlin implementations during the Rust port
(phases 2–3). Each file is canonical sorted-key JSON:
`{"input": ..., "expected": ...}`.

Consumed by the Rust parity tests, which diff the Rust ports
against `expected` field-for-field:

- `crates/ruvio-addons/tests/parity.rs`
- `crates/ruvio-library/tests/parity.rs`
- `crates/ruvio-metadata/tests/parity.rs`
- `crates/ruvio-subtitles/tests/parity.rs`

The Kotlin capture harness (`parity/harness/`, the
`parity-capture` CI workflow, fixture generator script, and
`SOURCES.sha256` drift check) was removed in the cleanup after
phase 6: the fixtures are frozen test data now. If a Kotlin
source changes materially, its fixture must be re-derived
manually (run the Kotlin function, record input/output here) —
there is no automated regeneration anymore.
