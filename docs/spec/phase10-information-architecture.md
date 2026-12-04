# Phase 10 Information Architecture and Interaction Flows

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

**Status:** APPROVED for P10-02

**Date:** 15 July 2026

**Depends on:** `phase10-product-decisions.md`

**Wireframes:** `phase10-responsive-wireframes.md`

This document fixes the Phase 10 navigation, content hierarchy, primary actions, state language,
and contract boundary before component implementation. It is intentionally low fidelity. Visual
styling remains governed by `product-ux-specification.md`.

## 1. App structure

The Library is the signed-in app's home and central destination. Server selection is global
context, not a Library category. Settings and server management are utilities. A running session
temporarily replaces the shell content but always has an explicit path back.

```mermaid
flowchart LR
    Start["App launch"] --> HasServer{"Usable server?"}
    HasServer -- No --> Onboarding["Add server"]
    Onboarding --> SignIn["Sign in"]
    SignIn --> Library
    HasServer -- Yes --> Library["Library"]
    Library --> Search["Search / Command-K"]
    Library --> Details["Target Details"]
    Library --> LaunchWith["Launch With…"]
    Library --> Session["Session"]
    Session --> Library
    Library --> Settings["Settings"]
    Settings --> Servers["Servers"]
    Servers --> Onboarding
    Settings --> Hidden["Hidden targets"]
    Hidden --> Library
```

### Global shell

1. **Server context:** active server name and health; switching server reloads user-scoped data.
2. **Primary destination:** Library.
3. **Utilities:** search/quick launcher, Settings, account/session menu.
4. **Transient operation layer:** launch progress, reconnect banners, confirmations, and errors.

At compact width the server rail becomes a labelled toolbar/menu. It must not consume the content
area permanently. At standard and larger widths it is a persistent rail. The current server name
remains visible in both arrangements so actions cannot silently target the wrong server.

## 2. Library hierarchy

The reading and focus order is fixed:

1. Page title, active server, search, and sort.
2. Persistent filters: All, Games, Apps, Desktops, Favourites.
3. Recent shelf, omitted when empty.
4. Pinned shelf, omitted when empty.
5. Main Library grid.
6. Loading-more indicator or end-of-results status for large libraries.

Search operates within the active filter and preserves A-Z or Last used sorting. Recent and Pinned
are shortcuts into the same target catalogue, not duplicate objects or navigation roots. Hidden
targets appear only in Settings > Hidden targets.

```mermaid
flowchart TD
    Catalogue["Server target catalogue"] --> Projection["Stream Target projection"]
    Local["User + server preference repository"] --> Projection
    Sessions["Session and freshness state"] --> Projection
    Projection --> Visible{"Hidden?"}
    Visible -- Yes --> Recovery["Settings > Hidden targets"]
    Visible -- No --> Filter["Active type / Favourites filter"]
    Filter --> Search["Search query"]
    Search --> Sort["A-Z or Last used"]
    Sort --> Recent["Recent shelf"]
    Sort --> Pinned["Pinned shelf"]
    Sort --> Grid["Library grid"]
```

### Card information order

1. Artwork or deterministic fallback.
2. Target name.
3. Provider/server qualifier only when needed to disambiguate.
4. Explicit status label when reliable; stale state becomes Unknown or is omitted in dense cards.
5. Stream-spec pill only when useful and available.

The full card is the primary action. A visible overflow button exposes secondary actions. Hover may
enhance these affordances but never be their only access path.

## 3. Action model

| Situation | Primary card action | Secondary actions | Rule |
|---|---|---|---|
| No active/resumable session | Launch | Launch With…, Details, Pin/Unpin, Favourite/Unfavourite, Hide, conditional Remove | Use recommended or remembered eligible profile. |
| Explicit resumable capability | Resume | Details, End session; Launch With… only if the contract defines safe replacement | Never infer from Recent. |
| Previous session ended | Relaunch | Launch With…, Details, personalisation actions | Never label as Resume. |
| Starting/queued | View progress | Cancel only when supported; Details | Repeated activation must not create a second session. |
| Running locally | Return to session | Details, End session | Preserve running state. |
| Offline/unavailable | Details | Retry/refresh where meaningful, personalisation actions | Disabled Launch includes a reason. |

Remove is shown only for a user-created target when the server explicitly grants delete authority.
Discovered targets use Hide. No enabled control may be a placeholder.

## 4. Input and accessibility contract

The same action order applies across modalities. Focus is never encoded by hover or colour alone.

