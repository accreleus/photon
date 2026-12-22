//! Server-described settings groups (amendment 109, `control-api.md` §Settings descriptor).
//!
//! `GET /v1/settings/descriptor` tells the client which settings to show, grouped and labelled,
//! and which values are valid. It never carries a value, a layout or a route: every field names a
//! `resource` the client already binds to a typed operation of its own (today `region_input`, the
//! Region and Input settings), and the field's value is read from and written through that typed
//! resource. This module is the generic model a shell draws a settings group from:
//!
//! - [`SettingsDescriptor::parse`] reads the document leniently, one group, field and option at a
//!   time, so a kind, resource or field id this build does not know drops only that field
//!   (client rules 1-3), and an unknown key is ignored (rule 8).
//! - [`SettingsField`] binds a described field to a typed value ([`SettingBinding`]): it reads
//!   the shown value from a [`RegionInput`] and turns a change into a [`RegionInputPatch`] for
//!   the existing typed update, refusing a `read_only` field (rule 4).
//! - Options are picker suggestions, not the validation rule: [`SettingsField::options_with`]
//!   keeps a saved value the list lacks (rule 6).
//! - The player caches the parsed model by its `revision` ([`DescribedSettings`]); an older
//!   server's `404` is [`DescribedSettings::NotServed`], and the shell then draws its built-in
//!   settings unchanged, as it does after any other failure (rule 9).

use super::account::{FieldUpdate, MatchCursor, RegionInput, RegionInputPatch};
use serde_json::{Map, Value};

// --- what a field binds to -----------------------------------------------------------------

/// A field of the `region_input` resource this build binds (`control-api.md` §Settings
/// descriptor, Resources). `input.keyboard` is never described: clients keep their own control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegionInputField {
    Timezone,
    Language,
    RegionFormat,
    MatchCursor,
    MouseSensitivity,
    RawMouse,
    FlipScroll,
    NintendoLayout,
}

impl RegionInputField {
    pub const ALL: [RegionInputField; 8] = [
        RegionInputField::Timezone,
        RegionInputField::Language,
        RegionInputField::RegionFormat,
        RegionInputField::MatchCursor,
        RegionInputField::MouseSensitivity,
        RegionInputField::RawMouse,
        RegionInputField::FlipScroll,
        RegionInputField::NintendoLayout,
    ];

    /// The field's `id` in the descriptor.
    pub fn id(self) -> &'static str {
        match self {
            RegionInputField::Timezone => "region.timezone",
            RegionInputField::Language => "region.language",
            RegionInputField::RegionFormat => "region.region_format",
            RegionInputField::MatchCursor => "input.match_cursor",
            RegionInputField::MouseSensitivity => "input.mouse_sensitivity",
            RegionInputField::RawMouse => "input.raw_mouse",
            RegionInputField::FlipScroll => "input.flip_scroll",
            RegionInputField::NintendoLayout => "input.nintendo_layout",
        }
    }

    pub fn parse(id: &str) -> Option<RegionInputField> {
        RegionInputField::ALL.into_iter().find(|f| f.id() == id)
    }

    fn value_type(self) -> ValueType {
        match self {
            RegionInputField::Timezone
            | RegionInputField::Language
            | RegionInputField::RegionFormat
            | RegionInputField::MatchCursor => ValueType::Text,
            RegionInputField::MouseSensitivity => ValueType::Number,
            RegionInputField::RawMouse
            | RegionInputField::FlipScroll
            | RegionInputField::NintendoLayout => ValueType::Bool,
        }
    }
}

/// Where a described field's value lives: a typed resource this build already reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingBinding {
    RegionInput(RegionInputField),
}

