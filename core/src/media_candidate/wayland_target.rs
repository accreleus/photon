//! The Linux GPUI shell's video surface, as the engine receives it: a `wl_surface` the shell
//! created on its window's `wl_display` (a subsurface below GPUI's own), named by
//! [`super::NativeSurface::wayland`] (`NativeSurfaceKind::Wayland`).
//!
//! **The handle.** `NativeSurface::handle` is the address of a heap-pinned `#[repr(C)]`
//! [`WaylandSurfaceTarget`] holding the `wl_display*` and the subsurface's `wl_surface*`. The
//! engine never dereferences that address: it looks it up among the targets the shell made in this
//! process ([`WaylandSurfaceTarget::resolve`]) and takes its own `Arc`, so a stale or foreign
//! handle (the GTK shell passes its `GdkSurface*` under the same kind) resolves to nothing and the
//! engine keeps that shell's `gtk4paintablesink` tail.
//!
//! **The gate.** A request on a destroyed Wayland object is a protocol error that kills the
//! whole connection, the UI's included. So every request on the shell's surface, the shell's and
//! the engine's alike, is made holding the target's lock and only while it is live
//! ([`TargetGuard::is_live`]). The shell retires the target ([`TargetGuard::retire`]) under that
//! lock before it destroys the surface: an engine commit in flight finishes first, and none starts
//! after it. Teardown order stays the shell's: the pipeline stops, then the subsurface goes, then
//! the window.
//!
//! **Geometry.** The shell writes where the picture may go (its surface's size, and the room the
//! HUD leaves, in that surface's logical pixels); the engine fits each frame into it at its next
//! present ([`TargetGuard::picture_area`]).
//!
//! Pure Rust and compiled on every target, so the shell's backend and the engine share one
//! definition; only the Linux engine and the Linux backend use it.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// A box in the shell surface's coordinates (logical pixels, origin top-left).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SurfaceBox {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl SurfaceBox {
    /// Whether the box has no area (nothing can be shown in it).
    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

#[derive(Debug, Default)]
struct Gate {
    live: bool,
    /// The shell surface's size (logical pixels).
    region: (i32, i32),
    /// The room the HUD leaves, inside the region; `None`: the whole region.
    picture: Option<SurfaceBox>,
}

/// The shell's video surface on its window's Wayland connection, shared with the engine. See the
/// module docs.
#[repr(C)]
pub struct WaylandSurfaceTarget {
    /// The window's `wl_display*` (GPUI's).
    display: *mut c_void,
    /// The shell's subsurface `wl_surface*`.
    surface: *mut c_void,
    gate: Mutex<Gate>,
}

// SAFETY: the two pointers are only handed to libwayland, which is thread-safe, and only while
// the target is live, under its lock (the module docs); the rest is a `Mutex`.
unsafe impl Send for WaylandSurfaceTarget {}
// SAFETY: as above.
unsafe impl Sync for WaylandSurfaceTarget {}

/// Every target made in this process, by handle. Weak: a target the shell dropped resolves to
/// nothing, and the engine's own `Arc` (taken at resolve) is what keeps one alive past the shell.
static TARGETS: Mutex<Vec<(u64, Weak<WaylandSurfaceTarget>)>> = Mutex::new(Vec::new());

