//! What the view tells the person about sign-ins and saved servers, and what the add-server and
//! sign-in fields hold from one screen to the next: plain state with one method per thing that
//! happens, so the rules are tested here without a window. `app.rs` calls these methods; which
//! event calls which is that view's wiring, which needs a window and is not tested here.

use quasar_client_core::session_view::launch::play_refused_toast;
use quasar_client_core::session_view::loader::{Toast, ToastVariant};
use quasar_client_core::storage::{Restored, ServerId, Warning};

use crate::device::Form;
use crate::epoch::{Epoch, Note};

/// The notices and alerts about the live runtime's sign-in and the saved servers.
#[derive(Debug)]
pub struct Notes {
    notice: Option<Notice>,
    /// "Your saved sign-in was not used": on the sign-in screen.
    saved_elsewhere: Note,
    /// "This sign-in will not be remembered": on the library, and on the sign-in screen when a
    /// saved server's restore could not sign in and this run has no device key.
    not_remembered: Note,
    /// The server just opened said its sign-in was stored for another address; whether that is
    /// worth saying waits for the restore's outcome.
    elsewhere_pending: bool,
    /// A launch asked for from outside the window did not go (`model::outside`): a toast on the
    /// frame, a line on the screens before it.
    launch_refused: Option<LaunchNote>,
    /// What this device is called in what is said.
    form: Form,
}

/// A storage failure to show on the next screen (the list, or the sign-in form), and the saved
/// server it is about, if any.
#[derive(Debug)]
struct Notice {
    text: String,
    about: Option<ServerId>,
}

/// What became of a launch asked for from outside the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchNote {
    toast: Toast,
    /// The same for a signed-out screen, which never names a game; `None`: nothing to say there.
    signed_out: Option<String>,
}

impl LaunchNote {
    /// `app_name` did not start, and why.
    pub fn refused(app_name: &str, why: &str) -> Self {
        let toast = play_refused_toast(app_name, why);
        LaunchNote {
            signed_out: Some(format!("The game didn't start. {}", toast.body)),
            toast,
        }
    }

    /// `app_name` runs already: Continue playing is offered, not pressed.
    pub fn running(app_name: &str) -> Self {
        LaunchNote {
            toast: Toast {
                variant: ToastVariant::Info,
                title: format!("{app_name} is already running"),
                body: "Continue playing?".to_owned(),
                action: None,
                detail: None,
            },
            signed_out: None,
        }
    }
}