impl SettingBinding {
    /// The descriptor's `resource` id.
    pub fn resource(self) -> &'static str {
        match self {
            SettingBinding::RegionInput(_) => "region_input",
        }
    }

    /// The descriptor's field `id`.
    pub fn id(self) -> &'static str {
        match self {
            SettingBinding::RegionInput(field) => field.id(),
        }
    }

    /// The binding for a `resource` and `id` pair, or `None` when this build knows either not.
    pub fn parse(resource: &str, id: &str) -> Option<SettingBinding> {
        match resource {
            "region_input" => RegionInputField::parse(id).map(SettingBinding::RegionInput),
            _ => None,
        }
    }

    fn value_type(self) -> ValueType {
        match self {
            SettingBinding::RegionInput(field) => field.value_type(),
        }
    }

    /// The field's saved value and the install default it falls back to, from the typed resource.
    pub fn read(self, settings: &RegionInput) -> BoundValue {
        let SettingBinding::RegionInput(field) = self;
        let text = |v: &Option<String>| v.clone().map(SettingValue::Text);
        let flag = |v: Option<bool>| v.map(SettingValue::Bool);
        let matching = |v: &Option<MatchCursor>| {
            v.as_ref()
                .map(|m| SettingValue::Text(match_cursor_name(m).to_owned()))
        };
        let (r, dr, i, di) = (
            &settings.region,
            &settings.default_region,
            &settings.input,
            &settings.default_input,
        );
        let (saved, default) = match field {
            RegionInputField::Timezone => (text(&r.timezone), text(&dr.timezone)),
            RegionInputField::Language => (text(&r.language), text(&dr.language)),
            RegionInputField::RegionFormat => (text(&r.region_format), text(&dr.region_format)),
            RegionInputField::MatchCursor => {
                (matching(&i.match_cursor), matching(&di.match_cursor))
            }
            RegionInputField::MouseSensitivity => (
                i.mouse_sensitivity.map(SettingValue::Number),
                di.mouse_sensitivity.map(SettingValue::Number),
            ),
            RegionInputField::RawMouse => (flag(i.raw_mouse), flag(di.raw_mouse)),
            RegionInputField::FlipScroll => (flag(i.flip_scroll), flag(di.flip_scroll)),
            RegionInputField::NintendoLayout => (flag(i.nintendo_layout), flag(di.nintendo_layout)),
        };
        BoundValue { saved, default }
    }

    /// The typed edit that sets (or, with `Clear`, unsets) this field and nothing else.
    fn patch(
        self,
        update: FieldUpdate<SettingValue>,
    ) -> Result<RegionInputPatch, SettingsEditError> {
        let SettingBinding::RegionInput(field) = self;
        fn map<T>(
            update: FieldUpdate<SettingValue>,
            f: impl FnOnce(SettingValue) -> Option<T>,
        ) -> Result<Option<FieldUpdate<T>>, SettingsEditError> {
            Ok(Some(match update {
                FieldUpdate::Clear => FieldUpdate::Clear,
                FieldUpdate::Set(value) => {
                    FieldUpdate::Set(f(value).ok_or(SettingsEditError::WrongType)?)
                }
            }))
        }
        let text = |v| match v {
            SettingValue::Text(t) => Some(t),
            _ => None,
        };
        let flag = |v| match v {
            SettingValue::Bool(b) => Some(b),
            _ => None,
        };
        let mut patch = RegionInputPatch::default();
        match field {
            RegionInputField::Timezone => patch.timezone = map(update, text)?,
            RegionInputField::Language => patch.language = map(update, text)?,
            RegionInputField::RegionFormat => patch.region_format = map(update, text)?,
            RegionInputField::MatchCursor => {
                patch.match_cursor = map(update, |v| text(v).map(|t| parse_match_cursor(&t)))?
            }
            RegionInputField::MouseSensitivity => {
                patch.mouse_sensitivity = map(update, |v| match v {
                    SettingValue::Number(n) => Some(n),
                    _ => None,
                })?
            }
            RegionInputField::RawMouse => patch.raw_mouse = map(update, flag)?,
            RegionInputField::FlipScroll => patch.flip_scroll = map(update, flag)?,
            RegionInputField::NintendoLayout => patch.nintendo_layout = map(update, flag)?,
        }
        Ok(patch)
    }
}

fn match_cursor_name(value: &MatchCursor) -> &str {
    match value {
        MatchCursor::Auto => "auto",
        MatchCursor::On => "on",
        MatchCursor::Off => "off",
        MatchCursor::Unknown(other) => other,
    }
}

