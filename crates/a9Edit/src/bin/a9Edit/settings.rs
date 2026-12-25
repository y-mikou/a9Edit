use std::path::PathBuf;
use std::rc::Rc;

use a9edit::arena::{arena_format, read_to_string, scratch_arena};
use a9edit::buffer::{ForbiddenRules, TextBuffer};
use a9edit::cell::{Ref, SemiRefCell};
use a9edit::json;
use a9edit::lsh::{LANGUAGES, Language};

use crate::apperr;

pub struct Settings {
    pub path: PathBuf,
    pub auto_indent: bool,
    pub trim_auto_whitespace: bool,
    pub file_associations: Vec<(String, Option<&'static Language>)>,
    pub scroll_beyond_last_line: bool,
    pub forbidden: Option<Rc<ForbiddenRules>>,
}

struct SettingsCell(SemiRefCell<Settings>);
unsafe impl Sync for SettingsCell {}
static SETTINGS: SettingsCell = SettingsCell(SemiRefCell::new(Settings::new()));

impl Settings {
    /// Fills the given settings.json text buffer with some initial contents for convenience.
    pub fn bootstrap(tb: &mut TextBuffer) {
        tb.set_crlf(false);
        tb.write_raw(include_bytes!("../../../../../settings.example.json"));
        tb.cursor_move_to_logical(Default::default());
        tb.mark_as_clean();
    }

    const fn new() -> Self {
        Settings {
            path: PathBuf::new(),
            auto_indent: true,
            trim_auto_whitespace: true,
            file_associations: Vec::new(),
            scroll_beyond_last_line: true,
            forbidden: None,
        }
    }

    pub fn borrow() -> Ref<'static, Settings> {
        SETTINGS.0.borrow()
    }

    pub fn reload() -> apperr::Result<()> {
        let s = &mut *SETTINGS.0.borrow_mut();

        // Reset all members if we had been loaded previously.
        if !s.path.as_os_str().is_empty() {
            *s = Settings::new();
        }

        s.load()
    }

    fn load(&mut self) -> apperr::Result<()> {
        self.path = match settings_json_path() {
            Some(p) => p,
            None => return Ok(()),
        };

        let scratch = scratch_arena(None);
        let str = match read_to_string(&scratch, &self.path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
            Ok(str) => str,
        };
        let Ok(json) = json::parse(&scratch, &str) else {
            return Err(apperr::Error::SettingsInvalid("Invalid JSON"));
        };
        let Some(root) = json.as_object() else {
            return Err(apperr::Error::SettingsInvalid("Non-object root"));
        };

        if let Some(value) = root.get("editor.autoIndent") {
            self.auto_indent = match value.as_str() {
                Some("keep") => true,
                Some("none") => false,
                _ => return Err(apperr::Error::SettingsInvalid("editor.autoIndent")),
            };
        }
        if let Some(value) = root.get("editor.trimAutoWhitespace") {
            self.trim_auto_whitespace = value
                .as_bool()
                .ok_or(apperr::Error::SettingsInvalid("editor.trimAutoWhitespace"))?;
        }

        if let Some(f) = root.get_object("files.associations") {
            for &(mut key, ref value) in f.iter() {
                if !key.contains('/') {
                    key = arena_format!(&*scratch, "**/{key}").leak();
                }

                let Some(id) = value.as_str() else {
                    return Err(apperr::Error::SettingsInvalid("files.associations"));
                };
                let language = if id == "plaintext" {
                    None
                } else {
                    Some(
                        LANGUAGES
                            .iter()
                            .find(|lang| lang.id == id)
                            .ok_or(apperr::Error::SettingsInvalid("language ID"))?,
                    )
                };

                self.file_associations.push((key.to_string(), language));
            }
        }

        if let Some(value) = root.get("editor.scrollBeyondLastLine") {
            self.scroll_beyond_last_line = value
                .as_bool()
                .ok_or(apperr::Error::SettingsInvalid("editor.scrollBeyondLastLine"))?;
        }

        if let Some(value) = root.get("forbidden") {
            self.forbidden = Some(Rc::new(parse_forbidden(value)?));
        }

        Ok(())
    }
}