| Surface | Pointer | Keyboard | Controller | VoiceOver order and actions |
|---|---|---|---|---|
| Library header | Click field/filter/sort | Tab; Command-F focuses search; arrows within segmented filter | Bumpers move filters; D-pad moves controls | Title, server, search field, active filter, sort, results count |
| Target card | Single click primary; overflow button for menu | Arrows move spatially; Return primary; Shift-F10 or menu key opens actions | D-pad moves; A primary; Menu opens actions; B exits shelf | Name, kind/qualifier, status, primary action, Actions menu |
| Recent/Pinned shelf | Click or horizontal scroll | Arrows traverse cards; Tab exits shelf | D-pad traverses; down exits to next region | Shelf heading then cards in visual order; shelf count announced |
| Target Details | Click buttons/tabs | Tab order follows reading order; Return primary; Escape closes | D-pad/shoulders; A activates; B closes | Heading, metadata, description, status, primary action, secondary actions |
| Launch With… | Select profile then Launch | Arrows select; Space/Return; Escape cancels | D-pad selects; A confirms; B cancels | Recommended profile first, each eligibility and reason, advanced disclosure, Launch |
| Settings/server | Click row and controls | Sidebar then detail; destructive confirmation traps focus | D-pad between list/detail; A activates; B backs out | Page title, server list, selected server status, fields, actions, warnings |
| Session | Click controls after revealing overlay | Escape releases capture/dismisses overlay; never ends session | Menu reveals controls; B dismisses overlay | Session title/status, reconnect message, controls, End Session last |

Focus returns to the invoking card after dismissing Details or Launch With. After Hide, focus moves to
the next visible card; after the final card it moves to the Library heading. Dynamic status changes
are polite announcements except terminal errors, which are assertive once.

## 5. Primary flows and exits

### Launch and session lifecycle

```mermaid
stateDiagram-v2
    [*] --> Ready
    Ready --> Queued: Launch accepted, capacity pending
    Ready --> Starting: Launch accepted
    Queued --> Starting: Host assigned
    Queued --> Terminal: Cancel or allocation failure
    Starting --> Running: First frame presented
    Starting --> Terminal: Launch/signaling/decode failure
    Running --> Reconnecting: Connectivity interrupted
    Reconnecting --> Running: Same session restored
    Reconnecting --> Failover: Server reports failover
    Failover --> Running: Replacement path succeeds
    Reconnecting --> Terminal: Retry budget exhausted
    Failover --> Terminal: Replacement fails
    Running --> Terminal: Session ended
    Terminal --> Ready: Return to Library
    Terminal --> Starting: Relaunch
```

| State | User sees | Available exit | Owning implementation |
|---|---|---|---|
| Queued | Target, queue/capacity explanation, non-fake progress | Cancel if supported; return to Library without duplicate launch | Control-plane lifecycle + client presentation |
| Starting | Quasar launch mark and current step | Cancel if supported; terminal error on failure | Client session coordinator |
| Running | Stream first; controls remain secondary | Release input, return, or explicit End Session | Rust media/session core + native shell |
| Reconnecting | Last frame where safe plus slim reconnect banner | Keep waiting, return to Library, or end | Rust health/reconnect + native shell |
| Failover | Clear “Moving session…” status; no false success | Keep waiting, return, or end | Control plane/agent contract + client presentation |
| Terminal | Plain-language result and preserved target context | Return to Library, Relaunch, Details | Client maps typed terminal cause |

### Details and Launch With

```mermaid
flowchart TD
    Card["Target card"] -->|Primary action| Launch{"Can launch now?"}
    Launch -- Yes --> Recommended["Recommended or remembered eligible profile"]
    Recommended --> Start["Start session"]
    Launch -- No --> Why["Details with reason and recovery"]
    Card -->|Actions > Details| Details["Target Details"]
    Details -->|Launch| Recommended
    Card -->|Actions > Launch With…| Profiles["Profile selection"]
    Details -->|Launch With…| Profiles
    Profiles --> Valid{"Eligible choice?"}
    Valid -- Yes --> Start
    Valid -- No --> Reason["Explain why; keep selection reversible"]
    Reason --> Profiles
    Profiles -->|Cancel| Card
```

### Server management and transport

Adding or editing a server validates its HTTP or HTTPS URL structurally before credentials are sent.
Both are supported for self-hosted deployments. WSS/HTTPS is preferred when backed by a trusted
certificate, while self-signed TLS is not required. Cancelling returns to the unchanged server form.
Removing a server names the server and explains that its local cache and credentials will be
removed; the account/server itself is not deleted.

## 6. Failure and system-state behavior

