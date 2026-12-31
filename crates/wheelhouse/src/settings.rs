//! The settings of the app.
//!
//! macOS keeps the settings in the user defaults. The app reads them at the
//! start, and writes them after every change.

use std::{collections::BTreeMap, path::PathBuf};

use gpui_kit::{App, Global, Pixels, component::Theme, px};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use wheelhouse_core::{Context, ObjectRef};

/// The key in the user defaults.
const KEY: &str = "settings";
/// The key for a text that the app cannot read. A user can repair the text.
const DAMAGED_KEY: &str = "settings.damaged";
/// The text sizes in pixels, from the smallest to the largest.
const TEXT_SIZES: [u8; 9] = [12, 13, 14, 15, 16, 17, 18, 20, 22];
const DEFAULT_TEXT_SIZE: u8 = 16;

/// The numbers of log lines that the app can keep.
pub const LOG_LINES: [u32; 4] = [5_000, 10_000, 25_000, 50_000];
/// The seconds between two measurements of the resource usage. metrics-server
/// measures about every 15 seconds.
pub const METRICS_INTERVALS: [u32; 4] = [15, 30, 60, 300];
/// The number of colors for contexts.
pub const CONTEXT_COLORS: u8 = 6;
/// The parts of a name that mark a cluster for real users.
const PRODUCTION_PARTS: [&str; 2] = ["prod", "prd"];
/// The word of a name that marks a cluster for real users. Other words, such as
/// "delivery", contain the same letters.
const PRODUCTION_WORD: &str = "live";

/// The values that a user can change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Values {
    /// The size of the text in pixels.
    pub text_size: u8,
    /// The kubeconfig files that the user added.
    pub files: Vec<PathBuf>,
    /// The settings of the contexts by the identity of the context.
    pub contexts: BTreeMap<String, ContextValues>,
    /// Whether the app protects each context without a choice of the user. The app
    /// does so after it lost the choices.
    pub protects_all: bool,
    /// The identities of the open contexts.
    pub tabs: Vec<String>,
    /// The types at the top of the sidebar, such as `apps/Deployment`.
    pub pinned: Vec<String>,
    /// The number of lines that a log keeps.
    pub log_lines: u32,
    /// Whether long lines of a log continue in the next row.
    pub wraps_logs: bool,
    /// Whether each line of a log starts with its time.
    pub shows_log_times: bool,
    /// The seconds between two measurements of the resource usage.
    pub metrics_interval: u32,
    /// Whether ⌥ types the symbols of the keyboard layout in a shell. It is the
    /// Meta key otherwise.
    pub option_types_symbols: bool,
    /// The forwarded ports of the previous start.
    pub forwards: Vec<SavedForward>,
}

/// The settings of a context.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextValues {
    /// `None` means that the name and the earlier addresses decide.
    pub is_protected: Option<bool>,
    /// The number of the color. `None` means that the position decides.
    pub color: Option<u8>,
    /// The time of the last connection in seconds since 1970.
    pub used_at: Option<i64>,
    /// The namespaces of the last use. An empty list means all namespaces.
    pub namespaces: Option<Vec<String>>,
    /// The locations of the charts by the storage, the namespace, and the name of the
    /// release, such as `secret/shop/web`. No release contains the location of its chart.
    pub charts: BTreeMap<String, String>,
}

/// A forwarded port that the user can start again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedForward {
    /// The identity of the context.
    pub context: String,
    pub object: ObjectRef,
    pub port: u16,
    pub local_port: u16,
}

/// The current settings.
#[derive(Debug)]
pub struct Settings {
    values: Values,
    is_saved: bool,
}

impl Global for Settings {}

impl Default for Values {
    fn default() -> Self {
        Self {
            text_size: DEFAULT_TEXT_SIZE,
            files: Vec::new(),
            contexts: BTreeMap::new(),
            protects_all: false,
            tabs: Vec::new(),
            pinned: Vec::new(),
            log_lines: LOG_LINES[3],
            wraps_logs: false,
            shows_log_times: true,
            metrics_interval: METRICS_INTERVALS[1],
            option_types_symbols: false,
            forwards: Vec::new(),
        }
    }
}

