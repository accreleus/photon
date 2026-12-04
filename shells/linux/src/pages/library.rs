//! The library grid, plus the "continue playing" rail of sessions this account already has
//! running.
//!
//! Both lists come straight from the policy snapshot. The shell does not fetch them, does not
//! decide which resumable sessions are offerable (policy filters that), and does not order any
//! protocol step to render them — it filters the already-loaded list by the search box, which is
//! a view concern and nothing more.
//!
//! Cover art is deliberately not fetched. `LibraryItem::cover_url` is an HTTP URL on the same
//! (possibly privately-certified) control plane, and downloading it would mean a second
//! image-loading transport with its own trust story. The tile shows the app's initial until
//! artwork gets its own ticket.

use gtk::prelude::*;
use quasar_client_core::player::{
    LibraryItem, LibraryState, PlaybackPhase, SessionRecord, StreamDescription,
};

use crate::app::Intent;

use super::{body, caption, heading, scroller, Banner, View};

pub struct LibraryPage {
    pub root: gtk::Widget,
    search: gtk::SearchEntry,
    account: gtk::Label,
    status: gtk::Label,
    resumable_title: gtk::Label,
    resumable: gtk::Box,
    grid: gtk::FlowBox,
    banner: Banner,
    intents: async_channel::Sender<Intent>,
    /// What the grid and the rail currently show. The heartbeat repaints twice a second;
    /// rebuilding the tiles that often would reset the scroll position under the player's hands,
    /// so the widget trees are rebuilt only when their content actually changes.
    grid_signature: std::cell::RefCell<String>,
    rail_signature: std::cell::RefCell<String>,
}

impl LibraryPage {
    pub fn new(intents: async_channel::Sender<Intent>) -> Self {
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 16);
        outer.set_margin_top(16);
        outer.set_margin_bottom(16);
        outer.set_margin_start(24);
        outer.set_margin_end(24);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let account = heading("", "photon-h2");
        account.set_hexpand(true);
        top.append(&account);

        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search"));
        search.set_width_chars(24);
        top.append(&search);

        let refresh = gtk::Button::with_label("Refresh");
        refresh.add_css_class("photon-quiet");
        top.append(&refresh);
        outer.append(&top);

        let banner = Banner::new(intents.clone());
        outer.append(&banner.widget);

        let resumable_title = heading("Continue playing", "photon-h3");
        resumable_title.set_visible(false);
        outer.append(&resumable_title);
        let resumable = gtk::Box::new(gtk::Orientation::Vertical, 8);
        resumable.set_visible(false);
        outer.append(&resumable);

        let status = body("");
        outer.append(&status);

        let grid = gtk::FlowBox::new();
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_homogeneous(true);
        grid.set_column_spacing(16);
        grid.set_row_spacing(16);
        grid.set_min_children_per_line(2);
        grid.set_max_children_per_line(8);
        grid.set_valign(gtk::Align::Start);
        outer.append(&scroller(&grid));

        let page = LibraryPage {
            root: outer.upcast(),
            search,
            account,
            status,
            resumable_title,
            resumable,
            grid,
            banner,
            intents,
            grid_signature: std::cell::RefCell::new(String::new()),
            rail_signature: std::cell::RefCell::new(String::new()),
        };

        let intents = page.intents.clone();
        refresh.connect_clicked(move |_| {
            let _ = intents.try_send(Intent::RefreshLibrary);
        });
        // Retyping re-filters the already-loaded list; nothing here talks to the server.
        let intents = page.intents.clone();
        page.search.connect_search_changed(move |_| {
            let _ = intents.try_send(Intent::Repaint);
        });

