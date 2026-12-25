//! Which sign-in the page runs on, and what it tells the bootstrap about it.
//!
//! The page starts on the web app's stored sign-in, which the bootstrap chose
//! (`web/routes.js`), and while it runs on that one the stored sign-in decides about the page.
//! A sign-out or a sign-in made inside the page ends that: from then on the page runs on a
//! sign-in of its own, and says so to the bootstrap (`photon:sign-in`).
//!
//! Plain `std`, so its tests run on the host (`scripts/check/check-photon-web.sh`).

/// What the page sees of its sign-in in one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen<'a> {
    /// Nobody is signed in: the start, and after a sign-out.
    SignedOut,
    /// A sign-in is under way or has failed: nothing is settled.
    Between,
    /// No server is open (the person chose Change server): nothing is asked of any server.
    Closed,
    /// Signed in to the account with this id.
    Account(&'a str),
}

/// Whether a `401` to a request that carried the page's token says that the token is dead.
///
/// The contract's error body names the reason (`{"error":{"code":…}}`, `control-api.md`):
/// `invalid_credentials` is a password the person typed that the server did not accept (the
/// current one, where the password is changed), and the token is as good as before. Any other
/// code (`unauthorized` for a token that is missing, expired or revoked), and a body that
/// cannot be read, is the token's.
pub(crate) fn token_refused(body: &[u8]) -> bool {
    error_code(body) != Some("invalid_credentials")
}

/// The `code` of the contract's error body: the string of its first `"code"` key. Read without
/// a JSON parser, so that this file stays plain `std`.
fn error_code(body: &[u8]) -> Option<&str> {
    const KEY: &str = "\"code\"";
    let text = std::str::from_utf8(body).ok()?;
    let after = &text[text.find(KEY)? + KEY.len()..];
    let value = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    Some(&value[..value.find('"')?])
}

/// What the page tells the bootstrap when its sign-in changed inside the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    /// Signed out inside the page.
    SignedOut,
    /// Signed in, to the account with this id, and not by the stored sign-in the bootstrap
    /// chose.
    SignedIn(String),
}

/// The account the page is signed in to, followed from frame to frame.
#[derive(Debug)]
pub(crate) struct Followed {
    /// Whose the stored sign-in is that the bootstrap chose, where it could tell.
    handed: Option<String>,
    /// The page has been signed in, or its account has signed out.
    started: bool,
    account: Option<String>,
    /// The account whose sign-out was told at the press ([`Self::signing_out`]) and does not
    /// show yet: the server is still being asked.
    leaving: Option<String>,
}

impl Followed {
    /// A page that starts on the stored sign-in of the account `handed`.
    pub(crate) fn started_on(handed: Option<String>) -> Self {
        Followed {
            handed,
            started: false,
            account: None,
            leaving: None,
        }
    }

    /// The person pressed Sign out (or removed the page's server), and the bootstrap has been
    /// told so at once, before the server is asked. Until the sign-out shows, the account
    /// still seen is the one that is leaving and is no sign-in, and the sign-out itself is not
    /// told a second time: a later word of it could stand over a sign-in the same account has
    /// made since.
    ///
    /// The model tells no sign-out while a stream is on screen, where core refuses it. Should
    /// core refuse one that was told all the same (a launch that had started and was not
    /// published yet), the account goes on showing and stays the one that is leaving until a
    /// second press signs it out: nothing is stored of it any more, and nothing here tells a
    /// refused sign-out from one still under way.
    pub(crate) fn signing_out(&mut self) {
        self.started = true;
        if let Some(account) = self.account.take() {
            self.leaving = Some(account);
        }
    }

