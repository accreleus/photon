//! Server list and add-server, including the transport-trust decision.
//!
//! The trust decision is the point of this screen. A player adding a private Quasar deployment
//! is being asked to accept a certificate no public authority vouches for, so the screen does
//! three things before it will let them: it reads back what the server actually presents, it
//! says whether the system already trusts it, and it makes the acceptance an explicit,
//! per-server tick — never a default and never a global switch.

use gtk::prelude::*;
use uuid::Uuid;

use crate::app::Intent;
use crate::config::ServerEntry;
use crate::tls::{format_fingerprint, ServerProbe};

use super::{body, caption, column, heading, mono, panel, scroller, Banner, View};

/// The outcome of the last certificate probe, as the page renders it.
pub enum ProbeState {
    /// No probe has run for the address currently typed.
    Idle,
    Running,
    Done(Box<ServerProbe>),
    Failed(String),
}

pub struct ServersPage {
    pub root: gtk::Widget,
    list: gtk::ListBox,
    name: gtk::Entry,
    address: gtk::Entry,
    check_button: gtk::Button,
    add_button: gtk::Button,
    trust_summary: gtk::Label,
    fingerprint: gtk::Label,
    pin_choice: gtk::CheckButton,
    http_choice: gtk::CheckButton,
    banner: Banner,
    intents: async_channel::Sender<Intent>,
    /// What the saved-server list currently shows, so a repaint that changes nothing does not
    /// rebuild rows out from under a click.
    list_signature: std::cell::RefCell<String>,
    /// Whether the player *must* tick "trust exactly this certificate" before Add is available —
    /// true only when the system trust store does not already accept the server.
    pin_required: std::rc::Rc<std::cell::Cell<bool>>,
    /// The fingerprint the last successful probe read, which is what a tick of `pin_choice`
    /// actually pins. Held here so the Add handler cannot pin a fingerprint from a *different*
    /// address than the one still in the entry.
    probed: std::rc::Rc<std::cell::RefCell<Option<(String, String)>>>,
}

impl ServersPage {
    pub fn new(intents: async_channel::Sender<Intent>) -> Self {
        let outer = column(24);

        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("photon-panel");

        let saved = panel(12);
        saved.append(&heading("Servers", "photon-h2"));
        saved.append(&list);

        let form = panel(12);
        form.append(&heading("Add a server", "photon-h3"));

        let name = gtk::Entry::new();
        name.set_placeholder_text(Some("Name (e.g. Home)"));
        let address = gtk::Entry::new();
        address.set_placeholder_text(Some("Address (e.g. quasar.example.com:8443)"));
        form.append(&name);
        form.append(&address);

        let check_button = gtk::Button::with_label("Check this server");
        check_button.add_css_class("photon-quiet");
        form.append(&check_button);

        let trust_summary = gtk::Label::new(None);
        trust_summary.set_xalign(0.0);
        trust_summary.set_wrap(true);
        trust_summary.set_visible(false);
        form.append(&trust_summary);

        let fingerprint = mono("");
        fingerprint.set_visible(false);
        form.append(&fingerprint);

        let pin_choice = gtk::CheckButton::with_label("Trust exactly this certificate");
        pin_choice.set_visible(false);
        form.append(&pin_choice);
        form.append(&caption(
            "Pinning records this certificate's fingerprint. Later connections must present the \
             same certificate — the certificate authorities are not consulted, and there is no \
             way to skip the check.",
        ));

        let http_choice =
            gtk::CheckButton::with_label("Connect over plain HTTP, without encryption");
        http_choice.set_visible(false);
        form.append(&http_choice);

        let banner = Banner::new(intents.clone());
        form.append(&banner.widget);

        let add_button = gtk::Button::with_label("Add server");
        add_button.add_css_class("photon-primary");
        add_button.set_sensitive(false);
        form.append(&add_button);

        outer.append(&saved);
        outer.append(&form);

        let page = ServersPage {
            root: scroller(&outer).upcast(),
            list,
            name,
            address,
            check_button,
            add_button,
            trust_summary,
            fingerprint,
            pin_choice,
            http_choice,
            banner,
            intents,
            list_signature: std::cell::RefCell::new(String::new()),
            pin_required: std::rc::Rc::new(std::cell::Cell::new(false)),
            probed: std::rc::Rc::new(std::cell::RefCell::new(None)),
        };
        page.wire();
        page
    }