fn parse_match_cursor(name: &str) -> MatchCursor {
    match name {
        "auto" => MatchCursor::Auto,
        "on" => MatchCursor::On,
        "off" => MatchCursor::Off,
        other => MatchCursor::Unknown(other.to_owned()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueType {
    Bool,
    Number,
    Text,
}

/// A described field's value, in the shape its kind edits.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

impl SettingValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            SettingValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            SettingValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            SettingValue::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// A field's value as the typed resource holds it: what the caller saved (`None` is "not set")
/// and the install default that then applies. The descriptor never says either.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoundValue {
    pub saved: Option<SettingValue>,
    pub default: Option<SettingValue>,
}

impl BoundValue {
    /// The value in effect: the saved one, else the default.
    pub fn effective(&self) -> Option<&SettingValue> {
        self.saved.as_ref().or(self.default.as_ref())
    }
}

// --- the described model -------------------------------------------------------------------

#[cfg(test)]
thread_local! {
    static PATTERN_COMPILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Maximum length of a server-supplied descriptor `pattern`, in Unicode code points (#180).
/// Longer patterns are treated as uncompilable (`None`), leaving the server's typed route as
/// the authority.
pub const MAX_PATTERN_LEN: usize = 1024;

/// Maximum compiled NFA size (bytes) for a descriptor `pattern` (#180). Prevents short patterns
/// with huge quantifiers (such as `a{100000}`) from allocating unbounded memory at parse time,
/// and bounds the per-character matching cost (it scales with the NFA size).
const MAX_PATTERN_COMPILED_BYTES: usize = 64 * 1024;

/// Longest value the client checks against a `pattern`, in Unicode code points (#180). Matching
/// is linear in the value but its constant grows with the pattern, so a longer value (a `text`
/// field with a huge or absent `max_length`) is not checked here: the server's typed route
/// validates it and stays the authority (client rule 7).
pub const MAX_MATCH_VALUE_LEN: usize = 4096;

/// Maximum length of a value edited on a `choice` field without `options`, in Unicode code
/// points (#180). Checked before matching `pattern`.
pub const MAX_CHOICE_VALUE_LEN: usize = 256;

/// A descriptor `pattern` compiled once at parse time (`control-api.md` §Settings descriptor:
/// ECMAScript/RE2 common subset, whole-string match) using a linear-time, non-backtracking
/// engine (`regex-lite`, O(m·n) worst case) so a server-supplied pattern can never hang the UI
/// thread (#180).
///
/// Equality compares the source pattern string so [`FieldKind`] keeps [`PartialEq`] and [`Clone`].
#[derive(Clone)]
pub struct SettingsPattern {
    source: String,
    regex: std::sync::Arc<regex_lite::Regex>,
}

impl SettingsPattern {
    /// Compile `pattern` to match the whole value. Empty patterns, patterns longer than
    /// [`MAX_PATTERN_LEN`] Unicode code points, patterns exceeding the compiled NFA size budget,
    /// or patterns using constructs outside the ECMAScript/RE2 common subset (such as lookaround,
    /// backreferences, or `\p{…}`) return `None`, leaving the server's typed route as the
    /// authority.
    pub fn compile(pattern: &str) -> Option<Self> {
        if pattern.is_empty() || pattern.chars().count() > MAX_PATTERN_LEN {
            return None;
        }
        #[cfg(test)]
        PATTERN_COMPILES.with(|count| count.set(count.get() + 1));
        let source = pattern;
        let pattern = &literal_angle_escapes(pattern);
        // Validate the raw pattern standalone first so unbalanced parentheses (e.g. `a)|(?:b`)
        // cannot break out of the whole-string `(?:...)` wrapper below.
        regex_lite::RegexBuilder::new(pattern)
            .size_limit(MAX_PATTERN_COMPILED_BYTES)
            .build()
            .ok()?;
        let regex = regex_lite::RegexBuilder::new(&format!(r"\A(?:{pattern})\z"))
            .size_limit(MAX_PATTERN_COMPILED_BYTES)
            .build()
            .ok()?;
        Some(Self {
            source: source.to_owned(),
            regex: std::sync::Arc::new(regex),
        })
    }

    /// The original descriptor pattern string.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Whether `value` matches the compiled whole-string pattern.
    pub fn is_match(&self, value: &str) -> bool {
        self.regex.is_match(value)
    }

    /// Whether the client lets `value` through this pattern: it matches, or it is longer than
    /// [`MAX_MATCH_VALUE_LEN`] and is left to the server's typed route to validate.
    pub fn allows(&self, value: &str) -> bool {
        value.chars().count() > MAX_MATCH_VALUE_LEN || self.is_match(value)
    }
}

/// ECMAScript (without the `u` flag) and RE2 both read `\<` and `\>` as the literal `<` and
/// `>`, but `regex-lite` reads them as word-boundary assertions (outside a class) or rejects
/// them (inside one). Rewrite each to its literal character so the pattern means what the
/// contract's ECMAScript/RE2 subset says. An escaped backslash (`\\`) is copied as is, so
/// `\\<` stays a literal backslash followed by `<`.
fn literal_angle_escapes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(next @ ('<' | '>')) => out.push(next),
            Some(next) => {
                out.push('\\');
                out.push(next);
            }
            None => out.push('\\'),
        }
    }
    out
}

impl std::fmt::Debug for SettingsPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SettingsPattern")
            .field(&self.source)
            .finish()
    }
}

