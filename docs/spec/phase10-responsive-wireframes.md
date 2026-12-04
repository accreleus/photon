# Phase 10 Responsive Low-Fidelity Wireframes

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

**Status:** APPROVED for P10-02

**Date:** 15 July 2026

**Interaction model:** `phase10-information-architecture.md`

These diagrams specify hierarchy, responsive behavior, focus order, and state placement. They are
not pixel-perfect layouts. Numbers in brackets are the default keyboard/controller/VoiceOver focus
order within a region. `[*]` is the primary action and `[⋯]` is the always-focusable action menu.

## 1. Responsive frame definitions

| Frame | Reference viewport | Shell behavior | Library columns |
|---|---:|---|---:|
| Compact | 720 × 480 | Server rail becomes labelled toolbar/menu; one content scroller | 2 minimum |
| Standard | 1024 × 768 | Persistent 200–224 pt server rail | 3–4 |
| Large | 1440 × 900 | Persistent rail; shelves and grid gain columns | 5–6 |
| Ultrawide | 2560 × 1080 | Persistent rail; content width remains readable while grid gains useful columns | 8–9 |

Poster cards remain 2:3. Columns are adaptive within these bands; card width is bounded so an
ultrawide window does not create giant artwork. Larger text may reduce the column count rather than
truncate the primary title or controls.

## 2. Library

### Compact — 720 × 480

```text
┌──────────────────────────────────────────────────────────────────────┐
│ [1] ☰ aux-infra ▾     LIBRARY                    [2] Search   [3] ⚙︎   │
├──────────────────────────────────────────────────────────────────────┤
│ [4] All   Games   Apps   Desktops   Favourites  →                    │
│ [5] Sort: A–Z ▾                          28 targets                   │
│                                                                      │
│ RECENT                                                              │
│ [6] ┌──────────┐  [7] ┌──────────┐  →                               │
│     │  POSTER  │      │  POSTER  │                                  │
│     │   [*]    │      │   [*]    │       Each card: [⋯] actions     │
│     └──────────┘      └──────────┘                                  │
│                                                                      │
│ PINNED                                                              │
│ [8] ┌──────────┐  [9] ┌──────────┐  →                               │
│                                                                      │
│ LIBRARY                                                             │
│[10] ┌──────────┐ [11] ┌──────────┐                                  │
│     │  POSTER  │      │  POSTER  │                                  │
│     └──────────┘      └──────────┘                                  │
└──────────────────────────────────────────────────────────────────────┘
```

The filter row scrolls horizontally as a single accessibility group; the active filter remains
visible. Recent and Pinned use short horizontal shelves. Vertical navigation exits each shelf into
the next heading/grid; horizontal navigation never traps focus. The toolbar discloses server switch,
account, and Settings with labels, not icon-only ambiguity.

### Standard — 1024 × 768

```text
┌───────────────────┬──────────────────────────────────────────────────┐
│ QUASAR            │ LIBRARY                         [2] Search [3] ⚙︎│
│ [1] ● aux-infra      │                                                  │
│     ○ lab-host       │ [4] All  Games  Apps  Desktops  Favourites       │
│     + Add server  │ [5] Sort: A–Z ▾                    28 targets     │
│                   │                                                  │
│                   │ RECENT                                           │
│                   │ [6] ▯ [7] ▯ [8] ▯ [9] ▯ →                        │
│                   │                                                  │
│                   │ PINNED                                           │
│                   │[10] ▯[11] ▯[12] ▯ →                              │
│                   │                                                  │
│                   │ LIBRARY                                          │
│                   │[13] ▯ [14] ▯ [15] ▯ [16] ▯                       │
│                   │     ▯      ▯      ▯      ▯                       │
│                   │     ▯      ▯      ▯      ▯                       │
└───────────────────┴──────────────────────────────────────────────────┘
```

### Large and ultrawide

```text
┌──────────────┬─────────────────────────────────────────────────────────────────────────────────┐
│ SERVER RAIL  │ LIBRARY      All Games Apps Desktops Favourites   Search   Sort: A–Z   Settings │
│ ● aux-infra     │                                                                                 │
│ ○ lab-host      │ RECENT   ▯ ▯ ▯ ▯ ▯ ▯ →                                                        │
│              │ PINNED   ▯ ▯ ▯ ▯ ▯ ▯ →                                                        │
│              │                                                                                 │
│              │ LIBRARY  ▯ ▯ ▯ ▯ ▯ ▯ ▯ ▯ ▯    (bounded cards; add useful columns)              │
│              │          ▯ ▯ ▯ ▯ ▯ ▯ ▯ ▯ ▯                                                    │
│              │          ▯ ▯ ▯ ▯ ▯ ▯ ▯ ▯ ▯          end/loading-more status follows grid       │
└──────────────┴─────────────────────────────────────────────────────────────────────────────────┘
```

