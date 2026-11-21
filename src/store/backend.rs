use std::future::Future;

/// Storage for raw JSON strings. Errors report an unavailable backend or a failed write.
pub trait StorageBackend {
    async fn get(&self, key: &str) -> Result<Option<String>, String>;

    /// Dispatch a write immediately and return a future that acknowledges it.
    /// The legacy favourites API relies on the write proceeding if the future is dropped.
    fn set(&self, key: &str, value: &str) -> impl Future<Output = Result<(), String>>;
}

pub struct LocalStorage;

impl StorageBackend for LocalStorage {
    async fn get(&self, key: &str) -> Result<Option<String>, String> {
        dioxus::document::eval(&format!("return localStorage.getItem({});", js_string(key)))
            .join::<Option<String>>()
            .await
            .map_err(|error| error.to_string())
    }

    fn set(&self, key: &str, value: &str) -> impl Future<Output = Result<(), String>> {
        let eval = dioxus::document::eval(&format!(
            "localStorage.setItem({}, {}); return true;",
            js_string(key),
            js_string(value)
        ));
        async move {
            eval.join::<bool>()
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
    }
}

fn js_string(value: &str) -> String {
    // The native evaluator embeds the source as a Rust debug string. Keep it ASCII
    // so its escaping and the JavaScript parser agree even for Unicode data.
    format!("decodeURIComponent('{}')", urlencoding::encode(value))
}

#[cfg(test)]
mod tests {
    use super::js_string;

    #[test]
    fn storage_arguments_are_ascii_and_round_trip() {
        let input = "'\"\\\n尖沙咀\u{2028}🚋";
        let expression = js_string(input);
        let encoded = expression
            .strip_prefix("decodeURIComponent('")
            .unwrap()
            .strip_suffix("')")
            .unwrap();
        assert!(encoded.is_ascii());
        assert!(!encoded.contains(['\'', '"', '\\', '\n']));
        assert_eq!(urlencoding::decode(encoded).unwrap(), input);
    }
}
