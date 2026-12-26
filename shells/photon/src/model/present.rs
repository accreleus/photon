//! The model's state as a [`Screen`]: which screen shows for the player's state and the model's
//! own, and the strings on it.

use std::sync::Arc;

use quasar_client_core::player::{
    ActiveSession, AuthenticationState, LibraryItem, LibraryState, PlayerScreen, PlayerState,
};
use quasar_client_core::server_url;
use unicode_segmentation::UnicodeSegmentation as _;

use super::nav::Route;
use super::{AppModel, Current, Setup};
use crate::elements;
use crate::runtime::Runtime;
use crate::screens::{
    self, AddServer, AddStep, AppRow, Choice, Empty, Frame, LetterChoice, Library, Offer, Page,
    Palette, PaletteGroup, PaletteRow, Screen, ServerRow, Servers, Session, SignIn,
};

/// Whether [`screen`] is the sign-in form, for the model's rule about what was typed into it
/// (`AppModel::hold_form_rule`). The same conditions as [`screen`]'s, without building it.
pub(super) fn shows_sign_in(model: &AppModel) -> bool {
    let Some(runtime) = model.runtime() else {
        return false;
    };
    let published = runtime.snapshot();
    !model.restoring
        && matches!(published.state.screen(), PlayerScreen::SignIn)
        && model.session_shown(&published.state).is_none()
        && model.card_shown(&published).is_none()
        && model.pending_loader(&published).is_none()
}

/// What to draw for `model` now. Hides the video view whenever no session is on screen.
pub(super) fn screen(model: &AppModel) -> Screen {
    let runtime = model.runtime();
    let snapshot = runtime.as_ref().map(|runtime| runtime.snapshot());
    let session = snapshot
        .as_ref()
        .and_then(|published| model.session_shown(&published.state).cloned());
    if session.is_none() {
        model.live.video.set_visible(false);
    }
    if let (Some(published), None) = (&snapshot, &session) {
        // Only while signed in: a sign-out or another server leaves no card behind.
        if let Some(card) = model.card_shown(published) {
            return Screen::Session(failure_screen(&published.state, &card));
        }
        // From the press, before core has published a session for it.
        if let Some((app_id, view)) = model.pending_loader(published) {
            return Screen::Session(pending_screen(&published.state, app_id, view));
        }
    }
    match (&runtime, &snapshot, &session) {
        (Some(_), Some(published), Some(session)) => {
            let mut screen = session_screen(&published.state, session, model.captured());
            screen.loader = match model
                .loading
                .launches
                .following()
                .filter(|following| following.app_id() == session.app_id)
            {
                Some(following) => following.view().cloned(),
                // Published before the press was followed: still the press's loader.
                None => model.asked_loader(&published.state, session.app_id),
            };
            if screen.loader.is_none() {
                let hud = model.hud_view(&published.state, session);
                // A swap holds the loader's scene, over the target game's art.
                if let Some(swap) = &hud.swap {
                    screen.art = hero_of(&published.state, swap.app_id);
                }
                let (level, dock) = (hud.level, hud.prefs.dock);
                screen.hud = Some(hud);
                screen.touch = model.touch_view(Some(level), dock);
                // Split, the HUD is drawn in the pad's pane (`touch::SessionSplit`).
                if let Some(hud) = screen.hud.as_mut() {
                    hud.below = screen
                        .touch
                        .as_ref()
                        .is_some_and(|touch| touch.split.is_some());
                }
                screen.cues.handoff = model.handoff_shown(session.app_id);
                let (hint, hidden) = model.chrome_cues(screen.captured);
                screen.cues.release_hint = hint;
                // The bar stays away through the handoff's fade, so the art and the picture under it
                // never shift 56 pt mid-fade.
                screen.cues.bar_hidden = hidden || screen.cues.handoff;
            }
            // On a screen folded upright a top or bottom HUD keeps to one pane (the one the pad
            // keeps its pill clear in, `touch::hud_pane`): the pill always, the summoned bar where
            // its controls fit there; the bar drops its optional parts for the pane's width.
            let split_shown = screen
                .touch
                .as_ref()
                .is_some_and(|touch| touch.split.is_some());
            let layout_scale = model.layout_scale();
            let hud_span = match (screen.touch.as_ref(), screen.hud.as_mut()) {
                (Some(touch), Some(hud)) if !split_shown => super::touch::hud_pane(
                    touch.area,
                    hud.prefs.dock,
                    model.posture().upright_band(),
                )
                .filter(|(left, right)| {
                    hud.level == super::hud::Level::Pill
                        || hud.bar_base_w() * layout_scale <= right - left
                })
                .map(|(left, right)| {
                    hud.region_w = Some(right - left);
                    (left - touch.area.x, right - left)
                }),
                _ => None,
            };
            // The picture makes room for the HUD drawn at its dock (`model::room`), at most its
            // share of the region; the loader and the swap's scene cover it whole.
            let region = model.last_region();
            let hud_on_dock = screen.hud.as_ref().filter(|hud| hud.swap.is_none());
            // The HUD in the pad's pane (split) takes none of the picture's room; it is as deep
            // as the pane leaves it (`SessionSplit::hud_room`), its box the pane's (no safe area:
            // the pane is inside it already).
            let pane_room = screen
                .touch
                .as_ref()
                .and_then(|touch| touch.split)
                .map(|split| split.hud_room(model.layout_scale()));
            let room_hud = hud_on_dock.filter(|_| pane_room.is_none());
            // Both whole device pixels: the HUD is laid out pixel-snapped, so a room of a
            // fractional depth would leave the picture a sliver under it.
            let scale = model.backing_scale();
            // The open shelf as deep as its content was laid out (council round 2), else its
            // token depth until the view has measured it.
            let shelf =
                |hud: &super::hud::HudView| hud.shelf_key().and_then(|key| model.shelf_fit(key));
            // Where the HUD is drawn (council round 2): at the layout scale, inside the safe area
            // (a TV's overscan, the home indicator), so the room is its drawn extent.
            let place = model.hud_place(split_shown);
            let target = room_hud.map(|hud| {
                let extent = region.map(|region| super::room::extent(region, hud.dock()));
                super::room::hud_insets_in(hud.level, hud.dock(), extent, shelf(hud), scale, place)
            });
            let hud_depth = hud_on_dock.map_or(0.0, |hud| match pane_room {
                Some(room) => super::room::hud_depth_capped(
                    hud.level,
                    hud.dock(),
                    Some(room),
                    shelf(hud),
                    scale,
                    place,
                ),
                None => {
                    let extent = region.map(|region| super::room::extent(region, hud.dock()));
                    super::room::hud_depth_in(
                        hud.level,
                        hud.dock(),
                        extent,
                        shelf(hud),
                        scale,
                        place,
                    )
                }
            });
            let hud_edge = hud_on_dock.map_or(0.0, |hud| place.edge(hud.dock()));
            screen.room = crate::screens::SessionRoom {
                frame: model.room_toward(target, session.id),
                stream: session
                    .stream
                    .as_ref()
                    .map(|stream| (stream.width, stream.height)),
                hud_depth,
                hud_edge,
                hud_span,
            };
            Screen::Session(screen)
        }
        (Some(runtime), Some(published), None) => {
            // Core's screen for the state (#332). A session the model is cancelling is not shown:
            // the signed-in frame is.
            if !matches!(published.state.screen(), PlayerScreen::SignIn) {
                Screen::Frame(frame_screen(model, runtime.as_ref(), published))
            } else if model.restoring {
                Screen::AddServer(AddServer {
                    address: model.fields.address.clone(),
                    step: AddStep::Checking {
                        base: runtime.base_url().to_owned(),
                        held_launch: model.launch_held(),
                    },
                    has_saved_servers: false,
                })
            } else {
                Screen::SignIn(sign_in_screen(model, runtime.as_ref(), &published.state))
            }
        }
        _ if model.showing_servers => Screen::Servers(servers_screen(model)),
        _ => Screen::AddServer(add_server_screen(model)),
    }
}

