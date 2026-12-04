//! Headless verification mode (`PHOTON_SMOKE_SECONDS`).
//!
//! Under `weston --backend=headless-backend.so` there is no screen to look at, so a working app
//! and an app stuck on a spinner produce byte-identical output. This mode is the difference: it
//! narrates the policy snapshots the shell is already rendering, and it ends with a verdict the
//! process's exit status carries.
//!
//! ## What it is not
//!
//! By default it **observes**. It dispatches no action, skips no step, and reaches into no engine
//! — every value it prints comes from the `PlayerState` the runtime already publishes and the
//! shell already renders. If the ordinary path would sit on a spinner forever, this mode's whole
//! job is to say so and exit non-zero; it must never be the thing that makes a run pass.
//!
//! That distinction is what makes its output usable as evidence. A verification mode that could
//! nudge the app along would be evidencing itself.
//!
//! `PHOTON_SMOKE_LAUNCH=1` is the one, explicit exception: to evidence a decoded frame something
//! has to start a stream, and nobody is there to click Launch. Even then it does not reach past
//! the shell — it names an app and a profile, and the caller sends the **same** `Intent::Launch`
//! the details page sends. It picks *what* to launch; it does not change *how*. Everything after
//! that (admission, the phase ladder, recovery, teardown) is the ordinary path, unmodified.
//!
//! ## What it prints
//!
//! One `photon-smoke:` line per *change* — a spinner must not produce a thousand lines — and one
//! summary line at the deadline. The change detector deliberately ignores measured floats, so a
//! stream that is merely being measured is silent while a stream that changes phase is not.
//!
//! No token, ever. The account is reported as `signed_in=true`, its presence and nothing else.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::runtime::{InFlight, Teardown};
use quasar_client_core::player::{
    ActiveSession, AuthenticationState, LibraryState, PlaybackPhase, PlayerCodec, PlayerProblem,
    PlayerState, ProblemKind, ProfilesState,
};

const SECONDS_VAR: &str = "PHOTON_SMOKE_SECONDS";
const LAUNCH_VAR: &str = "PHOTON_SMOKE_LAUNCH";
const PROFILE_VAR: &str = "PHOTON_SMOKE_PROFILE";

/// Longest run this mode will wait. A verification run that has not reached the library in an
/// hour has failed, whatever the caller asked for.
const MAX_SECONDS: u32 = 3600;

/// Exit status for a value of `PHOTON_SMOKE_SECONDS` that is not a number of seconds. Refusing
/// outright is deliberate: falling back to an ordinary run would exit 0 and read as a pass.
const EXIT_BAD_CONFIGURATION: i32 = 64;

/// Why a run failed, as the status the harness reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Reached,
    NeverSignedIn,
    LibraryNeverLoaded,
    LibraryEmpty,
    /// The deadline passed while the app was still working — no failure, just not finished.
    StillWaiting,
    /// Launch mode: the policy refused the launch, or the session ended in a failure.
    LaunchRefused,
    /// Launch mode: a session was admitted but never reached `Playing`.
    NoStreamByDeadline,
    /// Launch mode: there was nothing in the library to launch.
    NothingToLaunch,
    /// Launch mode: the launch went out and the shell then observed **nothing at all** — no
    /// phase, no problem, no change. This is not a refusal. It means the shell lost sight of a
    /// session the server may well be running, and it is reported separately precisely so it can
    /// never be written up as "the server said no".
    LostSight,
    /// Launch mode: a session was admitted and then failed. Distinct from a refusal — the server
    /// said yes and something later broke — and the summary names the rung it broke on.
    SessionFailed,
    /// Launch mode: `PHOTON_SMOKE_PROFILE` named a profile the app does not offer. Nothing was
    /// launched — launching a different rung than the operator asked for would produce a green
    /// run that means nothing.
    ProfileNotFound,
}

impl Verdict {
    fn code(self) -> i32 {
        match self {
            Verdict::Reached => 0,
            Verdict::NeverSignedIn => 2,
            Verdict::LibraryNeverLoaded => 3,
            Verdict::LibraryEmpty => 4,
            Verdict::StillWaiting => 5,
            Verdict::LaunchRefused => 6,
            Verdict::NoStreamByDeadline => 7,
            Verdict::NothingToLaunch => 8,
            Verdict::LostSight => 9,
            Verdict::SessionFailed => 10,
            Verdict::ProfileNotFound => 11,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Verdict::Reached => "reached-library",
            Verdict::NeverSignedIn => "never-signed-in",
            Verdict::LibraryNeverLoaded => "library-never-loaded",
            Verdict::LibraryEmpty => "library-empty",
            Verdict::StillWaiting => "still-waiting-at-deadline",
            Verdict::LaunchRefused => "launch-refused",
            Verdict::NoStreamByDeadline => "no-stream-by-deadline",
            Verdict::NothingToLaunch => "nothing-to-launch",
            Verdict::LostSight => "lost-sight-of-the-session",
            Verdict::SessionFailed => "session-failed",
            Verdict::ProfileNotFound => "requested-profile-not-found",
        }
    }
}

