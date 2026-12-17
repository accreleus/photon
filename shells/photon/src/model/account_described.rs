//! The generic settings-group host (#17, amendment 109): the Account page's rows for a group
//! described by the server — or by core's static default descriptor when an older server serves
//! none — built from the field kinds core knows. Layout and placement stay the client's: the
//! Region card hosts the `region` group, the Input card the `input` group and, after its own
//! non-described controls (keyboard and local menu swap), every group this build does not know
//! by id.
//!
//! Values are read from core's typed Region and Input resource (as shown, a save in flight laid
//! over it), never from the descriptor, and every change becomes a typed `RegionInputPatch`.

use super::{
    name_of, note, sensitivity_step, show_sensitivity, status_line, switch_block, zone_label,
    Block, Btn, ButtonKind, Field, Opt, PickerRows, Section, TextDraft, Tone, LANGUAGES,
    REGION_FORMATS, TIMEZONES,
};
use quasar_client_core::player::{
    BoundValue, FieldKind, FieldUpdate, RegionInput, RegionInputField, SettingBinding,
    SettingValue, SettingsDescriptor, SettingsField, SettingsGroup,
};

/// Every described control's element id starts with this.
pub const DESCRIBED: &str = "account.described.";

/// The group ids this build gives a place of its own; any other is hosted after them.
pub const KNOWN_GROUPS: [&str; 2] = ["region", "input"];

/// The descriptor the Account screen renders from: the server's descriptor with any omitted
/// `region_input` fields filled in from core's static default descriptor, or the static default
/// descriptor alone when the server served none.
pub fn effective(server: Option<&SettingsDescriptor>) -> SettingsDescriptor {
    SettingsDescriptor::with_defaults(server)
}

/// A segmented control holds at most this many options; a longer list is a picker.
const SEGMENTS: usize = 4;

/// The element id of a described field's main control: `account.described.<resource>.<id>`.
/// Field ids are dotted names but never hold `:`, so an operation follows a `:`.
pub fn field_id(binding: SettingBinding) -> String {
    format!("{DESCRIBED}{}.{}", binding.resource(), binding.id())
}

fn op_id(binding: SettingBinding, op: &str) -> String {
    format!("{}:{op}", field_id(binding))
}

/// The element id of a described text field's Save button.
pub fn save_id(binding: SettingBinding) -> String {
    op_id(binding, "save")
}

/// What a press on a described control asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// A switch flips; a picker opens; a text field's own id.
    Main(SettingBinding),
    Down(SettingBinding),
    Up(SettingBinding),
    /// The segmented control's option at this index of [`choices`].
    Option(SettingBinding, usize),
    /// Save a described `text` field's draft.
    Save(SettingBinding),
}

/// The press an element id names, or `None` when it is not a described control.
pub fn parse_press(id: &str) -> Option<Press> {
    let rest = id.strip_prefix(DESCRIBED)?;
    let (path, op) = match rest.split_once(':') {
        Some((path, op)) => (path, Some(op)),
        None => (rest, None),
    };
    let (resource, field) = path.split_once('.')?;
    let binding = SettingBinding::parse(resource, field)?;
    Some(match op {
        None => Press::Main(binding),
        Some("down") => Press::Down(binding),
        Some("up") => Press::Up(binding),
        Some("save") => Press::Save(binding),
        Some(op) => Press::Option(binding, op.strip_prefix("opt.")?.parse().ok()?),
    })
}

/// The card a group is hosted on.
pub fn section_of_group(id: &str) -> Section {
    match id {
        "region" => Section::Region,
        _ => Section::Input,
    }
}

/// The card the described control for `binding` is on.
pub fn section_of(descriptor: &SettingsDescriptor, binding: SettingBinding) -> Section {
    descriptor
        .groups
        .iter()
        .find(|g| g.fields.iter().any(|f| f.binding == binding))
        .map_or(Section::Input, |g| section_of_group(&g.id))
}

/// The client's fallback list when the server descriptor sends no `options` for a `choice` or
/// `timezone` field. Never mixed into server-supplied `options`.
fn fallback_options(binding: SettingBinding) -> Vec<(String, String)> {
    let SettingBinding::RegionInput(field) = binding;
    let pairs = |list: &[(&str, &str)]| {
        list.iter()
            .map(|(v, n)| ((*v).to_owned(), (*n).to_owned()))
            .collect()
    };
    match field {
        RegionInputField::Timezone => TIMEZONES
            .iter()
            .map(|tz| ((*tz).to_owned(), zone_label(tz)))
            .collect(),
        RegionInputField::Language => pairs(LANGUAGES),
        RegionInputField::RegionFormat => pairs(REGION_FORMATS),
        RegionInputField::MatchCursor => {
            pairs(&[("auto", "Auto"), ("on", "Always on"), ("off", "Off")])
        }
        _ => Vec::new(),
    }
}

fn saved_text(bound: &BoundValue) -> Option<&str> {
    bound.saved.as_ref().and_then(SettingValue::as_text)
}