fn parse_forbidden(value: &json::Value<'_>) -> apperr::Result<ForbiddenRules> {
    let object =
        value.as_object().ok_or(apperr::Error::SettingsInvalid("forbidden: expected an object"))?;
    let mut rules = ForbiddenRules::default();
    for (key, target, error) in [
        ("line_start", &mut rules.line_start, "forbidden.line_start: expected a string"),
        ("line_end", &mut rules.line_end, "forbidden.line_end: expected a string"),
        (
            "wrapped_brackets",
            &mut rules.wrapped_brackets,
            "forbidden.wrapped_brackets: expected a string",
        ),
        (
            "line_start_second",
            &mut rules.line_start_second,
            "forbidden.line_start_second: expected a string",
        ),
        (
            "line_end_second",
            &mut rules.line_end_second,
            "forbidden.line_end_second: expected a string",
        ),
        (
            "paragraph_start_allowed",
            &mut rules.paragraph_start_allowed,
            "forbidden.paragraph_start_allowed: expected a string",
        ),
    ] {
        if let Some(value) = object.get(key) {
            *target = value.as_str().ok_or(apperr::Error::SettingsInvalid(error))?.to_string();
        }
    }
    for (key, target, error) in [
        (
            "wrap_boundaries_only",
            &mut rules.wrap_boundaries_only,
            "forbidden.wrap_boundaries_only: expected a boolean",
        ),
        (
            "warn_odd_halfwidth",
            &mut rules.warn_odd_halfwidth,
            "forbidden.warn_odd_halfwidth: expected a boolean",
        ),
        (
            "warn_ruby_overflow",
            &mut rules.warn_ruby_overflow,
            "forbidden.warn_ruby_overflow: expected a boolean",
        ),
    ] {
        if let Some(value) = object.get(key) {
            *target = value.as_bool().ok_or(apperr::Error::SettingsInvalid(error))?;
        }
    }
    if let Some(value) = object.get("min_last_line_width") {
        let width = value.as_number().filter(|width| {
            width.fract() == 0.0 && *width >= 0.0 && *width < isize::MAX as f64 + 1.0
        });
        rules.min_last_line_width = width.ok_or(apperr::Error::SettingsInvalid(
            "forbidden.min_last_line_width: expected a nonnegative integer",
        ))? as isize;
    }
    if let Some(value) = object.get("inseparable") {
        let array = value.as_array().ok_or(apperr::Error::SettingsInvalid(
            "forbidden.inseparable: expected an array of strings",
        ))?;
        for value in array {
            rules.inseparable.push(
                value
                    .as_str()
                    .ok_or(apperr::Error::SettingsInvalid(
                        "forbidden.inseparable: expected an array of strings",
                    ))?
                    .to_string(),
            );
        }
    }
    if object.iter().any(|(key, _)| {
        ![
            "line_start",
            "line_end",
            "paragraph_start_allowed",
            "inseparable",
            "wrapped_brackets",
            "line_start_second",
            "line_end_second",
            "wrap_boundaries_only",
            "min_last_line_width",
            "warn_odd_halfwidth",
            "warn_ruby_overflow",
        ]
        .contains(key)
    }) {
        return Err(apperr::Error::SettingsInvalid("forbidden: unknown key"));
    }
    rules.validate().map_err(apperr::Error::SettingsInvalid)?;
    Ok(rules)
}

fn settings_json_path() -> Option<PathBuf> {
    let mut config_dir = config_dir()?;
    config_dir.push("settings.json");
    Some(config_dir)
}