    /// The account the page is signed in to, as last seen.
    pub(crate) fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    /// What the page sees now, and what the bootstrap is told of it: nothing while nothing
    /// changed, nothing while a sign-in is not settled, and nothing for the page's first
    /// sign-in when it is to the account the bootstrap chose (the stored one, restored). A
    /// first sign-in to another account, or where the bootstrap could not tell whose the stored
    /// one is, was made inside the page or is to be made known there: it is told.
    ///
    /// The page looks once a frame. A sign-out and a sign-in of the same account between two
    /// frames is seen as no change: the same account's page goes on as it was.
    pub(crate) fn now(&mut self, seen: Seen<'_>) -> Option<Told> {
        match seen {
            Seen::Between => None,
            Seen::Closed => {
                // With no server open no sign-out is under way: whoever shows next is told.
                self.leaving = None;
                None
            }
            Seen::SignedOut => {
                // A sign-out told at the press shows now, and is not told again.
                self.leaving = None;
                self.account.take().map(|_| Told::SignedOut)
            }
            Seen::Account(account) => {
                if self.leaving.as_deref() == Some(account) {
                    return None;
                }
                self.leaving = None;
                if self.account.as_deref() == Some(account) {
                    return None;
                }
                self.account = Some(account.to_owned());
                let first = !std::mem::replace(&mut self.started, true);
                if first && self.handed.as_deref() == Some(account) {
                    return None;
                }
                Some(Told::SignedIn(account.to_owned()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Followed, Seen, Told, token_refused};

    const ONE: &str = "made-up-account-1";
    const TWO: &str = "made-up-account-2";

    fn told_in(id: &str) -> Option<Told> {
        Some(Told::SignedIn(id.to_owned()))
    }

    #[test]
    fn only_a_change_made_inside_the_page_is_told() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        // Not signed in yet, the stored sign-in under way, then restored: nothing to tell.
        assert_eq!(page.now(Seen::SignedOut), None);
        assert_eq!(page.now(Seen::Between), None);
        assert_eq!(page.now(Seen::Account(ONE)), None);
        assert_eq!(page.now(Seen::Account(ONE)), None, "frame after frame");
        assert_eq!(page.account(), Some(ONE));
        // Signed out inside the page, once.
        assert_eq!(page.now(Seen::SignedOut), Some(Told::SignedOut));
        assert_eq!(page.now(Seen::SignedOut), None);
        assert_eq!(page.account(), None);
        // Another account signs in on the page's own form: under way, then in.
        assert_eq!(page.now(Seen::Between), None);
        assert_eq!(page.now(Seen::Account(TWO)), told_in(TWO));
        assert_eq!(page.now(Seen::Account(TWO)), None);
        assert_eq!(page.account(), Some(TWO));
        // And out again, and the first one in again: each is told.
        assert_eq!(page.now(Seen::SignedOut), Some(Told::SignedOut));
        assert_eq!(page.now(Seen::Account(ONE)), told_in(ONE));
    }

    #[test]
    fn a_sign_out_told_at_the_press_is_not_told_again() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(page.now(Seen::Account(ONE)), None);
        // The press: the bootstrap is told there and then, and the page holds nobody.
        page.signing_out();
        assert_eq!(page.account(), None);
        // The server is still being asked, and the account still shows: that is no sign-in.
        for _ in 0..3 {
            assert_eq!(page.now(Seen::Account(ONE)), None);
            assert_eq!(page.account(), None);
        }
        // The sign-out shows: nothing more to tell.
        assert_eq!(page.now(Seen::SignedOut), None);
        assert_eq!(page.now(Seen::SignedOut), None);
        // The same account signs in again on the page's form: that is told.
        assert_eq!(page.now(Seen::Between), None);
        assert_eq!(page.now(Seen::Account(ONE)), told_in(ONE));
        // Another account shows while the first one's sign-out was still under way.
        let mut other = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(other.now(Seen::Account(ONE)), None);
        other.signing_out();
        assert_eq!(other.now(Seen::Account(TWO)), told_in(TWO));
        assert_eq!(
            other.now(Seen::Account(ONE)),
            told_in(ONE),
            "no longer the one leaving"
        );
        // A press before the stored sign-in was restored: whoever shows after it is told.
        let mut early = Followed::started_on(Some(ONE.to_owned()));
        early.signing_out();
        assert_eq!(early.now(Seen::SignedOut), None);
        assert_eq!(early.now(Seen::Account(ONE)), told_in(ONE));
    }

    #[test]
    fn a_refused_sign_out_is_signed_out_by_a_second_press() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(page.now(Seen::Account(ONE)), None);
        // The first press, which core refuses after all (a launch had started and was not
        // published yet): the account goes on showing, and is not told as a sign-in.
        page.signing_out();
        for _ in 0..3 {
            assert_eq!(page.now(Seen::Account(ONE)), None);
        }
        // The second press, and the sign-out shows: nothing is told a second time.
        page.signing_out();
        assert_eq!(page.now(Seen::Account(ONE)), None);
        assert_eq!(page.now(Seen::SignedOut), None);
        assert_eq!(page.account(), None);
        // Whoever signs in after that is told.
        assert_eq!(page.now(Seen::Account(ONE)), told_in(ONE));
    }

    #[test]
    fn a_removed_server_leaves_nobody_and_nothing_under_way() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(page.now(Seen::Account(ONE)), None);
        // Change server: no server is open, and the page still holds its account.
        assert_eq!(page.now(Seen::Closed), None);
        assert_eq!(page.account(), Some(ONE));
        // The server is removed, which the bootstrap was told as a sign-out.
        page.signing_out();
        assert_eq!(page.now(Seen::Closed), None);
        assert_eq!(page.account(), None);
        // It is added again and the same account signs in: that is a sign-in, and is told.
        assert_eq!(page.now(Seen::Between), None);
        assert_eq!(page.now(Seen::Account(ONE)), told_in(ONE));
    }

