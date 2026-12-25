//! The abandoned launch (ADR-0007 G6): what core keeps after a give-up, and what the next Press
//! does about it. Pure data and rules; the by-id follow itself is the driver's.

use super::{
    Attachment, CardAction, Cause, Ms, Record, RecordState, ServerEnd, FOLLOW_IDLE_MS,
    FOLLOW_SHOWN_MS, REPLACEMENT_WAIT_MS,
};

/// What the by-id follow last learned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    /// The last read was a live record.
    Live {
        running: bool,
    },
    /// A read failed, or none has succeeded yet. Unknown is never gone.
    Unknown,
    Stopping,
    /// `stopped`, `failed`, or `404`.
    Ended,
}

/// One answer of `GET /v1/sessions/{id}` for the abandoned session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowRead<'a> {
    Record(&'a Record),
    /// `404`.
    Gone,
    /// Any other answer, or none.
    Failed,
}

/// The Press that meets an abandoned session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextPress<'a> {
    /// Play, on this app.
    Play { app: &'a str },
    /// Launch again, on the abandoned launch's own card: End-and-replace, an explicit choice.
    LaunchAgain,
}

/// What the client does with that Press (G6's table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressPlan {
    /// Rejoin by id (D7). Required: a second `POST` would make a second session.
    Rejoin { id: String },
    /// One release, then a Queued Play that waits for the follow to read ended.
    EndAndReplace { id: String },
    /// Ask first: "End ⟨game⟩ and play ⟨other⟩?". Nothing is released without that answer.
    /// `elsewhere` is CN-9's fact when the record carried it: attached on another device.
    Ask { id: String, elsewhere: Option<bool> },
    /// The session is winding down, or its release has been sent: a Queued Play behind it.
    Queue { id: String },
    /// Ended or gone: a plain launch.
    Launch,
}

/// A session a launch gave up on and left to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Abandoned {
    pub id: String,
    pub app: Option<String>,
    /// Why the launch gave up.
    pub cause: Cause,
    pub followed: Followed,
    /// CN-9, from the last record that carried it.
    pub attached: Option<Attachment>,
    /// Why the server ended it, once the follow read that. Its card is keyed on the
    /// `end_reason` here, never on whether the record read `stopped` or `failed`.
    pub end: Option<ServerEnd>,
    /// When its one release was asked for, by End session or by End-and-replace (awake time).
    released_at: Option<Ms>,
    /// End-and-replace was chosen: a Queued Play waits for it to end.
    replacing: bool,
    /// The follow's own latest read said `running`. What the launch read before it gave up
    /// does not count: Rejoin is not offered on that.
    read_running: bool,
}

impl Abandoned {
    pub(super) fn new(
        id: String,
        app: Option<String>,
        cause: Cause,
        last: Option<RecordState>,
    ) -> Abandoned {
        let followed = match last {
            Some(state) if state.is_ended() => Followed::of(state),
            Some(state) => Followed::Live {
                running: state == RecordState::Running,
            },
            None => Followed::Unknown,
        };
        Abandoned {
            id,
            app,
            cause,
            followed,
            attached: None,
            end: None,
            released_at: None,
            replacing: false,
            read_running: false,
        }
    }

    /// The launch that left this session behind had already asked for its release, from the
    /// card of an earlier end: this one starts released.
    pub(super) fn carry_release(&mut self, released_at: Option<Ms>) {
        self.released_at = self.released_at.or(released_at);
    }

    /// Whether the session's one release has been asked for, by End session or by
    /// End-and-replace. Its card then offers neither Rejoin nor End session, and the launch
    /// offers neither Keep waiting nor Check again.
    pub fn released(&self) -> bool {
        self.released_at.is_some()
    }

    /// When that release was asked for, in awake time.
    pub fn released_at(&self) -> Option<Ms> {
        self.released_at
    }