pub struct Smoke {
    seconds: u32,
    /// `PHOTON_SMOKE_LAUNCH=1`: also start a stream, so a frame is actually decoded.
    launch: bool,
    /// `PHOTON_SMOKE_PROFILE`: the exact rung to launch, when the operator named one. Pinning the
    /// rung is how a run isolates one codec path — the automatic choice takes the first eligible
    /// profile, and on a rig whose list is AV1-first that is not the path under test.
    requested_profile: Option<String>,
    /// The last line printed, so only changes are narrated.
    last: RefCell<String>,
    verdict: Cell<Verdict>,
    /// Set once the launch intent has been emitted, so it is emitted exactly once. `render` runs
    /// on every publish, and a launch per repaint would be a stampede of sessions on a shared rig.
    launched: Cell<bool>,
    /// Whether any state change at all was observed after the launch went out. Distinguishing
    /// "the policy refused it" from "the shell never saw anything" is the difference between a
    /// true evidence record and a false one.
    saw_change_after_launch: Cell<bool>,
    /// Set when a requested profile could not be found. Terminal for the run: no fallback.
    profile_missing: Cell<bool>,
    /// Whether the stream ever actually played. The verdict rests on this rather than on the
    /// phase at the deadline, because a session that played and then ended still proves a frame
    /// was decoded — which is the whole point of the run.
    saw_playing: Cell<bool>,
}

impl Smoke {
    /// Read `PHOTON_SMOKE_SECONDS`. `None` when it is unset — the ordinary run.
    ///
    /// A value that is set but unparseable exits the process immediately rather than returning
    /// `None`: a harness that asked for verification and silently got an ordinary run would read
    /// the resulting `0` as a pass.
    pub fn from_env() -> Option<Rc<Smoke>> {
        let raw = std::env::var(SECONDS_VAR).ok()?;
        let raw = raw.trim().to_owned();
        if raw.is_empty() {
            return None;
        }
        let Ok(seconds) = raw.parse::<u32>() else {
            eprintln!(
                "photon-smoke: {SECONDS_VAR}='{raw}' is not a whole number of seconds; \
                 refusing to run rather than exiting 0 from an ordinary run"
            );
            std::process::exit(EXIT_BAD_CONFIGURATION);
        };
        let seconds = seconds.clamp(1, MAX_SECONDS);
        let launch = std::env::var(LAUNCH_VAR).is_ok_and(|value| value.trim() == "1");
        let requested_profile = std::env::var(PROFILE_VAR)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        eprintln!(
            "photon-smoke: observing for {seconds}s{}, then reporting a verdict",
            if launch {
                ", launching the first library app"
            } else {
                ""
            }
        );
        if let Some(profile) = requested_profile.as_deref() {
            eprintln!("photon-smoke: {PROFILE_VAR}={profile} — no other rung will be accepted");
        }
        Some(Rc::new(Smoke {
            seconds,
            launch,
            requested_profile,
            last: RefCell::new(String::new()),
            verdict: Cell::new(Verdict::NeverSignedIn),
            launched: Cell::new(false),
            profile_missing: Cell::new(false),
            saw_change_after_launch: Cell::new(false),
            saw_playing: Cell::new(false),
        }))
    }

    pub fn seconds(&self) -> u32 {
        self.seconds
    }

    /// Narrate one snapshot, if it differs from the last one narrated.
    pub fn observe(&self, state: &PlayerState) {
        if state
            .session
            .as_ref()
            .is_some_and(|session| session.phase == PlaybackPhase::Playing)
        {
            self.saw_playing.set(true);
        }
        // Measured values are excluded here on purpose: `cpu_copies_per_frame` moves with
        // every metric sample, so including it would turn "one line per change" into one line
        // per heartbeat for the whole of a live session. It appears in the summary instead.
        let line = describe(state, Measured::Omit);
        let changed = *self.last.borrow() != line;
        if changed && self.launched.get() {
            self.saw_change_after_launch.set(true);
        }
        self.verdict.set(self.verdict_now(state));
        if !changed {
            return;
        }
        *self.last.borrow_mut() = line.clone();
        eprintln!("photon-smoke: {line}");
    }

