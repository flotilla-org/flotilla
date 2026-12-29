//! A person's settings and shortcuts, for a page: the file's text goes in and
//! comes out, and what keeps it is the page's (wheelhouse's
//! docs/design/settings.md, "You").
use tsify::Ts;
use wasm_bindgen::prelude::*;
use wheelhouse_core::settings::shortcuts::{Chord, Platform};
use wheelhouse_core::settings::Written;

use crate::error;
use crate::types::Shortcut;

#[wasm_bindgen]
pub struct Settings {
    settings: wheelhouse_core::settings::Settings,
}

fn chord(text: Option<&str>) -> Result<Option<Chord>, JsError> {
    text.map(|text| Chord::parse(text).ok_or_else(|| error(format!("{text} names no keys")))).transpose()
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

    /// Gives a setting a value; an empty one goes back to the default. False
    /// where the value isn't of its type, or the setting is a device's.
    pub fn write(&mut self, name: &str, value: &str) -> bool {
        self.settings.write(name, value, false) == Written::You
    }

    /// Every shortcut; where two commands have the same keys, the first has them.
    pub fn shortcuts(&self) -> Result<Vec<Ts<Shortcut>>, JsError> {
        use tsify::Tsify;
        self.shortcut_list().iter().map(|shortcut| shortcut.into_ts().map_err(error)).collect()
    }

    /// Changes one of a command's shortcuts, as text such as `main+shift+p`:
    /// without `was` adds one, without `now` removes one.
    #[wasm_bindgen(js_name = changeShortcut)]
    pub fn change_shortcut(&mut self, command: &str, was: Option<String>, now: Option<String>) -> Result<(), JsError> {
        let (was, now) = (chord(was.as_deref())?, chord(now.as_deref())?);
        self.settings.you_mut().change_shortcut(command, was, now);
        Ok(())
    }

    /// What is wrong in the file, by line, naming it `file`.
    pub fn report(&self, file: &str) -> Option<String> {
        self.settings.you().report(file)
    }

    /// What to write over a file that holds `now`, if anything.
    pub fn save(&mut self, now: Option<String>) -> Option<String> {
        self.settings.you_mut().save(now.as_deref())
    }

    /// The page wrote what `save` gave it.
    pub fn saved(&mut self, text: &str) {
        self.settings.you_mut().saved(text);
    }
}

impl Settings {
    pub(crate) fn shortcut_list(&self) -> Vec<Shortcut> {
        let shortcuts = self.settings.you().shortcuts().iter();
        shortcuts.map(|shortcut| Shortcut { command: shortcut.command.clone(), keys: shortcut.chord.to_string() }).collect()
    }
}