/// What a masked account or e-mail reads as.
pub const HIDDEN_ACCOUNT: &str = "account hidden";
/// What a masked server address reads as.
pub const HIDDEN_SERVER: &str = "server hidden";
/// What a masked text field shows (an address or an e-mail being typed).
pub const HIDDEN_FIELD: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

/// Every account, e-mail and server address a text may quote, to be replaced by
/// [`HIDDEN_SERVER`]. Each one is known with its host and its bare host as well, so a host inside
/// a URL is replaced as part of the URL.
#[derive(Debug, Default)]
pub(super) struct Identities {
    known: Vec<String>,
}

impl Identities {
    pub(super) fn learn(&mut self, text: &str) {
        let known = &mut self.known;
        let text = text.trim();
        if text.len() >= 3 && !known.iter().any(|k| k == text) {
            known.push(text.to_owned());
            let host = display_name(text);
            let host = host.split(['/', '?', '#']).next().unwrap_or("");
            if host.len() >= 3 && !known.iter().any(|k| k == host) {
                known.push(host.to_owned());
            }
            let bare = host.rsplit_once(':').map_or(host, |(bare, _)| bare);
            let bare = bare.trim_start_matches('[').trim_end_matches(']');
            if bare.len() >= 3 && !known.iter().any(|k| k == bare) {
                known.push(bare.to_owned());
            }
        }
    }

    /// `text` with every known identity replaced, longest first, in any letter case: a saved
    /// `https://Quasar.Example` is quoted by an HTTP error as `https://quasar.example`.
    pub(super) fn hide(&self, text: &str) -> String {
        let mut known: Vec<&String> = self.known.iter().collect();
        known.sort_by_key(|k| std::cmp::Reverse(k.len()));
        known
            .iter()
            .fold(text.to_owned(), |text, k| replace_ignoring_case(&text, k))
    }
}