    /// Apply one read of the follow. A failed read marks the session unknown, never gone.
    pub fn read(&mut self, read: FollowRead<'_>) {
        self.read_running = matches!(
            read,
            FollowRead::Record(record) if record.state == RecordState::Running
        );
        self.followed = match read {
            FollowRead::Record(record) => {
                if record.attached.is_some() {
                    self.attached = record.attached;
                }
                self.app = Some(record.app.clone());
                if record.end.is_some() {
                    self.end = record.end.clone();
                }
                Followed::of(record.state)
            }
            FollowRead::Gone => Followed::Ended,
            FollowRead::Failed => Followed::Unknown,
        };
    }

    /// How often the follow reads: every 5 s while the card is up or a Play waits on the session,
    /// every 30 s otherwise.
    pub fn follow_every_ms(card_up_or_play_waiting: bool) -> Ms {
        if card_up_or_play_waiting {
            FOLLOW_SHOWN_MS
        } else {
            FOLLOW_IDLE_MS
        }
    }

    /// A late `running` on the abandoned record makes Rejoin the card's primary action: once
    /// the follow itself has read it, not on what the launch read before it gave up (a
    /// lost-contact card says "unknown" until then). Never when this device cannot play the
    /// session, and never once its release is out.
    pub fn primary(&self) -> Option<CardAction> {
        let offered =
            self.read_running && self.released_at.is_none() && self.cause != Cause::Unplayable;
        offered.then_some(CardAction::Rejoin)
    }

    /// What the next Press does (G6's table).
    pub fn press(&self, press: NextPress<'_>) -> PressPlan {
        let id = self.id.clone();
        match self.followed {
            Followed::Ended => PressPlan::Launch,
            Followed::Stopping => PressPlan::Queue { id },
            // Its release has been sent: nothing rejoins it or asks about it again.
            Followed::Live { .. } | Followed::Unknown if self.released_at.is_some() => {
                PressPlan::Queue { id }
            }
            Followed::Live { .. } | Followed::Unknown => match press {
                NextPress::LaunchAgain => PressPlan::EndAndReplace { id },
                NextPress::Play { app } if self.app.as_deref() == Some(app) => {
                    PressPlan::Rejoin { id }
                }
                NextPress::Play { .. } => PressPlan::Ask {
                    id,
                    elsewhere: self.attached.and_then(Attachment::elsewhere),
                },
            },
        }
    }

    /// End session, on the card of an ended launch (G1 routes that button here, since E ignores
    /// `End`): the id to release, once per session. A second call, or one after
    /// End-and-replace, releases nothing.
    pub fn end_session(&mut self, now_awake_ms: Ms) -> Option<String> {
        if self.released_at.is_some() {
            return None;
        }
        self.released_at = Some(now_awake_ms);
        Some(self.id.clone())
    }

    /// End-and-replace was chosen (on the card, or as the answer to [`PressPlan::Ask`]): the id
    /// to release, once, and a Queued Play then waits for the session to end. If End session
    /// already released it, nothing more is released and the Play still waits.
    pub fn end_and_replace(&mut self, now_awake_ms: Ms) -> Option<String> {
        self.replacing = true;
        self.end_session(now_awake_ms)
    }

    /// Whether the Queued Play behind an End-and-replace goes out now: the follow read ended or
    /// `404`, or 45 s have passed since the release and the Play is sent anyway.
    pub fn replacement_due(&self, now_awake_ms: Ms) -> bool {
        self.replacing
            && self.released_at.is_some_and(|at| {
                self.followed == Followed::Ended
                    || now_awake_ms.saturating_sub(at) >= REPLACEMENT_WAIT_MS
            })
    }
}

impl Followed {
    fn of(state: RecordState) -> Followed {
        match state {
            RecordState::Stopping => Followed::Stopping,
            RecordState::Stopped | RecordState::Failed => Followed::Ended,
            other => Followed::Live {
                running: other == RecordState::Running,
            },
        }
    }
}