Large uses five to six columns; ultrawide uses eight to nine at the reference size. The header and
shelves align with the grid. Empty space is allowed after the final bounded column; cards do not
stretch to fill the viewport.

### Card anatomy and menu

```text
┌──────────────────┐        Actions menu (visual and focus order)
│                  │        [1] Launch / Resume / Relaunch
│    2:3 ARTWORK   │        [2] Launch With…
│                  │        [3] Details
│ [status]     [⋯] │        [4] Pin / Unpin
├──────────────────┤        [5] Favourite / Unfavourite
│ Target name      │        [6] Hide
│ qualifier · spec │        [7] Remove…  (only with explicit authority)
└──────────────────┘
```

The card itself owns focus and primary activation. The action button is a separate labelled focus
target. A status contains text/symbol as well as colour. When status is older than 60 seconds it is
Unknown or omitted; it is never converted to Offline.

## 3. Target Details

### Compact

```text
┌────────────────────────────────────────────┐
│ [1] ‹ Library       TARGET DETAILS         │
│ ┌──────────────┐                           │
│ │  2:3 POSTER  │  [2] Target name          │
│ │              │      Game · Steam         │
│ └──────────────┘      Ready                 │
│                                            │
│ [3] Description (scrolls with page)         │
│ [4] Technical details ▸                     │
│ [5] Favourite   [6] Pin   [7] More…         │
├────────────────────────────────────────────┤
│ [8] Launch [*]            [9] Launch With… │ pinned footer
└────────────────────────────────────────────┘
```

### Standard / large / ultrawide

```text
        bounded detail surface (does not become full-width on ultrawide)
┌────────────────────────────────────────────────────────────────────┐
│ [1] Close                                          Target Details  │
├──────────────────────┬─────────────────────────────────────────────┤
│                      │ [2] Target name                             │
│     2:3 POSTER       │     Game · Steam              Ready         │
│                      │                                             │
│                      │ [3] Description                             │
│                      │ [4] Technical details ▸                     │
│                      │                                             │
│                      │ [5] Favourite [6] Pin [7] More…             │
│                      │                                             │
│                      │ [8] Launch [*]  [9] Launch With…            │
└──────────────────────┴─────────────────────────────────────────────┘
```

Provider is omitted when it does not disambiguate. Unsupported status and Resume are omitted rather
than guessed. Escape/controller B/Close returns focus to the invoking card without ending a session.

## 4. Launch With…

### Compact sheet

```text
┌────────────────────────────────────────────┐
│ [1] Cancel            LAUNCH WITH…          │
│ Target name                                 │
│                                            │
│ [2] ● Recommended · 1080p60                │
│         Best balance for this device       │
│ [3] ○ 1440p60 · Eligible                   │
│ [4] ○ 4K60 · Risky                         │
│         Network headroom may be low        │
│ [5] ○ 4K120 · Unavailable                  │
│         Device cannot decode this profile  │
│                                            │
│ [6] Advanced stream details ▸              │
├────────────────────────────────────────────┤
│ [7] Launch [*]                             │
└────────────────────────────────────────────┘
```

Standard and larger windows use the same bounded content as a centred sheet/popover. Recommended is
first. Ineligible choices remain readable but cannot launch; their reason is announced with the
choice. Advanced details are collapsed by default. Cancel returns to Details/card, and launch
failure returns here with the choice preserved.

## 5. Settings and server management

### Compact navigation stack

```text
┌────────────────────────────────────────────┐
│ [1] ‹ Library              SETTINGS         │
│ [2] Servers                           ›     │
│ [3] Hidden targets                    ›     │
│ [4] Accessibility                     ›     │
│ [5] Diagnostics                       ›     │
│                                            │
│ Selected detail replaces this list; Back   │
│ returns here with focus restored.           │
└────────────────────────────────────────────┘
```

### Standard / large / ultrawide split view

