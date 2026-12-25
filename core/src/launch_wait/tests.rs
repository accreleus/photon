//! Tests of the launch-wait machine: the matrix against the appendix, the structural checks, the
//! invariant walks, and one scenario per walk the two ADR reviews used.

use super::*;

mod abandoned;
mod appendix;
mod matrix;
mod scenarios;
mod structure;
mod walks;

pub(super) const ID: &str = "session-1";
pub(super) const APP: &str = "app-1";
/// Where a run's clocks start: nothing special about either number, and the wall clock is far
/// from the awake one so a test that mixes them up fails.
const AWAKE_0: Ms = 10_000;
const WALL_0: Ms = 1_800_000_000_000;

pub(super) fn record(state: RecordState) -> Record {
    Record {
        id: ID.to_owned(),
        app: APP.to_owned(),
        state,
        transport: Served::WebRtc,
        start_timeout_s: None,
        assign_timeout_s: None,
        end: None,
        attached: None,
    }
}

pub(super) fn answer(status: u16, code: &str) -> Answer {
    Answer {
        status,
        code: Some(code.to_owned()),
        message: None,
    }
}

pub(super) fn press(key: bool, list: bool) -> Press {
    Press {
        app: APP.to_owned(),
        // 36 characters: inside the 16 to 64 the draft contract asks of an idempotency key.
        key: key.then(|| "6f1c2a9e-0b7d-4c35-9a41-3e8d5f2b7c10".to_owned()),
        // A server known to honour the key, unless a test says otherwise.
        key_honoured: key,
        list: list.then(|| PressList {
            ids: vec!["older".to_owned()],
            date_unix_ms: WALL_0,
        }),
    }
}

/// A launch with a hand on its clocks, keeping the rule of every step and every action.
#[derive(Debug, Clone)]
pub(super) struct Run {
    pub launch: Launch,
    pub clock: Clock,
    pub trace: Vec<Rule>,
    pub actions: Vec<Action>,
    /// Every step of every run is checked against the invariants.
    watch: walks::Watch,
    /// The `transport` the session's records carry: what the answer that named it said. A
    /// session's transport does not change from read to read unless a test says so.
    served: Served,
}

impl Run {
    fn started((launch, actions): (Launch, Vec<Action>), clock: Clock) -> Run {
        Run {
            watch: walks::Watch::new(&launch),
            served: Served::WebRtc,
            launch,
            clock,
            trace: Vec::new(),
            actions,
        }
    }

    fn clock_0() -> Clock {
        Clock {
            awake_ms: AWAKE_0,
            wall_ms: WALL_0,
        }
    }

    /// A Press that saw a good list and sends no key.
    pub fn launch() -> Run {
        Run::launch_with(press(false, true))
    }

    pub fn launch_with(press: Press) -> Run {
        let clock = Run::clock_0();
        Run::started(start_launch(press, clock), clock)
    }

    /// A Play (`repost`) or a Check again that meets an unconfirmed launch.
    pub fn reconcile(press: Press, repost: bool) -> Run {
        let clock = Run::clock_0();
        Run::started(start_reconcile(press, repost, clock), clock)
    }

    pub fn rejoin() -> Run {
        let clock = Run::clock_0();
        Run::started(start_rejoin(ID, clock), clock)
    }

    /// Awake time passes: both clocks move.
    pub fn pass(&mut self, ms: Ms) -> &mut Run {
        self.clock.awake_ms += ms;
        self.clock.wall_ms += ms;
        self
    }

    /// The machine was suspended: only the wall clock moves (Q1).
    pub fn asleep(&mut self, ms: Ms) -> &mut Run {
        self.clock.wall_ms += ms;
        self
    }

    pub fn ev(&mut self, event: Event) -> Actions {
        if let Event::LaunchCreated { record, .. } | Event::Found { record, .. } = &event {
            self.served = record.transport;
        }
        let before = self.launch.clone();
        let actions = step(&mut self.launch, event.clone(), self.clock);
        walks::seen(|corpus| {
            self.watch
                .check(&before, &event, &self.launch, &actions, corpus)
        });
        self.trace.push(actions.rule);
        self.actions.extend(actions.list.iter().cloned());
        actions
    }

    /// One event of a kind, as [`Run::sample`] makes it now.
    pub fn send(&mut self, kind: EventKind) -> Actions {
        let event = self.sample(kind);
        self.ev(event)
    }

    pub fn wt_retryable(&mut self, cause: WtRetry) -> Actions {
        let stamp = self.stamp();
        self.ev(Event::WtRetryable { cause, stamp })
    }

    pub fn wt_fallback(&mut self, reason: FallbackReason) -> Actions {
        let stamp = self.stamp();
        self.ev(Event::WtFallback { reason, stamp })
    }

