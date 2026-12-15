//! Thin re-exports of [`norn_api`] HTTP wire types and percent-decoding helpers.

#[cfg(test)]
pub(super) use norn_api::runtime::{
    HttpRequest, HttpResponse, percent_decode_path, percent_decode_query,
};
