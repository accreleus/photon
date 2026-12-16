# Design decisions

Owner and implementation decisions about how Photon's controls behave and look, one row each. A
row is changed only by a new decision, which replaces it and says so. The action registry
(`design/semantics.json`) carries the role, words and confirm step these decide; the GPUI kit
(`shells/photon/src/kit.rs`) is the only place their colour is read.

| # | Date | Decision | Where it lives |
|---|---|---|---|
| D1 | 2026-12-08 | In-session **End session** ends the session at one press on every form. No confirm step. It is destructive red everywhere it appears. | `session.end` (role destructive, confirm false); `tests/destructive.rs` |
| D2 | 2026-12-08 | **Switch game** is one sideways row of covers without visible names (the accessible label carries the name, the current one ringed) on every form except TV, which keeps the named grid. | `hud_view::games` |
| D3 | 2026-12-08 | **Sign out** is destructive red. | `account.sign_out` (role destructive) |
| D4 | 2026-12-08 | Account ▸ My sessions **End** keeps its confirm dialog: it stops a game on another device. | `account.session_end` (role destructive, confirm true) |
| D5 | 2026-12-08 | Loader/stall **Cancel** stops the session and is not red. *Pending owner confirmation.* | `launch.cancel` (role neutral) |
| D6 | 2026-12-09 | The kit's buttons are **hand-built**, with the toolkit used only for focus handles (`Button::focus_handle_for`) and the accessibility node; not a wrapper round the toolkit's `Button`. One route for every call site. | `shells/photon/src/kit.rs` |

## D6: why hand-built

Decided in the half-day spike #13 asked for, before any call site moved.

- The toolkit's `Button` takes its colours from the toolkit theme (`theme::install` maps the tokens
  onto it). Wrapping it keeps a second place colour is resolved, which the kit exists to remove;
  hand-built, `kit::style` is the only mapping from a role and tone to tokens.
- Photon's own controls were already hand-built where the toolkit fell short: the HUD's icon
  buttons (tooltip, a finger-sized target on touch forms), the strip's items (the lit destination's
  beam underline, an accessibility identifier equal to the element id), the account page's
  buttons and the library's controls (`library_view::control`). The kit reuses that path
  (`control` + `ringed`), so one control behaves one way on every form: Return and Space press,
  Tab moves on, the beam ring shows focus.
- The kit records what it drew (element id, action, words, ink) at render time, which the
  guardrail tests and the automation element export read. That needs the kit to own the element.
- Cost: the call sites on the toolkit's `Button` change look slightly when they move (the quiet
  control instead of the toolkit's ghost and secondary variants); the snapshots record it.
