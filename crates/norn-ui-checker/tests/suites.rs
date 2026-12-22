pub(crate) trait TestMust<T> {
    fn req(self, context: &str) -> T;
}

impl<T, E: std::fmt::Display> TestMust<T> for Result<T, E> {
    fn req(self, context: &str) -> T {
        match self {
            Ok(value) => value,
            Err(error) => unreachable!("{context}: {error}"),
        }
    }
}

impl<T> TestMust<T> for Option<T> {
    fn req(self, context: &str) -> T {
        match self {
            Some(value) => value,
            None => unreachable!("{context}"),
        }
    }
}

pub(crate) trait JsonAt {
    fn set(&mut self, key: &str, value: serde_json::Value);
}

impl JsonAt for serde_json::Value {
    fn set(&mut self, key: &str, value: serde_json::Value) {
        self.as_object_mut()
            .req("json object for set")
            .insert(key.to_owned(), value);
    }
}

#[path = "coverage.rs"]
mod coverage;
#[path = "extension_scope.rs"]
mod extension_scope;