/// `text` with every ASCII-case-insensitive occurrence of `needle` replaced by [`HIDDEN_SERVER`].
fn replace_ignoring_case(text: &str, needle: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    // ASCII lowercasing keeps every byte offset, so positions in `lower` are positions in `text`.
    for (at, _) in lower.match_indices(needle.as_str()) {
        if at < rest {
            continue;
        }
        out.push_str(&text[rest..at]);
        out.push_str(HIDDEN_SERVER);
        rest = at + needle.len();
    }
    out.push_str(&text[rest..]);
    out
}

impl Identities {
    /// Learn a saved server's name only when it reads as an address (a host or a URL): a name
    /// like `lab` would otherwise be cut out of every word that contains it.
    pub(super) fn learn_name(&mut self, name: &str) {
        if name.contains(['.', ':', '/']) {
            self.learn(name);
        }
    }
}

/// `screen` with every account, e-mail and server address it would draw masked: the fields that
/// hold one are replaced outright, and any other text that quotes one (a problem, a notice, a
/// certificate's names, a banner over the picture) has it replaced. `identities` are the ones
/// the model knows (the live server and the saved ones, #39): a session screen draws no server
/// field to learn one from, yet its problem can quote the request URL. For screenshots that must
/// not show who or where.
pub(super) fn mask_identity(screen: Screen, mut identities: Identities) -> Screen {
    let mut learn = |text: &str| identities.learn(text);
    match &screen {
        Screen::Servers(servers) => {
            for row in servers.rows.iter().chain(&servers.set_aside) {
                learn(&row.url);
                learn(&row.name);
            }
        }
        Screen::AddServer(add) => {
            learn(&add.address);
            match &add.step {
                AddStep::Checking { base, .. } => learn(base),
                AddStep::LanWarning { input } => learn(input),
                AddStep::OtherServer { name, last } => {
                    learn(name);
                    last.iter().for_each(|last| learn(last));
                }
                AddStep::Review(offer) => {
                    learn(&offer.base_url);
                    learn(&offer.subject);
                    offer.names.iter().for_each(|name| learn(name));
                }
                AddStep::Entry { .. } => {}
            }
        }
        Screen::SignIn(sign_in) => {
            learn(&sign_in.server);
            learn(&sign_in.email);
        }
        Screen::Frame(frame) => {
            learn(&frame.server);
            learn(&frame.account);
        }
        Screen::Session(_) => {}
    }
    let hide = |text: &str| identities.hide(text);
    let hide_opt = |text: &Option<String>| text.as_deref().map(hide);
    let field = |text: &str| {
        if text.is_empty() {
            String::new()
        } else {
            HIDDEN_FIELD.to_owned()
        }
    };
    match screen {
        Screen::Servers(mut servers) => {
            let row = |row: &mut ServerRow| {
                row.name = HIDDEN_SERVER.to_owned();
                row.url = HIDDEN_SERVER.to_owned();
            };
            servers.rows.iter_mut().for_each(row);
            servers.set_aside.iter_mut().for_each(row);
            if let Some(confirm) = servers.confirm_remove.as_mut() {
                row(confirm);
            }
            servers.problem = hide_opt(&servers.problem);
            servers.set_aside_notice = hide_opt(&servers.set_aside_notice);
            Screen::Servers(servers)
        }
        Screen::AddServer(mut add) => {
            add.address = field(&add.address);
            add.step = match add.step {
                AddStep::Entry {
                    error,
                    detail,
                    details_open,
                } => AddStep::Entry {
                    error: hide_opt(&error),
                    detail: hide_opt(&detail),
                    details_open,
                },
                AddStep::Checking { held_launch, .. } => AddStep::Checking {
                    base: HIDDEN_SERVER.to_owned(),
                    held_launch,
                },
                AddStep::LanWarning { .. } => AddStep::LanWarning {
                    input: HIDDEN_SERVER.to_owned(),
                },
                AddStep::OtherServer { last, .. } => AddStep::OtherServer {
                    name: HIDDEN_SERVER.to_owned(),
                    last: last.map(|_| HIDDEN_SERVER.to_owned()),
                },
                AddStep::Review(mut offer) => {
                    offer.base_url = HIDDEN_SERVER.to_owned();
                    offer.subject = hide(&offer.subject);
                    offer.names = offer
                        .names
                        .iter()
                        .map(|_| HIDDEN_SERVER.to_owned())
                        .collect();
                    AddStep::Review(offer)
                }
            };
            Screen::AddServer(add)
        }
        Screen::SignIn(mut sign_in) => {
            sign_in.server = HIDDEN_SERVER.to_owned();
            sign_in.email = field(&sign_in.email);
            sign_in.notice = hide_opt(&sign_in.notice);
            sign_in.problems = sign_in.problems.iter().map(|p| hide(p)).collect();
            Screen::SignIn(sign_in)
        }
        Screen::Frame(mut frame) => {
            frame.account = HIDDEN_ACCOUNT.to_owned();
            frame.server = HIDDEN_SERVER.to_owned();
            frame.problem = hide_opt(&frame.problem);
            if let Some(toast) = frame.toast.as_mut() {
                toast.toast.body = hide(&toast.toast.body);
                toast.toast.detail = hide_opt(&toast.toast.detail);
            }
            match &mut frame.page {
                Page::Library(library) | Page::Search(library) => {
                    if library.status.is_some() || library.notice.is_some() {
                        let library = Arc::make_mut(library);
                        library.status = hide_opt(&library.status);
                        library.notice = hide_opt(&library.notice);
                    }
                }
                Page::Home(home) => {
                    home.status = hide_opt(&home.status);
                    home.notice = hide_opt(&home.notice);
                }
                Page::Game(game) => game.notice = hide_opt(&game.notice),
                Page::Account(account) => {
                    // A resource that failed to load quotes its transport error, URL included.
                    for block in &mut account.card.blocks {
                        match block {
                            super::account::Block::Note { text, .. } => *text = hide(text),
                            super::account::Block::Identity {
                                name, hint, line, ..
                            } => {
                                *name = hide(name);
                                *hint = hide(hint);
                                *line = hide(line);
                            }
                            super::account::Block::Facts { facts }
                            | super::account::Block::Stats { stats: facts } => {
                                for (_, value) in facts.iter_mut() {
                                    *value = hide(value);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Screen::Frame(frame)
        }
        Screen::Session(mut session) => {
            session.problem = hide_opt(&session.problem);
            session.detail = hide_opt(&session.detail);
            if let Some(hud) = session.hud.as_mut() {
                for alert in &mut hud.alerts {
                    alert.title = hide(&alert.title);
                    alert.message = hide(&alert.message);
                }
            }
            if let Some(card) = session.failure.as_mut() {
                card.failure.detail = hide_opt(&card.failure.detail);
                card.failure.message = hide(&card.failure.message);
                card.failure.log_tail = hide_opt(&card.failure.log_tail);
            }
            Screen::Session(session)
        }
    }
}

/// The name a new server is listed under: its host and port.
pub(super) fn display_name(base_url: &str) -> String {
    base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest)
        .to_owned()
}

fn add_server_screen(model: &AppModel) -> AddServer {
    let step = match &model.setup {
        Setup::Entry {
            error,
            detail,
            details_open,
        } => AddStep::Entry {
            error: joined(error.clone(), model.notes.launch_refused_line()),
            detail: detail.clone(),
            details_open: *details_open,
        },
        Setup::Checking { base } => AddStep::Checking {
            base: base.clone(),
            held_launch: model.launch_held(),
        },
        Setup::OtherServer { server, .. } => {
            let (name, last) = model.server_choice(*server);
            AddStep::OtherServer { name, last }
        }
        Setup::Review { review } => match review.offer.as_ref() {
            Some(offer) => AddStep::Review(offer_view(&review.base_url, offer)),
            None => AddStep::Entry {
                error: Some("Nothing to review.".to_owned()),
                detail: None,
                details_open: false,
            },
        },
        Setup::LanWarning { input } => AddStep::LanWarning {
            input: input.clone(),
        },
    };
    AddServer {
        address: model.fields.address.clone(),
        step,
        has_saved_servers: !model.saved_servers().is_empty(),
    }
}

/// Two notices in one slot, one after the other.
fn joined(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} {second}")),
        (first, second) => first.or(second),
    }
}

fn servers_screen(model: &AppModel) -> Servers {
    let row = |server: quasar_client_core::storage::SavedServer| ServerRow {
        id: server.id,
        name: server.name,
        url: server.url,
    };
    let rows: Vec<ServerRow> = model.saved_servers().into_iter().map(row).collect();
    let set_aside: Vec<ServerRow> = model
        .storage
        .as_ref()
        .map(|storage| storage.set_aside())
        .unwrap_or_default()
        .into_iter()
        .map(row)
        .collect();
    Servers {
        // A set-aside entry is removed with the same confirmation (`Storage::remove`).
        confirm_remove: model.confirm_remove.and_then(|id| {
            rows.iter()
                .chain(&set_aside)
                .find(|row| row.id == id)
                .cloned()
        }),
        rows,
        problem: joined(
            model.notes.notice().map(str::to_owned),
            model.notes.launch_refused_line(),
        ),
        set_aside_notice: model
            .storage
            .as_ref()
            .and_then(|storage| storage.set_aside_notice()),
        set_aside,
    }
}

fn sign_in_screen(model: &AppModel, runtime: &dyn Runtime, state: &PlayerState) -> SignIn {
    // A saved server is opened with its stored pin, also when its address is typed again
    // (`submit_address`): if its certificate has changed, the line says what to do.
    let saved = matches!(model.current, Some(Current::Saved(_)));
    let certificate_failure = runtime
        .last_transport_failure()
        .filter(|failure| failure.is_certificate())
        .map(|failure| crate::notes::certificate_refused(failure.message(), saved));
    SignIn {
        server: runtime.base_url().to_owned(),
        // core's credential rule (`CredentialTransport`) decides it.
        notice: server_url::https_required_notice(runtime.base_url()).map(str::to_owned),
        email: model.fields.email.clone(),
        // A wiping copy, not a plain clone left in freed memory after every frame.
        password: screens::Masked::new(&model.password),
        remember_password: model.remember_password,
        signing_in: matches!(state.authentication, AuthenticationState::SigningIn),
        saved_elsewhere: model.notes.saved_elsewhere(&model.epoch),
        not_remembered: model.notes.not_remembered(&model.epoch),
        problems: state
            .problem
            .iter()
            .map(|problem| problem.message.clone())
            .chain(certificate_failure)
            .chain(model.notes.notice().map(str::to_owned))
            .chain(model.notes.launch_refused_line())
            // For the moment between a restore's end and its publish (`model::outside`).
            .chain(model.launch_held().then(|| screens::HELD_LAUNCH.to_owned()))
            .collect(),
    }
}

fn offer_view(base_url: &str, offer: &quasar_client_core::control::CertificateOffer) -> Offer {
    let expires = chrono::DateTime::from_timestamp(offer.not_after_unix, 0)
        .map(|at| at.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| offer.not_after_unix.to_string());
    Offer {
        base_url: base_url.to_owned(),
        fingerprint: offer.sha256_display.clone(),
        subject: offer.subject.clone(),
        names: offer.subject_alt_names.clone(),
        expires,
    }
}

fn stream_label(stream: &quasar_client_core::player::StreamDescription) -> String {
    format!("{}×{} at {} fps", stream.width, stream.height, stream.fps)
}

/// The signed-in frame: the route's page, and what the bar and the notices above every page show.
fn frame_screen(
    model: &AppModel,
    runtime: &dyn Runtime,
    published: &crate::runtime::Published,
) -> Frame {
    let (state, changes): (&PlayerState, u64) = (&published.state, published.changes);
    let route = model.route();
    let page = match route {
        Route::Home => Page::Home(model.home_screen(state)),
        Route::Library => Page::Library(library_screen(model, state, changes, false)),
        Route::Search => Page::Search(library_screen(model, state, changes, true)),
        Route::Account => Page::Account(model.account_screen(state)),
        Route::Game(app_id) => Page::Game(model.game_screen(state, app_id)),
    };
    Frame {
        route,
        can_go_back: model.can_go_back(),
        can_go_forward: model.can_go_forward(),
        account: state
            .authentication
            .account()
            .map(|account| account.email.clone())
            .unwrap_or_default(),
        server: runtime.base_url().to_owned(),
        problem: state
            .problem
            .as_ref()
            .filter(|problem| {
                !model.problem_represented(problem) && model.ending_now(published).is_none()
            })
            .map(|p| p.message.clone()),
        not_remembered: model
            .notes
            .not_remembered(&model.epoch)
            .then(|| screens::not_remembered_message(model.form())),
        page,
        account_menu: model.account_menu_open(),
        couch_leave: model.couch_prompt_open(),
        palette: palette_screen(model),
        toast: model
            .loading
            .launches
            .toast()
            .map(super::loading::toast_panel)
            .or_else(|| match model.ending_now(published) {
                Some(super::loading::Ending::Toast(toast)) => {
                    Some(super::loading::toast_panel(&toast))
                }
                _ => None,
            })
            // A tile's Play the shell refused itself.
            .or_else(|| {
                model
                    .loading
                    .launches
                    .refused()
                    .map(|toast| screens::ToastPanel {
                        toast: toast.clone(),
                        details_open: false,
                        held_launch: false,
                    })
            })
            // A launch asked for from outside the window: held, else what became of it
            // (`model::outside`).
            .or_else(|| {
                model.held_launch_toast().map(|toast| screens::ToastPanel {
                    toast,
                    details_open: false,
                    held_launch: true,
                })
            })
            .or_else(|| {
                model
                    .notes
                    .launch_refused()
                    .map(|toast| screens::ToastPanel {
                        toast: toast.clone(),
                        details_open: false,
                        held_launch: false,
                    })
            })
            // The sound output's device went (U12): said over the frame, info, 4 s.
            .or_else(|| {
                model.audio_toast().map(|toast| screens::ToastPanel {
                    toast: toast.clone(),
                    details_open: false,
                    held_launch: false,
                })
            }),
        summary: model.summary().cloned(),
    }
}

/// The ⌘K palette, while it is open: its query and its rows, the selected one marked.
fn palette_screen(model: &AppModel) -> Option<Palette> {
    let query = model.library.palette.as_ref()?.query.clone();
    let selected = model.library.palette.as_ref()?.selected;
    let groups = model.palette_groups()?;
    // A game row's cover: the library item's, as a rail tile's.
    let state = model.runtime().map(|runtime| runtime.snapshot().state);
    let cover = |id: uuid::Uuid| {
        let quasar_client_core::player::LibraryState::Ready { items, .. } =
            &state.as_ref()?.library
        else {
            return None;
        };
        let item = items.iter().find(|item| item.id == id)?;
        quasar_client_core::artwork::tile_art(item.cover_url.as_deref(), item.hero_url.as_deref())
    };
    let mut index = 0;
    let groups = groups
        .into_iter()
        .map(|group| PaletteGroup {
            title: group.title.to_owned(),
            items: group
                .items
                .into_iter()
                .map(|item| {
                    let app_id = match item.target {
                        super::library::PaletteTarget::Game(id) => Some(id),
                        _ => None,
                    };
                    let row = PaletteRow {
                        label: item.label,
                        source: item.source,
                        meta: item.meta,
                        art: app_id.and_then(cover),
                        app_id,
                        selected: index == selected,
                    };
                    index += 1;
                    row
                })
                .collect(),
        })
        .collect();
    let moves = model.library.palette.as_ref()?.moves;
    Some(Palette {
        query,
        groups,
        moves,
    })
}

/// The library (or, `search_page`, the search page) for the model's choices.
/// What a built library page depends on: a frame asks for the screen several times (to draw it,
/// for its focus map, for the ring), and the page is built once for all of them.
///
/// Keyed on `changes` (which advances only when the published `PlayerState` actually differs),
/// never on `publishes` (which advances on every unchanged heartbeat).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LibraryKey {
    epoch: u64,
    changes: u64,
    choices: super::library::Choices,
    pending: Vec<(uuid::Uuid, bool, u64, Option<u64>)>,
    can_play: bool,
    form: crate::device::Form,
    notice: Option<String>,
    grid_width: Option<u32>,
    /// The window's width: the grid's width before its first layout (`design::window_width`).
    window_width: u32,
    fit: super::grid::Fit,
    fold: super::library::LibraryFold,
    /// The captions' "today" and "3 days ago" move with the clock; a minute is fine enough.
    /// `None` in A–Z sort, where `meta_line` produces no time-dependent caption.
    minute: Option<i64>,
    search_page: bool,
}

impl LibraryKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        epoch: u64,
        changes: u64,
        choices: &super::library::Choices,
        pending: &std::collections::HashMap<uuid::Uuid, super::library::PendingFavourite>,
        can_play: bool,
        form: crate::device::Form,
        notice: Option<&str>,
        grid_width: Option<u32>,
        window_width: u32,
        fit: super::grid::Fit,
        fold: super::library::LibraryFold,
        minute: Option<i64>,
        search_page: bool,
    ) -> bool {
        self.epoch == epoch
            && self.changes == changes
            && self.can_play == can_play
            && self.form == form
            && self.grid_width == grid_width
            && self.window_width == window_width
            && self.fit == fit
            && self.fold == fold
            && self.minute == minute
            && self.search_page == search_page
            && self.notice.as_deref() == notice
            && self.choices == *choices
            && self.pending.len() == pending.len()
            && self.pending.iter().all(|(id, shown, seq, answered_at)| {
                pending.get(id).is_some_and(|p| {
                    p.shown == *shown && p.seq == *seq && p.answered_at == *answered_at
                })
            })
    }
}

