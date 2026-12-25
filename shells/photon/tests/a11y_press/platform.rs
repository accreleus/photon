//! A gpui platform with one window that is never on screen, for tests that need what gpui's own
//! test window leaves out: it takes the accessibility callbacks a window is given
//! (`PlatformWindow::a11y_init`) and keeps the tree it is sent. A test then asks for a press the
//! way every adapter does (AccessKit's on macOS and Linux, `gpui_ios`'s, `gpui_android`'s): through
//! the `action` callback, so gpui's own handling of the request runs.
//!
//! Only public gpui API. What no test here reaches is `unreachable!()`.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::oneshot;
use gpui::accesskit::{Action as A11yAction, ActionRequest, Node, NodeId, TreeId, TreeUpdate};
use gpui::*;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle as RawWindowHandle,
};

/// What gpui gave the window, and what it sent it.
#[derive(Default)]
pub struct Accessibility {
    callbacks: RefCell<Option<A11yCallbacks>>,
    tree: RefCell<Option<TreeUpdate>>,
}

impl Accessibility {
    /// As a screen reader connecting does: gpui builds the tree from the next frame on.
    pub fn connect(&self) {
        let callbacks = self.callbacks.borrow();
        let callbacks = callbacks.as_ref().expect("gpui gave the window callbacks");
        (callbacks.activation)();
    }

    /// The node of the element with this id, in the last tree sent.
    pub fn node(&self, id: &str) -> (NodeId, Node) {
        let tree = self.tree.borrow();
        let tree = tree.as_ref().expect("gpui sent a tree");
        tree.nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(id))
            .unwrap_or_else(|| panic!("no node {id}"))
            .clone()
    }

    /// Whether an adapter offers a press on this element at all.
    pub fn offers_press(&self, id: &str) -> bool {
        self.node(id).1.supports_action(A11yAction::Click)
    }

    /// Ask for a press on the element with this id. gpui answers on its foreground executor.
    pub fn request_press(&self, id: &str) {
        let (target_node, _) = self.node(id);
        let callbacks = self.callbacks.borrow();
        let callbacks = callbacks.as_ref().expect("gpui gave the window callbacks");
        (callbacks.action)(ActionRequest {
            action: A11yAction::Click,
            target_tree: TreeId::ROOT,
            target_node,
            data: None,
        });
    }
}

pub struct OffscreenPlatform {
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
    text: Arc<dyn PlatformTextSystem>,
    atlas: Arc<dyn PlatformAtlas>,
    accessibility: Rc<Accessibility>,
}

impl OffscreenPlatform {
    pub fn new(
        dispatcher: &TestDispatcher,
        text: Arc<dyn PlatformTextSystem>,
        atlas: Arc<dyn PlatformAtlas>,
        accessibility: Rc<Accessibility>,
    ) -> Self {
        let dispatcher = Arc::new(dispatcher.clone());
        Self {
            background: BackgroundExecutor::new(dispatcher.clone()),
            foreground: ForegroundExecutor::new(dispatcher),
            text,
            atlas,
            accessibility,
        }
    }
}

struct Layout;

impl PlatformKeyboardLayout for Layout {
    fn id(&self) -> &str {
        "test"
    }
    fn name(&self) -> &str {
        "test"
    }
}

