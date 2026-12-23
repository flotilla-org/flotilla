//! The table as metadesk schemas, for what still reads them: the settings
//! editor's rows, and the config files' paths.
use std::fmt::Write;
use std::sync::OnceLock;

use super::{Kind, Setting, SCOPES};

/// Each scope's name and schema.
pub fn schemas() -> &'static [(&'static str, String)] {
    static SCHEMAS: OnceLock<Vec<(&'static str, String)>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        let scope = |scope: &super::Scope| {
            let mut out = String::new();
            if let Some(inherits) = scope.inherits {
                let _ = write!(out, "@inherit({inherits}) ");
            }
            if !scope.row_commands.is_empty() {
                let commands: Vec<_> =
                    scope.row_commands.iter().map(|c| format!("{}{}", if c.file_only { "@file " } else { "" }, c.name)).collect();
                let _ = write!(out, "@row_commands({}) ", commands.join(", "));
            }
            out.push_str("x:{");
            scope.settings.iter().for_each(|setting| push(&mut out, setting));
            out.push('}');
            (scope.name, out)
        };
        SCOPES.iter().map(scope).collect()
    })
}

fn push(out: &mut String, setting: &Setting) {
    for (tag, text) in [("display_name", setting.label), ("description", setting.description)] {
        if !text.is_empty() {
            let _ = write!(out, "@{tag}(\"{text}\") ");
        }
    }
    if let Some((switch, on)) = setting.shown_when {
        let _ = write!(out, "@expand_if(\"{}$.{switch}\") ", if on { "" } else { "!" });
    }
    let flags = [
        ("override", setting.inherited),
        ("optional", setting.optional),
        ("no_callee_helper", !setting.argument),
        ("no_revert", !setting.revertible),
        ("no_expand", setting.kind == Kind::Colors),
    ];
    for (tag, _) in flags.iter().filter(|(_, set)| *set) {
        let _ = write!(out, "@{tag} ");
    }
    let name = setting.name;
    let _ = match setting.kind {
        Kind::Switch { default } => write!(out, "@default({}) '{name}': bool,", default as u8),
        Kind::Count { default, min, max } => {
            if let Some(default) = default {
                let _ = write!(out, "@default({default}) ");
            }
            write!(out, "'{name}': @range[{min}, {max}] u64,")
        }
        Kind::Amount { default, min, max } => write!(out, "@default({default:?}) '{name}': @range[{min:?}, {max:?}] f32,"),
        Kind::Color => write!(out, "'{name}': @color @hex u32,"),
        Kind::Text { default } => {
            if let Some(default) = default {
                let _ = write!(out, "@default(\"{default}\") ");
            }
            write!(out, "'{name}': string,")
        }
        Kind::Code => write!(out, "'{name}': code_string,"),
        Kind::Source => write!(out, "'{name}': expr_string,"),
        Kind::Path => write!(out, "'{name}': path,"),
        Kind::Colors => write!(out, "'{name}': set,"),
        Kind::FromHost(value) => write!(out, "@runtime_value({value}) '{name}': string,"),
        Kind::HostAction(action) => write!(out, "@runtime_action({action}) '{name}': string,"),
    };
}