    fn wire(&self) {
        let intents = self.intents.clone();
        let address = self.address.clone();
        self.check_button.connect_clicked(move |_| {
            let _ = intents.try_send(Intent::ProbeServer {
                url: address.text().to_string(),
            });
        });

        // Editing the address invalidates whatever the last probe found. Leaving a stale
        // fingerprint on screen while the player retypes the host is how the wrong certificate
        // gets pinned.
        let reset = {
            let trust_summary = self.trust_summary.clone();
            let fingerprint = self.fingerprint.clone();
            let pin_choice = self.pin_choice.clone();
            let http_choice = self.http_choice.clone();
            let add_button = self.add_button.clone();
            let pin_required = std::rc::Rc::clone(&self.pin_required);
            move || {
                pin_required.set(false);
                trust_summary.set_visible(false);
                fingerprint.set_visible(false);
                pin_choice.set_visible(false);
                pin_choice.set_active(false);
                http_choice.set_visible(false);
                http_choice.set_active(false);
                add_button.set_sensitive(false);
            }
        };
        self.address.connect_changed(move |_| reset());

        let intents = self.intents.clone();
        let name = self.name.clone();
        let address = self.address.clone();
        let pin_choice = self.pin_choice.clone();
        let http_choice = self.http_choice.clone();
        let probed = std::rc::Rc::clone(&self.probed);
        self.add_button.connect_clicked(move |_| {
            let url = address.text().to_string();
            let pin = if pin_choice.is_active() {
                probed
                    .borrow()
                    .as_ref()
                    .filter(|(probed_url, _)| probed_url == &url)
                    .map(|(_, fingerprint)| fingerprint.clone())
            } else {
                None
            };
            let _ = intents.try_send(Intent::AddServer {
                name: name.text().to_string(),
                url,
                pin,
                allow_http: http_choice.is_active(),
            });
        });

        // Both acknowledgements gate the Add button, so an unresolved trust question cannot be
        // clicked past.
        let add_button = self.add_button.clone();
        let http_choice = self.http_choice.clone();
        let pin_choice = self.pin_choice.clone();
        let pin_required = std::rc::Rc::clone(&self.pin_required);
        let recompute = move |pin: &gtk::CheckButton, http: &gtk::CheckButton| {
            // Pinning is *required* only for a certificate the system does not already accept.
            // For a normally-issued one it is an offer, and unticking it must not disable Add.
            let pin_ok = !pin_required.get() || pin.is_active();
            let http_ok = !http.is_visible() || http.is_active();
            add_button.set_sensitive(pin_ok && http_ok);
        };
        let recompute_pin = recompute.clone();
        let http_for_pin = http_choice.clone();
        pin_choice.connect_toggled(move |pin| recompute_pin(pin, &http_for_pin));
        let pin_for_http = pin_choice.clone();
        http_choice.connect_toggled(move |http| recompute(&pin_for_http, http));
    }

    /// Render the probe outcome, and decide which acknowledgement (if any) the player owes.
    pub fn set_probe(&self, url: &str, state: &ProbeState) {
        match state {
            ProbeState::Idle => {
                self.trust_summary.set_visible(false);
                self.fingerprint.set_visible(false);
            }
            ProbeState::Running => {
                self.trust_summary.set_text("Checking the server…");
                self.trust_summary.set_visible(true);
                self.fingerprint.set_visible(false);
                self.add_button.set_sensitive(false);
            }
            ProbeState::Failed(error) => {
                *self.probed.borrow_mut() = None;
                self.trust_summary.set_text(error);
                self.trust_summary.remove_css_class("photon-trusted");
                self.trust_summary.add_css_class("photon-untrusted");
                self.trust_summary.set_visible(true);
                self.fingerprint.set_visible(false);
                self.pin_choice.set_visible(false);
                self.http_choice.set_visible(false);
                self.add_button.set_sensitive(false);
            }
            ProbeState::Done(probe) => self.render_probe(url, probe),
        }
    }