impl PartialEq for SettingsPattern {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for SettingsPattern {}

/// The closed set of field kinds (amendment 109), with the constraints each one uses.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    /// A boolean.
    Toggle,
    /// A string: picked from the field's options; without options, from the client's own list
    /// for that field, or typed and checked against `pattern`.
    Choice { pattern: Option<SettingsPattern> },
    /// A string, checked against `pattern` and `max_length` (Unicode code points).
    Text {
        pattern: Option<SettingsPattern>,
        max_length: Option<u64>,
    },
    /// A number between `min` and `max`, inclusive.
    Number { min: f64, max: f64 },
    /// An IANA zone, picked from the options.
    Timezone,
}

impl FieldKind {
    fn value_type(&self) -> ValueType {
        match self {
            FieldKind::Toggle => ValueType::Bool,
            FieldKind::Number { .. } => ValueType::Number,
            FieldKind::Choice { .. } | FieldKind::Text { .. } | FieldKind::Timezone => {
                ValueType::Text
            }
        }
    }

    fn takes_options(&self) -> bool {
        matches!(self, FieldKind::Choice { .. } | FieldKind::Timezone)
    }
}

/// One suggested value for a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsOption {
    pub value: String,
    pub label: String,
}

/// Why a described field refused an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEditError {
    /// The descriptor marks the field `read_only`; the client never writes it (rule 4).
    ReadOnly,
    /// The value is not the shape the field's kind edits.
    WrongType,
    /// A number outside the field's `min`..=`max`, or not finite.
    OutOfRange,
    /// Text longer than the field's `max_length` (or [`MAX_CHOICE_VALUE_LEN`] on a `choice`
    /// field without `options`).
    TooLong,
    /// Text that does not match the field's `pattern`.
    PatternMismatch,
}

impl std::fmt::Display for SettingsEditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SettingsEditError::ReadOnly => "this setting is read-only",
            SettingsEditError::WrongType => "that value does not fit this setting",
            SettingsEditError::OutOfRange => "that value is out of range",
            SettingsEditError::TooLong => "that value is too long",
            SettingsEditError::PatternMismatch => "that value does not match the required format",
        })
    }
}

/// One described field this build can show: a known kind bound to a known typed value.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsField {
    pub binding: SettingBinding,
    pub kind: FieldKind,
    pub label: String,
    pub help: Option<String>,
    /// Suggestions in display order (choice and timezone only); never the validation rule.
    pub options: Vec<SettingsOption>,
    /// Advisory; the typed route stays the authority. The client never writes such a field.
    pub read_only: bool,
}

impl SettingsField {
    /// The field's value as the typed resource holds it.
    pub fn read(&self, settings: &RegionInput) -> BoundValue {
        self.binding.read(settings)
    }

    /// The options, plus `saved` as itself at the end when the list lacks it: a saved value
    /// outside the suggestions is shown and kept (rule 6).
    pub fn options_with(&self, saved: Option<&str>) -> Vec<SettingsOption> {
        let mut options = self.options.clone();
        if let Some(saved) = saved {
            if !options.iter().any(|o| o.value == saved) {
                options.push(SettingsOption {
                    value: saved.to_owned(),
                    label: saved.to_owned(),
                });
            }
        }
        options
    }