| Condition | Placement and message principle | Exit/recovery | Owner |
|---|---|---|---|
| Initial loading | Skeletons preserve the final layout; no indefinite spinner-only page | Timeout becomes slow-server state | Client Library state |
| Empty catalogue | “No targets on this server” with server/settings path | Open server settings or refresh | Client + control-plane result |
| Empty filter/search | Name active constraint; do not imply empty server | Clear search/filter | Client Library state |
| Server offline | Page-level status retains cached catalogue only if clearly stale | Retry, switch server, settings | Client connectivity state |
| Target unavailable | Card/details explain explicit server verdict | Details, refresh, choose another target | Server status contract |
| Stale target status | After 60 seconds show Unknown or omit dense badge | Refresh in background; no false Offline | Client freshness policy |
| Slow server | Inline delayed-response notice after the request budget | Keep waiting, retry, switch server | Client request state |
| Authentication expired | Modal/sheet names server and preserves destination | Sign in again or switch server | Client auth coordinator |
| Launch rejected | Error stays attached to target/launch surface | Retry when safe, Launch With, Details | Typed control error mapping |
| Session terminal | Full context with stable cause; redact secrets | Return, Relaunch, Details | Core cause + client copy |

Every async operation has its own state and generation/cancellation protection. Switching servers or
changing search/filter input must prevent stale results from replacing newer state.

## 7. Contract-gap register

This is classification and proposal ownership, not protocol approval. Frozen contracts are never
edited in this repository.

| Experience need | Classification for P10 | Current evidence / client fallback | Proposal owner if needed |
|---|---|---|---|
| Target ID, name, description, cover, defaults, display stream | **Available now** | `AppListItem` and current Swift `LibraryApp` expose these fields. | Client repo owns Stream Target projection. |
| Stable Game/App/Desktop kind | **Client fallback + protocol proposal** | Current app list has no kind. Use reviewed heuristics/manual overrides and default to App; never claim certainty. | `quasar-protocol` schema; control plane populates. |
| Provider/source identity and duplicate disambiguation | **Protocol proposal** | Current Library model lacks provider. Keep same-title targets separate using server + target ID. | `quasar-protocol` schema; discovery/control plane populates. |
| Portrait artwork/aspect variants | **Client fallback + protocol proposal** | `cover_url` exists without aspect metadata. Use 2:3 crop/contain policy and deterministic fallback. | `quasar-protocol` artwork metadata; control plane/provider supplies. |
| Recommended and eligible profiles | **Available now** | Optional `GET /v1/me/profiles`; older servers degrade to the existing plain picker. | Client repo consumes and handles 404. |
| Recent | **Client fallback; current session API assists** | Local successful-launch history exists; `GET /v1/sessions` can later enrich it but does not define canonical personalisation. Scope keys by user + server. | Client repository now; protocol/control plane proposal for canonical sync. |
| Pinned, Favourite, Hidden, remembered profile | **Client fallback + protocol proposal** | Repository-backed local state may ship; it must be user + server scoped and migratable. | Client repo owns interface/local store; protocol + control plane own sync API. |
| Target availability/status with freshness | **Protocol proposal** | Only active local session state is trustworthy. Other status is Unknown/omitted after 60 seconds; never infer Offline. | `quasar-protocol` status/freshness fields; control plane supplies. |
| Resume | **Protocol proposal; no client simulation** | No explicit resumable capability/signaling renewal. Use Relaunch for a new session. | `quasar-protocol` + control plane/session service; client enables only when explicit. |
| Queue/failover detail and cancellation | **Available lifecycle partly; proposal where absent** | Render typed session state/details when supplied. Hide unsupported Cancel/failover controls. | Client maps current states; protocol/control plane close missing transitions/actions. |
| Conditional remove | **Protocol proposal or omit** | Do not expose delete without target provenance and explicit authority. Hide remains client fallback. | `quasar-protocol` capability/ownership; control plane enforces. |
| Self-hosted HTTP/HTTPS and WS/WSS policy | **Client-owned policy** | P10-03 validates schemes/origins, blocks secure redirect downgrades, and separates signaling secrets; no wire change required. | Client repo. |

Protocol proposals require backward-compatible defaults, ownership/sync semantics, migration and
payload impact, plus human approval in the protocol workflow. P10-02 does not authorize those
changes.

## 8. P10-02 acceptance record

- Library, card, details, Launch With, server/settings, and full session/failure flows: **approved**.
- Compact, standard, large, and ultrawide layouts: **linked wireframes approved**.
- Pointer, keyboard, controller, and VoiceOver primary actions/order: **annotated**.
- Each primary/failure flow has an owner and exit path: **recorded**.
- Contract needs classified as available, client fallback, or proposal with owner: **recorded**.
- Product/operator approval: **approved 15 July 2026; P10-02 and Wave 0 passed**.
- High-fidelity components, application code, protocol implementation, and live-rig validation:
  **not part of P10-02**.
