# Quasar Product UX Specification

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

**Status:** Approved

**Purpose:** Product experience north star for the Quasar client

**Scope:** Product UX and interaction design; implementation details remain separate

**Last updated:** 15 July 2026
**Approved for Phase 10:** 15 July 2026

## 1. Product Definition

Quasar is not merely a game launcher. It is a streaming platform that presents a unified library of everything a user can stream: games, applications, desktop environments, remote workspaces, and future target types.

The client should make these targets easy to discover, organise, and launch without requiring users to understand the provider or infrastructure behind them.

## 2. UX Philosophy

The Quasar experience should feel closer to Apple TV, Apple Music, Plex, and Arc than to a traditional administration console or launcher. It should be visually rich, spacious, responsive, and clearly native to the desktop.

Core principles:

- **Beautiful first, technical second.** Prioritise artwork, typography, hierarchy, and clear status over infrastructure details.
- **Fast launch path.** The common path from opening Quasar to starting a stream should require as little interaction as possible.
- **Progressive disclosure.** Present sensible defaults first and reveal profiles, provider details, and advanced controls only when requested.
- **Provider-independent experience.** Users interact with streamable content, not the mechanism that discovered or launched it.
- **Responsive by design.** Layouts should make intentional use of compact windows, large displays, and ultrawide monitors.
- **Consistent interaction.** Games, apps, and desktops should share the same discovery, personalisation, and launch model.
- **Purposeful whitespace.** Space should reinforce hierarchy and focus rather than appear to be unused layout area.

## 3. Core Domain Model: Stream Target

The primary user-facing object is a **Stream Target**: anything Quasar can launch and stream.

Examples include:

- A game discovered from Steam, Epic Games, GOG, Heroic, or another library
- A user-defined application
- A Docker-backed application
- A Windows desktop
- A KDE Plasma or GNOME desktop environment
- A remote development workspace
- A future browser, virtual machine, or cloud-hosted environment

Conceptual model:

```text
StreamTarget
  id
  title
  artwork
  type
  provider
  launchConfiguration
  capabilities
  status
  server
  recommendedProfile
  isFavourite
  isPinned
  lastUsedAt
```

The exact implementation may evolve. The durable product rule is that all stream targets use a shared presentation and interaction model.

### Target types

The initial user-visible types are:

- **Game**
- **App**
- **Desktop**

These types support filtering and presentation. They should not create separate, incompatible launch experiences.

## 4. Information Architecture and Navigation

The Library is the central destination. It has persistent, quickly accessible filters:

```text
All    Games    Apps    Desktops    Favourites
```

- **All** presents the complete unified library.
- **Games** shows targets classified as games, regardless of provider.
- **Apps** shows user-defined and discovered applications.
- **Desktops** shows operating systems, desktop environments, and full desktop sessions.
- **Favourites** shows user-selected favourites across all target types.

The active filter must be visually clear. Filters should remain easy to reach while browsing a long library.

Search should be universal and available without changing modes. Results may be grouped by type when that improves comprehension, but a query should search every stream target and provider.

Provider-specific navigation should not dominate the primary experience. Provider controls belong in settings, management views, filters, or target details where appropriate.

## 5. Home and Library Structure

The home experience should establish a clear hierarchy rather than render every category as an identical vertical section.

Recommended structure:

1. **Recent**
2. **Pinned**
3. **Library**

### Recent

Recent is a dynamic, system-managed collection of targets the user has launched lately. It provides a fast resume path and may show concise context such as:

- Last used time
- Running or resumable state
- Server availability
- The recommended or most recently used streaming profile

Recent should represent all target types. “Recent” is preferred over “Continue Playing” because users may be returning to an app or desktop rather than a game.

### Pinned

Pinned is a user-controlled quick-access collection for targets used frequently. It may be presented as a compact shelf or Quasar-style dock, provided that it remains visually integrated with the overall product.

Pinned and Favourite are related but distinct concepts:

- **Favourite** means the user values or wants to retain the item in a curated collection.
- **Pinned** means the user wants the item placed in immediate reach.

The UI should explain this distinction through placement and behaviour rather than lengthy instructions.

### Library

The Library presents all matching targets in a responsive poster grid. Filtering, searching, and sorting should update this same underlying collection rather than send the user into unrelated interfaces.

## 6. Responsive Library Layout

The library must make deliberate use of the available window width.

Use an adaptive grid with:

- A defined minimum card width that preserves legibility
- A defined maximum card width that prevents cards becoming oversized
- Fluid spacing and column counts between those bounds
- Stable poster aspect ratios
- Consistent alignment across partially filled rows
- Readable titles and status information at every supported size

On wide and ultrawide displays, the layout should add useful columns and spacing rather than leave most of the interface empty. On compact windows, it should reduce columns gracefully without introducing horizontal scrolling for the primary library grid.

Featured, Recent, or Pinned treatments may be wider than ordinary library cards when doing so creates useful visual hierarchy. The design should not force every section into an identical grid.