    /// The typed edit that applies `update` to this field, checked against the field's kind and
    /// constraints (`min`/`max`, `max_length`, [`MAX_CHOICE_VALUE_LEN`] on `choice` without
    /// `options`, and `pattern` on `text` and `choice` without `options`). [`FieldUpdate::Clear`]
    /// unsets the saved value (JSON `null`) to fall back to the install default and therefore
    /// bypasses value constraints while still refusing `read_only`. The typed route stays the
    /// authority and its `400` is shown as that route's error (rule 7).
    pub fn edit(
        &self,
        update: FieldUpdate<SettingValue>,
    ) -> Result<RegionInputPatch, SettingsEditError> {
        if self.read_only {
            return Err(SettingsEditError::ReadOnly);
        }
        if let FieldUpdate::Set(value) = &update {
            match (&self.kind, value) {
                (FieldKind::Toggle, SettingValue::Bool(_))
                | (FieldKind::Timezone, SettingValue::Text(_)) => {}
                (FieldKind::Choice { pattern }, SettingValue::Text(t)) => {
                    if self.options.is_empty() {
                        if t.chars().count() > MAX_CHOICE_VALUE_LEN {
                            return Err(SettingsEditError::TooLong);
                        }
                        if pattern.as_ref().is_some_and(|re| !re.allows(t)) {
                            return Err(SettingsEditError::PatternMismatch);
                        }
                    }
                }
                (FieldKind::Number { min, max }, SettingValue::Number(n)) => {
                    if !n.is_finite() || n < min || n > max {
                        return Err(SettingsEditError::OutOfRange);
                    }
                }
                (
                    FieldKind::Text {
                        pattern,
                        max_length,
                    },
                    SettingValue::Text(t),
                ) => {
                    if max_length.is_some_and(|max| t.chars().count() as u64 > max) {
                        return Err(SettingsEditError::TooLong);
                    }
                    if pattern.as_ref().is_some_and(|re| !re.allows(t)) {
                        return Err(SettingsEditError::PatternMismatch);
                    }
                }
                _ => return Err(SettingsEditError::WrongType),
            }
        }
        self.binding.patch(update)
    }
}

/// One described group: the fields of it this build can show, in the server's order.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsGroup {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub fields: Vec<SettingsField>,
}

/// The parsed descriptor: only what this build can render, in the server's suggested order.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsDescriptor {
    /// Opaque; stable while the content is unchanged. The player caches the model by it.
    pub revision: String,
    pub groups: Vec<SettingsGroup>,
}

/// Why a descriptor document could not be read at all (a field or group it could not read is
/// skipped instead).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescriptorError(pub String);

impl std::fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unreadable settings descriptor: {}", self.0)
    }
}

/// The contract's bounds for `revision` and the display strings.
const MAX_REVISION: usize = 64;
const MAX_LABEL: usize = 64;
const MAX_LONG_TEXT: usize = 280;