/// The (value, label) pairs a choice or timezone field offers: the server's `options` verbatim
/// (server order, labels and values, without dropping unknown values or adding client entries),
/// falling back to [`fallback_options`] only when the server sent no options; a saved value
/// outside them is kept at the end (rule 6).
pub fn choices(field: &SettingsField, saved: Option<&str>) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = if field.options.is_empty() {
        fallback_options(field.binding)
    } else {
        field
            .options
            .iter()
            .map(|o| (o.value.clone(), o.label.clone()))
            .collect()
    };
    if let Some(saved) = saved {
        if !list.iter().any(|(v, _)| v == saved) {
            list.push((saved.to_owned(), shown_name(field.binding, saved)));
        }
    }
    list
}

/// A value the lists lack, as the client would name it.
fn shown_name(binding: SettingBinding, value: &str) -> String {
    match binding {
        SettingBinding::RegionInput(RegionInputField::Timezone) => zone_label(value),
        SettingBinding::RegionInput(RegionInputField::Language) => name_of(LANGUAGES, value),
        SettingBinding::RegionInput(RegionInputField::RegionFormat) => {
            name_of(REGION_FORMATS, value)
        }
        _ => value.to_owned(),
    }
}

fn label_of(field: &SettingsField, saved: Option<&str>, value: &str) -> String {
    choices(field, saved)
        .into_iter()
        .find(|(v, _)| v == value)
        .map_or_else(|| shown_name(field.binding, value), |(_, label)| label)
}

/// What a picker shows when the caller has saved nothing: the install default it falls back to.
fn unset_label(field: &SettingsField, bound: &BoundValue) -> String {
    let saved = saved_text(bound);
    match bound.default.as_ref().and_then(SettingValue::as_text) {
        Some(default) => format!("Install default ({})", label_of(field, saved, default)),
        None if field.binding == SettingBinding::RegionInput(RegionInputField::RegionFormat) => {
            "Same as language".to_owned()
        }
        None => "Install default".to_owned(),
    }
}