        page
    }

    pub fn render(&self, view: &View<'_>) {
        self.account
            .set_text(&match view.state.authentication.account() {
                Some(account) => format!("{}'s library", account.username),
                None => "Library".to_owned(),
            });

        match view.notice {
            Some(notice) => self.banner.show(Some(notice), "error"),
            None => match view.state.compatibility_warning.as_deref() {
                Some(warning) if view.state.problem.is_none() => {
                    self.banner.show(Some(warning), "warning")
                }
                _ => self.banner.show_problem(view.state.problem.as_ref()),
            },
        }

        self.render_resumable(&view.state.resumable_sessions);

        let query = self.search.text().to_string().to_lowercase();
        match &view.state.library {
            LibraryState::Unloaded | LibraryState::Loading => {
                self.set_status("Loading your library…")
            }
            LibraryState::Failed => self
                .set_status("Your library could not be loaded. Check the server and try Refresh."),
            LibraryState::Ready { items, .. } => {
                let matching: Vec<&LibraryItem> =
                    items.iter().filter(|item| matches(item, &query)).collect();
                if matching.is_empty() {
                    self.set_status(if items.is_empty() {
                        "This server has no apps you can launch."
                    } else {
                        "No apps match your search."
                    });
                } else {
                    self.status.set_visible(false);
                }
                self.render_grid(&matching);
            }
        }
    }

    fn set_status(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(true);
        if !self.grid_signature.borrow().is_empty() {
            self.grid_signature.borrow_mut().clear();
            self.clear_grid();
        }
    }

    fn clear_grid(&self) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
    }

    fn render_grid(&self, items: &[&LibraryItem]) {
        let mut signature = String::with_capacity(items.len() * 37);
        for item in items {
            signature.push_str(&item.id.to_string());
            signature.push(',');
        }
        if *self.grid_signature.borrow() == signature {
            return;
        }
        *self.grid_signature.borrow_mut() = signature;

        self.clear_grid();
        for item in items {
            self.grid.append(&self.tile(item));
        }
    }

    fn tile(&self, item: &LibraryItem) -> gtk::Button {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);

        // A stand-in for cover art: the app's initial on the raised surface, at the aspect ratio
        // a real cover will occupy, so introducing artwork later does not reflow the grid.
        let art = gtk::Label::new(Some(
            &item
                .name
                .chars()
                .next()
                .map(|initial| initial.to_uppercase().to_string())
                .unwrap_or_default(),
        ));
        art.add_css_class("photon-h1");
        art.set_size_request(-1, 140);
        art.set_vexpand(false);
        content.append(&art);

        let title = body(&item.name);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_lines(2);
        content.append(&title);

        if let Some(pill) = spec_pill(item.advertised_stream.as_ref()) {
            let label = gtk::Label::new(Some(&pill));
            label.add_css_class("photon-pill");
            label.set_halign(gtk::Align::Start);
            content.append(&label);
        }

        let button = gtk::Button::new();
        button.set_child(Some(&content));
        button.add_css_class("photon-card");
        button.set_tooltip_text(Some(&item.description));

        let intents = self.intents.clone();
        let id = item.id;
        button.connect_clicked(move |_| {
            let _ = intents.try_send(Intent::OpenDetails(id));
        });
        button
    }

    fn render_resumable(&self, sessions: &[SessionRecord]) {
        let signature = sessions
            .iter()
            .map(|session| format!("{}:{:?}", session.id, session.state))
            .collect::<Vec<_>>()
            .join(",");
        if *self.rail_signature.borrow() == signature {
            return;
        }
        *self.rail_signature.borrow_mut() = signature;

        while let Some(child) = self.resumable.first_child() {
            self.resumable.remove(&child);
        }
        let visible = !sessions.is_empty();
        self.resumable_title.set_visible(visible);
        self.resumable.set_visible(visible);
        for session in sessions {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.add_css_class("photon-card");

            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text.set_hexpand(true);
            text.append(&body(&format!("Session {}", short_id(&session.id))));
            let detail = session
                .state_detail
                .clone()
                .unwrap_or_else(|| format!("{:?}", session.state));
            text.append(&caption(&detail));
            row.append(&text);

            if let Some(pill) = spec_pill(Some(&session.stream)) {
                let label = gtk::Label::new(Some(&pill));
                label.add_css_class("photon-pill");
                label.set_valign(gtk::Align::Center);
                row.append(&label);
            }

            let resume = gtk::Button::with_label("Resume");
            resume.add_css_class("photon-primary");
            resume.set_valign(gtk::Align::Center);
            let intents = self.intents.clone();
            let id = session.id;
            resume.connect_clicked(move |_| {
                let _ = intents.try_send(Intent::ReattachTo(id));
            });
            row.append(&resume);

            self.resumable.append(&row);
        }
    }
}

fn matches(item: &LibraryItem, query: &str) -> bool {
    query.is_empty()
        || item.name.to_lowercase().contains(query)
        || item.description.to_lowercase().contains(query)
}

/// The mono spec pill ("1440p60"). `None` when the server advertised nothing usable — the tile
/// omits the pill rather than inventing a number.
fn spec_pill(stream: Option<&StreamDescription>) -> Option<String> {
    let stream = stream?;
    (stream.height > 0 && stream.fps > 0).then(|| format!("{}p{}", stream.height, stream.fps))
}

fn short_id(id: &uuid::Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

/// The phase names the session overlay and this page share, so a resumable session and a live one
/// are described in the same words.
pub fn phase_title(phase: PlaybackPhase) -> &'static str {
    match phase {
        PlaybackPhase::Launching => "Starting your session",
        PlaybackPhase::Queued => "Waiting for a host",
        PlaybackPhase::Assigned => "Host assigned",
        PlaybackPhase::Starting => "Starting the app",
        PlaybackPhase::Connecting => "Connecting",
        // Distinct rungs on purpose (#112): a launch that stalls in `Signaling` is a signaling
        // failure, one that stalls in `WaitingForFirstFrame` is a decode or presentation failure,
        // and telling the player "Connecting" for both hides the difference the core went to the
        // trouble of measuring.
        PlaybackPhase::Signaling => "Negotiating the stream",
        PlaybackPhase::WaitingForFirstFrame => "Waiting for the first frame",
        PlaybackPhase::Playing => "Playing",
        PlaybackPhase::Reconnecting => "Reconnecting",
        PlaybackPhase::Reattaching => "Reconnecting",
        PlaybackPhase::HostLost => "The host went away",
        PlaybackPhase::Failover => "Moving to another host",
        PlaybackPhase::Swapping => "Switching app",
        PlaybackPhase::Stopping => "Ending the session",
        PlaybackPhase::Stopped => "Session ended",
        PlaybackPhase::Failed => "Session failed",
        // Not a failure: nothing broke, the answer was no. The affordance differs accordingly.
        PlaybackPhase::Rejected => "The server turned down this launch",
        PlaybackPhase::TakenOver => "Taken over on another device",
    }
}
