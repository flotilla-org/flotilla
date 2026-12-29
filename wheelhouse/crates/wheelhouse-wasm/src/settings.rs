//! A person's settings and shortcuts, for a page to read from their file's
//! text (wheelhouse's docs/design/settings.md, "You").
use tsify::Ts;
use wasm_bindgen::prelude::*;
use wheelhouse_core::settings::shortcuts::Platform;

use crate::error;
use crate::types::Shortcut;

#[wasm_bindgen]
pub struct Settings {
    settings: wheelhouse_core::settings::Settings,
}

#[wasm_bindgen]
impl Settings {
    /// `mac` says whether the main modifier is Cmd; `text` is the file's, if
    /// there is one.
    #[wasm_bindgen(constructor)]
    pub fn new(mac: bool, text: Option<String>) -> Settings {
        let mut settings = wheelhouse_core::settings::Settings::new(if mac { Platform::Mac } else { Platform::Other });
        settings.you_mut().load(text.as_deref());
        Self { settings }
    }

    /// The setting's value as text, a switch's as 1 or 0; none for no setting.
    pub fn read(&self, name: &str) -> Option<String> {
        self.settings.text(name)
    }

    /// Every shortcut; where two commands have the same keys, the first has them.
    pub fn shortcuts(&self) -> Result<Vec<Ts<Shortcut>>, JsError> {
        use tsify::Tsify;
        self.shortcut_list().iter().map(|shortcut| shortcut.into_ts().map_err(error)).collect()
    }

    /// What is wrong in the file, by line, naming it `file`.
    pub fn report(&self, file: &str) -> Option<String> {
        self.settings.you().report(file)
    }
}

impl Settings {
    pub(crate) fn shortcut_list(&self) -> Vec<Shortcut> {
        let shortcuts = self.settings.you().shortcuts().iter();
        shortcuts.map(|shortcut| Shortcut { command: shortcut.command.clone(), keys: shortcut.chord.to_string() }).collect()
    }
}
