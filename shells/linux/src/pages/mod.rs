//! The five screens, and the small shared vocabulary they render with.
//!
//! Every page is passive. It renders a [`View`] and emits [`crate::app::Intent`]s; it never
//! dispatches an action, never touches the network, and never decides what screen comes next.
//! That keeps the whole shell's behaviour derivable from one place — `app.rs`'s intent loop —
//! and means a page cannot disagree with the policy snapshot that produced it.

pub mod details;
pub mod library;
pub mod servers;
pub mod session;
pub mod signin;

use gtk::prelude::*;
use quasar_client_core::player::{PlayerProblem, PlayerState, ProblemKind};

use crate::config::ServerEntry;

/// Everything the pages render from, assembled once per repaint.
pub struct View<'a> {
    pub state: &'a PlayerState,
    pub servers: &'a [ServerEntry],
    pub active_server: Option<&'a ServerEntry>,
    /// A user-initiated action is in flight.
    pub busy: bool,
    /// A shell-level message that is not a policy problem — a config file that would not save, a
    /// certificate probe that failed, a refused certificate, the dev-login refusal.
    pub notice: Option<&'a str>,
    /// A server whose certificate has changed since it was pinned, and the fingerprint it now
    /// presents, awaiting the player's decision. The server list turns this into a row-level
    /// "trust the new certificate" affordance.
    pub pending_repin: Option<&'a (uuid::Uuid, String)>,
}

/// A titled vertical box with the v3 panel treatment.
pub fn panel(spacing: i32) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    container.add_css_class("photon-panel");
    container
}

pub fn heading(text: &str, level: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(level);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

pub fn body(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("photon-body");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

pub fn caption(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("photon-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

pub fn mono(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("photon-mono");
    label.set_xalign(0.0);
    label.set_selectable(true);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::Char);
    label
}

/// One banner widget, reused across repaints so the page does not rebuild its tree to change a
/// message.
///
/// It carries its own Dismiss button. A policy problem is deliberately **sticky** — it survives
/// the heartbeat so the player actually sees it — which means something has to be able to clear
/// it, and until this button existed nothing did: `PlayerAction::DismissProblem` had no way to
/// be reached from the UI at all. The same button clears the shell's own notices, because from
/// the player's side there is one message and one way to make it go away.
pub struct Banner {
    pub widget: gtk::Box,
    label: gtk::Label,
}

impl Banner {
    pub fn new(intents: async_channel::Sender<crate::app::Intent>) -> Self {
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_hexpand(true);

        let dismiss = gtk::Button::with_label("Dismiss");
        dismiss.add_css_class("photon-quiet");
        dismiss.set_valign(gtk::Align::Center);
        dismiss.connect_clicked(move |_| {
            let _ = intents.try_send(crate::app::Intent::DismissProblem);
        });

        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        widget.add_css_class("photon-banner");
        widget.append(&label);
        widget.append(&dismiss);
        widget.set_visible(false);

        Banner { widget, label }
    }

    /// Show `text` with one of `error` / `warning` / `info`, or hide the banner entirely.
    pub fn show(&self, text: Option<&str>, kind: &str) {
        match text {
            Some(text) if !text.is_empty() => {
                for class in ["error", "warning", "info"] {
                    self.widget.remove_css_class(class);
                }
                self.widget.add_css_class(kind);
                self.label.set_text(text);
                self.widget.set_visible(true);
            }
            _ => self.widget.set_visible(false),
        }
    }

    /// The policy's sticky problem, which survives the heartbeat so the player actually sees it.
    /// A session the server ended for a reason (a revoked entitlement) is a notice, not an error
    /// (ACC-129).
    pub fn show_problem(&self, problem: Option<&PlayerProblem>) {
        let tone = match problem.map(|problem| &problem.kind) {
            Some(ProblemKind::SessionEnded) => "info",
            _ => "error",
        };
        self.show(problem.map(|problem| problem.message.as_str()), tone);
    }
}

/// A scrolling page body with sane margins at any window size.
pub fn scroller(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(child));
    scroller
}

/// The standard page column: centred, capped width, v3 spacing.
pub fn column(spacing: i32) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    container.set_margin_top(24);
    container.set_margin_bottom(24);
    container.set_margin_start(24);
    container.set_margin_end(24);
    container.set_halign(gtk::Align::Center);
    container.set_hexpand(true);
    container.set_size_request(560, -1);
    container
}
