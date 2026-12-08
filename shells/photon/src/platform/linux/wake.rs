//! The wake/sleep assertion on Linux (`crate::awake` holds the rule): the session's
//! `org.freedesktop.ScreenSaver.Inhibit`, which KDE's PowerDevil, GNOME and most other desktops
//! honour for both the screen saver and display power management; where no such service is on
//! the bus, the desktop portal's `org.freedesktop.portal.Inhibit` (idle) through ashpd.
//!
//! Each [`take`](crate::awake::AssertionApi::take) is its own hold, as an IOKit assertion is:
//! the ScreenSaver's cookie (the service counts them), or one portal request per id, closed on
//! release. A hold belongs to this process's D-Bus connection, kept for the life of the
//! assertion, so a process that dies holds nothing: the service drops the inhibition with the
//! connection. Neither interface ever shows UI. With neither present, a take is refused and says
//! why (`KeepAwake` logs it once).
//!
//! Every call is async over zbus's own executor thread, driven here with
//! `futures_lite::future::block_on`; each is one round trip on the session bus.

use std::collections::HashMap;

use ashpd::desktop::inhibit::{InhibitFlags, InhibitOptions, InhibitProxy};
use ashpd::desktop::Request;
use futures_lite::future::block_on;

/// The ScreenSaver's name, path and interface (the freedesktop.org idle-inhibition spec).
const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";
const SCREENSAVER_PATH: &str = "/org/freedesktop/ScreenSaver";

/// The application name the ScreenSaver's inhibitor list shows.
const APP_NAME: &str = "Photon";

/// The display kept awake: the ScreenSaver's inhibit, or the portal's.
#[derive(Default)]
pub struct WakeAssertion {
    /// Found at the first take, then kept: its connection carries the holds.
    inhibitor: Option<Inhibitor>,
}

enum Inhibitor {
    ScreenSaver(zbus::Connection),
    Portal {
        proxy: InhibitProxy,
        held: HashMap<u32, Request<()>>,
        next: u32,
    },
}

impl std::fmt::Debug for WakeAssertion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match &self.inhibitor {
            None => "none yet",
            Some(Inhibitor::ScreenSaver(_)) => "ScreenSaver",
            Some(Inhibitor::Portal { .. }) => "portal",
        };
        f.debug_struct("WakeAssertion")
            .field("inhibitor", &kind)
            .finish()
    }
}

/// The ScreenSaver's `Inhibit` on `connection`: its cookie.
async fn screensaver_inhibit(connection: &zbus::Connection, reason: &str) -> zbus::Result<u32> {
    connection
        .call_method(
            Some(SCREENSAVER),
            SCREENSAVER_PATH,
            Some(SCREENSAVER),
            "Inhibit",
            &(APP_NAME, reason),
        )
        .await?
        .body()
        .deserialize::<u32>()
}

async fn screensaver_uninhibit(connection: &zbus::Connection, cookie: u32) -> zbus::Result<()> {
    connection
        .call_method(
            Some(SCREENSAVER),
            SCREENSAVER_PATH,
            Some(SCREENSAVER),
            "UnInhibit",
            &(cookie,),
        )
        .await
        .map(drop)
}

/// One portal hold: the request whose closing ends it.
async fn portal_inhibit(proxy: &InhibitProxy, reason: &str) -> ashpd::Result<Request<()>> {
    proxy
        .inhibit(
            None,
            InhibitFlags::Idle.into(),
            InhibitOptions::default().set_reason(reason),
        )
        .await
}

impl WakeAssertion {
    /// The first hold: the ScreenSaver if it answers, else the portal; the inhibitor and the id.
    async fn first(reason: &str) -> Result<(Inhibitor, u32), String> {
        let screensaver = match zbus::Connection::session().await {
            Ok(connection) => match screensaver_inhibit(&connection, reason).await {
                Ok(cookie) => return Ok((Inhibitor::ScreenSaver(connection), cookie)),
                Err(error) => format!("{SCREENSAVER}: {error}"),
            },
            Err(error) => return Err(format!("no session bus: {error}")),
        };
        let proxy = InhibitProxy::new()
            .await
            .map_err(|error| format!("{screensaver}; the portal's Inhibit: {error}"))?;
        let request = portal_inhibit(&proxy, reason)
            .await
            .map_err(|error| format!("{screensaver}; the portal's Inhibit: {error}"))?;
        crate::log_line!(
            "photon: no {SCREENSAVER} ({screensaver}); idle is inhibited through the portal"
        );
        let id = 1;
        Ok((
            Inhibitor::Portal {
                proxy,
                held: HashMap::from([(id, request)]),
                next: id,
            },
            id,
        ))
    }
}

impl crate::awake::AssertionApi for WakeAssertion {
    fn take(&mut self, reason: &str) -> Result<u32, String> {
        block_on(async {
            match &mut self.inhibitor {
                None => {
                    let (inhibitor, id) = Self::first(reason).await?;
                    self.inhibitor = Some(inhibitor);
                    Ok(id)
                }
                Some(Inhibitor::ScreenSaver(connection)) => screensaver_inhibit(connection, reason)
                    .await
                    .map_err(|error| format!("{SCREENSAVER}.Inhibit: {error}")),
                Some(Inhibitor::Portal { proxy, held, next }) => {
                    let request = portal_inhibit(proxy, reason)
                        .await
                        .map_err(|error| format!("the portal's Inhibit: {error}"))?;
                    *next = next.wrapping_add(1).max(1);
                    held.insert(*next, request);
                    Ok(*next)
                }
            }
        })
    }