```text
┌───────────────────┬────────────────────────────────────────────────┐
│ SETTINGS          │ SERVERS                                        │
│ [1] Servers       │ [5] aux-infra                                     │
│ [2] Hidden targets│     https://quasar.local · Connected           │
│ [3] Accessibility │ [6] lab-host                                      │
│ [4] Diagnostics   │     http://192.0.2.4:18080 · Insecure LAN       │
│                   │                                                │
│                   │ [7] + Add server                               │
└───────────────────┴────────────────────────────────────────────────┘
```

### Edit server

```text
┌────────────────────────────────────────────────────────────────────┐
│ EDIT SERVER                                                        │
│ [1] Name        lab-host                                              │
│ [2] Address     http://192.0.2.4:18080                              │
│                                                                    │
│ [3] Transport    HTTP (self-hosted)                                │
│     HTTPS is also supported when the certificate is trusted.      │
│                                                                    │
│ [4] Test connection   [5] Save   [6] Cancel                        │
│ [7] Remove server…                                                 │
└────────────────────────────────────────────────────────────────────┘
```

Remove confirmation names the server, local cache, and credential impact. Diagnostics is separate
from normal settings language. Structural validation runs before any credentials are sent.

## 6. Session and error states

### Starting, queued, and running

```text
STARTING / QUEUED                       RUNNING
┌──────────────────────────────────┐    ┌──────────────────────────────────┐
│                                  │    │                                  │
│          Quasar launch mark      │    │          STREAM CONTENT          │
│          Starting Target…        │    │                                  │
│          Preparing stream        │    │                                  │
│                                  │    │                                  │
│ [1] Return to Library [2] Cancel*│    │ [overlay] Release input  End…    │
└──────────────────────────────────┘    └──────────────────────────────────┘
* Cancel appears only when supported. Re-activating the card cannot create a duplicate session.
```

Queued replaces fake progress with the current queue/capacity explanation. Returning to Library
keeps the operation visible on its target. First decoded frame ends Starting; signaling success
alone does not.

### Reconnecting and failover

```text
┌────────────────────────────────────────────────────────────────────┐
│ Reconnecting… Attempt 2 of 4                         [Details] [End]│ slim banner
├────────────────────────────────────────────────────────────────────┤
│                                                                    │
│        LAST SAFE FRAME OR NEUTRAL STREAM BACKGROUND                │
│                                                                    │
└────────────────────────────────────────────────────────────────────┘
```

Failover uses “Moving your session…” only when reported by the server. The banner is a polite
VoiceOver announcement and never obscures the full stream. Escape dismisses controls/releases
capture; it never ends the session.

### Terminal error

```text
┌────────────────────────────────────────────────────────────────────┐
│ SESSION ENDED                                                      │
│ Target name                                                        │
│                                                                    │
│ The host stopped responding. Your session could not reconnect.    │
│ Error details ▸                         (secrets always redacted)   │
│                                                                    │
│ [1] Return to Library  [2] Relaunch [*]  [3] Target Details        │
└────────────────────────────────────────────────────────────────────┘
```

Terminal copy maps a typed cause to a user action. Details can disclose a stable diagnostic code,
never tokens or signaling URLs. Focus enters at the heading, announces the terminal error once,
and reaches the safe Return action before destructive/session-replacing actions.

## 7. Library state variants

Each variant preserves the header/filter geometry so content does not jump unexpectedly.

| State | Main content replacement | First focusable recovery |
|---|---|---|
| Loading | Poster-shaped skeletons; `Loading Library` status | Server control remains available |
| Empty server | “No targets on aux-infra” | Open Server Settings |
| Empty filter | “No desktops in this Library” | All filter |
| Empty search | “No results for ‘…’” | Clear Search |
| Server offline | Cached targets visually marked stale, or empty status if none | Retry Connection |
| Target unavailable | Card remains identifiable; Launch disabled with explicit reason | Details |
| Stale status | Unknown text/symbol or omitted dense badge | No interruption; background refresh |
| Slow server | Inline “aux-infra is taking longer than usual” | Keep Waiting, then Retry |
| Page/load-more error | Existing results remain; error occupies the failed continuation row | Retry Loading |

## 8. Review checklist

- All/Games/Apps/Desktops/Favourites, search, sorting, Recent, Pinned, and a large Library are shown.
- Launch/Resume/Relaunch and every secondary card action have a discoverable access path.
- Details, Launch With, Settings/server transport, and session/failure states are shown.
- Compact, standard, large, and ultrawide behavior is explicit.
- Pointer, keyboard, controller, and VoiceOver order is defined in the linked interaction document.
- Every modal/sheet/error has a cancel, back, retry, return, or safe terminal exit.