    /// What to launch, if launch mode asked for a stream and the library is ready to name one.
    ///
    /// Returns the intent's ingredients, not an action: the caller dispatches the **same**
    /// `Intent::Launch` the details page sends, so the run exercises the ordinary launch path
    /// rather than a private one that could succeed where the real one would not.
    ///
    /// Fires at most once, and only once the profile list has settled — a launch sent before the
    /// eligibility verdicts arrive is a different launch from the one a player would make.
    pub fn launch_target(&self, state: &PlayerState) -> Option<(uuid::Uuid, Option<String>)> {
        if !self.launch || self.launched.get() || state.session.is_some() {
            return None;
        }
        let LibraryState::Ready { items, .. } = &state.library else {
            return None;
        };
        let first = items.first()?;
        let available = match &state.profiles {
            ProfilesState::Ready(profiles) => Some(profiles.as_slice()),
            // Settled but unusable.
            ProfilesState::Failed => None,
            // Not settled yet — wait.
            ProfilesState::Unloaded | ProfilesState::Loading => return None,
        };

        let profile = match self.requested_profile.as_deref() {
            Some(requested) => {
                match available.and_then(|profiles| find_profile(profiles, requested)) {
                    Some(profile) => {
                        // Honoured even when the server calls it ineligible. The operator named
                        // this rung on purpose — usually to isolate one codec path — and
                        // second-guessing that would defeat the point of the variable. Say so
                        // rather than proceeding silently.
                        if !profile.eligible {
                            eprintln!(
                                "photon-smoke: WARNING {} is not eligible on this device; \
                                 launching it anyway because it was named explicitly",
                                profile.id
                            );
                        }
                        Some(profile.id.clone())
                    }
                    None => {
                        // No fallback, deliberately. Launching a different rung than the one
                        // asked for produces a green run that evidences nothing.
                        let offered = available
                            .map(|profiles| {
                                profiles
                                    .iter()
                                    .map(|profile| profile.id.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_else(|| "<the profile list failed to load>".to_owned());
                        eprintln!(
                            "photon-smoke: {PROFILE_VAR}={requested} matches no profile on this \
                             app. Offered: {offered}. Not launching anything."
                        );
                        self.profile_missing.set(true);
                        return None;
                    }
                }
            }
            // The first *eligible* profile, not simply the first. A profile the server has
            // already said this device cannot sustain would exercise the rejection path, and
            // this run exists to evidence the decode path.
            None => available
                .and_then(|profiles| profiles.iter().find(|profile| profile.eligible))
                .map(|profile| profile.id.clone()),
        };

        self.launched.set(true);
        eprintln!(
            "photon-smoke: launching app={} profile={}",
            first.id,
            profile.as_deref().unwrap_or("<server-chosen>"),
        );
        Some((first.id, profile))
    }

    /// Print the verdict line. Called once, at the deadline.
    ///
    /// `in_flight` is whatever the policy worker was blocked inside, and `teardown` is how
    /// stopping the session went. Both are printed unconditionally, because a summary that says
    /// only what the run concluded — and not what the shell actually knew — is how a stall gets
    /// written up as a refusal.
    pub fn finish(&self, state: &PlayerState, in_flight: Option<&InFlight>, teardown: Teardown) {
        let verdict = self.verdict_now(state);
        self.verdict.set(verdict);
        let blocked = match in_flight {
            Some(call) => format!("{} for {:.1}s", call.label, call.elapsed().as_secs_f64()),
            None => "nothing".to_owned(),
        };
        eprintln!(
            "photon-smoke: SUMMARY verdict={} exit={} {} blocked_in={blocked:?} \
             teardown={teardown:?} last_problem={:?}",
            verdict.label(),
            verdict.code(),
            describe(state, Measured::Include),
            state
                .problem
                .as_ref()
                .map(|problem| problem.message.as_str()),
        );
        if verdict == Verdict::LostSight {
            eprintln!(
                "photon-smoke: the launch was dispatched and no state change followed it. This \
                 is NOT a refusal — the server may have admitted the session and be running it. \
                 Check the control plane's session list before concluding anything."
            );
        }
    }

    /// The status the process should exit with.
    pub fn exit_code(&self) -> i32 {
        self.verdict.get().code()
    }

    /// The verdict for the bar this run is being held to.
    ///
    /// Without `PHOTON_SMOKE_LAUNCH` the bar is the library. With it, reaching the library is
    /// only the precondition, and the run has to have actually played.
    fn verdict_now(&self, state: &PlayerState) -> Verdict {
        let reached_library = verdict_for(state);
        if !self.launch {
            return reached_library;
        }
        // In launch mode an empty library is not "the library loaded and was empty", it is
        // "there was nothing to launch" — a different thing to have to explain in an evidence
        // record.
        if reached_library == Verdict::LibraryEmpty {
            return Verdict::NothingToLaunch;
        }
        // Terminal for the run: the rung the operator asked for does not exist, and no other rung
        // is an acceptable substitute for it.
        if self.profile_missing.get() {
            return Verdict::ProfileNotFound;
        }
        if reached_library != Verdict::Reached {
            return reached_library;
        }
        if self.saw_playing.get() {
            return Verdict::Reached;
        }
        match state.session.as_ref() {
            None if !self.launched.get() => Verdict::StillWaiting,
            // The launch went out and the shell then saw nothing at all. That is not a refusal —
            // a refusal leaves evidence — it is the shell having lost sight of a session the
            // server may well have created and be running.
            None if !self.saw_change_after_launch.get() => Verdict::LostSight,
            // Something did change and no session survived it. "Refused" is a claim about the
            // *server declining to admit the launch*, so only an admission problem supports it.
            // `Control` and `Media` are the transport and the pipeline failing on our side;
            // reporting those as a refusal would blame the server for our own fault, and this
            // mode's verdict is the only thing an unattended run has to go on.
            None if state.problem.as_ref().is_some_and(is_admission_refusal) => {
                Verdict::LaunchRefused
            }
            None if state.problem.is_some() => Verdict::SessionFailed,
            None => Verdict::LostSight,
            Some(session) => match session.phase {
                // The server declining is now a phase of its own, so "refused" no longer has to
                // be inferred — this is the one shape that unambiguously means the answer was no.
                PlaybackPhase::Rejected => Verdict::LaunchRefused,
                PlaybackPhase::Failed | PlaybackPhase::TakenOver => Verdict::SessionFailed,
                _ => Verdict::NoStreamByDeadline,
            },
        }
    }
}

/// Whether a problem means the **server declined to admit the launch**.
///
/// Deliberately a closed list rather than "any problem". A refusal is the server saying no —
/// no capacity, no host, a quota, a conflicting session, an incompatible client, an unauthenticated
/// or malformed request. `Control` and `Media` are a transport that failed and a pipeline that
/// failed, both ours; `HostLost` is a host that went away *after* admitting us. Calling any of
/// those a refusal points the next investigation at the wrong system, and two separate bugs on this
/// branch would have been written up as "the server said no" if this had stayed a bare
/// `problem.is_some()`.
fn is_admission_refusal(problem: &PlayerProblem) -> bool {
    match problem.kind {
        ProblemKind::NoHost
        | ProblemKind::QuotaExceeded
        | ProblemKind::SessionInUse
        | ProblemKind::Compatibility
        | ProblemKind::Authentication
        | ProblemKind::HttpsRequired
        | ProblemKind::InvalidAction => true,
        // Ours, not the server's.
        ProblemKind::Control | ProblemKind::Media => false,
        // Admitted, then lost. Not a refusal.
        ProblemKind::HostLost => false,
        // The client's own state failed its invariants after a panic (#136). Nothing the server
        // did caused it, so calling it a refusal would send the next investigation to the wrong
        // system — the same mistake `Control` and `Media` are excluded for.
        ProblemKind::Internal => false,
        // The server planned a transport this client cannot play. Reported, not a refusal of
        // admission.
        ProblemKind::UnsupportedTransport => false,
        // Admitted and streamed; another client took the session, or a takeover could not
        // complete (ACC-40). Not a refusal of admission.
        ProblemKind::TakenOver
        | ProblemKind::TakeoverRateLimited
        | ProblemKind::TakeoverAbandoned => false,
        // Admitted and streamed; the server then ended the session and says why (a revoked
        // entitlement). A notice, not a refusal of admission (ACC-129).
        ProblemKind::SessionEnded => false,
    }
}

/// Match a requested rung against the offered profiles.
///
/// The `id` is the contract (`720p60`, `1440p120`) and is matched first, case-insensitively — an
/// operator copying one out of a `GET /v1/me/profiles` listing should not be defeated by
/// capitalisation. The display name is accepted second as a convenience, because it is what a
/// listing shows most prominently and the two are usually the same string anyway.
fn find_profile<'a>(
    profiles: &'a [quasar_client_core::player::ProfileOption],
    requested: &str,
) -> Option<&'a quasar_client_core::player::ProfileOption> {
    profiles
        .iter()
        .find(|profile| profile.id.eq_ignore_ascii_case(requested))
        .or_else(|| {
            profiles
                .iter()
                .find(|profile| profile.name.eq_ignore_ascii_case(requested))
        })
}

/// Did this run get where a working client gets?
///
/// "Reached the library with at least one app" is the bar, because it is the last state that
/// proves the whole chain end to end: a pinned TLS connection, an accepted token, and a
/// server response the policy could decode.
fn verdict_for(state: &PlayerState) -> Verdict {
    match (&state.authentication, &state.library) {
        (AuthenticationState::SignedIn { .. }, LibraryState::Ready { items, .. }) => {
            if items.is_empty() {
                Verdict::LibraryEmpty
            } else {
                Verdict::Reached
            }
        }
        (AuthenticationState::SignedIn { .. }, LibraryState::Failed) => Verdict::LibraryNeverLoaded,
        (AuthenticationState::SignedIn { .. }, _) => Verdict::StillWaiting,
        (AuthenticationState::SigningIn, _) => Verdict::StillWaiting,
        _ => Verdict::NeverSignedIn,
    }
}

/// Whether a rendering includes values that move on their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measured {
    /// For the summary, which is printed once.
    Include,
    /// For the change detector, which must only fire on things that actually changed.
    Omit,
}