    #[test]
    fn a_wrong_password_is_not_a_dead_token() {
        // `POST /v1/me/password` with a wrong current password: the token is as good as before.
        let wrong = br#"{ "error": { "code": "invalid_credentials", "message": "made up" } }"#;
        assert!(!token_refused(wrong));
        assert!(!token_refused(
            br#"{"error":{"code":"invalid_credentials"}}"#
        ));
        assert!(!token_refused(
            br#"{"error":{"message":"m","code" : "invalid_credentials"}}"#
        ));
        // The same request with a token that is missing, expired or revoked: the page ends.
        let dead = br#"{ "error": { "code": "unauthorized", "message": "made up" } }"#;
        assert!(token_refused(dead));
        // Whatever cannot be read as that is the token's as well.
        let unread: [&[u8]; 7] = [
            b"",
            b"Unauthorized",
            b"{}",
            br#"{"error":{"code":7}}"#,
            br#"{"error":{"code":"invalid_credentials_and_more"}}"#,
            br#"{"error":{"code":"invalid_credentials"#,
            &[0xff, 0xfe],
        ];
        for body in unread {
            assert!(token_refused(body), "{body:?}");
        }
    }

    #[test]
    fn a_sign_in_that_is_not_settled_changes_nothing() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(page.now(Seen::Account(ONE)), None);
        // The same account is restored once more: under way, then in. Nothing was told, and
        // the page is that account's throughout.
        assert_eq!(page.now(Seen::Between), None);
        assert_eq!(page.account(), Some(ONE));
        assert_eq!(page.now(Seen::Account(ONE)), None);
    }

    #[test]
    fn a_first_sign_in_that_is_not_the_chosen_accounts_is_told() {
        // The stored sign-in could not be restored, and another account signed in on the form.
        let mut other = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(other.now(Seen::SignedOut), None);
        assert_eq!(other.now(Seen::Between), None);
        assert_eq!(other.now(Seen::Account(TWO)), told_in(TWO));
        // The bootstrap could not tell whose the stored sign-in is: the page says who it is.
        let mut unknown = Followed::started_on(None);
        assert_eq!(unknown.now(Seen::Account(ONE)), told_in(ONE));
        assert_eq!(unknown.now(Seen::Account(ONE)), None);
    }

    #[test]
    fn a_change_between_two_frames_is_told_as_the_account_it_ended_on() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        assert_eq!(page.now(Seen::Account(ONE)), None);
        assert_eq!(page.now(Seen::Account(TWO)), told_in(TWO));
    }

    #[test]
    fn a_page_that_never_signed_in_tells_nothing() {
        let mut page = Followed::started_on(Some(ONE.to_owned()));
        for seen in [Seen::SignedOut, Seen::Between, Seen::SignedOut] {
            assert_eq!(page.now(seen), None);
        }
    }
}