## 7. Artwork and Card Design

### Poster artwork

Primary artwork should use a **600 × 900 pixel** portrait poster format, a **2:3 aspect ratio**.

Guidance:

- Preserve the 2:3 ratio across responsive sizes.
- Avoid stretching or distorting supplied artwork.
- Define intentional crop behaviour for artwork that does not match the target ratio.
- Provide a polished generated fallback for missing artwork.
- Keep important overlays clear of titles, faces, and other likely artwork focal points.
- Ensure artwork remains crisp on high-density displays; larger source assets may be accepted when available.

### Card content

At rest, a card should prioritise:

- Artwork
- Target title
- Target type or a short secondary label, when useful
- A concise state such as Online, Running, Ready, Starting, or Offline

Optional metadata should be limited to information that helps the user decide whether or how to launch. Dense technical details belong in the target details view.

Server identity may be shown subtly where it disambiguates duplicate targets or communicates availability.

## 8. Hover, Focus, and Primary Actions

On pointer-based platforms, hover should provide clear feedback and reveal the primary action without making the card visually unstable.

Suggested behaviour:

- Slight elevation or scale increase
- Refined shadow or border transition
- Primary **Launch** or **Resume** action appears
- Secondary overflow action becomes visible
- Favourite or pin control may appear when it remains easy to understand and operate

The overflow menu may contain:

- Launch With…
- Pin or Unpin
- Add to or Remove from Favourites
- View Details
- Hide
- Remove, when the target is user-defined and removal is permitted

Hover must not be the only way to access any action. Keyboard focus, accessibility technologies, touch, and controller navigation must expose equivalent functionality. Motion should be subtle and respect reduced-motion preferences.

The default card activation should take the sensible primary action—normally Launch or Resume—rather than open an obligatory configuration step.

## 9. Profiles as an Advanced Feature

Streaming profiles are important but should not dominate the everyday experience.

Default flow:

```text
Select target → Launch or Resume
```

Advanced flow:

```text
Target menu → Launch With… → Select profile or custom settings
```

Quasar should select a recommended profile using available target, server, client, display, and network capabilities. The recommendation should be visible when helpful but should not interrupt a normal launch.

Advanced users must retain access to explicit choices such as resolution, refresh rate, codec, quality, and custom profiles. These controls should use progressive disclosure and remember user intent where appropriate.

## 10. Provider-Agnostic Architecture

Quasar may discover or launch targets through Steam, Epic Games, GOG, Heroic, Lutris, Docker, Windows, Linux, manual configuration, and future providers. This complexity should remain behind a consistent client-facing model.

The primary UI should present:

```text
Cyberpunk 2077
```

rather than requiring the user to navigate provider infrastructure before finding the target.

Provider metadata may still be shown when it helps with:

- Resolving duplicate entries
- Diagnosing availability or launch failures
- Managing discovery sources
- Editing user-defined targets
- Understanding provider-specific capabilities

Provider abstraction should not erase genuinely useful context; it should prevent provider details from becoming the organising principle of the everyday experience.

## 11. Personalisation

Initial personalisation concepts:

- **Favourites:** A durable user-curated collection across all target types
- **Pinned:** Immediate-access placement for frequently used targets
- **Recent:** An automatically maintained launch history for fast return
- **Last used:** Contextual recency metadata on relevant targets
- **Hidden:** A way to suppress unwanted discovered items without necessarily deleting their source

Future concepts may include:

- User-created collections
- Custom ordering
- Per-device or per-user layouts
- Artwork customisation
- Tags and smart collections

Personalisation should persist consistently and, where Quasar supports multiple clients or users, have a clearly defined ownership and synchronisation model.

## 12. Status and Server Awareness

Quasar can differentiate itself by surfacing meaningful knowledge about targets and servers without turning the library into a monitoring dashboard.

Useful states may include:

- Online or Ready
- Running
- Resumable
- Starting
- Stopping
- Offline
- Unavailable

Useful contextual metadata may include:

- Hosting server
- Last used time
- Current session state
- Recommended stream capability, such as 1440p60
- A concise reason when a target cannot launch

Status language and visual treatment must be consistent across games, apps, and desktops. Colour should not be the only signal.

## 13. Responsive Design Principles

Every primary screen should be designed and tested across compact, standard desktop, large desktop, and ultrawide window sizes.

The interface should:

- Reflow rather than simply scale
- Preserve readable line lengths and card sizes
- Use intentional maximum content widths where appropriate
- Add columns when space genuinely improves browsing
- Maintain strong hierarchy at every size
- Keep primary navigation and search easy to reach
- Avoid oversized controls or artwork on very large displays
- Support pointer, keyboard, controller, and accessibility navigation
- Respect platform accessibility settings, including text size, contrast, and reduced motion

Breakpoints should emerge from content and interaction needs rather than copying device categories mechanically.

