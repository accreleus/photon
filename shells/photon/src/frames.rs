//! When a host may draw a frame: never while the app is in the background, and what the host's
//! scene life-cycle calls do about it.
//!
//! On iOS and tvOS a frame drawn in the background does nothing useful (nothing is on screen),
//! iOS refuses GPU work from a background app, and on an Apple TV simulator that had never been
//! used, an app backgrounded as it launched failed to resolve any font on its next frame, which
//! GPUI answers with a panic and a frozen window (#340). So the host asks [`Scene::request_frame`]
//! before each frame, and the gate closes when the scene enters the background and opens when it
//! comes back.
//!
//! The decisions live here, not in the C entry points (`apple-mobile`), so that a macOS test can
//! drive them: the entry points only pass what the host handed them to a [`Scene`].

use std::cell::Cell;
use std::rc::Rc;

/// Main thread only.
#[derive(Debug, Default)]
pub struct FrameGate {
    background: Cell<bool>,
}

impl FrameGate {
    /// The scene entered the background: no frame until it comes back.
    pub fn entered_background(&self) {
        self.background.set(true);
    }

    /// The scene is entering the foreground: frames again.
    pub fn entering_foreground(&self) {
        self.background.set(false);
    }

    pub fn may_draw(&self) -> bool {
        !self.background.get()
    }
}

/// What a host's scene calls mean for the app, for one process: the frame gate and the order in
/// which the model is reached. Main thread only. One per process, because the host's scenes come
/// and go inside it.
#[derive(Debug, Default)]
pub struct Scene {
    gate: FrameGate,
    /// Bumped by every scene transition (entering the background, entering the foreground, a new
    /// context). Background work queued at one generation runs only if it is still current when
    /// its turn comes ([`Self::entered_background`]).
    generation: Rc<Cell<u64>>,
}

impl Scene {
    /// A context (a scene's GPUI view) is being created: frames may be drawn for it, whatever an
    /// earlier scene left behind. A scene can be discarded while in the background, which is not
    /// followed by [`Self::entering_foreground`]; the next scene to connect in the same process
    /// would otherwise start with the gate closed and never draw (a permanently black window).
    /// Returns what `create` returns.
    pub fn created<R>(&self, create: impl FnOnce() -> R) -> R {
        self.gate.entering_foreground();
        self.advance();
        create()
    }

    /// A frame is requested by the host's display link: `tick` (the model's, while a session is
    /// on screen) and then `draw`, unless the scene is in the background, when neither runs.
    pub fn request_frame(&self, tick: impl FnOnce(), draw: impl FnOnce()) {
        if !self.gate.may_draw() {
            return;
        }
        tick();
        draw();
    }

    /// The scene entered the background: no frame from now on, and `task` (what the app model
    /// does about it) is handed to `queue` to run later, never inside this call. The host's scene
    /// callback can arrive while the view is being updated, and updating it again from here would
    /// be a second borrow of the same entity: a panic, and across `extern "C"` an abort. `C` is
    /// what the queue gives the task when it runs (GPUI's `AsyncApp`).
    ///
    /// The task runs only if the scene has not moved on by then: a quick return to the foreground
    /// ([`Self::entering_foreground`]) before the queued task's turn makes it stale, and a stale
    /// task is dropped unrun (whatever it owns is dropped with it, so a host's "done" still
    /// fires). Without this a late task would stop controllers and give the idle timer back while
    /// the app is in the foreground again.
    pub fn entered_background<C>(
        &self,
        queue: impl FnOnce(Box<dyn FnOnce(&mut C)>),
        task: impl FnOnce(&mut C) + 'static,
    ) {
        self.gate.entered_background();
        let queued_at = self.advance();
        let generation = Rc::clone(&self.generation);
        queue(Box::new(move |cx| {
            if generation.get() == queued_at {
                task(cx);
            } else {
                crate::log_line!(
                    "photon: the scene came back before its background work ran; skipped"
                );
            }
        }));
    }

    /// The scene is entering the foreground: frames again, and background work still queued is
    /// stale.
    pub fn entering_foreground(&self) {
        self.gate.entering_foreground();
        self.advance();
    }

    /// A scene transition: the new generation.
    fn advance(&self) -> u64 {
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        next
    }