    fn render_probe(&self, url: &str, probe: &ServerProbe) {
        self.trust_summary.set_visible(true);
        self.trust_summary.remove_css_class("photon-trusted");
        self.trust_summary.remove_css_class("photon-untrusted");

        if !probe.encrypted {
            *self.probed.borrow_mut() = None;
            self.pin_required.set(false);
            self.trust_summary.set_text(
                "This address is plain HTTP. Your sign-in and everything you do is sent \
                 unencrypted, and anyone on the network can read or change it. Only continue on a \
                 network you control.",
            );
            self.trust_summary.add_css_class("photon-untrusted");
            self.fingerprint.set_visible(false);
            self.pin_choice.set_visible(false);
            self.http_choice.set_visible(true);
            self.add_button.set_sensitive(self.http_choice.is_active());
            return;
        }

        self.http_choice.set_visible(false);
        self.http_choice.set_active(false);

        let Some(leaf) = probe.leaf.as_ref() else {
            *self.probed.borrow_mut() = None;
            self.pin_required.set(true);
            self.trust_summary
                .set_text("The server completed a handshake but presented no certificate.");
            self.trust_summary.add_css_class("photon-untrusted");
            self.fingerprint.set_visible(false);
            self.pin_choice.set_visible(false);
            self.add_button.set_sensitive(false);
            return;
        };

        *self.probed.borrow_mut() = Some((url.to_owned(), leaf.sha256.clone()));
        self.fingerprint.set_text(&format_fingerprint(&leaf.sha256));
        self.fingerprint.set_visible(true);
        self.pin_choice.set_visible(true);

        if probe.system_trusted {
            self.trust_summary.set_text(&format!(
                "This server's certificate is trusted by your system ({} certificate{} \
                 presented). Pinning it is optional.",
                leaf.chain_length,
                if leaf.chain_length == 1 { "" } else { "s" },
            ));
            self.trust_summary.add_css_class("photon-trusted");
            // The choice is genuinely optional here, so Add is available either way.
            self.pin_required.set(false);
            self.pin_choice.set_sensitive(true);
            self.add_button.set_sensitive(true);
        } else {
            self.trust_summary.set_text(
                "Your system does not trust this server's certificate. Compare the fingerprint \
                 below against the one the server's operator gave you, then trust it explicitly.",
            );
            self.trust_summary.add_css_class("photon-untrusted");
            // Nothing vouches for this certificate but the player, so the tick is mandatory.
            self.pin_required.set(true);
            self.pin_choice.set_sensitive(true);
            self.add_button.set_sensitive(self.pin_choice.is_active());
        }
    }

    pub fn render(&self, view: &View<'_>) {
        self.banner.show(view.notice, "error");

        // The leading count keeps "no servers at all" distinguishable from the never-rendered
        // initial state, so the empty-list message is built once rather than on every heartbeat.
        let signature = std::iter::once(format!("{}#", view.servers.len()))
            .chain(view.servers.iter().map(|entry| {
                format!(
                    "{}|{}|{}|{}|{}",
                    entry.id,
                    entry.name,
                    entry.url,
                    entry.allows_insecure_http,
                    entry.pinned_sha256.as_deref().unwrap_or("-"),
                )
            }))
            .chain(
                view.active_server
                    .map(|entry| format!("active:{}", entry.id)),
            )
            // A pending certificate decision adds a button to one row, so it is part of what
            // "the list currently shows" and has to invalidate the signature.
            .chain(
                view.pending_repin
                    .map(|(id, fingerprint)| format!("repin:{id}:{fingerprint}")),
            )
            .collect::<Vec<_>>()
            .join(",");
        if *self.list_signature.borrow() == signature {
            return;
        }
        *self.list_signature.borrow_mut() = signature;

        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        if view.servers.is_empty() {
            let empty = body("No servers yet. Add the address your Quasar operator gave you.");
            empty.set_margin_top(12);
            empty.set_margin_bottom(12);
            empty.set_margin_start(12);
            empty.set_margin_end(12);
            self.list.append(&empty);
            return;
        }
        for entry in view.servers {
            self.list
                .append(&self.row(entry, view.active_server, view.pending_repin));
        }
    }

