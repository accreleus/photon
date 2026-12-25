//! Account › Storage's "Export launcher files" (`crate::launcher_files`): the press asks the view
//! for a folder, and the files are written off the UI thread.

use std::path::PathBuf;

use quasar_client_core::player::LibraryState;
use uuid::Uuid;

use super::account::{LauncherExport, Section, STORAGE_EXPORT};
use super::nav::Route;
use super::{AppModel, Current, Event, FocusTarget};
use crate::launcher_files::{self, Report};
use crate::platform::fs::Folder;

impl AppModel {
    /// The button was pressed: the view asks for the folder on its next frame.
    pub(super) fn ask_launcher_export(&mut self) -> Result<(), String> {
        if self.account.launcher_export == LauncherExport::Busy {
            return Err("an export is already under way".into());
        }
        if !matches!(self.current, Some(Current::Saved(_))) {
            // The files name the saved server; without one no launch from outside would act.
            self.account.launcher_export =
                LauncherExport::Failed("Sign in to a saved server first.".into());
            return Ok(());
        }
        self.account.launcher_export = LauncherExport::Busy;
        self.export_ask = Some(self.account.epoch);
        Ok(())
    }

    /// Whether the view must ask for a folder, once: what to give back with the answer.
    pub fn take_export_ask(&mut self) -> Option<u64> {
        self.export_ask.take()
    }

    /// The person chose `folder`, or closed the picker (`Ok(None)`). `ask` is what
    /// [`Self::take_export_ask`] gave: an answer from before a sign-out or another server is
    /// dropped.
    pub fn export_folder_chosen(&mut self, ask: u64, folder: Result<Option<PathBuf>, String>) {
        if ask != self.account.epoch || self.account.launcher_export != LauncherExport::Busy {
            return;
        }
        self.edits += 1;
        let folder = match folder {
            Ok(Some(folder)) => folder,
            Ok(None) => return self.end_export(LauncherExport::Idle),
            Err(error) => {
                crate::log_line!("photon: no folder picker: {error}");
                return self.end_export(LauncherExport::Failed(
                    "The folder picker could not be opened.".into(),
                ));
            }
        };
        let (Some(Current::Saved(server)), Some(apps)) = (&self.current, self.library_titles())
        else {
            return self.end_export(LauncherExport::Failed("Your library is not loaded.".into()));
        };
        let server = *server;
        // Opened now, while it is the folder the person chose, and kept open for the writes.
        let folder = match Folder::open(&folder) {
            Ok(folder) => folder,
            Err(error) => {
                crate::log_line!("photon: the chosen folder was not opened: {error}");
                return self.end_export(LauncherExport::Failed(
                    "That folder could not be opened. If it is a link, choose the folder itself."
                        .into(),
                ));
            }
        };
        self.in_background(self.epoch.current(), move || Event::LaunchersExported {
            ask,
            report: launcher_files::export(&folder, server, &apps),
        });
    }

    /// Every app in the library: its id and title.
    fn library_titles(&self) -> Option<Vec<(Uuid, String)>> {
        match &self.runtime()?.snapshot().state.library {
            LibraryState::Ready { items, .. } => Some(
                items
                    .iter()
                    .map(|item| (item.id, item.name.clone()))
                    .collect(),
            ),
            _ => None,
        }
    }

    pub(super) fn launchers_exported(&mut self, ask: u64, report: Report) {
        if ask != self.account.epoch {
            return;
        }
        self.end_export(if report.complete() {
            LauncherExport::Done(report.message())
        } else {
            LauncherExport::Failed(report.message())
        });
    }

    /// The button takes presses again: focus back on it, if its page is still up.
    fn end_export(&mut self, state: LauncherExport) {
        self.account.launcher_export = state;
        if self.route() == Route::Account && self.account.section == Section::Storage {
            self.want_focus = Some(FocusTarget::Element(STORAGE_EXPORT.to_owned()));
        }
    }
}