fn library_screen(
    model: &AppModel,
    state: &PlayerState,
    changes: u64,
    search_page: bool,
) -> Arc<Library> {
    let now_ms = model.clock.unix_ms();
    let epoch = model.epoch.current();
    let form = model.form();
    let grid_width = model.library.grid_width.map(f32::to_bits);
    let window_width = crate::design::window_width().to_bits();
    let fit = model.grid_fit();
    let fold = super::library::library_fold(model.posture());
    let minute = (model.library.choices.sort != super::library::SortMode::Az)
        .then(|| now_ms.div_euclid(60_000));
    if let Some((cached, library)) = model.library_cache.borrow().as_ref() {
        if cached.matches(
            epoch,
            changes,
            &model.library.choices,
            &model.library.pending,
            model.can_play,
            form,
            model.library.notice.as_deref(),
            grid_width,
            window_width,
            fit,
            fold,
            minute,
            search_page,
        ) {
            return Arc::clone(library);
        }
    }
    let mut pending: Vec<(uuid::Uuid, bool, u64, Option<u64>)> = model
        .library
        .pending
        .iter()
        .map(|(id, pending)| (*id, pending.shown, pending.seq, pending.answered_at))
        .collect();
    pending.sort();
    let key = LibraryKey {
        epoch,
        changes,
        choices: model.library.choices.clone(),
        pending,
        can_play: model.can_play,
        form,
        notice: model.library.notice.clone(),
        grid_width,
        window_width,
        fit,
        fold,
        minute,
        search_page,
    };
    let history = &state.account.play_history;
    let history = (history.status == quasar_client_core::player::AccountStatus::Ready)
        .then_some(history.value.as_deref())
        .flatten();
    let mut library = library_page(&LibraryInput {
        library: &state.library,
        history,
        choices: &model.library.choices,
        pending: &model.library.pending,
        can_play: model.can_play,
        form,
        notice: model.library.notice.clone(),
        grid_width: model.library.grid_width,
        fit,
        now_ms,
        search_page,
    });
    library.fold = fold;
    let library = Arc::new(library);
    model.library_builds.set(model.library_builds.get() + 1);
    *model.library_cache.borrow_mut() = Some((key, Arc::clone(&library)));
    library
}