    pub fn may_draw(&self) -> bool {
        self.gate.may_draw()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    /// Work queued for later, as the host's executor holds it.
    type Queued = RefCell<Vec<Box<dyn FnOnce(&mut ())>>>;

    #[test]
    fn no_frame_is_drawn_in_the_background() {
        let gate = FrameGate::default();
        assert!(gate.may_draw(), "a launch in the foreground draws");
        gate.entered_background();
        assert!(!gate.may_draw(), "drew in the background");
        gate.entering_foreground();
        assert!(gate.may_draw(), "no frame after coming back");
    }

    /// What a frame request ran: the model's tick and the draw.
    fn frame(scene: &Scene) -> (u32, u32) {
        let (ticks, draws) = (Cell::new(0), Cell::new(0));
        scene.request_frame(|| ticks.set(ticks.get() + 1), || draws.set(draws.get() + 1));
        (ticks.get(), draws.get())
    }

    /// The frame request consults the gate: in the background neither the tick nor the draw runs.
    #[test]
    fn a_frame_request_in_the_background_neither_ticks_nor_draws() {
        let scene = Scene::default();
        assert_eq!(frame(&scene), (1, 1), "foreground");
        scene.entered_background::<()>(|_| {}, |_| {});
        assert_eq!(frame(&scene), (0, 0), "background");
        scene.entering_foreground();
        assert_eq!(frame(&scene), (1, 1), "back in the foreground");
    }

    /// A scene discarded in the background never hears `entering_foreground`; the next scene
    /// connecting in the same process must still draw.
    #[test]
    fn a_new_context_draws_after_a_scene_was_discarded_in_the_background() {
        let scene = Scene::default();
        scene.entered_background::<()>(|_| {}, |_| {});
        // The scene is discarded here; no `entering_foreground` follows.
        assert_eq!(frame(&scene), (0, 0));
        let made = scene.created(|| "a new context");
        assert_eq!(made, "a new context");
        assert_eq!(frame(&scene), (1, 1), "a new scene stayed black");
    }

    /// The gate is open when `create` runs: a context that draws as it is created sees a scene in
    /// the foreground.
    #[test]
    fn the_gate_is_open_while_a_context_is_created() {
        let scene = Scene::default();
        scene.entered_background::<()>(|_| {}, |_| {});
        assert!(scene.created(|| scene.may_draw()));
    }

    /// What the model does on entering the background is queued, not run inside the call: the
    /// callback can arrive while the view is borrowed, and running it there would borrow it twice.
    #[test]
    fn entering_the_background_queues_the_model_work() {
        let scene = Scene::default();
        let view = Rc::new(RefCell::new(0_u32));
        let queued = Queued::default();
        let borrowed = view.borrow_mut(); // the caller is inside the view's update
        let task_view = Rc::clone(&view);
        scene.entered_background(
            |task| queued.borrow_mut().push(task),
            move |_: &mut ()| *task_view.borrow_mut() += 1,
        );
        assert!(!scene.may_draw(), "the gate closes at once");
        assert_eq!(queued.borrow().len(), 1);
        drop(borrowed);
        assert_eq!(*view.borrow(), 0, "ran before it was queued to run");
        for task in queued.take() {
            task(&mut ());
        }
        assert_eq!(*view.borrow(), 1);
    }

    /// Something a queued task owns, counting its drops (the host's background-task "done").
    struct Owned(Rc<Cell<u32>>);

    impl Drop for Owned {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// Background, then back to the foreground before the queued background work runs: the late
    /// task must not act on a scene that is in the foreground again, and what it owned is still
    /// dropped (the host's background task still ends).
    #[test]
    fn a_quick_return_makes_the_queued_background_work_stale() {
        let scene = Scene::default();
        let queued = Queued::default();
        let ran = Rc::new(Cell::new(0_u32));
        let dropped = Rc::new(Cell::new(0_u32));
        let (task_ran, owned) = (Rc::clone(&ran), Owned(Rc::clone(&dropped)));
        scene.entered_background(
            |task| queued.borrow_mut().push(task),
            move |_: &mut ()| {
                let _owned = &owned;
                task_ran.set(task_ran.get() + 1);
            },
        );
        scene.entering_foreground();
        for task in queued.take() {
            task(&mut ());
        }
        assert_eq!(ran.get(), 0, "stale background work ran in the foreground");
        assert_eq!(
            dropped.get(),
            1,
            "what the stale task owned was not dropped"
        );
        assert!(scene.may_draw());
    }

    /// Background, foreground, background again before anything ran: only the last background
    /// work runs.
    #[test]
    fn only_the_latest_background_work_runs() {
        let scene = Scene::default();
        let queued = Queued::default();
        let ran = Rc::new(RefCell::new(Vec::new()));
        let first = Rc::clone(&ran);
        scene.entered_background(
            |task| queued.borrow_mut().push(task),
            move |_: &mut ()| first.borrow_mut().push(1),
        );
        scene.entering_foreground();
        let second = Rc::clone(&ran);
        scene.entered_background(
            |task| queued.borrow_mut().push(task),
            move |_: &mut ()| second.borrow_mut().push(2),
        );
        for task in queued.take() {
            task(&mut ());
        }
        assert_eq!(*ran.borrow(), vec![2]);
        assert!(!scene.may_draw());
    }
}