fn targets() -> MutexGuard<'static, Vec<(u64, Weak<WaylandSurfaceTarget>)>> {
    TARGETS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WaylandSurfaceTarget {
    /// A live target for `surface` on `display`, registered so the engine can resolve its handle.
    ///
    /// # Safety
    /// `display` must be the live `wl_display*` the surface belongs to and `surface` a live
    /// `wl_surface*`, and both must stay valid until the target is retired
    /// ([`TargetGuard::retire`]); the caller retires it before destroying the surface or
    /// disconnecting the display.
    pub unsafe fn new(display: *mut c_void, surface: *mut c_void) -> Arc<Self> {
        let target = Arc::new(WaylandSurfaceTarget {
            display,
            surface,
            gate: Mutex::new(Gate {
                live: true,
                ..Gate::default()
            }),
        });
        let mut registry = targets();
        registry.retain(|(_, weak)| weak.strong_count() > 0);
        registry.push((target.handle(), Arc::downgrade(&target)));
        target
    }

    /// The handle `NativeSurface::handle` carries: this target's address.
    pub fn handle(&self) -> u64 {
        self as *const Self as usize as u64
    }

    /// The target `handle` names, if the shell made it in this process and still holds it. Never
    /// dereferences `handle`: 0, a dropped target and a foreign pointer all answer `None`.
    pub fn resolve(handle: u64) -> Option<Arc<Self>> {
        if handle == 0 {
            return None;
        }
        targets()
            .iter()
            .find(|(at, _)| *at == handle)
            .and_then(|(_, weak)| weak.upgrade())
    }

    /// The newest target the shell made in this process that is still live, if any: the engine
    /// asks its compositor which GPU it draws on before any session has started.
    pub fn newest_live() -> Option<Arc<Self>> {
        let candidates: Vec<Arc<Self>> = targets()
            .iter()
            .rev()
            .filter_map(|(_, weak)| weak.upgrade())
            .collect();
        candidates
            .into_iter()
            .find(|target| target.lock().is_live())
    }

    /// Take the gate: hold it for every request on the surface.
    pub fn lock(&self) -> TargetGuard<'_> {
        TargetGuard {
            target: self,
            gate: self.gate.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}

impl Drop for WaylandSurfaceTarget {
    fn drop(&mut self) {
        let handle = self.handle();
        targets().retain(|(at, weak)| *at != handle && weak.strong_count() > 0);
    }
}

impl std::fmt::Debug for WaylandSurfaceTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaylandSurfaceTarget")
            .field("handle", &format_args!("{:#x}", self.handle()))
            .finish_non_exhaustive()
    }
}

/// The target's lock, held: what may be done with the surface right now.
pub struct TargetGuard<'a> {
    target: &'a WaylandSurfaceTarget,
    gate: MutexGuard<'a, Gate>,
}