/// What the library page is drawn from.
pub struct LibraryInput<'a> {
    pub library: &'a LibraryState,
    /// The play history, once loaded (`None` until then, or when it failed).
    pub history: Option<&'a [quasar_client_core::player::PlayHistoryEntry]>,
    pub choices: &'a super::library::Choices,
    pub pending: &'a std::collections::HashMap<uuid::Uuid, super::library::PendingFavourite>,
    /// core's `can_start_sessions`: without it the tiles have no Play, and one notice says so.
    pub can_play: bool,
    pub form: crate::device::Form,
    pub notice: Option<String>,
    /// The grid's laid-out width (`None` before the first layout).
    pub grid_width: Option<f32>,
    /// How the grid's columns are chosen (the TV form's six in Couch mode).
    pub fit: super::grid::Fit,
    pub now_ms: i64,
    /// The search page: the ranked matches, one grid.
    pub search_page: bool,
}

/// `query` as a sentence quotes it: of a long one the first letters, so that the sentence leaves
/// room for the button under it. The field has all of it.
fn quoted(query: &str) -> String {
    const LETTERS: usize = 40;
    match query.grapheme_indices(true).nth(LETTERS) {
        Some((end, _)) => format!("{}…", query[..end].trim_end()),
        None => query.to_owned(),
    }
}