fn config_dir() -> Option<PathBuf> {
    fn var_path(key: &str) -> Option<PathBuf> {
        std::env::var_os(key).map(PathBuf::from)
    }

    fn push(mut path: PathBuf, suffix: &str) -> PathBuf {
        path.push(suffix);
        path
    }

    #[cfg(target_os = "windows")]
    {
        var_path("APPDATA").map(|p| push(p, "a9Edit"))
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        var_path("HOME").map(|p| push(p, "Library/Application Support/a9Edit"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "ios")))]
    {
        var_path("XDG_CONFIG_HOME")
            .or_else(|| var_path("HOME").map(|p| push(p, ".config")))
            .map(|p| push(p, "a9Edit"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> apperr::Result<ForbiddenRules> {
        let scratch = scratch_arena(None);
        let value = json::parse(&scratch, text).unwrap();
        parse_forbidden(&value)
    }

    #[test]
    fn forbidden_settings_read_strings_and_sequences() {
        let parsed = rules(r#"{"line_start":"。、", "line_end":"（", "paragraph_start_allowed":"（", "inseparable":["……", "――"]}"#).unwrap();
        assert_eq!(parsed.line_start, "。、");
        assert_eq!(parsed.line_end, "（");
        assert_eq!(parsed.paragraph_start_allowed, "（");
        assert_eq!(parsed.inseparable, ["……", "――"]);
        assert!(rules("{}").is_ok());
        let scratch = scratch_arena(None);
        let example =
            json::parse(&scratch, include_str!("../../../../../settings.example.json")).unwrap();
        let example =
            parse_forbidden(example.as_object().unwrap().get("forbidden").unwrap()).unwrap();
        assert!(example.line_start.contains('、'));
        assert!(example.line_end.contains('（'));
        assert!(example.paragraph_start_allowed.contains('「'));
        assert!(example.line_start.contains('ー'));
        assert!(example.line_end.contains('〝'));
        assert!(example.wrapped_brackets.contains('<'));
        assert!(example.line_start_second.contains('。'));
        assert!(example.line_end_second.contains('「'));
        assert_eq!(example.min_last_line_width, 6);
        assert!(example.warn_odd_halfwidth);
        assert!(example.warn_ruby_overflow);
    }

    #[test]
    fn forbidden_settings_read_extended_rules() {
        let parsed = rules(
            r#"{
            "wrapped_brackets":"〈",
            "line_start_second":"。",
            "line_end_second":"「",
            "wrap_boundaries_only":true,
            "min_last_line_width":6,
            "warn_odd_halfwidth":true,
            "warn_ruby_overflow":true
        }"#,
        )
        .unwrap();
        assert_eq!(parsed.wrapped_brackets, "〈");
        assert_eq!(parsed.line_start_second, "。");
        assert_eq!(parsed.line_end_second, "「");
        assert!(parsed.wrap_boundaries_only);
        assert_eq!(parsed.min_last_line_width, 6);
        assert!(parsed.warn_odd_halfwidth);
        assert!(parsed.warn_ruby_overflow);
    }

    #[test]
    fn forbidden_settings_reject_wrong_types_and_invalid_sequences() {
        for text in [
            "null",
            "[]",
            r#"{"line_start": 1}"#,
            r#"{"line_end": []}"#,
            r#"{"paragraph_start_allowed": false}"#,
            r#"{"inseparable": "……"}"#,
            r#"{"inseparable": [1]}"#,
            r#"{"inseparable": [""]}"#,
            r#"{"inseparable": ["あ"]}"#,
            r#"{"inseparable": ["か\u3099"]}"#,
            r#"{"line_start":"\n"}"#,
            r#"{"inseparable":["a\nb"]}"#,
            r#"{"line_strat":"、"}"#,
            r#"{"min_last_line_width":1.5}"#,
            r#"{"min_last_line_width":-1}"#,
            r#"{"warn_ruby_overflow":"true"}"#,
        ] {
            assert!(rules(text).is_err(), "{text}");
        }
    }
}