impl SettingsDescriptor {
    /// The document's `revision`, read without parsing the rest (the cache key).
    pub fn revision_of(document: &Value) -> Option<&str> {
        document
            .get("revision")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty() && r.chars().count() <= MAX_REVISION)
    }

    /// Read a descriptor document. A missing `revision` or `groups` fails the whole document;
    /// anything below that this build cannot show is skipped where it stands:
    /// - a field of an unknown kind, an unknown `resource`, an unknown `id` within a known
    ///   resource, or a kind that does not fit the bound value's type (rules 1 and 2; such a
    ///   value cannot be displayed, so it is skipped rather than shown read-only);
    /// - a field whose constraints the contract requires and that lacks them (a `number`
    ///   without `min` and `max`);
    /// - a field bound to a value an earlier field already shows (one control per value);
    /// - a group left with no field, or whose id repeats an earlier group's (rule 3);
    /// - unknown keys anywhere (rule 8).
    pub fn parse(document: &Value) -> Result<SettingsDescriptor, DescriptorError> {
        let revision = Self::revision_of(document)
            .ok_or_else(|| DescriptorError("no revision".into()))?
            .to_owned();
        let groups = document
            .get("groups")
            .and_then(Value::as_array)
            .ok_or_else(|| DescriptorError("no groups".into()))?;
        let mut seen_groups: Vec<String> = Vec::new();
        let mut seen_bindings: Vec<SettingBinding> = Vec::new();
        let mut out = Vec::new();
        for group in groups.iter().filter_map(Value::as_object) {
            let Some(id) = group
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_group_id(id))
            else {
                continue;
            };
            if seen_groups.iter().any(|seen| seen == id) {
                continue;
            }
            seen_groups.push(id.to_owned());
            let Some(title) = display(group, "title", MAX_LABEL) else {
                continue;
            };
            let fields: Vec<SettingsField> = group
                .get("fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .filter_map(parse_field)
                .filter(|field| {
                    let fresh = !seen_bindings.contains(&field.binding);
                    seen_bindings.push(field.binding);
                    fresh
                })
                .collect();
            if fields.is_empty() {
                continue;
            }
            out.push(SettingsGroup {
                id: id.to_owned(),
                title,
                description: display(group, "description", MAX_LONG_TEXT),
                fields,
            });
        }
        Ok(SettingsDescriptor {
            revision,
            groups: out,
        })
    }

    pub fn group(&self, id: &str) -> Option<&SettingsGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// The described field bound to `binding`, wherever the server grouped it.
    pub fn field(&self, binding: SettingBinding) -> Option<&SettingsField> {
        self.groups
            .iter()
            .flat_map(|g| &g.fields)
            .find(|f| f.binding == binding)
    }

    /// Whether the descriptor lists `binding`: its described control then replaces the client's
    /// built-in one (amendment 109, client rule 5).
    pub fn describes(&self, binding: SettingBinding) -> bool {
        self.field(binding).is_some()
    }

    /// Static default descriptor for every `region_input` setting this build binds.
    ///
    /// Fed into the same descriptor-driven renderer when an older server returns `404`
    /// ([`DescribedSettings::NotServed`]), when the fetch fails, or to fill in fields omitted by a
    /// partial server descriptor, so the shell keeps a single settings rendering and edit path.
    pub fn default_region_input() -> SettingsDescriptor {
        let field = |binding: RegionInputField,
                     kind: FieldKind,
                     label: &str,
                     help: Option<&str>,
                     options: &[(&str, &str)]| SettingsField {
            binding: SettingBinding::RegionInput(binding),
            kind,
            label: label.to_owned(),
            help: help.map(str::to_owned),
            options: options
                .iter()
                .map(|(value, label)| SettingsOption {
                    value: (*value).to_owned(),
                    label: (*label).to_owned(),
                })
                .collect(),
            read_only: false,
        };
        SettingsDescriptor {
            revision: "default".to_owned(),
            groups: vec![
                SettingsGroup {
                    id: "region".to_owned(),
                    title: "Region".to_owned(),
                    description: None,
                    fields: vec![
                        field(
                            RegionInputField::Timezone,
                            FieldKind::Timezone,
                            "Timezone",
                            None,
                            &[],
                        ),
                        field(
                            RegionInputField::Language,
                            FieldKind::Choice { pattern: None },
                            "Language",
                            Some("Games and Steam start in this language where they have it."),
                            &[],
                        ),
                        field(
                            RegionInputField::RegionFormat,
                            FieldKind::Choice { pattern: None },
                            "Region format",
                            Some("For dates, numbers and time."),
                            &[],
                        ),
                    ],
                },
                SettingsGroup {
                    id: "input".to_owned(),
                    title: "Input".to_owned(),
                    description: None,
                    fields: vec![
                        field(
                            RegionInputField::MatchCursor,
                            FieldKind::Choice { pattern: None },
                            "Match cursor to my window",
                            Some(
                                "Auto turns this on for desktops and off for games. On, the \
                                 cursor stays under your pointer when the stream is bigger or \
                                 smaller than your window.",
                            ),
                            &[("auto", "Auto"), ("on", "Always on"), ("off", "Off")],
                        ),
                        field(
                            RegionInputField::MouseSensitivity,
                            FieldKind::Number {
                                min: 0.25,
                                max: 4.0,
                            },
                            "Sensitivity",
                            None,
                            &[],
                        ),
                        field(
                            RegionInputField::RawMouse,
                            FieldKind::Toggle,
                            "Raw mouse input (no acceleration)",
                            Some(
                                "Moves the cursor exactly as your mouse does, with your system's \
                                 acceleration off.",
                            ),
                            &[],
                        ),
                        field(
                            RegionInputField::FlipScroll,
                            FieldKind::Toggle,
                            "Flip scroll direction",
                            None,
                            &[],
                        ),
                        field(
                            RegionInputField::NintendoLayout,
                            FieldKind::Toggle,
                            "Nintendo layout (swap A/B and X/Y)",
                            Some(
                                "For Switch-style controllers: the button printed A acts as A in \
                                 games.",
                            ),
                            &[],
                        ),
                    ],
                },
            ],
        }
    }

    /// The effective descriptor to render: the server's descriptor when present, with any
    /// `region_input` field it omitted filled in from [`Self::default_region_input`], or the
    /// default descriptor alone when the server served none.
    pub fn with_defaults(server: Option<&SettingsDescriptor>) -> SettingsDescriptor {
        let defaults = Self::default_region_input();
        let Some(server) = server else {
            return defaults;
        };
        let mut merged = server.clone();
        for default_group in defaults.groups {
            let missing: Vec<SettingsField> = default_group
                .fields
                .into_iter()
                .filter(|field| !server.describes(field.binding))
                .collect();
            if missing.is_empty() {
                continue;
            }
            if let Some(existing) = merged.groups.iter_mut().find(|g| g.id == default_group.id) {
                existing.fields.extend(missing);
            } else {
                merged.groups.push(SettingsGroup {
                    id: default_group.id,
                    title: default_group.title,
                    description: default_group.description,
                    fields: missing,
                });
            }
        }
        merged
    }
}