impl Platform for OffscreenPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.background.clone()
    }
    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground.clone()
    }
    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text.clone()
    }
    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        on_finish_launching();
    }
    fn open_window(
        &self,
        _: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        Ok(Box::new(OffscreenWindow {
            bounds: options.bounds,
            atlas: self.atlas.clone(),
            input_handler: None,
            accessibility: Rc::clone(&self.accessibility),
        }))
    }
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        Vec::new()
    }
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }
    fn active_window(&self) -> Option<AnyWindowHandle> {
        None
    }
    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }
    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(Layout)
    }
    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }
    fn is_cursor_visible(&self) -> bool {
        true
    }
    fn should_auto_hide_scrollbars(&self) -> bool {
        false
    }
    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn quit(&self) {}
    fn activate(&self, _: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}
    fn set_menus(&self, _: Vec<Menu>, _: &Keymap) {}
    fn set_dock_menu(&self, _: Vec<MenuItem>, _: &Keymap) {}
    fn set_cursor_style(&self, _: CursorStyle) {}
    fn hide_cursor_until_mouse_moves(&self) {}
    fn on_displays_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_open_urls(&self, _: Box<dyn FnMut(Vec<String>)>) {}
    fn on_quit(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_reopen(&self, _: Box<dyn FnMut()>) {}
    fn on_system_sleep(&self, _: Box<dyn FnMut()>) {}
    fn on_system_wake(&self, _: Box<dyn FnMut()>) {}
    fn on_app_menu_action(&self, _: Box<dyn FnMut(&dyn Action)>) {}
    fn on_will_open_app_menu(&self, _: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _: Box<dyn FnMut(&dyn Action) -> bool>) {}
    fn on_thermal_state_change(&self, _: Box<dyn FnMut()>) {}
    fn on_keyboard_layout_change(&self, _: Box<dyn FnMut()>) {}

    fn restart(&self, _: Option<PathBuf>, _: Vec<OsString>) {
        unreachable!()
    }
    fn open_url(&self, _: &str) {
        unreachable!()
    }
    fn register_url_scheme(&self, _: &str) -> Task<Result<()>> {
        unreachable!()
    }
    fn prompt_for_paths(
        &self,
        _: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        unreachable!()
    }
    fn prompt_for_new_path(
        &self,
        _: &Path,
        _: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        unreachable!()
    }
    fn reveal_path(&self, _: &Path) {
        unreachable!()
    }
    fn open_with_system(&self, _: &Path) {
        unreachable!()
    }
    fn prevent_idle_sleep(&self, _: &str) -> Task<Result<ActivityGuard>> {
        unreachable!()
    }
    fn app_path(&self) -> Result<PathBuf> {
        unreachable!()
    }
    fn path_for_auxiliary_executable(&self, _: &str) -> Result<PathBuf> {
        unreachable!()
    }
    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        unreachable!()
    }
    fn write_to_clipboard(&self, _: ClipboardItem) {
        unreachable!()
    }
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        unreachable!()
    }
    fn write_to_find_pasteboard(&self, _: ClipboardItem) {
        unreachable!()
    }
    fn write_credentials(&self, _: &str, _: &str, _: &[u8]) -> Task<Result<()>> {
        unreachable!()
    }
    fn read_credentials(&self, _: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        unreachable!()
    }
    fn delete_credentials(&self, _: &str) -> Task<Result<()>> {
        unreachable!()
    }
}

struct OffscreenWindow {
    bounds: Bounds<Pixels>,
    atlas: Arc<dyn PlatformAtlas>,
    input_handler: Option<PlatformInputHandler>,
    accessibility: Rc<Accessibility>,
}

impl HasWindowHandle for OffscreenWindow {
    fn window_handle(&self) -> std::result::Result<RawWindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasDisplayHandle for OffscreenWindow {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl PlatformWindow for OffscreenWindow {
    fn a11y_init(&self, callbacks: A11yCallbacks) {
        *self.accessibility.callbacks.borrow_mut() = Some(callbacks);
    }
    fn a11y_tree_update(&self, tree: TreeUpdate) {
        *self.accessibility.tree.borrow_mut() = Some(tree);
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds)
    }
    fn content_size(&self) -> Size<Pixels> {
        self.bounds.size
    }
    fn scale_factor(&self) -> f32 {
        1.0
    }
    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }
    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }
    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }
    fn is_active(&self) -> bool {
        true
    }
    fn is_hovered(&self) -> bool {
        false
    }
    fn is_maximized(&self) -> bool {
        false
    }
    fn is_fullscreen(&self) -> bool {
        false
    }
    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }
    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }
    fn mouse_position(&self) -> Point<Pixels> {
        Point::default()
    }
    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }
    fn capslock(&self) -> Capslock {
        Capslock::default()
    }
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }
    fn set_input_handler(&mut self, handler: PlatformInputHandler) {
        self.input_handler = Some(handler);
    }
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.input_handler.take()
    }
    fn prompt(
        &self,
        _: PromptLevel,
        _: &str,
        _: Option<&str>,
        _: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }

    fn resize(&mut self, _: Size<Pixels>) {}
    fn activate(&self) {}
    fn set_title(&mut self, _: &str) {}
    fn set_background_appearance(&self, _: WindowBackgroundAppearance) {}
    fn minimize(&self) {}
    fn zoom(&self) {}
    fn toggle_fullscreen(&self) {}
    fn draw(&self, _: &Scene) {}
    fn update_ime_position(&self, _: Bounds<Pixels>) {}
    fn on_request_frame(&self, _: Box<dyn FnMut(RequestFrameOptions)>) {}
    fn on_input(&self, _: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {}
    fn on_active_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_visibility_change(&self, _: Box<dyn FnMut(WindowVisibility)>) {}
    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_resize(&self, _: Box<dyn FnMut(Size<Pixels>, f32)>) {}
    fn on_moved(&self, _: Box<dyn FnMut()>) {}
    fn on_display_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_should_close(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_hit_test_window_control(&self, _: Box<dyn FnMut() -> Option<WindowControlArea>>) {}
    fn on_close(&self, _: Box<dyn FnOnce()>) {}
    fn on_appearance_changed(&self, _: Box<dyn FnMut()>) {}
}
