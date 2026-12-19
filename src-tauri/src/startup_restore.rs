// Startup runs before the WebView can read fernruf.locale. Only the notice
// waits for the UI. Never retain paths, secret-provider details or raw errors.
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct Notice(Mutex<Pending>);

#[derive(Default)]
struct Pending {
    key: Option<&'static str>,
    language: Option<&'static str>,
    shown: bool,
}

impl Notice {
    // The WebView and deferred Secret Service initialization can finish in either order.
    pub fn update(&self, error: Option<&str>, locale: Option<&str>) -> Option<String> {
        let mut pending = self.0.lock().unwrap();
        if pending.shown {
            return None;
        }
        if let Some(locale) = locale {
            pending.language.get_or_insert(match locale {
                "ru" => "ru",
                "de" => "de",
                "zh" | "zh-CN" => "zh",
                _ => "en",
            });
        }
        if let Some(error) = error {
            pending.key.get_or_insert(match error {
                "Restore key is missing in Secret Service" => "missing",
                "Invalid restore key in Secret Service" => "invalid",
                s if s.starts_with("Restore Secret Service:") => "service",
                s if s.starts_with("Restore conflict (") => "conflict",
                "Invalid encrypted restore journal"
                | "Invalid restore journal structure"
                | "Restore journal too large" => "journal",
                _ => "other",
            });
        }
        let key = pending.key?;
        let lang = pending.language?;
        pending.shown = true;
        drop(pending);
        let strings: serde_json::Value = serde_json::from_str(include_str!("startup_restore.json"))
            .expect("startup translations");
        let text = |id: &str| strings[id][lang].as_str().expect("startup translation");
        Some(format!("{}\n\n{}", text(key), text("retry")))
    }
}

#[cfg(test)]
mod tests {
    use super::Notice;

    #[test]
    fn missing_key_uses_selected_language() {
        for (locale, start) in [
            ("ru", "В Secret Service"),
            ("en", "The SSH restore key"),
            ("de", "Der Schlüssel"),
            ("zh", "Secret Service 中"),
            ("zh-CN", "Secret Service 中"),
        ] {
            let msg = Notice::default()
                .update(
                    Some("Restore key is missing in Secret Service"),
                    Some(locale),
                )
                .unwrap();
            assert!(msg.starts_with(start) && msg.contains('→'));
        }
    }

    #[test]
    fn all_errors_are_localized_without_raw_details() {
        for error in [
            "Invalid restore key in Secret Service",
            "Restore Secret Service: PRIVATE",
            "Restore conflict (PRIVATE)",
            "Invalid encrypted restore journal",
            "PRIVATE",
        ] {
            let mut messages = std::collections::HashSet::new();
            for locale in ["ru", "en", "de", "zh"] {
                let msg = Notice::default().update(Some(error), Some(locale)).unwrap();
                assert!(!msg.contains("PRIVATE"));
                messages.insert(msg);
            }
            assert_eq!(messages.len(), 4);
        }
    }

    #[test]
    fn fallback_and_retries_show_only_one_notice() {
        let expected = Notice::default()
            .update(Some("unknown"), Some("de"))
            .unwrap();
        for first_language in [true, false] {
            let notice = Notice::default();
            let language = (None, Some("de"));
            let error = (Some("unknown"), None);
            let (first, second) = if first_language {
                (language, error)
            } else {
                (error, language)
            };
            assert_eq!(notice.update(first.0, first.1), None);
            assert_eq!(notice.update(second.0, second.1).unwrap(), expected);
            assert_eq!(notice.update(None, Some("en")), None);
            assert_eq!(notice.update(Some("unknown"), Some("de")), None);
        }
        let fallback = Notice::default();
        assert_eq!(fallback.update(Some("unknown"), None), None);
        assert_eq!(
            fallback.update(None, Some("en")).unwrap(),
            Notice::default()
                .update(Some("unknown"), Some("unsupported"))
                .unwrap()
        );
    }
}