/// The library page: `model::library`'s rules applied to the loaded library for the choices.
pub fn library_page(input: &LibraryInput<'_>) -> Library {
    use super::library::{meta_line, organise};
    let status = match input.library {
        LibraryState::Unloaded | LibraryState::Loading => Some("Loading the library…"),
        LibraryState::Failed => Some("The library could not be loaded."),
        LibraryState::Ready { items, .. } if items.is_empty() => Some("This account has no apps."),
        LibraryState::Ready { .. } => None,
    };
    let mut library = Library {
        status: status.map(str::to_owned),
        can_launch: input.can_play,
        cannot_play: (!input.can_play).then(|| crate::notes::cannot_play_yet(input.form)),
        search_page: input.search_page,
        query: input.choices.query.clone(),
        notice: input.notice.clone(),
        ..Library::default()
    };
    let LibraryState::Ready { items, .. } = input.library else {
        return library;
    };
    let by_id: std::collections::HashMap<uuid::Uuid, &LibraryItem> =
        items.iter().map(|item| (item.id, item)).collect();
    let (titles, extras) = super::browse::titles_and_extras_of(items, input.history, input.pending);
    // The query is the Search page's: the Library has no field (owner review 2026-11-26), so a
    // query typed there never narrows the Library unseen.
    let choices = if input.search_page {
        input.choices.clone()
    } else {
        super::library::Choices {
            query: String::new(),
            ..input.choices.clone()
        }
    };
    let organised = organise(&titles, extras.as_ref(), &choices, !input.search_page);
    let now = input.now_ms;
    library.items = organised
        .titles
        .iter()
        .map(|title| {
            let item = by_id.get(&title.id);
            AppRow {
                id: title.id,
                name: title.name.clone(),
                stream: item.and_then(|item| item.advertised_stream.as_ref().map(stream_label)),
                art: item.and_then(|item| {
                    quasar_client_core::artwork::tile_art(
                        item.cover_url.as_deref(),
                        item.hero_url.as_deref(),
                    )
                }),
                favourite: title.favourite,
                meta: meta_line(title, organised.sort, extras.as_ref(), now),
            }
        })
        .collect();
    library.blocks = organised.blocks.clone();
    library.count = Some(organised.titles.len());
    library.kinds = organised
        .kinds
        .iter()
        .map(|kind| Choice {
            id: elements::kind_choice(*kind),
            label: kind.label().to_owned(),
            selected: *kind == organised.kind,
        })
        .collect();
    library.sorts = organised
        .sorts
        .iter()
        .map(|sort| Choice {
            id: elements::sort_choice(*sort),
            label: sort.label().to_owned(),
            selected: *sort == organised.sort,
        })
        .collect();
    if !organised.genres.is_empty() {
        library.genres.push(Choice {
            id: elements::LIBRARY_GENRE_ALL.to_owned(),
            label: "All genres".to_owned(),
            selected: organised.genre.is_none(),
        });
        library
            .genres
            .extend(organised.genres.iter().map(|option| Choice {
                id: elements::genre_choice(&option.genre),
                label: format!("{} · {}", option.genre, option.count),
                selected: organised.genre.as_deref() == Some(option.genre.as_str()),
            }));
    }
    library.genre = organised.genre.clone();
    library.letters = organised
        .letters
        .iter()
        .map(|(letter, present)| LetterChoice {
            letter: *letter,
            present: *present,
        })
        .collect();
    if organised.titles.is_empty() && organised.total > 0 {
        let query = choices.query.trim();
        library.empty = Some(if !query.is_empty() {
            Empty {
                title: "Nothing matches".to_owned(),
                body: format!("No app matches “{}” in this filter.", quoted(query)),
                action: Some("Clear the search".to_owned()),
            }
        } else if organised.genre.is_some() {
            Empty {
                title: "Nothing in this genre".to_owned(),
                body: "No app of this kind is in the genre you picked.".to_owned(),
                action: Some("Show all apps".to_owned()),
            }
        } else {
            Empty {
                title: "Nothing matches".to_owned(),
                body: "No app in the library has this kind.".to_owned(),
                action: Some("Show all apps".to_owned()),
            }
        });
    }
    let width = input
        .grid_width
        .unwrap_or_else(|| screens::default_grid_width(&library));
    library.columns = super::grid::columns_in(width, input.fit);
    library.fit = input.fit;
    library
}