    fn row(
        &self,
        entry: &ServerEntry,
        active: Option<&ServerEntry>,
        pending_repin: Option<&(Uuid, String)>,
    ) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_margin_top(8);
        row.set_margin_bottom(8);
        row.set_margin_start(12);
        row.set_margin_end(12);

        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let title = heading(&entry.name, "photon-h3");
        text.append(&title);
        text.append(&caption(&entry.url));
        text.append(&trust_label(entry));
        row.append(&text);

        if active.map(|active| active.id) == Some(entry.id) {
            let current = gtk::Label::new(Some("Selected"));
            current.add_css_class("photon-pill");
            current.set_valign(gtk::Align::Center);
            row.append(&current);
        } else {
            let connect = gtk::Button::with_label("Connect");
            connect.add_css_class("photon-primary");
            connect.set_valign(gtk::Align::Center);
            let intents = self.intents.clone();
            let id = entry.id;
            connect.connect_clicked(move |_| {
                let _ = intents.try_send(Intent::SelectServer(id));
            });
            row.append(&connect);
        }

        // The remedy for a rotated certificate. Without it, a server whose certificate changed
        // could only be recovered by deleting it — which also deletes the sign-in — and adding it
        // back, which is a lot of collateral damage for a routine renewal.
        if entry.is_https() {
            let recheck = gtk::Button::with_label("Check certificate");
            recheck.add_css_class("photon-quiet");
            recheck.set_valign(gtk::Align::Center);
            let intents = self.intents.clone();
            let id = entry.id;
            recheck.connect_clicked(move |_| {
                let _ = intents.try_send(Intent::RecheckServer(id));
            });
            row.append(&recheck);
        }

        // Only after a check has actually read a fingerprint, and only for this row's server:
        // the acceptance is of a specific certificate the player has just been shown, not a
        // standing "trust whatever turns up".
        if let Some((pending_id, _)) = pending_repin.filter(|(id, _)| *id == entry.id) {
            let accept = gtk::Button::with_label("Trust the new certificate");
            accept.add_css_class("photon-primary");
            accept.set_valign(gtk::Align::Center);
            let intents = self.intents.clone();
            let id = *pending_id;
            accept.connect_clicked(move |_| {
                let _ = intents.try_send(Intent::AcceptCertificate(id));
            });
            row.append(&accept);
        }

        let remove = gtk::Button::with_label("Remove");
        remove.add_css_class("photon-destructive");
        remove.set_valign(gtk::Align::Center);
        let intents = self.intents.clone();
        let id: Uuid = entry.id;
        remove.connect_clicked(move |_| {
            let _ = intents.try_send(Intent::RemoveServer(id));
        });
        row.append(&remove);

        row
    }
}

/// One line saying exactly what this client will and will not accept from a server.
fn trust_label(entry: &ServerEntry) -> gtk::Label {
    let label = match (&entry.pinned_sha256, entry.is_https()) {
        (Some(pin), _) => {
            let short: String = pin.chars().take(16).collect();
            let label = caption(&format!(
                "Pinned certificate {}…",
                format_fingerprint(&short)
            ));
            label.add_css_class("photon-trusted");
            label
        }
        (None, true) => caption("System certificate authorities"),
        (None, false) => {
            let label = caption("Plain HTTP — not encrypted");
            label.add_css_class("photon-untrusted");
            label
        }
    };
    label
}