/// Returns whether the name of a context belongs to a cluster for real users.
fn is_production(name: &str) -> bool {
    let name = name.to_lowercase();
    let mut words = name.split(|letter: char| !letter.is_alphabetic());
    PRODUCTION_PARTS.iter().any(|part| name.contains(part))
        || words.any(|word| word == PRODUCTION_WORD)
}

/// Reads every field on its own. Also returns the names of the fields that the app
/// cannot read. They have their default values.
fn read_fields<T: Default + DeserializeOwned>(saved: Map<String, Value>) -> (T, Vec<String>) {
    let mut readable = Map::new();
    let mut invalid = Vec::new();
    for (name, value) in saved {
        let field = Map::from_iter([(name.clone(), value.clone())]);
        match serde_json::from_value::<T>(Value::Object(field)) {
            Ok(_) => {
                readable.insert(name, value);
            }
            Err(error) => {
                log::warn!("the setting {name} is not valid: {error}");
                invalid.push(name);
            }
        }
    }
    let values = serde_json::from_value(Value::Object(readable));
    (values.unwrap_or_default(), invalid)
}

impl ContextValues {
    /// Reads every value on its own. The context is protected if the app cannot read
    /// the choice of the user.
    fn read(saved: Value) -> Self {
        let Value::Object(fields) = saved else {
            return Self {
                is_protected: Some(true),
                ..Self::default()
            };
        };
        let (mut values, invalid) = read_fields::<Self>(fields);
        if invalid.iter().any(|name| name == "is_protected") {
            values.is_protected = Some(true);
        }
        values
    }
}

impl Values {
    /// Reads every value on its own. A value that another version of the app
    /// wrote must not reset all other values.
    ///
    /// `keep` receives a text without readable contexts, because the next change
    /// replaces the text. The app then protects every context.
    pub(crate) fn read(text: &str, keep: impl FnOnce(&str)) -> Self {
        let mut saved = serde_json::from_str::<Map<String, Value>>(text)
            .inspect_err(|error| log::error!("the settings are not readable: {error}"))
            .ok();
        let contexts = saved.as_mut().map(|saved| saved.remove("contexts"));
        let (mut values, invalid) = read_fields::<Self>(saved.unwrap_or_default());
        values.protects_all |= invalid.iter().any(|name| name == "protects_all");
        match contexts {
            Some(None) => {}
            Some(Some(Value::Object(contexts))) => {
                let contexts = contexts.into_iter();
                values.contexts = contexts
                    .map(|(id, saved)| (id, ContextValues::read(saved)))
                    .collect();
            }
            Some(Some(_)) | None => {
                log::error!("the settings of the contexts are not readable");
                keep(text);
                values.protects_all = true;
            }
        }
        values
    }

    /// Returns whether the app refuses changes of a new connection.
    pub fn is_protected(&self, context: &Context) -> bool {
        self.contexts
            .get(&context.id())
            .and_then(|values| values.is_protected)
            .unwrap_or_else(|| {
                self.protects_all
                    || is_production(&context.name)
                    || self.was_protected(&context.name)
            })
    }

    /// Returns whether the user protected a context with this name at another address.
    /// The address is a part of the identity, so a new one would remove the protection.
    fn was_protected(&self, name: &str) -> bool {
        self.contexts.iter().any(|(id, values)| {
            let known = id.rsplit_once('@').map(|(name, _)| name);
            known == Some(name) && values.is_protected == Some(true)
        })
    }

    /// Returns the number of the color of a context.
    pub fn color(&self, context: &str) -> u8 {
        let chosen = self.contexts.get(context).and_then(|values| values.color);
        // The factor of FNV-1a gives similar names different colors.
        let hash = |hash: u32, byte| (hash ^ u32::from(byte)).wrapping_mul(16_777_619);
        chosen.map_or_else(
            || (context.bytes().fold(2_166_136_261, hash) >> 16) % u32::from(CONTEXT_COLORS),
            |color| u32::from(color % CONTEXT_COLORS),
        ) as u8
    }

