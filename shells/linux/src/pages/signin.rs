//! Sign in to the selected server.
//!
//! The password is read, sent as one `PlayerAction::SignIn`, and dropped. It is never written to
//! disk: the token the policy mints is what persists, and re-posting a stored password on every
//! launch would be both slower and worse — it needs the secret to still be around, and it mints
//! a second token while the first is still live.

use gtk::prelude::*;
use quasar_client_core::player::AuthenticationState;

use crate::app::Intent;

use super::{caption, column, heading, panel, Banner, View};

pub struct SignInPage {
    pub root: gtk::Widget,
    server: gtk::Label,
    email: gtk::Entry,
    password: gtk::PasswordEntry,
    submit: gtk::Button,
    banner: Banner,
}

impl SignInPage {
    pub fn new(intents: async_channel::Sender<Intent>) -> Self {
        let outer = column(16);

        let card = panel(12);
        card.add_css_class("photon-feature");
        card.append(&heading("Sign in", "photon-h1"));

        let server = caption("");
        card.append(&server);

        let email = gtk::Entry::new();
        email.set_placeholder_text(Some("Email"));
        email.set_input_purpose(gtk::InputPurpose::Email);
        card.append(&email);

        let password = gtk::PasswordEntry::new();
        password.set_show_peek_icon(true);
        password.set_placeholder_text(Some("Password"));
        card.append(&password);

        let banner = Banner::new(intents.clone());
        card.append(&banner.widget);

        let submit = gtk::Button::with_label("Sign in");
        submit.add_css_class("photon-primary");
        card.append(&submit);

        let switch = gtk::Button::with_label("Choose a different server");
        switch.add_css_class("photon-quiet");
        card.append(&switch);

        outer.append(&card);

        let page = SignInPage {
            root: outer.upcast(),
            server,
            email,
            password,
            submit,
            banner,
        };

        let send = {
            let intents = intents.clone();
            let email = page.email.clone();
            let password = page.password.clone();
            move || {
                let _ = intents.try_send(Intent::SignIn {
                    email: email.text().to_string(),
                    password: password.text().to_string(),
                });
            }
        };
        let on_submit = send.clone();
        page.submit.connect_clicked(move |_| on_submit());
        // Return in either field submits, which is what every player expects and what an
        // unattended run driving the UI does.
        let on_activate = send.clone();
        page.email.connect_activate(move |_| on_activate());
        page.password.connect_activate(move |_| send());

        switch.connect_clicked(move |_| {
            let _ = intents.try_send(Intent::GoToServers);
        });

        page
    }

    pub fn render(&self, view: &View<'_>) {
        self.server.set_text(&match view.active_server {
            Some(entry) => format!("{} — {}", entry.name, entry.url),
            None => "No server selected".to_owned(),
        });

        let signing_in = matches!(view.state.authentication, AuthenticationState::SigningIn);
        self.submit.set_sensitive(!signing_in && !view.busy);
        self.submit.set_label(if signing_in {
            "Signing in…"
        } else {
            "Sign in"
        });

        // The shell's own notice (a transport or config failure) outranks the policy problem
        // here: a certificate this client refused is the reason sign-in never reached the server,
        // and showing "authentication failed" instead would send the player to check a password
        // that was never the problem.
        match view.notice {
            Some(notice) => self.banner.show(Some(notice), "error"),
            None => self.banner.show_problem(view.state.problem.as_ref()),
        }
    }

    /// Clear the password field. Called when the screen is left, never during a repaint: the
    /// heartbeat repaints twice a second, and clearing there would delete the password out from
    /// under someone still typing it.
    pub fn clear_password(&self) {
        self.password.set_text("");
    }

    /// Put the caret where a player (or an unattended run) will start typing.
    pub fn focus(&self) {
        self.email.grab_focus();
    }
}