impl Notes {
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| notice.text.as_str())
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice {
            text: text.into(),
            about: None,
        });
    }

    /// A notice about one saved server ("… could not be opened"): it goes when that server is
    /// removed.
    pub fn say_about(&mut self, id: ServerId, text: impl Into<String>) {
        self.notice = Some(Notice {
            text: text.into(),
            about: Some(id),
        });
    }

    /// Notes about a `form` device ("this iPhone's keychain").
    pub fn for_device(form: Form) -> Self {
        Notes {
            notice: None,
            saved_elsewhere: Note::default(),
            not_remembered: Note::default(),
            elsewhere_pending: false,
            launch_refused: None,
            form,
        }
    }

    pub fn form(&self) -> Form {
        self.form
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
        self.launch_refused = None;
    }

    pub fn say_launch(&mut self, note: LaunchNote) {
        self.launch_refused = Some(note);
    }

    pub fn launch_refused(&self) -> Option<&Toast> {
        self.launch_refused.as_ref().map(|note| &note.toast)
    }

    /// The same as one line, for the signed-out screens: it names no game.
    pub fn launch_refused_line(&self) -> Option<String> {
        self.launch_refused.as_ref()?.signed_out.clone()
    }

    /// Returns whether there was one.
    pub fn dismiss_launch_refused(&mut self) -> bool {
        self.launch_refused.take().is_some()
    }

    /// A saved server was removed: a notice about it is no longer true.
    pub fn removed(&mut self, id: ServerId) {
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.about == Some(id))
        {
            self.notice = None;
        }
    }

    /// A saved server's runtime was installed; `saved_elsewhere` when opening it found its
    /// sign-in stored for another address (`Warning::SavedForAnotherAddress`). Its restore runs
    /// next and decides what is said.
    pub fn opened(&mut self, saved_elsewhere: bool) {
        self.elsewhere_pending = saved_elsewhere;
        self.saved_elsewhere.clear();
    }

    /// The opened server's restore ended. "Your saved sign-in was not used" shows only if the
    /// person is left signed out and opening said the sign-in was for another address; it never
    /// outlives the restore otherwise. "Will not be remembered" shows when the restore did not
    /// sign in and this run has no device key: a sign-in now would last for this run only.
    pub fn restored(&mut self, epoch: &Epoch, outcome: &Restored, has_device_key: bool) {
        let pending = std::mem::take(&mut self.elsewhere_pending);
        let signed_in = matches!(outcome, Restored::WithToken | Restored::WithSavedPassword);
        if pending && *outcome == Restored::SignedOut {
            self.saved_elsewhere.raise(epoch);
        } else {
            self.saved_elsewhere.clear();
        }
        if !signed_in && !has_device_key {
            self.not_remembered.raise(epoch);
        } else {
            self.not_remembered.clear();
        }
        match outcome {
            Restored::VaultUnavailable(error) => {
                self.say(format!("The saved sign-in could not be read: {error}"));
            }
            Restored::OriginMismatch => self.say(
                "The saved sign-in was not used: this player does not connect to the server's \
                 saved address.",
            ),
            Restored::ListedAsSignedOut => self.say(listed_as_signed_out(self.form)),
            // The player's own problem says what went wrong.
            Restored::WithToken
            | Restored::WithSavedPassword
            | Restored::SignedOut
            | Restored::NotCompleted(_) => {}
        }
    }

    /// The person submitted the sign-in form.
    pub fn submitting(&mut self) {
        self.clear_notice();
        self.saved_elsewhere.clear();
    }

    /// A sign-in succeeded; `warnings` say what of it was not kept.
    pub fn signed_in(&mut self, epoch: &Epoch, warnings: &[Warning]) {
        self.saved_elsewhere.clear();
        // About this sign-in only: a later one that is kept clears it.
        if warnings.contains(&Warning::NoDeviceKey) {
            self.not_remembered.raise(epoch);
        } else {
            self.not_remembered.clear();
        }
        self.notice = describe_warnings(warnings).map(|text| Notice { text, about: None });
    }

    /// A sign-in was refused, did not complete, or was superseded. Without a device key the
    /// "will not be remembered" alert still holds for the next try.
    pub fn sign_in_failed(&mut self, has_device_key: bool) {
        if has_device_key {
            self.not_remembered.clear();
        }
    }

    /// The person signed out: nothing said about the old sign-in holds.
    pub fn signed_out(&mut self) {
        self.launch_refused = None;
        self.elsewhere_pending = false;
        self.saved_elsewhere.clear();
        self.not_remembered.clear();
    }

    pub fn dismiss_not_remembered(&mut self) {
        self.not_remembered.clear();
    }

    pub fn saved_elsewhere(&self, epoch: &Epoch) -> bool {
        self.saved_elsewhere.showing(epoch)
    }

    pub fn not_remembered(&self, epoch: &Epoch) -> bool {
        self.not_remembered.showing(epoch)
    }
}

/// Said once, on the library, when this build cannot start a session (core's
/// `can_start_sessions`: no media engine, or nothing it can decode), in place of Launch.
pub fn cannot_play_yet(form: Form) -> String {
    format!(
        "This build of Photon cannot play streams on {} yet, so apps cannot be launched from \
         here. You can still sign in and see your library.",
        form.noun()
    )
}

/// Said when a saved server is treated as signed out only because the server list says so
/// (`Restored::ListedAsSignedOut`).
pub fn listed_as_signed_out(form: Form) -> String {
    format!(
        "You are signed out of this server because Photon's list of saved servers says you signed \
         out, although {}'s keychain has no record of it. Your saved sign-in was not used, and \
         nothing was deleted. Sign in to use this server again.",
        form.noun()
    )
}

/// Said once when a launch finished sign-outs an earlier run began and could not finish
/// (`Storage::finish_sign_outs`), naming the servers.
pub fn sign_outs_finished(names: &[String], form: Form) -> String {
    format!(
        "Photon finished signing you out of {}. The sign-out was interrupted last time, so the \
         saved sign-in it left behind on {} has now been removed.",
        names.join(", "),
        form.noun()
    )
}

