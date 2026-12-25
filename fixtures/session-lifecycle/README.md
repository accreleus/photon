# Session lifecycle fixtures

Session records (`GET /v1/sessions/{id}`) and one launch response (`POST /v1/sessions`) for core's
lifecycle, decode and policy tests (`core/src/player/lifecycle_tests.rs`,
`core/src/api/session_budgets_tests.rs`, `core/tests/player_policy.rs`), hand-written from `protocol/control-api.md`
§Session lifecycle fields (amendment 108 and its erratum).

| File | What it is |
|---|---|
| `new-server-booting.json` | A server implementing amendment 108: a running session whose app boots. Tests derive the other shapes (ready, swaps, each `end_reason`) from it. |
| `old-server-running.json` | A server older than the amendment: no lifecycle fields; the boot is said only in `state_detail`. |
| `launch-response-reveal-cap-off.json` | The launch response of a control plane before 0.6.9 for a host whose Steam reveal cap is off: `budgets.reveal_cap_s` is `0`, which the contract does not allow (#240). |

Synthetic and secret-free: every id and token is a placeholder.
