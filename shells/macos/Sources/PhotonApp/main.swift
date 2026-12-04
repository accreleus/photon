import Photon

// The actual `Photon.app` entry point. `Photon` (the target at Sources/QuasarClient) is a library
// target, not an executable -- see Package.swift's `Photon`/`PhotonApp`/`products:` comments for
// why (short version: `HudPreview` needs to link its compiled objects, which SwiftPM only wires up
// automatically for `.testTarget`s depending on an `.executableTarget`, not for another ordinary
// target consuming it).
//
// `QuasarClientApp` (Sources/QuasarClient/QuasarClientApp.swift) deliberately does NOT carry
// `@main` any more: attaching `@main` to a type bakes a real, linkable top-level `main` symbol
// into whichever object *that type's own compilation* produces, regardless of whether that target
// ends up being the final linked executable -- confirmed empirically as a `duplicate symbol
// '_main'` link error once both `Photon` (via its own `@main`) and this file each tried to supply
// one. `App`'s `static func main()` this calls is not something `@main` synthesizes either; it is
// a default implementation `SwiftUI.App` already provides for every conforming type. Dropping
// `@main` and calling it explicitly here, from the one file that is actually script-mode
// (`main.swift`, in the one target meant to be the executable), is what makes there be exactly one
// `_main` in the linked product.
QuasarClientApp.main()