/// One line of `key=value` pairs.
fn describe(state: &PlayerState, measured: Measured) -> String {
    let mut line = format!(
        "auth={} signed_in={} library={} profiles={} resumable={}",
        authentication(&state.authentication),
        matches!(state.authentication, AuthenticationState::SignedIn { .. }),
        library(&state.library),
        profiles(&state.profiles),
        state.resumable_sessions.len(),
    );
    match state.session.as_ref() {
        Some(session) => line.push_str(&describe_session(session, measured)),
        None => line.push_str(" session=none"),
    }
    match state.problem.as_ref() {
        Some(problem) => {
            line.push_str(&format!(
                " problem={:?} retryable={} message={:?}",
                problem.kind, problem.retryable, problem.message
            ));
            // The rung the launch ladder failed on (#112). This is the single most useful field
            // in a stalled run: "no stream by the deadline" becomes "signaling never completed"
            // or "connected but nothing decoded", which indict different halves of the system.
            match problem.launch_failure.as_ref() {
                Some(failure) => line.push_str(&format!(
                    " launch_stage={} launch_detail={:?}",
                    failure.stage.as_str(),
                    failure.detail
                )),
                None => line.push_str(" launch_stage=none"),
            }
        }
        None => line.push_str(" problem=none launch_stage=none"),
    }
    line
}