    /// Returns the settings of a context for a change.
    pub fn context(&mut self, id: &str) -> &mut ContextValues {
        self.contexts.entry(id.to_owned()).or_default()
    }

    /// Selects the next larger or smaller text.
    pub fn change_text_size(&mut self, is_larger: bool) {
        let larger = TEXT_SIZES.iter().find(|size| **size > self.text_size);
        let smaller = TEXT_SIZES.iter().rfind(|size| **size < self.text_size);
        if let Some(size) = if is_larger { larger } else { smaller } {
            self.text_size = *size;
        }
    }

    /// Selects the text size of a new installation.
    pub fn reset_text_size(&mut self) {
        self.text_size = DEFAULT_TEXT_SIZE;
    }

    /// Returns the text size in percent of the original one.
    pub fn text_percent(&self) -> u16 {
        u16::from(self.text_size) * 100 / u16::from(DEFAULT_TEXT_SIZE)
    }

    fn text_size(&self) -> Pixels {
        // A damaged file must not make the window unusable.
        let limits = (TEXT_SIZES[0], TEXT_SIZES[TEXT_SIZES.len() - 1]);
        px(f32::from(self.text_size.clamp(limits.0, limits.1)))
    }
}

impl Settings {
    /// Reads the settings, and makes them available.
    pub fn load(cx: &mut App) {
        let values = wheelhouse_macos::read_text(KEY).map(|text| {
            Values::read(&text, |damaged| {
                wheelhouse_macos::write_text(DAMAGED_KEY, damaged);
            })
        });
        Self::install(values.unwrap_or_default(), true, cx);
    }

    /// Makes settings available that the app never saves.
    pub fn temporary(values: Values, cx: &mut App) {
        Self::install(values, false, cx);
    }

    fn install(values: Values, is_saved: bool, cx: &mut App) {
        apply_text_size(&values, cx);
        cx.set_global(Self { values, is_saved });
    }

    /// Returns the current values.
    pub fn get(cx: &App) -> &Values {
        &cx.global::<Self>().values
    }

    /// Changes the values, and saves them.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Values)) {
        let mut values = Self::get(cx).clone();
        change(&mut values);
        if values == *Self::get(cx) {
            return;
        }
        let is_saved = cx.global::<Self>().is_saved;
        if is_saved {
            match serde_json::to_string(&values) {
                Ok(text) => wheelhouse_macos::write_text(KEY, &text),
                Err(error) => log::error!("the settings are not saved: {error}"),
            }
        }
        apply_text_size(&values, cx);
        // The assignment informs the observers of the global.
        cx.set_global(Self { values, is_saved });
    }
}