    /// Keep waiting, on the card the launch ended with.
    pub fn keep_waiting(&mut self) -> bool {
        let Some(actions) = self.launch.keep_waiting(self.clock) else {
            return false;
        };
        self.reentered(actions);
        true
    }

    /// Check again, on the card the launch ended with.
    pub fn check_again(&mut self) -> bool {
        let Some(actions) = self.launch.check_again(self.clock) else {
            return false;
        };
        self.reentered(actions);
        true
    }

    /// The player chose to go on: the deadlines an entry re-arms are new baselines.
    fn reentered(&mut self, actions: Vec<Action>) {
        self.watch.reentered(&self.launch);
        self.actions.extend(actions);
    }

    pub fn tick(&mut self) -> Actions {
        self.ev(Event::Tick)
    }

    /// `ms` passes, then a `Tick`.
    pub fn tick_after(&mut self, ms: Ms) -> Actions {
        self.pass(ms);
        self.tick()
    }

    /// A `Tick` every `every` ms until the state changes, `limit` ms at most. Returns the awake
    /// time that passed.
    pub fn tick_until_moved(&mut self, every: Ms, limit: Ms) -> Ms {
        let (from, start) = (self.kind(), self.clock.awake_ms);
        while self.kind() == from && self.clock.awake_ms - start < limit {
            self.tick_after(every);
        }
        self.clock.awake_ms - start
    }

    /// A stamp of the open epoch, queued now.
    pub fn stamp(&self) -> Stamp {
        Stamp {
            epoch: self.launch.epoch(),
            queued_awake_ms: self.clock.awake_ms,
        }
    }

    pub fn token(&self, kind: TokenKind) -> Token {
        Token {
            kind,
            value: "secret".to_owned(),
            received_wall_ms: self.clock.wall_ms,
        }
    }

    /// `LaunchCreated` with both tokens, received now.
    pub fn created(&mut self, record: Record) -> Actions {
        let signaling = Some(self.token(TokenKind::Signaling));
        let transport = Some(self.token(TokenKind::Transport));
        self.ev(Event::LaunchCreated {
            record,
            signaling,
            transport,
        })
    }

    /// A read of this session in a state, on the transport it was made with.
    pub fn read(&self, state: RecordState) -> Record {
        Record {
            transport: self.served,
            ..record(state)
        }
    }

    pub fn waiting(&mut self, state: RecordState) -> Actions {
        self.ev(Event::RecordWaiting {
            record: self.read(state),
        })
    }

    pub fn running(&mut self) -> Actions {
        self.ev(Event::RecordRunning {
            record: self.read(RecordState::Running),
        })
    }

    pub fn mint_token(&mut self) -> Actions {
        let token = self.token(self.launch.want().token());
        self.ev(Event::MintToken {
            id: ID.to_owned(),
            token,
        })
    }

    /// A session read that got no status line.
    pub fn unanswered(&mut self, cause: SilenceCause, sent_ago: Ms) -> Actions {
        self.silent(Asked::Read, cause, sent_ago)
    }

    /// A mint that got no status line.
    pub fn mint_unanswered(&mut self, cause: SilenceCause, sent_ago: Ms) -> Actions {
        self.silent(Asked::Mint(self.launch.want().token()), cause, sent_ago)
    }

    fn silent(&mut self, of: Asked, cause: SilenceCause, sent_ago: Ms) -> Actions {
        let silence = Silence {
            sent_awake_ms: self.clock.awake_ms - sent_ago,
            cause,
        };
        self.ev(Event::Unanswered {
            id: ID.to_owned(),
            of,
            silence,
        })
    }

    pub fn attached(&mut self, video: bool, audio: bool) -> Actions {
        self.ev(Event::Attached {
            kept: Kept { video, audio },
        })
    }

    pub fn first_frame(&mut self) -> Actions {
        let stamp = self.stamp();
        self.ev(Event::FirstFrame { stamp })
    }

    pub fn kind(&self) -> StateKind {
        self.launch.kind()
    }

    pub fn ended(&self) -> &Ended {
        self.launch.ended().expect("the launch has ended")
    }

    /// The rule ids of every step so far, as the appendix writes them.
    pub fn ids(&self) -> String {
        ids(&self.trace)
    }