/// The sign-in screen's line for a certificate the transport refused. For a saved server (its pin
/// is what refused it, when its certificate has changed) it says what to do: this round has no
/// way to review a changed certificate in place.
pub fn certificate_refused(message: &str, saved: bool) -> String {
    let mut text = format!("The server's certificate was refused: {message}");
    if saved {
        text.push_str(
            " If the server's certificate was replaced, remove this server from Saved servers \
             (Change server) and add it again to review the new certificate.",
        );
    }
    text
}

/// The first warning worth a line under the form. `NoDeviceKey` and `SavedForAnotherAddress`
/// have their own alerts.
pub fn describe_warnings(warnings: &[Warning]) -> Option<String> {
    let first = warnings.iter().find(|warning| {
        !matches!(
            warning,
            Warning::NoDeviceKey | Warning::SavedForAnotherAddress
        )
    })?;
    Some(match first {
        Warning::TokenNotSaved(error) => {
            format!("Signed in, but the sign-in could not be saved for next time: {error}")
        }
        Warning::PasswordNotSaved(error) => {
            format!("Signed in, but your password could not be remembered: {error}")
        }
        Warning::PasswordNotDeleted(error) => {
            format!("Signed in, but the password saved earlier could not be forgotten: {error}")
        }
        Warning::LastUsedNotSaved(error) => format!("Signed in. {error}"),
        // Raised only while the mark is still on disk (core decides).
        Warning::SignOutMarkNotCleared(error) => format!(
            "Signed in, but Photon will treat this server as signed out after it restarts: the \
             earlier sign-out could not be cleared from the saved server list ({error}). Your \
             saved sign-in is kept; sign in again then."
        ),
        // Each has its own alert.
        Warning::NoDeviceKey | Warning::SavedForAnotherAddress => return None,
    })
}

/// The add-server address and the sign-in e-mail. The password is the view's own (a wiping
/// buffer).
#[derive(Debug, Default)]
pub struct Fields {
    pub address: String,
    pub email: String,
}

impl Fields {
    /// The add-server flow finished (the server's runtime is installed) or was left (Saved
    /// servers, opening a saved one): the next time it starts empty.
    pub fn add_flow_left(&mut self) {
        self.address.clear();
    }

    /// The server on screen changes (`AppModel::next_epoch`): the e-mail typed for the last one
    /// is that server's account, so the next sign-in form starts without it.
    pub fn server_changed(&mut self) {
        self.email.clear();
    }

