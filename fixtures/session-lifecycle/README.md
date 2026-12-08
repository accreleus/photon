# Session lifecycle fixtures

Session records (`GET /v1/sessions/{id}`) for core's lifecycle tests
(`core/src/player/lifecycle_tests.rs`), hand-written from `protocol/control-api.md`
§Session lifecycle fields (amendment 108 and its erratum).

| File | What it is |
|---|---|
| `new-server-booting.json` | A server implementing amendment 108: a running session whose app boots. Tests derive the other shapes (ready, swaps, each `end_reason`) from it. |
| `old-server-running.json` | A server older than the amendment: no lifecycle fields; the boot is said only in `state_detail`. |

Synthetic and secret-free: every id is a placeholder.
