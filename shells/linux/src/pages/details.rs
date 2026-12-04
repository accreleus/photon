//! One app, its launch profiles, and the launch button.
//!
//! Ineligible profiles are shown **disabled with the server's reasons**, not hidden: the point of
//! the eligibility verdict is that the player learns why a tier is out of reach, and a hidden row
//! teaches nothing. The recommendation is the server's too — this screen never ranks profiles
//! itself.

use gtk::prelude::*;
use quasar_client_core::player::{LibraryItem, LibraryState, ProfileOption, ProfilesState};
use uuid::Uuid;

use crate::app::Intent;

use super::{body, caption, column, heading, panel, scroller, Banner, View};

pub struct DetailsPage {
    pub root: gtk::Widget,
    title: gtk::Label,
    description: gtk::Label,
    profiles: gtk::Box,
    microphone: gtk::CheckButton,
    launch: gtk::Button,
    banner: Banner,
    intents: async_channel::Sender<Intent>,
    /// The profile the player has picked, or `None` for "let the server decide".
    selected: std::rc::Rc<std::cell::RefCell<Option<String>>>,
    /// The app this screen is currently showing.
    app_id: std::rc::Rc<std::cell::Cell<Option<Uuid>>>,
    /// Identifies the profile list currently on screen. The heartbeat repaints twice a second,
    /// and rebuilding a radio group that often fights the player's own clicks — so the rows are
    /// rebuilt only when the verdicts themselves change.
    profiles_signature: std::cell::RefCell<String>,
}

impl DetailsPage {
    pub fn new(intents: async_channel::Sender<Intent>) -> Self {
        let outer = column(16);

        let back = gtk::Button::with_label("Back to library");
        back.add_css_class("photon-quiet");
        back.set_halign(gtk::Align::Start);
        outer.append(&back);

        let card = panel(12);
        let title = heading("", "photon-h1");
        card.append(&title);
        let description = body("");
        card.append(&description);

        card.append(&heading("Stream quality", "photon-h3"));
        let profiles = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.append(&profiles);

        let microphone = gtk::CheckButton::with_label("Send my microphone");
        card.append(&microphone);
        card.append(&caption(
            "The microphone rides the session's only audio offer, so a session started without \
             it cannot gain one later.",
        ));

        let banner = Banner::new(intents.clone());
        card.append(&banner.widget);

        let launch = gtk::Button::with_label("Launch");
        launch.add_css_class("photon-primary");
        card.append(&launch);

        outer.append(&card);

        let page = DetailsPage {
            root: scroller(&outer).upcast(),
            title,
            description,
            profiles,
            microphone,
            launch,
            banner,
            intents,
            selected: std::rc::Rc::new(std::cell::RefCell::new(None)),
            app_id: std::rc::Rc::new(std::cell::Cell::new(None)),
            profiles_signature: std::cell::RefCell::new(String::new()),
        };

        let intents = page.intents.clone();
        back.connect_clicked(move |_| {
            let _ = intents.try_send(Intent::CloseDetails);
        });

        let intents = page.intents.clone();
        let selected = std::rc::Rc::clone(&page.selected);
        let app_id = std::rc::Rc::clone(&page.app_id);
        let microphone = page.microphone.clone();
        page.launch.connect_clicked(move |_| {
            let Some(app_id) = app_id.get() else {
                return;
            };
            let _ = intents.try_send(Intent::Launch {
                app_id,
                profile_id: selected.borrow().clone(),
                microphone: microphone.is_active(),
            });
        });

        page
    }

    /// Point the screen at an app. Resets the profile choice, because a profile id is only
    /// meaningful for the app it was offered against.
    pub fn show_app(&self, app_id: Uuid) {
        self.app_id.set(Some(app_id));
        *self.selected.borrow_mut() = None;
        // Force the next render to rebuild: the same profile list means something different for
        // a different app.
        self.profiles_signature.borrow_mut().clear();
    }