/// The session, its negotiated stream, and the decoder evidence.
///
/// `cpu_copies_per_frame` is the one measured value included, because it is the whole question
/// for a decode path: `0` is the native zero-copy route and anything above it is frames being
/// copied through system memory. It is in the policy snapshot already (the engine's metric
/// stream, reduced by `stream_health`), so reading it here is observation, not a reach into the
/// engine.
fn describe_session(session: &ActiveSession, measured: Measured) -> String {
    let mut text = format!(
        " session={:?} launching={}",
        session.phase,
        session.phase.is_launching()
    );
    if let Some(server_state) = session.server_state.as_ref() {
        text.push_str(&format!(" server={server_state:?}"));
    }
    match session.stream.as_ref() {
        Some(stream) => text.push_str(&format!(
            " stream={}x{}@{} bitrate_kbps={} codec={} mic={}",
            stream.width,
            stream.height,
            stream.fps,
            stream.bitrate_kbps,
            stream.codec.as_ref().map_or("none", codec),
            session.microphone,
        )),
        None => text.push_str(" stream=none"),
    }
    if measured == Measured::Include {
        text.push_str(&format!(
            " cpu_copies_per_frame={}",
            session
                .stream_health
                .cpu_copies_per_frame
                .map_or_else(|| "unmeasured".to_owned(), |copies| format!("{copies:.2}")),
        ));
    }
    text
}

fn codec(codec: &PlayerCodec) -> &'static str {
    match codec {
        PlayerCodec::H264 => "h264",
        PlayerCodec::H265 => "h265",
        PlayerCodec::Av1 => "av1",
    }
}

fn authentication(state: &AuthenticationState) -> &'static str {
    match state {
        AuthenticationState::SignedOut => "signed_out",
        AuthenticationState::SigningIn => "signing_in",
        AuthenticationState::SignedIn { .. } => "signed_in",
        AuthenticationState::Failed => "failed",
    }
}

fn library(state: &LibraryState) -> String {
    match state {
        LibraryState::Unloaded => "unloaded".to_owned(),
        LibraryState::Loading => "loading".to_owned(),
        LibraryState::Failed => "failed".to_owned(),
        LibraryState::Ready { items, .. } => format!("ready({})", items.len()),
    }
}