fn apply_text_size(values: &Values, cx: &mut App) {
    let size = values.text_size();
    if cx.has_global::<Theme>() && Theme::global(cx).font_size != size {
        Theme::update(cx, |theme| theme.font_size = size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_size_has_limits() {
        let mut values = Values::default();
        for _ in 0..20 {
            values.change_text_size(true);
        }
        assert_eq!(values.text_size, 22);
        for _ in 0..20 {
            values.change_text_size(false);
        }
        assert_eq!(values.text_size, 12);
        values.reset_text_size();
        assert_eq!(values.text_size, DEFAULT_TEXT_SIZE);
        values.text_size = 200;
        assert_eq!(values.text_size(), px(22.));
    }

    #[test]
    fn missing_and_unknown_values_are_no_problem() {
        let expected = Values {
            wraps_logs: true,
            ..Values::default()
        };
        let read = |text: &str| Values::read(text, |_| panic!("the text is readable"));
        assert_eq!(read(r#"{"wraps_logs":true,"unknown":1}"#), expected);
        // A later version can change the type of a value.
        let text = r#"{"files":"all","wraps_logs":true,"text_size":"big"}"#;
        assert_eq!(read(text), expected);
        assert_eq!(read("{}"), Values::default());
        let text = serde_json::to_string(&expected).unwrap();
        assert_eq!(read(&text), expected);
    }

    #[test]
    fn one_invalid_context_keeps_the_others() {
        let text = r#"{"contexts":{
            "dev":{"is_protected":true,"color":"red","used_at":7},
            "lab":{"is_protected":"no","color":2},
            "old":"protected",
            "live":{"is_protected":false,"theme":1},
            "new":{"is_protected":null}}}"#;
        let values = Values::read(text, |_| panic!("the text is readable"));
        let context = |id: &str| values.contexts[id].clone();
        assert_eq!(context("dev").is_protected, Some(true));
        assert_eq!(context("dev").color, None);
        assert_eq!(context("dev").used_at, Some(7));
        // The app protects a context if it cannot read the choice of the user.
        assert_eq!(context("lab").is_protected, Some(true));
        assert_eq!(context("lab").color, Some(2));
        assert_eq!(context("old").is_protected, Some(true));
        assert_eq!(context("live").is_protected, Some(false));
        assert_eq!(context("new").is_protected, None);
        assert!(!values.protects_all);
    }

    #[test]
    fn unreadable_settings_stay_available_and_protect_every_context() {
        let staging = crate::testing::context("staging", "shop", "https://a", None);
        for text in ["{", "", "[]", r#"{"contexts":[],"wraps_logs":true}"#] {
            let mut kept = None;
            let mut values = Values::read(text, |text| kept = Some(text.to_owned()));
            assert_eq!(kept.as_deref(), Some(text));
            assert!(values.is_protected(&staging), "{text}");
            // The protection also survives the next change of the settings.
            values.wraps_logs = true;
            let text = serde_json::to_string(&values).unwrap();
            let mut values = Values::read(&text, |_| panic!("the text is readable"));
            assert!(values.is_protected(&staging));
            values.context(&staging.id()).is_protected = Some(false);
            assert!(!values.is_protected(&staging));
        }
        let values = Values::read(r#"{"protects_all":"yes"}"#, |_| {});
        assert!(values.protects_all);
    }

    #[test]
    fn a_new_address_keeps_the_protection() {
        let context = |name: &str, server: &str| {
            crate::testing::context(name, "shop", &format!("https://{server}"), None)
        };
        let mut values = Values::default();
        for (name, is_protected) in [("shop@eu", true), ("production", false), ("dev", false)] {
            let id = context(name, "old").id();
            values.context(&id).is_protected = Some(is_protected);
        }
        assert!(values.is_protected(&context("shop@eu", "new")));
        // The name of another context can be a part of the identity.
        assert!(!values.is_protected(&context("shop", "new")));
        // The new address can belong to another cluster, so its name decides again.
        assert!(!values.is_protected(&context("production", "old")));
        assert!(values.is_protected(&context("production", "new")));
        assert!(!values.is_protected(&context("dev", "new")));
        // A choice for the new address has priority.
        let new = context("shop@eu", "new");
        values.context(&new.id()).is_protected = Some(false);
        assert!(!values.is_protected(&new));
        assert!(values.is_protected(&context("shop@eu", "old")));
    }

    #[test]
    fn the_name_protects_a_production_cluster() {
        let context = |name: &str| crate::testing::context(name, "shop", "https://a", None);
        let mut values = Values::default();
        for name in [
            "production",
            "eu-PROD-1",
            "shop-prd",
            "nonprod",
            "live",
            "eu_LIVE",
            "live2",
            "admin@live.example",
        ] {
            assert!(values.is_protected(&context(name)), "{name}");
        }
        for name in ["staging", "dev", "lab", "delivery", "olive", "livestock"] {
            assert!(!values.is_protected(&context(name)), "{name}");
        }
        values.context(&context("live").id()).is_protected = Some(false);
        values.context(&context("dev").id()).is_protected = Some(true);
        assert!(!values.is_protected(&context("live")));
        assert!(values.is_protected(&context("dev")));
    }
}