fn show_number(binding: SettingBinding, value: f64) -> String {
    match binding {
        SettingBinding::RegionInput(RegionInputField::MouseSensitivity) => show_sensitivity(value),
        _ => {
            let text = format!("{:.2}", (value * 100.0).round() / 100.0);
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    }
}

/// One step from `value`, kept within the field's bounds. Mouse sensitivity steps as the
/// built-in control does (eighths of a power of two); any other number in twentieths of its range.
fn step(binding: SettingBinding, value: f64, min: f64, max: f64, up: bool) -> f64 {
    let next = match binding {
        SettingBinding::RegionInput(RegionInputField::MouseSensitivity) => {
            sensitivity_step(value, up)
        }
        _ => {
            let by = (max - min) / 20.0;
            if up {
                value + by
            } else {
                value - by
            }
        }
    };
    next.clamp(min, max)
}

/// The number shown when neither a saved value nor a default is known: the range's bottom, or
/// 1 when the range holds it (the built-in sensitivity's own default).
fn number_fallback(min: f64, max: f64) -> f64 {
    if (min..=max).contains(&1.0) {
        1.0
    } else {
        min
    }
}

/// The rows of one described group. `heading`: the group's title and description go above its
/// rows (a group sharing a card with other controls); the card's own group goes without either,
/// because the card's title and sub-line already say them (#41, [`card_sub`]).
pub fn group_blocks(
    group: &SettingsGroup,
    shown: Option<&RegionInput>,
    drafts: &[(SettingBinding, TextDraft)],
    busy: bool,
    heading: bool,
) -> Vec<Block> {
    let mut blocks = Vec::new();
    if heading {
        blocks.push(Block::Kicker {
            text: group.title.clone(),
        });
    }
    if let Some(description) = group.description.as_ref().filter(|_| heading) {
        blocks.push(note(description.clone(), Tone::Muted));
    }
    for field in &group.fields {
        blocks.extend(field_blocks(field, shown, drafts, busy));
    }
    blocks
}

/// The sub-line of a card whose own group the server describes: the group's description, the
/// server's words for it, when it has one (#41).
pub fn card_sub(group: &SettingsGroup) -> Option<&str> {
    group
        .description
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Idle status copy for a section hosting `groups` (plus any built-in instant controls such as
/// Keyboard or Gamepad). Sections holding an editable `text` field cannot claim every setting
/// saves immediately on pick.
pub fn idle_status<'a>(
    groups: impl Iterator<Item = &'a SettingsGroup>,
    has_builtin_instant: bool,
) -> &'static str {
    let mut has_editable_text = false;
    let mut has_instant = has_builtin_instant;
    for group in groups {
        for field in &group.fields {
            if field.read_only {
                continue;
            }
            match field.kind {
                FieldKind::Text { .. } => has_editable_text = true,
                _ => has_instant = true,
            }
        }
    }
    match (has_editable_text, has_instant) {
        (false, _) => "Saved as you pick.",
        (true, true) => "Choices save as you pick; use Save for text fields.",
        (true, false) => "Use Save for text fields.",
    }
}

fn field_blocks(
    field: &SettingsField,
    shown: Option<&RegionInput>,
    drafts: &[(SettingBinding, TextDraft)],
    busy: bool,
) -> Vec<Block> {
    let bound = shown.map(|s| field.read(s)).unwrap_or_default();
    let enabled = !busy && shown.is_some() && !field.read_only;
    let binding = field.binding;
    match &field.kind {
        FieldKind::Toggle => vec![switch_block(
            &field_id(binding),
            &field.label,
            bound
                .effective()
                .and_then(SettingValue::as_bool)
                .unwrap_or(false),
            enabled,
            field.help.as_deref(),
        )],
        FieldKind::Number { min, max } => {
            let value = bound
                .effective()
                .and_then(SettingValue::as_number)
                .unwrap_or_else(|| number_fallback(*min, *max));
            vec![Block::Stepper {
                label: field.label.clone(),
                value: show_number(binding, value),
                down: Btn::new(op_id(binding, "down"), "Less", ButtonKind::Quiet)
                    .enabled(enabled && value > *min),
                up: Btn::new(op_id(binding, "up"), "More", ButtonKind::Quiet)
                    .enabled(enabled && value < *max),
            }]
        }
        FieldKind::Choice { .. } | FieldKind::Timezone => {
            let saved = saved_text(&bound);
            let list = choices(field, saved);
            let segmented = matches!(field.kind, FieldKind::Choice { .. })
                && list.len() <= SEGMENTS
                && !list.is_empty();
            vec![if segmented {
                let current = bound.effective().and_then(SettingValue::as_text);
                Block::Choice {
                    label: field.label.clone(),
                    options: list
                        .into_iter()
                        .enumerate()
                        .map(|(index, (value, label))| Opt {
                            id: op_id(binding, &format!("opt.{index}")),
                            label,
                            selected: current == Some(value.as_str()),
                            enabled,
                        })
                        .collect(),
                    hint: field.help.clone(),
                }
            } else {
                Block::Picker {
                    id: field_id(binding),
                    label: field.label.clone(),
                    value: match saved {
                        Some(value) => label_of(field, saved, value),
                        None => unset_label(field, &bound),
                    },
                    enabled,
                    hint: field.help.clone(),
                }
            }]
        }
        FieldKind::Text { .. } => {
            let saved = saved_text(&bound);
            let draft = drafts.iter().find(|(b, _)| *b == binding).map(|(_, d)| d);
            let text = draft
                .map(|d| d.value.clone())
                .or_else(|| saved.map(str::to_owned))
                .unwrap_or_default();
            let dirty = text.as_str() != saved.unwrap_or("");
            let mut blocks = vec![Block::Field {
                field: Field {
                    id: field_id(binding),
                    label: field.label.clone(),
                    placeholder: unset_label(field, &bound),
                    text,
                    secret: None,
                    enabled,
                    submit: (!field.read_only).then(|| save_id(binding)),
                },
                hint: field.help.clone(),
            }];
            if let Some(error) = draft.and_then(|d| d.error.as_ref()) {
                blocks.push(status_line(error.clone(), Tone::Error));
            }
            if !field.read_only {
                blocks.push(Block::Buttons {
                    buttons: vec![Btn::new(save_id(binding), "Save", ButtonKind::Quiet)
                        .enabled(enabled && dirty)],
                });
            }
            blocks
        }
    }
}

/// A described picker's rows: the install default first (a pick there clears the saved value),
/// then the choices.
pub fn picker_rows(field: &SettingsField, shown: Option<&RegionInput>) -> PickerRows {
    let bound = shown.map(|s| field.read(s)).unwrap_or_default();
    let saved = saved_text(&bound).map(str::to_owned);
    let mut rows = vec![(None, unset_label(field, &bound))];
    rows.extend(
        choices(field, saved.as_deref())
            .into_iter()
            .map(|(value, label)| (Some(value), label)),
    );
    PickerRows {
        title: field.label.clone(),
        rows,
        current: saved,
    }
}

/// The change a press makes, from the shown values; `Ok(None)` when the press only opens a picker.
pub fn press_update(
    field: &SettingsField,
    press: Press,
    shown: &RegionInput,
) -> Result<Option<FieldUpdate<SettingValue>>, String> {
    let bound = field.read(shown);
    let update = match (press, &field.kind) {
        (Press::Main(_), FieldKind::Toggle) => {
            let now = bound
                .effective()
                .and_then(SettingValue::as_bool)
                .unwrap_or(false);
            SettingValue::Bool(!now)
        }
        (Press::Main(_), _) => return Ok(None),
        (Press::Down(_) | Press::Up(_), FieldKind::Number { min, max }) => {
            let now = bound
                .effective()
                .and_then(SettingValue::as_number)
                .unwrap_or_else(|| number_fallback(*min, *max));
            SettingValue::Number(step(
                field.binding,
                now,
                *min,
                *max,
                matches!(press, Press::Up(_)),
            ))
        }
        (Press::Option(_, index), FieldKind::Choice { .. }) => {
            let (value, _) = choices(field, saved_text(&bound))
                .into_iter()
                .nth(index)
                .ok_or("no such option")?;
            SettingValue::Text(value)
        }
        _ => return Err(format!("{} does not take that press", field.label)),
    };
    Ok(Some(FieldUpdate::Set(update)))
}