/// The loader from the press until core publishes the session: no video yet (the surface is
/// attached once core's launch has reset it), the loader over the game's art.
fn pending_screen(
    state: &PlayerState,
    app_id: uuid::Uuid,
    view: super::loader::LoaderView,
) -> Session {
    Session {
        app_id,
        app_name: AppModel::app_name(state, app_id),
        phase: screens::PENDING_PHASE.to_owned(),
        detail: None,
        stream: None,
        problem: None,
        captured: false,
        art: hero_of(state, app_id),
        loader: Some(view),
        failure: None,
        hud: None,
        cues: Default::default(),
        touch: None,
        room: Default::default(),
    }
}

/// The app's wide art (else its cover), for the loader and the card.
pub(super) fn hero_of(
    state: &PlayerState,
    app_id: uuid::Uuid,
) -> Option<quasar_client_core::artwork::ArtAsset> {
    match &state.library {
        LibraryState::Ready { items, .. } => {
            items
                .iter()
                .find(|item| item.id == app_id)
                .and_then(|item| {
                    quasar_client_core::artwork::hero_art(
                        item.cover_url.as_deref(),
                        item.hero_url.as_deref(),
                    )
                })
        }
        _ => None,
    }
}

/// A failure card held after its session ended: no video, the card over the game's art.
fn failure_screen(state: &PlayerState, card: &super::loading::HeldCard) -> Session {
    let art = match &state.library {
        LibraryState::Ready { items, .. } => items
            .iter()
            .find(|item| item.id == card.app_id)
            .and_then(|item| {
                quasar_client_core::artwork::hero_art(
                    item.cover_url.as_deref(),
                    item.hero_url.as_deref(),
                )
            }),
        _ => None,
    };
    Session {
        app_id: card.app_id,
        app_name: AppModel::app_name(state, card.app_id),
        phase: "failed".to_owned(),
        detail: card.failure.detail.clone(),
        stream: None,
        problem: Some(card.failure.message.clone()),
        captured: false,
        art,
        loader: None,
        failure: Some(screens::FailurePanel {
            log_lines: card.failure.log_lines(),
            failure: card.failure.clone(),
            details_open: card.details_open,
            copied: card.copied_until.is_some(),
        }),
        hud: None,
        cues: Default::default(),
        touch: None,
        room: Default::default(),
    }
}