    pub fn releases(&self) -> Vec<&str> {
        self.actions
            .iter()
            .filter_map(|a| match a {
                Action::Release { id } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn count(&self, matches: impl Fn(&Action) -> bool) -> usize {
        self.actions.iter().filter(|a| matches(a)).count()
    }

    /// The card the launch ended on.
    pub fn card(&self) -> &Card {
        self.actions
            .iter()
            .find_map(|a| match a {
                Action::Publish(Notice::Card(card)) => Some(card),
                _ => None,
            })
            .expect("a card was published")
    }

    /// Drive a launch to a state by the shortest ordinary path.
    pub fn reach(kind: StateKind) -> Run {
        let mut run = Run::launch();
        match kind {
            StateKind::P0 => {}
            StateKind::P1 => {
                run.ev(Event::LaunchRetryable {
                    refusal: answer(503, "capacity_exhausted"),
                    retry_after_ms: Some(5_000),
                });
            }
            StateKind::P2 => {
                run.ev(Event::LaunchUnknown);
            }
            StateKind::H => {
                run.created(record(RecordState::Assigned));
            }
            StateKind::M => {
                run.created(record(RecordState::Assigned));
                run.pass(60_000);
                run.running();
            }
            StateKind::R => {
                run.created(record(RecordState::Running));
            }
            StateKind::W | StateKind::A | StateKind::C => {
                run.created(record(RecordState::Running));
                run.tick();
                run.attached(false, false);
                if kind != StateKind::W {
                    let stamp = run.stamp();
                    run.ev(Event::OfferSeen { stamp });
                }
                if kind == StateKind::C {
                    run.send(EventKind::SessionClosed);
                }
            }
            StateKind::K => {
                run.ev(Event::Cancel);
            }
            StateKind::E => {
                run.ev(Event::LaunchFinal {
                    refusal: answer(403, "forbidden"),
                });
            }
        }
        assert_eq!(run.kind(), kind, "reach({kind:?})");
        run
    }

    /// The same, for a rejoin. Only the states that have an id.
    pub fn reach_rejoined(kind: StateKind) -> Run {
        let mut run = Run::rejoin();
        match kind {
            StateKind::H => {}
            StateKind::M => {
                run.running();
            }
            StateKind::R | StateKind::W | StateKind::A | StateKind::C => {
                run.running();
                run.tick();
                run.mint_token();
                if kind != StateKind::R {
                    run.tick();
                    run.attached(false, false);
                }
                if matches!(kind, StateKind::A | StateKind::C) {
                    let stamp = run.stamp();
                    run.ev(Event::OfferSeen { stamp });
                }
                if kind == StateKind::C {
                    run.send(EventKind::SessionClosed);
                }
            }
            _ => panic!("a rejoin has no {kind:?}"),
        }
        assert_eq!(run.kind(), kind, "reach_rejoined({kind:?})");
        assert_eq!(run.launch.origin(), Origin::Rejoin);
        run
    }

    /// One event of a kind, as a healthy driver would send it now: current epoch, this session.
    pub fn sample(&self, kind: EventKind) -> Event {
        use EventKind as K;
        let stamp = self.stamp();
        let silence = Silence {
            sent_awake_ms: self.clock.awake_ms,
            cause: SilenceCause::Timeout,
        };
        match kind {
            K::LaunchCreated => Event::LaunchCreated {
                record: record(RecordState::Assigned),
                signaling: Some(self.token(TokenKind::Signaling)),
                transport: Some(self.token(TokenKind::Transport)),
            },
            K::LaunchRetryable => Event::LaunchRetryable {
                refusal: answer(503, "capacity_exhausted"),
                retry_after_ms: None,
            },
            K::LaunchFinal => Event::LaunchFinal {
                refusal: answer(403, "forbidden"),
            },
            K::LaunchUnknown => Event::LaunchUnknown,
            K::LaunchNotSent => Event::LaunchNotSent {
                cause: SilenceCause::Unreachable,
            },
            K::Unauthorized => Event::Unauthorized { session: None },
            K::UpdateRequired => Event::UpdateRequired {
                versions: Versions::default(),
            },
            K::RecordWaiting => Event::RecordWaiting {
                record: self.read(RecordState::Starting),
            },
            K::RecordRunning => Event::RecordRunning {
                record: self.read(RecordState::Running),
            },
            K::RecordEnded => Event::RecordEnded {
                record: record(RecordState::Stopped),
            },
            K::Gone => Event::Gone { id: ID.to_owned() },
            K::PollForbidden => Event::PollForbidden { id: ID.to_owned() },
            K::Stateless => Event::Stateless {
                id: ID.to_owned(),
                answer: answer(503, "unavailable"),
                retry_after_ms: None,
            },
            K::Unanswered => Event::Unanswered {
                id: ID.to_owned(),
                of: Asked::Read,
                silence,
            },
            K::MintToken => Event::MintToken {
                id: ID.to_owned(),
                token: self.token(self.launch.want().token()),
            },
            K::MintRetry => Event::MintRetry {
                id: ID.to_owned(),
                error: answer(503, "agent_not_connected"),
                route: self.launch.want().token(),
                retry_after_ms: None,
            },
            K::MintNotReconnectable => not_reconnectable("session_not_reconnectable"),
            K::MintTransportUnavailable => Event::MintTransportUnavailable {
                id: ID.to_owned(),
                error: answer(409, "transport_unavailable"),
            },
            K::Found => Event::Found {
                record: record(RecordState::Assigned),
                exact: false,
            },
            K::NotFound => Event::NotFound,
            K::DiscoveryFailed => Event::DiscoveryFailed { silence: None },
            K::Attached => Event::Attached {
                kept: Kept {
                    video: false,
                    audio: false,
                },
            },
            K::AttachFailed => Event::AttachFailed,
            K::SocketOpen => Event::SocketOpen { stamp },
            K::OfferSeen => Event::OfferSeen { stamp },
            K::VideoConnected => Event::VideoConnected { stamp },
            K::Decoded => Event::Decoded { stamp },
            K::FirstFrame => Event::FirstFrame { stamp },
            K::Minor => Event::Minor,
            K::PeersLost => Event::PeersLost { stamp },
            K::SocketLost => Event::SocketLost {
                code: Some(1006),
                stamp,
            },
            K::HostAway => Event::HostAway {
                code: Some(4500),
                stamp,
            },
            K::NotAssigned => Event::NotAssigned {
                code: Some(4409),
                stamp,
            },
            K::SessionClosed => Event::SessionClosed {
                code: Some(4404),
                stamp,
            },
            K::HostBye => Event::HostBye {
                code: Some(1000),
                stamp,
            },
            K::TakenOver => Event::TakenOver {
                code: Some(4410),
                stamp,
            },
            K::VideoRefused => Event::VideoRefused { stamp },
            K::VideoAbandoned => Event::VideoAbandoned { stamp },
            K::Unplayable => Event::Unplayable { stamp },
            K::WtRetryable => Event::WtRetryable {
                cause: WtRetry::AuthFailed,
                stamp,
            },
            K::WtFallback => Event::WtFallback {
                reason: FallbackReason::DeadlinePassed,
                stamp,
            },
            K::LegacyHostLost => Event::LegacyHostLost,
            K::Stale => Event::Stale,
            K::Cancel => Event::Cancel,
            K::End => Event::End,
            K::Resumed => Event::Resumed,
            K::Tick => Event::Tick,
        }
    }
}

/// A `409` from the signaling-token mint of this session.
pub(super) fn not_reconnectable(code: &str) -> Event {
    Event::MintNotReconnectable {
        error: answer(409, code),
        route: TokenKind::Signaling,
        id: ID.to_owned(),
    }
}

/// The same event with another stamp, if it carries one.
pub(super) fn restamp(event: Event, stamp: Stamp) -> Event {
    match event {
        Event::SocketOpen { .. } => Event::SocketOpen { stamp },
        Event::OfferSeen { .. } => Event::OfferSeen { stamp },
        Event::VideoConnected { .. } => Event::VideoConnected { stamp },
        Event::Decoded { .. } => Event::Decoded { stamp },
        Event::FirstFrame { .. } => Event::FirstFrame { stamp },
        Event::PeersLost { .. } => Event::PeersLost { stamp },
        Event::Unplayable { .. } => Event::Unplayable { stamp },
        Event::SocketLost { code, .. } => Event::SocketLost { code, stamp },
        Event::HostAway { code, .. } => Event::HostAway { code, stamp },
        Event::NotAssigned { code, .. } => Event::NotAssigned { code, stamp },
        Event::SessionClosed { code, .. } => Event::SessionClosed { code, stamp },
        Event::HostBye { code, .. } => Event::HostBye { code, stamp },
        Event::TakenOver { code, .. } => Event::TakenOver { code, stamp },
        Event::VideoRefused { .. } => Event::VideoRefused { stamp },
        Event::VideoAbandoned { .. } => Event::VideoAbandoned { stamp },
        Event::WtRetryable { cause, .. } => Event::WtRetryable { cause, stamp },
        Event::WtFallback { reason, .. } => Event::WtFallback { reason, stamp },
        other => other,
    }
}

/// The session a control answer is about, as the machine fences it (Q6).
pub(super) fn about(event: &Event) -> Option<&str> {
    match event {
        Event::RecordWaiting { record }
        | Event::RecordRunning { record }
        | Event::RecordEnded { record } => Some(&record.id),
        Event::Gone { id }
        | Event::PollForbidden { id }
        | Event::Stateless { id, .. }
        | Event::Unanswered { id, .. }
        | Event::MintToken { id, .. }
        | Event::MintRetry { id, .. }
        | Event::MintNotReconnectable { id, .. }
        | Event::MintTransportUnavailable { id, .. } => Some(id),
        Event::Unauthorized { session } => session.as_deref(),
        _ => None,
    }
}

pub(super) fn ids(trace: &[Rule]) -> String {
    trace.iter().map(|r| r.id()).collect::<Vec<_>>().join(" ")
}

/// A session on WebTransport: `created` then wants it.
pub(super) fn webtransport(state: RecordState) -> Record {
    Record {
        transport: Served::WebTransport,
        ..record(state)
    }
}