impl TargetGuard<'_> {
    /// Requests on the surface are allowed (the shell has not retired it).
    pub fn is_live(&self) -> bool {
        self.gate.live
    }

    /// The `wl_display*`, while live.
    pub fn display(&self) -> Option<*mut c_void> {
        self.gate.live.then_some(self.target.display)
    }

    /// The shell's `wl_surface*`, while live.
    pub fn surface(&self) -> Option<*mut c_void> {
        self.gate.live.then_some(self.target.surface)
    }

    /// No request on the surface from now on: the shell is about to destroy it. Irreversible.
    pub fn retire(&mut self) {
        self.gate.live = false;
    }

    /// The shell surface is now `width` x `height` logical pixels (shell).
    pub fn set_region(&mut self, width: i32, height: i32) {
        self.gate.region = (width, height);
    }

    /// Fit the picture into `picture` (the region's own coordinates), or the whole region with
    /// `None` (shell).
    pub fn set_picture(&mut self, picture: Option<SurfaceBox>) {
        self.gate.picture = picture;
    }

    /// Where the engine fits the picture: the room the shell gave, clipped to the region, or the
    /// whole region.
    pub fn picture_area(&self) -> SurfaceBox {
        let (width, height) = self.gate.region;
        let whole = SurfaceBox {
            x: 0,
            y: 0,
            width,
            height,
        };
        let Some(room) = self.gate.picture else {
            return whole;
        };
        let x0 = room.x.clamp(0, width.max(0));
        let y0 = room.y.clamp(0, height.max(0));
        let x1 = room.x.saturating_add(room.width).clamp(x0, width.max(0));
        let y1 = room.y.saturating_add(room.height).clamp(y0, height.max(0));
        SurfaceBox {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_candidate::{NativeSurface, NativeSurfaceKind};

    fn fake_target() -> Arc<WaylandSurfaceTarget> {
        // SAFETY: never handed to libwayland in these tests.
        unsafe { WaylandSurfaceTarget::new(0x10 as *mut c_void, 0x20 as *mut c_void) }
    }

    /// The handle round-trips through `NativeSurface` to the very same target, and only a target
    /// the shell made resolves: 0 and a foreign address (the GTK shell's `GdkSurface*`) do not.
    #[test]
    fn a_handle_resolves_to_its_own_target_and_nothing_else_does() {
        let target = fake_target();
        let surface = NativeSurface::wayland(target.handle(), 1920, 1080);
        assert_eq!(surface.kind, NativeSurfaceKind::Wayland);
        assert_eq!(surface.handle, target.handle());
        assert!(surface.validate().is_ok());
        let resolved = WaylandSurfaceTarget::resolve(surface.handle).expect("registered");
        assert!(Arc::ptr_eq(&resolved, &target));
        assert!(WaylandSurfaceTarget::resolve(0).is_none());
        let foreign = Box::new(0u64);
        assert!(WaylandSurfaceTarget::resolve(&*foreign as *const u64 as u64).is_none());
    }

    /// A target the shell dropped resolves to nothing; one the engine still holds stays usable.
    #[test]
    fn a_dropped_target_no_longer_resolves() {
        let target = fake_target();
        let handle = target.handle();
        let held = WaylandSurfaceTarget::resolve(handle).expect("registered");
        drop(target);
        assert!(
            WaylandSurfaceTarget::resolve(handle).is_some(),
            "still held"
        );
        drop(held);
        assert!(WaylandSurfaceTarget::resolve(handle).is_none());
    }

    /// The probe's lookup returns live targets only (other tests' targets may be live too).
    #[test]
    fn the_newest_live_target_is_never_a_retired_one() {
        let older = fake_target();
        let newer = fake_target();
        newer.lock().retire();
        let found = WaylandSurfaceTarget::newest_live().expect("the older one is live");
        assert!(!Arc::ptr_eq(&found, &newer));
        assert!(found.lock().is_live());
        drop(older);
    }

    /// Retiring closes the gate for good: no pointer is handed out after it.
    #[test]
    fn a_retired_target_hands_out_no_pointer() {
        let target = fake_target();
        {
            let guard = target.lock();
            assert!(guard.is_live());
            assert_eq!(guard.surface(), Some(0x20 as *mut c_void));
            assert_eq!(guard.display(), Some(0x10 as *mut c_void));
        }
        target.lock().retire();
        let guard = target.lock();
        assert!(!guard.is_live());
        assert_eq!(guard.surface(), None);
        assert_eq!(guard.display(), None);
    }

    /// Retiring waits for a request in flight: the engine's present holds the lock across its
    /// commit, so the shell's retire cannot land in the middle of it.
    #[test]
    fn retiring_waits_for_a_commit_in_flight() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let target = fake_target();
        let committed = Arc::new(AtomicBool::new(false));
        let guard = target.lock();
        let (retiring, done) = {
            let target = Arc::clone(&target);
            let committed = Arc::clone(&committed);
            let (tx, rx) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                target.lock().retire();
                tx.send(committed.load(Ordering::SeqCst)).unwrap();
            });
            (thread, rx)
        };
        std::thread::sleep(crate::timing::Duration::from_millis(20));
        assert!(done.try_recv().is_err(), "retire waited for the lock");
        committed.store(true, Ordering::SeqCst);
        drop(guard);
        assert!(
            done.recv().unwrap(),
            "the commit finished before the retire"
        );
        retiring.join().unwrap();
    }

    /// The picture goes in the room the shell gave, clipped to the region; without one, the whole
    /// region.
    #[test]
    fn the_picture_area_is_the_room_clipped_to_the_region() {
        let target = fake_target();
        let mut guard = target.lock();
        guard.set_region(1000, 600);
        assert_eq!(
            guard.picture_area(),
            SurfaceBox {
                x: 0,
                y: 0,
                width: 1000,
                height: 600
            }
        );
        guard.set_picture(Some(SurfaceBox {
            x: 100,
            y: 50,
            width: 500,
            height: 300,
        }));
        assert_eq!(
            guard.picture_area(),
            SurfaceBox {
                x: 100,
                y: 50,
                width: 500,
                height: 300
            }
        );
        guard.set_picture(Some(SurfaceBox {
            x: -20,
            y: 500,
            width: 2000,
            height: 300,
        }));
        assert_eq!(
            guard.picture_area(),
            SurfaceBox {
                x: 0,
                y: 500,
                width: 1000,
                height: 100
            }
        );
        guard.set_region(0, 0);
        assert!(guard.picture_area().is_empty());
    }
}
