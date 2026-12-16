//! The desktop's accessibility settings, read from the settings portal
//! (`org.freedesktop.portal.Settings`): Reduce Motion, Increase Contrast and the text size, the
//! twins of macOS's `NSWorkspace` and `NSFont` reads (`macos::mac_device`).
//!
//! One `ReadAll` of three namespaces, one round trip, at start-up and again whenever the window
//! becomes active (`linux_app.rs`, as `app.rs` does on macOS); every read in between is the cached
//! answer, so the per-frame `system_text_scale` costs nothing. Where the portal is absent, slow
//! (over [`TIMEOUT`]) or silent on a key, the default stands: motion on, normal contrast, text at
//! 1.0.
//!
//! - **Reduce Motion**: `org.freedesktop.appearance` `reduced-motion` (1 = reduce) where the
//!   portal has it; else GNOME's `org.gnome.desktop.a11y.interface` `reduced-motion`
//!   (`"reduce"`) or `org.gnome.desktop.interface` `enable-animations` (false). Plasma keeps the
//!   GNOME keys in step with its own (kde-gtk-config: an animation speed of "instant" turns
//!   `enable-animations` off).
//! - **Increase Contrast**: `org.freedesktop.appearance` `contrast` (1 = higher), or GNOME's
//!   `high-contrast`. No desktop says Reduce Transparency, so that half stays off.
//! - **Text size**: `org.gnome.desktop.interface` `text-scaling-factor` (Plasma writes it from its
//!   forced font DPI, DPI / 96).

use quasar_client_core::timing::Duration;
use std::collections::HashMap;
use std::sync::Mutex;

use futures_lite::future::block_on;

/// How long the portal may take to answer before the defaults are used.
pub const TIMEOUT: Duration = Duration::from_secs(2);

const APPEARANCE: &str = "org.freedesktop.appearance";
const INTERFACE: &str = "org.gnome.desktop.interface";
const A11Y: &str = "org.gnome.desktop.a11y.interface";

/// What the desktop asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accessibility {
    pub reduce_motion: bool,
    pub contrast: crate::design::Contrast,
    pub text_scale: f32,
}

impl Default for Accessibility {
    fn default() -> Self {
        Accessibility {
            reduce_motion: false,
            contrast: crate::design::Contrast::default(),
            text_scale: 1.0,
        }
    }
}

/// One setting's value, as far as these reads need it.
#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    Number(f64),
    Bool(bool),
    Text(String),
}

impl Setting {
    fn of(value: &zbus::zvariant::OwnedValue) -> Option<Setting> {
        use zbus::zvariant::Value;
        let mut value: &Value = value;
        // Some portals wrap each value in one more variant.
        while let Value::Value(inner) = value {
            value = inner;
        }
        Some(match value {
            Value::Bool(on) => Setting::Bool(*on),
            Value::U8(n) => Setting::Number(f64::from(*n)),
            Value::U32(n) => Setting::Number(f64::from(*n)),
            Value::I32(n) => Setting::Number(f64::from(*n)),
            Value::F64(n) => Setting::Number(*n),
            Value::Str(text) => Setting::Text(text.as_str().to_owned()),
            _ => return None,
        })
    }
}

/// The settings from `lookup` (namespace, key), each absent one at its default.
pub fn accessibility(lookup: impl Fn(&str, &str) -> Option<Setting>) -> Accessibility {
    let number = |namespace, key| match lookup(namespace, key) {
        Some(Setting::Number(n)) => Some(n),
        _ => None,
    };
    let flag = |namespace, key| match lookup(namespace, key) {
        Some(Setting::Bool(on)) => Some(on),
        _ => None,
    };
    let reduce_motion = match number(APPEARANCE, "reduced-motion") {
        Some(n) => n == 1.0,
        None => {
            matches!(lookup(A11Y, "reduced-motion"), Some(Setting::Text(t)) if t == "reduce")
                || flag(INTERFACE, "enable-animations") == Some(false)
        }
    };
    let increase = match number(APPEARANCE, "contrast") {
        Some(n) => n == 1.0,
        None => flag(A11Y, "high-contrast") == Some(true),
    };
    let text_scale = number(INTERFACE, "text-scaling-factor")
        .map(|n| n as f32)
        .filter(|n| n.is_finite() && (0.5..=3.0).contains(n))
        .unwrap_or(1.0);
    Accessibility {
        reduce_motion,
        contrast: crate::design::Contrast {
            increase,
            reduce_transparency: false,
        },
        text_scale,
    }
}