    /// The person signed out of `account_email` (from the signed-in state in memory, so nothing
    /// is read from the Keychain or stored for it): the sign-in screen that follows has it
    /// filled in. Unknown, the field is left as it is.
    pub fn signed_out(&mut self, account_email: Option<&str>) {
        if let Some(email) = account_email.filter(|email| !email.is_empty()) {
            email.clone_into(&mut self.email);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::storage::VaultError;
    use uuid::Uuid;

    fn live() -> Epoch {
        let mut epoch = Epoch::default();
        epoch.advance();
        epoch
    }

    /// #336 (3): the warning shows when the restore leaves the person signed out, and is gone
    /// after any other outcome (it used to stay until a sign-in was submitted).
    #[test]
    fn saved_elsewhere_is_decided_by_the_restore() {
        let epoch = live();
        let mut notes = Notes::for_device(Form::Mac);
        notes.opened(true);
        notes.restored(&epoch, &Restored::SignedOut, true);
        assert!(notes.saved_elsewhere(&epoch));

        for outcome in [
            Restored::WithToken,
            Restored::WithSavedPassword,
            Restored::NotCompleted("down".into()),
            Restored::OriginMismatch,
            Restored::VaultUnavailable(VaultError("locked".into())),
        ] {
            let mut notes = Notes::for_device(Form::Mac);
            notes.opened(true);
            notes.restored(&epoch, &outcome, true);
            assert!(!notes.saved_elsewhere(&epoch), "{outcome:?}");
        }

        // Not warned at opening: never shown.
        let mut notes = Notes::for_device(Form::Mac);
        notes.opened(false);
        notes.restored(&epoch, &Restored::SignedOut, true);
        assert!(!notes.saved_elsewhere(&epoch));
    }

    /// #336 (3): signing out clears it.
    #[test]
    fn saved_elsewhere_goes_with_a_sign_out() {
        let epoch = live();
        let mut notes = Notes::for_device(Form::Mac);
        notes.opened(true);
        notes.restored(&epoch, &Restored::SignedOut, true);
        notes.signed_out();
        assert!(!notes.saved_elsewhere(&epoch));
    }

    /// #336 (6): no device key at launch: a restore that does not sign in says the sign-in will
    /// not be remembered (it used to say nothing); one that signs in with the stored token does
    /// not.
    #[test]
    fn no_device_key_at_restore_is_said() {
        let epoch = live();
        for outcome in [
            Restored::SignedOut,
            Restored::NotCompleted("down".into()),
            Restored::VaultUnavailable(VaultError("locked".into())),
        ] {
            let mut notes = Notes::for_device(Form::Mac);
            notes.opened(false);
            notes.restored(&epoch, &outcome, false);
            assert!(notes.not_remembered(&epoch), "{outcome:?}");
            // A refused typed sign-in does not make it untrue.
            notes.sign_in_failed(false);
            assert!(notes.not_remembered(&epoch), "{outcome:?}");
        }
        let mut notes = Notes::for_device(Form::Mac);
        notes.restored(&epoch, &Restored::WithToken, false);
        assert!(!notes.not_remembered(&epoch));
        // With a device key there is nothing to say.
        let mut notes = Notes::for_device(Form::Mac);
        notes.restored(&epoch, &Restored::SignedOut, true);
        assert!(!notes.not_remembered(&epoch));
    }

    /// #337 (1): a server treated as signed out only on the list's word is said, once, on the
    /// restore's outcome.
    #[test]
    fn a_sign_out_on_the_lists_word_alone_is_said() {
        let epoch = live();
        let mut notes = Notes::for_device(Form::Mac);
        notes.opened(false);
        notes.restored(&epoch, &Restored::ListedAsSignedOut, true);
        assert_eq!(
            notes.notice(),
            Some(listed_as_signed_out(Form::Mac).as_str())
        );
        // A plain sign-out says nothing.
        let mut notes = Notes::for_device(Form::Mac);
        notes.restored(&epoch, &Restored::SignedOut, true);
        assert_eq!(notes.notice(), None);
    }

    /// #337 (8): a refused certificate on a saved server says how to review a new one; on a
    /// server being added the review itself is the next step, so nothing more is said.
    #[test]
    fn a_refused_certificate_on_a_saved_server_says_what_to_do() {
        let saved = certificate_refused("the pin does not match", true);
        assert!(saved.contains("the pin does not match"), "{saved}");
        assert!(saved.contains("remove this server"), "{saved}");
        assert!(saved.contains("add it again"), "{saved}");
        let new = certificate_refused("the pin does not match", false);
        assert!(!new.contains("remove this server"), "{new}");
    }

    #[test]
    fn finished_sign_outs_name_their_servers() {
        let text = sign_outs_finished(&["Living room".into(), "Office".into()], Form::Mac);
        assert!(text.contains("Living room, Office"), "{text}");
    }

    /// #336 (7): "… could not be opened" goes when its server is removed, not when another is.
    #[test]
    fn a_notice_about_a_server_goes_with_it() {
        let (broken, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let mut notes = Notes::for_device(Form::Mac);
        notes.say_about(broken, "Living room could not be opened: locked");
        notes.removed(other);
        assert!(
            notes.notice().is_some(),
            "cleared by removing another server"
        );
        notes.removed(broken);
        assert_eq!(notes.notice(), None, "outlived its server");

        // A notice about no server stays.
        notes.say("The server could not be removed: quitting");
        notes.removed(broken);
        assert!(notes.notice().is_some());
    }

    /// #336 (7): the address field starts empty after the flow is left or finished.
    #[test]
    fn the_address_is_cleared_when_the_add_flow_is_left() {
        let mut fields = Fields {
            address: "https://quasar.example:8443".into(),
            email: String::new(),
        };
        fields.add_flow_left();
        assert_eq!(fields.address, "");
    }

    /// #336 (7): after a sign-out the e-mail of the account just signed out of is filled in.
    #[test]
    fn the_email_is_filled_in_after_a_sign_out() {
        let mut fields = Fields::default();
        fields.signed_out(Some("alex@example.com"));
        assert_eq!(fields.email, "alex@example.com");
        // Unknown: whatever was typed stays.
        fields.email = "typed@example.com".into();
        fields.signed_out(None);
        assert_eq!(fields.email, "typed@example.com");
    }

    #[test]
    fn warnings_with_their_own_alert_get_no_line() {
        assert_eq!(
            describe_warnings(&[Warning::NoDeviceKey, Warning::SavedForAnotherAddress]),
            None
        );
    }
}
