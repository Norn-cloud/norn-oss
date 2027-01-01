use std::collections::BTreeMap;

use zeroize::Zeroize as _;

use super::SUBSCRIBE_PATH;
use crate::runtime::HttpRequest;

type Headers = BTreeMap<String, Vec<String>>;

const ASSERTED: [&str; 4] = [
    "x-norn-actor",
    "x-norn-roles",
    "x-norn-represents-type",
    "x-norn-represents-key",
];
const DEV_TOKEN: &str = "x-norn-dev-token";

pub struct SignIn(HttpRequest);

impl SignIn {
    #[must_use]
    pub const fn new(headers: Headers) -> Self {
        Self(HttpRequest {
            method: String::new(),
            path: String::new(),
            query: String::new(),
            headers,
            body: String::new(),
        })
    }

    #[must_use]
    pub const fn request(&self) -> &HttpRequest {
        &self.0
    }

    #[must_use]
    pub fn asserted(&self) -> Asserted {
        let mut kept = Headers::new();
        for name in ASSERTED {
            if let Some(values) = self.0.headers.get(name) {
                kept.insert(name.to_owned(), values.clone());
            }
        }
        if self.0.headers.contains_key(DEV_TOKEN) {
            kept.insert(DEV_TOKEN.to_owned(), vec![String::new()]);
        }
        Asserted((!kept.is_empty()).then(|| Box::new(kept)))
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        for name in ["authorization", DEV_TOKEN] {
            for value in self.0.headers.get_mut(name).into_iter().flatten() {
                value.zeroize();
            }
        }
    }
}

#[derive(Default)]
pub struct Asserted(Option<Box<Headers>>);

impl Asserted {
    pub(super) fn with_token(&self, token: &str) -> SignIn {
        let mut headers = self.0.as_deref().cloned().unwrap_or_default();
        headers.insert("authorization".to_owned(), vec![format!("Bearer {token}")]);
        let mut sign_in = SignIn::new(headers);
        SUBSCRIBE_PATH.clone_into(&mut sign_in.0.path);
        sign_in
    }
}