/// `^[a-z0-9][a-z0-9_.-]{0,63}$`.
fn valid_group_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c))
}

/// A display string: plain text, not only whitespace, no control characters, at most `max`
/// characters. Anything else is treated as absent.
fn display(object: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| {
            !s.trim().is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control)
        })
        .map(str::to_owned)
}

fn parse_field(field: &Map<String, Value>) -> Option<SettingsField> {
    let binding =
        SettingBinding::parse(field.get("resource")?.as_str()?, field.get("id")?.as_str()?)?;
    let constraints = field.get("constraints").and_then(Value::as_object);
    let number = |key: &str| {
        constraints
            .and_then(|c| c.get(key))
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
    };
    let compile_pattern = || {
        constraints
            .and_then(|c| c.get("pattern"))
            .and_then(Value::as_str)
            .and_then(SettingsPattern::compile)
    };
    let kind = match field.get("kind")?.as_str()? {
        "toggle" => FieldKind::Toggle,
        "choice" => FieldKind::Choice {
            pattern: compile_pattern(),
        },
        "text" => FieldKind::Text {
            pattern: compile_pattern(),
            max_length: constraints
                .and_then(|c| c.get("max_length"))
                .and_then(Value::as_u64)
                .filter(|n| *n > 0),
        },
        "number" => {
            let (min, max) = (number("min")?, number("max")?);
            if min > max {
                return None;
            }
            FieldKind::Number { min, max }
        }
        "timezone" => FieldKind::Timezone,
        _ => return None,
    };
    if kind.value_type() != binding.value_type() {
        return None;
    }
    let label = display(field, "label", MAX_LABEL)?;
    let options = if kind.takes_options() {
        let mut options: Vec<SettingsOption> = Vec::new();
        for option in field
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            let (Some(value), Some(label)) = (
                option.get("value").and_then(Value::as_str),
                display(option, "label", MAX_LABEL),
            ) else {
                continue;
            };
            if !options.iter().any(|o| o.value == value) {
                options.push(SettingsOption {
                    value: value.to_owned(),
                    label,
                });
            }
        }
        options
    } else {
        Vec::new()
    };
    Some(SettingsField {
        binding,
        kind,
        label,
        help: display(field, "help", MAX_LONG_TEXT),
        options,
        read_only: field
            .get("read_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

// --- the player's copy ---------------------------------------------------------------------

/// What the server said about described settings, as the player holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum DescribedSettings {
    /// The server does not serve the descriptor (`404`, an older server): the shell draws its
    /// built-in settings unchanged.
    NotServed,
    /// The server's descriptor, as much of it as this build can render.
    Described(SettingsDescriptor),
}

impl DescribedSettings {
    pub fn descriptor(&self) -> Option<&SettingsDescriptor> {
        match self {
            DescribedSettings::Described(descriptor) => Some(descriptor),
            DescribedSettings::NotServed => None,
        }
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