## 14. Future Vision

> Quasar presents a unified library of everything a user can stream. Whether the source is Steam, Epic Games, Docker, a Linux desktop, Windows, a remote workspace, or a future provider, the core interaction remains consistent. Quasar focuses on discovery, personalisation, launch, resume, and management while treating provider-specific mechanics as supporting details.

This model should remain extensible. If Quasar later streams a browser tab, an Android environment, an AI workspace, a virtual machine, or a cloud-hosted target, the client should be able to present it without reinventing the library experience.

The long-term product should feel like a personal streaming operating system: a polished, coherent interface for the user's games, tools, desktops, and environments wherever they run.

## 15. Phase 10 — Product Experience (PX)

Phase 10 converts the UX audit findings and this north-star specification into validated designs and an implementation plan.

### Phase 10.1 — Product UX specification

- Review and approve this product definition and UX philosophy.
- Resolve terminology for Stream Target, Favourite, Pinned, Recent, and provider.
- Define initial scope versus future-facing concepts.
- Record accessibility and supported-input requirements.

**Deliverable:** Approved Product UX Specification.

### Phase 10.2 — Information architecture and user flows

- Define the primary navigation structure.
- Map Library, Search, Target Details, Server Management, Settings, and active streaming sessions.
- Document launch, resume, favourite, pin, hide, profile override, offline, and failure flows.
- Define essential empty, loading, unavailable, and error states.

**Deliverable:** Information architecture and core user-flow diagrams.

### Phase 10.3 — Low-fidelity wireframes

Create low-fidelity wireframes for:

- Home and Library
- All, Games, Apps, Desktops, and Favourites filters
- Recent and Pinned presentations
- Search and search results
- Stream Target details
- Launch With… profile selection
- Server management
- Streaming session controls
- Empty, loading, offline, and error states
- Compact and ultrawide layouts

These wireframes should validate hierarchy and interaction before visual polish.

**Deliverable:** Reviewed wireframe set with documented decisions.

### Phase 10.4 — Client domain and API contract

- Define the client-facing Stream Target model.
- Define target type, provider, status, capability, artwork, and personalisation fields.
- Establish stable identifiers and deduplication behaviour across providers.
- Define Recommended Profile and Launch With… behaviour.
- Define persistence and synchronisation semantics for Recent, Favourites, Pinned, and Hidden.
- Identify required server API changes without coupling the product specification to a particular implementation.

**Deliverable:** Versioned domain model and client/server contract proposal.

### Phase 10.5 — Visual language and high-fidelity design

- Establish typography, spacing, colour, materials, iconography, and motion.
- Finalise poster cards, hover and focus states, status treatments, and artwork fallbacks.
- Design keyboard, controller, and accessibility states alongside pointer states.
- Validate designs at representative compact, standard, large, and ultrawide sizes.

**Deliverable:** High-fidelity mockups and reusable component guidance.

### Phase 10.6 — Library implementation

- Build the shared Stream Target presentation model.
- Implement persistent filters and universal search.
- Implement the responsive poster grid.
- Implement Recent, Pinned, and Favourites.
- Implement fast default launch and advanced Launch With… behaviour.
- Add loading, empty, offline, and failure states.
- Instrument relevant usability and performance measurements where appropriate.

**Deliverable:** Functional Library experience using real or representative server data.

### Phase 10.7 — Validation and rollout

- Perform accessibility, keyboard, controller, and reduced-motion testing.
- Test compact through ultrawide layouts.
- Validate large libraries, missing artwork, duplicate targets, offline servers, and slow discovery.
- Conduct usability review against the fast-launch and progressive-disclosure principles.
- Document migration from the existing launcher-oriented experience.

**Deliverable:** Validated rollout candidate and completion report.

## 16. Specification Boundaries

This document defines the intended product experience. It should remain separate from implementation-specific plans for SwiftUI, Rust, APIs, persistence, or migration.

Supporting documents should cover:

- Technical architecture
- Detailed API schemas
- Component implementation
- Data migration
- Testing strategy
- Delivery sequencing

Implementation may change without rewriting this UX vision, provided the resulting experience continues to satisfy the principles and behaviours defined here.

## 17. Open Questions for Future Iteration

The initial Phase 10 answers are binding in `phase10-product-decisions.md`. The questions remain
listed here because later product iterations may revisit them through an explicit decision update.

- Should Pinned appear as a shelf, a dock, or a first section in the Library?
- How should duplicate targets discovered through multiple providers be merged or distinguished?
- Is personalisation scoped to a user, client device, server, or account?
- What qualifies a session as resumable, and how should Resume differ from Launch?
- Which target status and capability metadata is reliable enough to show in the library?
- How should custom artwork and metadata overrides interact with provider updates?
- Which sorting modes belong in the first release?
- What is the minimum supported keyboard and controller interaction model?

Phase 10 starts from the decisions already recorded; future revisions must update that decision
record explicitly.