    pub fn render(&self, view: &View<'_>) {
        let Some(app_id) = self.app_id.get() else {
            return;
        };
        let item = match &view.state.library {
            LibraryState::Ready { items, .. } => {
                items.iter().find(|item| item.id == app_id).cloned()
            }
            _ => None,
        };

        match item {
            Some(item) => self.render_app(&item),
            None => {
                // The library reloaded and this app is gone. Say so rather than showing a Launch
                // button for something the server no longer offers.
                self.title.set_text("This app is no longer in your library");
                self.description.set_text("");
                self.launch.set_sensitive(false);
            }
        }

        self.render_profiles(&view.state.profiles);
        match view.notice {
            Some(notice) => self.banner.show(Some(notice), "error"),
            None => self.banner.show_problem(view.state.problem.as_ref()),
        }
    }

    fn render_app(&self, item: &LibraryItem) {
        self.title.set_text(&item.name);
        self.description.set_text(&item.description);
        self.launch.set_sensitive(true);
    }

    fn render_profiles(&self, state: &ProfilesState) {
        let signature = profiles_signature(state);
        if *self.profiles_signature.borrow() == signature {
            return;
        }
        *self.profiles_signature.borrow_mut() = signature;

        while let Some(child) = self.profiles.first_child() {
            self.profiles.remove(&child);
        }

        // "Let the server choose" is always available and always first: it is what a launch with
        // no `profile_id` does, and it is the right default for a player who does not want to
        // reason about tiers.
        let automatic = gtk::CheckButton::with_label("Recommended for this device");
        automatic.set_active(self.selected.borrow().is_none());
        let selected = std::rc::Rc::clone(&self.selected);
        automatic.connect_toggled(move |button| {
            if button.is_active() {
                *selected.borrow_mut() = None;
            }
        });
        self.profiles.append(&automatic);

        match state {
            ProfilesState::Unloaded | ProfilesState::Loading => {
                self.profiles.append(&caption(
                    "Checking which stream tiers this device can sustain…",
                ));
            }
            ProfilesState::Failed => {
                self.profiles.append(&caption(
                    "Stream tiers could not be loaded; the server will pick one for you.",
                ));
            }
            ProfilesState::Ready(profiles) => {
                for profile in profiles {
                    self.profiles.append(&self.profile_row(profile, &automatic));
                }
            }
        }
    }

    fn profile_row(&self, profile: &ProfileOption, group: &gtk::CheckButton) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 2);

        let label = if profile.recommended {
            format!("{} — recommended", profile.name)
        } else {
            profile.name.clone()
        };
        let choice = gtk::CheckButton::with_label(&label);
        choice.set_group(Some(group));
        choice.set_sensitive(profile.eligible);
        choice.set_active(self.selected.borrow().as_deref() == Some(profile.id.as_str()));

        let selected = std::rc::Rc::clone(&self.selected);
        let id = profile.id.clone();
        choice.connect_toggled(move |button| {
            if button.is_active() {
                *selected.borrow_mut() = Some(id.clone());
            }
        });
        row.append(&choice);

        // The server's reasons, verbatim. Paraphrasing them here would put this shell in the
        // business of explaining an eligibility decision it did not make.
        if !profile.eligible {
            for reason in &profile.reasons {
                let reason = caption(reason);
                reason.set_margin_start(28);
                row.append(&reason);
            }
        }
        row
    }
}

/// A cheap identity for the rendered profile list: the state it is in, plus every id and
/// verdict. Two renders with the same signature would produce byte-identical rows.
fn profiles_signature(state: &ProfilesState) -> String {
    match state {
        ProfilesState::Unloaded => "unloaded".to_owned(),
        ProfilesState::Loading => "loading".to_owned(),
        ProfilesState::Failed => "failed".to_owned(),
        ProfilesState::Ready(profiles) => {
            let mut signature = String::from("ready");
            for profile in profiles {
                signature.push('|');
                signature.push_str(&profile.id);
                signature.push(if profile.eligible { '+' } else { '-' });
                signature.push(if profile.recommended { '*' } else { '.' });
                signature.push_str(&profile.reasons.join(";"));
            }
            signature
        }
    }
}
