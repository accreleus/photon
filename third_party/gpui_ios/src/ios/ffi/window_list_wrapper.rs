// Derived from gpui-mobile, Apache-2.0; modified, see PHOTON.md.

pub(crate) struct WindowListWrapper(
    pub(crate) std::cell::UnsafeCell<Vec<*const super::super::window::IosWindow>>,
);

unsafe impl Send for WindowListWrapper {}

unsafe impl Sync for WindowListWrapper {}