    fn release(&mut self, id: u32) {
        let outcome = block_on(async {
            match &mut self.inhibitor {
                None => Ok(()),
                Some(Inhibitor::ScreenSaver(connection)) => screensaver_uninhibit(connection, id)
                    .await
                    .map_err(|error| format!("{SCREENSAVER}.UnInhibit: {error}")),
                Some(Inhibitor::Portal { held, .. }) => match held.remove(&id) {
                    Some(request) => request
                        .close()
                        .await
                        .map_err(|error| format!("closing the portal's Inhibit: {error}")),
                    None => Ok(()),
                },
            }
        });
        if let Err(error) = outcome {
            crate::log_line!("photon: the display-sleep hold was not given back: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::awake::{AssertionApi as _, KeepAwake};
    use quasar_client_core::timing::{Duration, Instant};

    /// KDE's PowerDevil's inhibitions (`org.kde.Solid.PowerManagement.PolicyAgent.
    /// ListInhibitions`, `[app, reason]` pairs): `None` where there is no such service.
    fn inhibitions() -> Option<Vec<Vec<String>>> {
        futures_lite::future::block_on(async {
            let connection = zbus::Connection::session().await.ok()?;
            connection
                .call_method(
                    Some("org.kde.Solid.PowerManagement"),
                    "/org/kde/Solid/PowerManagement/PolicyAgent",
                    Some("org.kde.Solid.PowerManagement.PolicyAgent"),
                    "ListInhibitions",
                    &(),
                )
                .await
                .ok()?
                .body()
                .deserialize::<Vec<Vec<String>>>()
                .ok()
        })
    }

    /// How many of them have `reason` starting "Photon test".
    fn photon_inhibitions() -> Option<usize> {
        Some(
            inhibitions()?
                .iter()
                .filter(|entry| {
                    entry
                        .get(1)
                        .is_some_and(|why| why.starts_with("Photon test"))
                })
                .count(),
        )
    }

    /// The list once it says `want`, or what it says after eight seconds: KWin (Plasma 6's
    /// ScreenSaver) forwards each hold to PowerDevil, which lists a new one only after about five
    /// seconds (a release goes at once).
    fn settled(want: usize) -> Option<usize> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let now = photon_inhibitions();
            if now == Some(want) || now.is_none() || Instant::now() > deadline {
                return now;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The real call: the desktop takes two holds and gives both back, and (where PowerDevil
    /// lists them) lists Photon's exactly while they are out (matched by their reason). Needs the session bus:
    /// `cargo test --lib -- --ignored --nocapture screensaver`.
    #[test]
    #[ignore = "needs the desktop's session bus"]
    fn the_screensaver_holds_and_gives_back() {
        let before = photon_inhibitions();
        crate::log_line!("before: Photon's inhibitions = {before:?}");
        let mut api = super::WakeAssertion::default();
        let first = api
            .take("Photon test: first hold")
            .expect("Inhibit refused");
        let second = api
            .take("Photon test: second hold")
            .expect("Inhibit refused");
        assert_ne!(first, second, "each hold is its own");
        let held = settled(2);
        crate::log_line!("held {api:?} {first} and {second}: Photon's inhibitions = {held:?}");
        api.release(first);
        let one = settled(1);
        crate::log_line!("released {first}: Photon's inhibitions = {one:?}");
        api.release(second);
        let after = settled(0);
        crate::log_line!("released {second}: Photon's inhibitions = {after:?}");
        if before == Some(0) {
            assert_eq!((held, one, after), (Some(2), Some(1), Some(0)));
        }

        let mut awake = KeepAwake::new(super::WakeAssertion::default());
        assert!(awake.follow(true), "KeepAwake took no hold");
        assert!(awake.release());
    }

    /// The fallback alone: the portal's idle `Inhibit` (xdg-desktop-portal-kde forwards it to
    /// PowerDevil too), held and closed.
    #[test]
    #[ignore = "needs the desktop portal"]
    fn the_portal_holds_and_gives_back() {
        let before = photon_inhibitions();
        let request = futures_lite::future::block_on(async {
            let proxy = super::InhibitProxy::new().await.expect("no Inhibit portal");
            super::portal_inhibit(&proxy, "Photon test: portal hold")
                .await
                .expect("the portal refused")
        });
        let held = settled(1);
        crate::log_line!("portal hold: Photon's inhibitions {before:?} -> {held:?}");
        crate::log_line!("PowerDevil lists {:?}", inhibitions());
        futures_lite::future::block_on(request.close()).expect("close");
        let after = settled(0);
        crate::log_line!("portal hold closed: Photon's inhibitions {after:?}");
        if before == Some(0) {
            assert_eq!((held, after), (Some(1), Some(0)));
        }
    }
}