fn profiles(state: &ProfilesState) -> String {
    match state {
        ProfilesState::Unloaded => "unloaded".to_owned(),
        ProfilesState::Loading => "loading".to_owned(),
        ProfilesState::Failed => "failed".to_owned(),
        ProfilesState::Ready(profiles) => format!("ready({})", profiles.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::player::Account;

    fn signed_in() -> AuthenticationState {
        AuthenticationState::SignedIn {
            account: Account {
                id: uuid::Uuid::nil(),
                email: "rig@example.invalid".into(),
                username: "rig".into(),
            },
            expires_at_unix_ms: None,
            expiry: quasar_client_core::player::TokenExpiry::Fresh,
        }
    }

    fn library_of(count: usize) -> LibraryState {
        LibraryState::Ready {
            items: (0..count)
                .map(|index| quasar_client_core::player::LibraryItem {
                    id: uuid::Uuid::nil(),
                    name: format!("app {index}"),
                    description: String::new(),
                    cover_url: None,
                    hero_url: None,
                    logo_url: None,
                    advertised_stream: None,
                    favourite: false,
                    kind: quasar_client_core::player::LibraryItemKind::Game,
                    genres: Vec::new(),
                    added_at_unix_ms: None,
                    external_source: String::new(),
                    parent_app_id: None,
                    details: Default::default(),
                })
                .collect(),
            loaded_at_unix_ms: 0,
        }
    }

    /// The only shape that may exit 0.
    #[test]
    fn only_a_signed_in_run_with_a_non_empty_library_passes() {
        let mut state = PlayerState {
            authentication: signed_in(),
            library: library_of(4),
            ..PlayerState::default()
        };
        assert_eq!(verdict_for(&state), Verdict::Reached);
        assert_eq!(verdict_for(&state).code(), 0);

        state.library = library_of(0);
        assert_eq!(verdict_for(&state), Verdict::LibraryEmpty);
        assert_ne!(verdict_for(&state).code(), 0);
    }

    /// The failure this mode exists for: the app is alive, nothing has crashed, and it has got
    /// nowhere. That must not read as a pass.
    #[test]
    fn a_run_stuck_on_a_spinner_fails() {
        let waiting = PlayerState {
            authentication: signed_in(),
            library: LibraryState::Loading,
            ..PlayerState::default()
        };
        assert_eq!(verdict_for(&waiting), Verdict::StillWaiting);
        assert_ne!(verdict_for(&waiting).code(), 0);

        let never = PlayerState::default();
        assert_eq!(verdict_for(&never), Verdict::NeverSignedIn);
        assert_ne!(verdict_for(&never).code(), 0);
    }

    #[test]
    fn a_failed_library_is_reported_as_such_rather_than_as_still_waiting() {
        let state = PlayerState {
            authentication: signed_in(),
            library: LibraryState::Failed,
            ..PlayerState::default()
        };
        assert_eq!(verdict_for(&state), Verdict::LibraryNeverLoaded);
    }

    /// Every verdict but the passing one must be distinguishable by exit status alone, since
    /// that is what the harness branches on.
    #[test]
    fn verdict_codes_are_distinct() {
        let codes = [
            Verdict::Reached,
            Verdict::NeverSignedIn,
            Verdict::LibraryNeverLoaded,
            Verdict::LibraryEmpty,
            Verdict::StillWaiting,
            Verdict::LaunchRefused,
            Verdict::NoStreamByDeadline,
            Verdict::NothingToLaunch,
            Verdict::LostSight,
            Verdict::SessionFailed,
        ]
        .map(Verdict::code);
        let mut sorted = codes.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), codes.len());
    }

    #[test]
    fn the_narration_never_contains_a_token_and_reports_identity_as_presence() {
        let line = describe(
            &PlayerState {
                authentication: signed_in(),
                library: library_of(2),
                ..PlayerState::default()
            },
            Measured::Include,
        );
        assert!(line.contains("signed_in=true"), "{line}");
        assert!(line.contains("library=ready(2)"), "{line}");
        // Presence only: no account fields reach the log.
        assert!(!line.contains("rig@example.invalid"), "{line}");
    }

    fn session_with_copies(copies: Option<f64>) -> PlayerState {
        let stream_health = quasar_client_core::stream_health::StreamHealth {
            cpu_copies_per_frame: copies,
            ..Default::default()
        };
        PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            session: Some(ActiveSession {
                id: None,
                app_id: uuid::Uuid::nil(),
                phase: quasar_client_core::player::PlaybackPhase::Playing,
                server_state: None,
                stream: None,
                state_detail: None,
                reconnect_attempt: 0,
                next_attempt_at_ms: None,
                microphone: false,
                stream_health,
                background_media_active: false,
                audio_output: None,
                microphone_available: false,
                progress: Default::default(),
            }),
            ..PlayerState::default()
        }
    }

    /// The change detector must not fire on a number that moves by itself. A live session
    /// re-measures `cpu_copies_per_frame` on every heartbeat, and narrating that would bury the
    /// transitions this mode exists to show.
    #[test]
    fn a_measured_value_moving_is_not_a_change() {
        let three = session_with_copies(Some(3.0));
        let nine = session_with_copies(Some(9.0));
        assert_eq!(
            describe(&three, Measured::Omit),
            describe(&nine, Measured::Omit),
        );
        // But the summary does report it — it is the decode evidence.
        assert!(describe(&nine, Measured::Include).contains("cpu_copies_per_frame=9.00"));
    }

    // --- launch mode ------------------------------------------------------------------------

    fn smoke(launch: bool) -> Smoke {
        smoke_for(launch, None)
    }

    fn smoke_for(launch: bool, requested_profile: Option<&str>) -> Smoke {
        Smoke {
            seconds: 30,
            launch,
            requested_profile: requested_profile.map(str::to_owned),
            last: RefCell::new(String::new()),
            verdict: Cell::new(Verdict::NeverSignedIn),
            launched: Cell::new(false),
            profile_missing: Cell::new(false),
            saw_change_after_launch: Cell::new(false),
            saw_playing: Cell::new(false),
        }
    }

    fn profile(id: &str, eligible: bool) -> quasar_client_core::player::ProfileOption {
        quasar_client_core::player::ProfileOption {
            id: id.to_owned(),
            name: id.to_owned(),
            eligible,
            risky: false,
            reasons: Vec::new(),
            reason_codes: Vec::new(),
            nominal: Default::default(),
            recommended: false,
            rungs: Vec::new(),
        }
    }

    /// The gpu-test rung list, in its real order: AV1-first almost everywhere, with `720p60` the
    /// only eligible chain that is H.264 and nothing else.
    fn rig_profiles() -> ProfilesState {
        ProfilesState::Ready(vec![
            profile("4k120", false),
            profile("1440p120", false),
            profile("1440p60", true),
            profile("1080p120", false),
            profile("1080p60", true),
            profile("720p120", false),
            profile("720p90", false),
            profile("720p60", true),
        ])
    }

    fn ready_with(profiles: ProfilesState) -> PlayerState {
        PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            profiles,
            ..PlayerState::default()
        }
    }

    fn session_in(phase: PlaybackPhase) -> PlayerState {
        let mut state = session_with_copies(None);
        if let Some(session) = state.session.as_mut() {
            session.phase = phase;
        }
        state
    }

    /// Reaching the library is a pass without `PHOTON_SMOKE_LAUNCH` and only a precondition with
    /// it. Getting this backwards would let a run that never decoded a frame be filed as evidence
    /// that it did.
    #[test]
    fn launch_mode_raises_the_bar_from_the_library_to_a_live_stream() {
        let library_only = PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            ..PlayerState::default()
        };

        assert_eq!(smoke(false).verdict_now(&library_only), Verdict::Reached);

        let launching = smoke(true);
        launching.launched.set(true);
        assert_ne!(
            launching.verdict_now(&library_only),
            Verdict::Reached,
            "reaching the library is not enough once a stream was asked for"
        );
    }

    /// The verdict rests on having *seen* `Playing`, not on the phase at the deadline: a stream
    /// that played and then ended still proves a frame was decoded.
    #[test]
    fn a_stream_that_played_and_then_ended_still_passes() {
        let smoke = smoke(true);
        smoke.observe(&session_in(PlaybackPhase::Playing));
        assert_eq!(
            smoke.verdict_now(&session_in(PlaybackPhase::Stopped)),
            Verdict::Reached
        );
    }

    #[test]
    fn an_admitted_session_that_never_played_is_not_a_pass() {
        let smoke = smoke(true);
        smoke.launched.set(true);
        smoke.saw_change_after_launch.set(true);
        assert_eq!(
            smoke.verdict_now(&session_in(PlaybackPhase::Connecting)),
            Verdict::NoStreamByDeadline,
        );
        // A session that was admitted and then broke is not a refusal. Conflating them is the
        // same class of mistake as reporting a stall as a refusal: it puts "the server said no"
        // into a record where the server said yes.
        assert_eq!(
            smoke.verdict_now(&session_in(PlaybackPhase::Failed)),
            Verdict::SessionFailed,
        );
        assert_eq!(
            smoke.verdict_now(&session_in(PlaybackPhase::Rejected)),
            Verdict::LaunchRefused,
        );
    }

    /// The rungs #112 added must be narrated as themselves — a run that stalls in signaling and
    /// one that stalls waiting for a frame indict different halves of the system.
    #[test]
    fn the_new_launch_rungs_are_narrated_distinctly() {
        let signaling = describe(&session_in(PlaybackPhase::Signaling), Measured::Omit);
        let first_frame = describe(
            &session_in(PlaybackPhase::WaitingForFirstFrame),
            Measured::Omit,
        );
        assert!(signaling.contains("session=Signaling"), "{signaling}");
        assert!(
            first_frame.contains("session=WaitingForFirstFrame"),
            "{first_frame}"
        );
        assert_ne!(signaling, first_frame);
        // Both are still on the launch ladder, which is what separates them from recovery.
        assert!(signaling.contains("launching=true"), "{signaling}");
        assert!(first_frame.contains("launching=true"), "{first_frame}");
    }

    /// When the core names the rung that failed, the summary must carry it verbatim.
    #[test]
    fn a_named_launch_failure_reaches_the_narration() {
        let mut state = session_in(PlaybackPhase::Failed);
        state.problem = Some(quasar_client_core::player::PlayerProblem {
            kind: quasar_client_core::player::ProblemKind::Media,
            message: "media recovery exhausted its bounded retry budget".into(),
            retryable: false,
            session_id: None,
            retry_after_secs: None,
            min_client_version: None,
            latest_client_version: None,
            launch_failure: Some(quasar_client_core::player::LaunchFailure {
                stage: quasar_client_core::player::LaunchStage::Signaling,
                detail: "ICE never nominated a candidate pair".into(),
                // The watchdog's own verdict, so there is no engine failure behind it (#119).
                failure_kind: None,
            }),
            launch_refusal: None,
            server_failure: None,
            home_in_use_reason: None,
        });
        let line = describe(&state, Measured::Include);
        assert!(line.contains("launch_stage=signaling"), "{line}");
        assert!(line.contains("ICE never nominated"), "{line}");
    }

    #[test]
    fn an_empty_library_in_launch_mode_says_there_was_nothing_to_launch() {
        let empty = PlayerState {
            authentication: signed_in(),
            library: library_of(0),
            ..PlayerState::default()
        };
        assert_eq!(smoke(true).verdict_now(&empty), Verdict::NothingToLaunch);
        assert_eq!(smoke(false).verdict_now(&empty), Verdict::LibraryEmpty);
    }

    /// `render` runs on every publish, so a target that fired twice would be a stampede of
    /// sessions on a shared rig.
    #[test]
    fn the_launch_target_fires_exactly_once() {
        let smoke = smoke(true);
        let ready = PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            profiles: ProfilesState::Failed,
            ..PlayerState::default()
        };
        assert!(smoke.launch_target(&ready).is_some());
        assert!(smoke.launch_target(&ready).is_none());
    }

    /// Waiting for the eligibility verdicts is what makes this the same launch a player makes.
    #[test]
    fn no_launch_goes_out_before_the_profiles_settle() {
        let smoke = smoke(true);
        let loading = PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            profiles: ProfilesState::Loading,
            ..PlayerState::default()
        };
        assert!(smoke.launch_target(&loading).is_none());
        assert!(!smoke.launched.get());
    }

    /// An ineligible profile would exercise the rejection path; this run exists to evidence the
    /// decode path.
    #[test]
    fn the_first_eligible_profile_is_chosen_not_simply_the_first() {
        let state = ready_with(ProfilesState::Ready(vec![
            profile("ultra", false),
            profile("high", true),
        ]));
        let (_, chosen) = smoke(true).launch_target(&state).expect("a target");
        assert_eq!(chosen.as_deref(), Some("high"));
    }

    /// Nothing eligible is not a reason to give up: the server picks, exactly as the details
    /// page's default does.
    #[test]
    fn with_no_eligible_profile_the_server_chooses() {
        let state = ready_with(ProfilesState::Ready(Vec::new()));
        let (_, chosen) = smoke(true).launch_target(&state).expect("a target");
        assert_eq!(chosen, None);
    }

    /// Without the opt-in, nothing is ever launched — the default really is observation.
    #[test]
    fn observation_mode_never_launches_anything() {
        let state = PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            profiles: ProfilesState::Failed,
            ..PlayerState::default()
        };
        assert!(smoke(false).launch_target(&state).is_none());
    }

    /// The bug this verdict exists for. A launch went out, the server admitted it and started a
    /// container, and the shell observed nothing because the policy worker was blocked inside
    /// the launch call for the whole window. Reporting that as `launch-refused` would have put a
    /// false claim — "the server said no" — into an evidence record.
    #[test]
    fn a_launch_the_shell_never_saw_is_not_reported_as_a_refusal() {
        let library_only = PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            ..PlayerState::default()
        };
        let smoke = smoke(true);
        smoke.launched.set(true);
        // No state change was ever observed after the launch.
        assert_eq!(smoke.verdict_now(&library_only), Verdict::LostSight);
        assert_ne!(Verdict::LostSight.code(), Verdict::LaunchRefused.code());
    }

    /// "Refused" is only claimable with evidence: the policy has to have actually said something.
    #[test]
    fn refused_requires_the_policy_to_have_reported_a_problem() {
        let mut state = PlayerState {
            authentication: signed_in(),
            library: library_of(1),
            ..PlayerState::default()
        };
        let smoke = smoke(true);
        smoke.launched.set(true);
        smoke.saw_change_after_launch.set(true);

        // Something changed, no session survived, but nothing was reported: still not a refusal.
        assert_eq!(smoke.verdict_now(&state), Verdict::LostSight);

        state.problem = Some(quasar_client_core::player::PlayerProblem {
            kind: quasar_client_core::player::ProblemKind::QuotaExceeded,
            message: "no capacity".into(),
            retryable: false,
            session_id: None,
            retry_after_secs: None,
            min_client_version: None,
            latest_client_version: None,
            launch_failure: None,
            launch_refusal: None,
            server_failure: None,
            home_in_use_reason: None,
        });
        assert_eq!(smoke.verdict_now(&state), Verdict::LaunchRefused);
    }

    // --- PHOTON_SMOKE_PROFILE ---------------------------------------------------------------

    /// The point of the lever: pin a rung the automatic choice would never reach. On this rig the
    /// first eligible profile is `1440p60`, whose chain starts with AV1 — so without this, a run
    /// aimed at the H.264 path silently tests the AV1 one.
    #[test]
    fn a_named_profile_overrides_the_first_eligible_one() {
        let state = ready_with(rig_profiles());

        let (_, automatic) = smoke(true).launch_target(&state).expect("a target");
        assert_eq!(automatic.as_deref(), Some("1440p60"));

        let (_, pinned) = smoke_for(true, Some("720p60"))
            .launch_target(&state)
            .expect("a target");
        assert_eq!(pinned.as_deref(), Some("720p60"));
    }

    /// Matching is on the `id`, case-insensitively, so a value copied out of a listing works.
    #[test]
    fn a_named_profile_matches_its_id_whatever_its_case() {
        let state = ready_with(rig_profiles());
        let (_, pinned) = smoke_for(true, Some("720P60"))
            .launch_target(&state)
            .expect("a target");
        assert_eq!(pinned.as_deref(), Some("720p60"));
    }

    /// No silent fallback. Launching a different rung than the operator asked for is how a green
    /// run comes to mean nothing, so this refuses to launch at all and says so in the exit status.
    #[test]
    fn an_unmatched_profile_launches_nothing_and_has_its_own_verdict() {
        let state = ready_with(rig_profiles());
        let smoke = smoke_for(true, Some("8k240"));

        assert!(smoke.launch_target(&state).is_none());
        assert!(!smoke.launched.get(), "nothing may be launched");
        assert_eq!(smoke.verdict_now(&state), Verdict::ProfileNotFound);
        assert_ne!(Verdict::ProfileNotFound.code(), 0);
    }

    /// A profile list that never loaded cannot honour a named rung either — and must not quietly
    /// become "let the server choose".
    #[test]
    fn a_named_profile_with_no_profile_list_is_also_not_found() {
        let state = ready_with(ProfilesState::Failed);
        let smoke = smoke_for(true, Some("720p60"));

        assert!(smoke.launch_target(&state).is_none());
        assert_eq!(smoke.verdict_now(&state), Verdict::ProfileNotFound);

        // Without a named rung the same state is a legitimate server-chooses launch. Built through
        // `smoke_for` because the local `smoke` binding above shadows the helper of that name.
        let (_, chosen) = smoke_for(true, None)
            .launch_target(&state)
            .expect("a target");
        assert_eq!(chosen, None);
    }

    /// An explicitly named rung is honoured even when the server calls it ineligible: the
    /// operator is isolating a codec path, and eligibility here is the server's default
    /// assumption rather than a measurement of this device.
    #[test]
    fn a_named_profile_is_honoured_even_when_it_is_not_eligible() {
        let state = ready_with(rig_profiles());
        let (_, pinned) = smoke_for(true, Some("720p120"))
            .launch_target(&state)
            .expect("an ineligible but explicitly named rung still launches");
        assert_eq!(pinned.as_deref(), Some("720p120"));
    }
}