/// The portal's three namespaces now, or why not.
fn read_portal() -> Result<HashMap<String, HashMap<String, Setting>>, String> {
    let read = async {
        let settings = ashpd::desktop::settings::Settings::new()
            .await
            .map_err(|error| error.to_string())?;
        let all = settings
            .read_all(&[APPEARANCE, INTERFACE, A11Y])
            .await
            .map_err(|error| error.to_string())?;
        Ok(all
            .into_iter()
            .map(|(namespace, keys)| {
                let keys = keys
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), Setting::of(value)?)))
                    .collect();
                (namespace, keys)
            })
            .collect())
    };
    let timeout = async {
        async_io::Timer::after(TIMEOUT).await;
        Err(format!("no answer in {} s", TIMEOUT.as_secs()))
    };
    block_on(futures_lite::future::or(read, timeout))
}

static CURRENT: Mutex<Option<Accessibility>> = Mutex::new(None);

/// Read the portal again; whether anything changed since the last read.
pub fn refresh() -> bool {
    let read = match read_portal() {
        Ok(all) => accessibility(|namespace, key| all.get(namespace)?.get(key).cloned()),
        Err(error) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                crate::log_line!(
                    "photon: the settings portal could not be read ({error}): default motion, \
                     contrast and text size"
                );
            });
            Accessibility::default()
        }
    };
    let mut current = CURRENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let changed = current.is_some_and(|before| before != read);
    *current = Some(read);
    changed
}

/// The last read, reading first if there has been none.
pub fn current() -> Accessibility {
    let cached = *CURRENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match cached {
        Some(settings) => settings,
        None => {
            refresh();
            CURRENT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(pairs: &[(&str, &str, Setting)]) -> Accessibility {
        accessibility(|namespace, key| {
            pairs
                .iter()
                .find(|(n, k, _)| *n == namespace && *k == key)
                .map(|(_, _, value)| value.clone())
        })
    }

    #[test]
    fn nothing_said_is_the_defaults() {
        assert_eq!(from(&[]), Accessibility::default());
    }

    #[test]
    fn the_appearance_namespace_wins_over_gnomes_keys() {
        let settings = from(&[
            (APPEARANCE, "reduced-motion", Setting::Number(0.0)),
            (INTERFACE, "enable-animations", Setting::Bool(false)),
            (APPEARANCE, "contrast", Setting::Number(1.0)),
            (A11Y, "high-contrast", Setting::Bool(false)),
        ]);
        assert!(!settings.reduce_motion);
        assert!(settings.contrast.increase && !settings.contrast.reduce_transparency);
    }

    #[test]
    fn gnomes_keys_stand_in_where_the_portal_has_no_appearance_key() {
        let settings = from(&[
            (INTERFACE, "enable-animations", Setting::Bool(false)),
            (A11Y, "high-contrast", Setting::Bool(true)),
            (INTERFACE, "text-scaling-factor", Setting::Number(1.25)),
        ]);
        assert!(settings.reduce_motion && settings.contrast.increase);
        assert_eq!(settings.text_scale, 1.25);
        let reduce = from(&[(A11Y, "reduced-motion", Setting::Text("reduce".into()))]);
        assert!(reduce.reduce_motion);
    }

    #[test]
    fn an_absurd_text_scale_is_ignored() {
        for scale in [0.0, -1.0, 40.0, f64::NAN] {
            let settings = from(&[(INTERFACE, "text-scaling-factor", Setting::Number(scale))]);
            assert_eq!(settings.text_scale, 1.0, "{scale}");
        }
    }

    /// The desktop's real answer: `cargo test --lib -- --ignored --nocapture settings_portal`.
    #[test]
    #[ignore = "needs the desktop portal"]
    fn the_settings_portal_answers() {
        let all = read_portal().expect("the settings portal");
        let settings = accessibility(|namespace, key| all.get(namespace)?.get(key).cloned());
        crate::log_line!("settings portal: {settings:?}");
    }
}
