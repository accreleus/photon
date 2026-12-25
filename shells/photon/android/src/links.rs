//! `photon://` links, from the activity to the view. `GpuiActivity` hands each one over on
//! Android's UI thread (the one that started the app from its `onCreate`), and the view takes it on
//! GPUI's. What a link may be, and what it does, is `photon::launch_link`'s and the model's, as on
//! macOS; nothing here reads one.

use std::sync::{LazyLock, Mutex, PoisonError};

use photon::launch_link::{Inbox, LaunchRequest, MAX_LINK};
use photon::wake::{Raised, Wake};

/// One link, as `launch_link::Inbox` keeps one: any app can send thousands.
static WAITING: Mutex<Option<String>> = Mutex::new(None);
static ARRIVED: LazyLock<Wake> = LazyLock::new(Wake::default);

/// Take the activity's links from now on, the one that started the app included.
pub fn follow_activity() {
    gpui_android::packages::deeplink::set_deep_link_handler(Box::new(|mut link| {
        // Too long to be one of ours: enough of it is kept to be refused.
        if link.len() > MAX_LINK {
            link = "photon://".to_owned();
        }
        WAITING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(link);
        ARRIVED.raise();
    }));
}

pub fn take() -> Option<String> {
    WAITING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

/// Resolves once a link may be waiting.
pub fn arrived() -> Raised {
    ARRIVED.raised()
}

/// What the app starts for: the request the waiting link holds, or, `later`, no request and the
/// link itself. A link that is no request is always answered as itself, to be refused once there
/// is a window to say so in.
pub fn startup(later: bool) -> (Option<LaunchRequest>, Option<String>) {
    let inbox = Inbox::default();
    inbox.deliver(take().into_iter().collect());
    let request = if later { None } else { inbox.startup(None) };
    (request, inbox.take())
}