fn session_screen(state: &PlayerState, session: &ActiveSession, captured: bool) -> Session {
    let app_name = match &state.library {
        LibraryState::Ready { items, .. } => items
            .iter()
            .find(|item| item.id == session.app_id)
            .map(|item| item.name.clone()),
        _ => None,
    }
    .unwrap_or_else(|| session.app_id.to_string());
    let art = match &state.library {
        LibraryState::Ready { items, .. } => items
            .iter()
            .find(|item| item.id == session.app_id)
            .and_then(|item| {
                quasar_client_core::artwork::hero_art(
                    item.cover_url.as_deref(),
                    item.hero_url.as_deref(),
                )
            }),
        _ => None,
    };
    Session {
        app_id: session.app_id,
        art,
        loader: None,
        failure: None,
        app_name,
        phase: session.phase.name().to_owned(),
        detail: session.state_detail.clone(),
        stream: session.stream.as_ref().map(|stream| {
            format!(
                "{}×{} at {} fps, {} kbps",
                stream.width, stream.height, stream.fps, stream.bitrate_kbps
            )
        }),
        problem: state.problem.as_ref().map(|p| p.message.clone()),
        captured,
        hud: None,
        cues: Default::default(),
        touch: None,
        room: Default::default(),
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    /// #39: a transport error quotes the request URL. With the server the model knows learned,
    /// the address goes, whichever form it was saved in; the rest of the sentence stays.
    #[test]
    fn a_problem_quoting_the_request_url_hides_the_server() {
        let error = "transport error: error sending request for url \
                     (https://quasar.example:8443/v1/sessions/abc): tcp connect error";
        for saved in [
            "https://quasar.example:8443",
            "https://quasar.example:8443/",
            "quasar.example",
        ] {
            let mut identities = Identities::default();
            identities.learn(saved);
            let hidden = identities.hide(error);
            assert!(!hidden.contains("quasar.example"), "{saved}: {hidden}");
            assert!(
                hidden.starts_with("transport error: error sending request"),
                "{hidden}"
            );
            assert!(hidden.contains(HIDDEN_SERVER), "{hidden}");
        }
        assert_eq!(
            Identities::default().hide(error),
            error,
            "nothing known, nothing changed"
        );
    }
}
