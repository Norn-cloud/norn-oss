use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuthoringError {
    #[error("invalid authoring profile: {0}")]
    InvalidProfile(String),

    #[error("virtual filesystem quota exceeded: {0}")]
    VfsQuotaExceeded(String),

    #[error("invalid virtual path `{path}`: {reason}")]
    InvalidPath { path: String, reason: String },

    #[error("source file not found in program: {0}")]
    SourceFileNotFound(String),

    #[error("formatting failed: {0}")]
    FormatFailed(String),

    #[error("invalid text edit range [{start}..{end}) for document of {len} bytes")]
    InvalidEditRange {
        start: usize,
        end: usize,
        len: usize,
    },

    #[error(
        "overlapping text edit ranges [{first_start}..{first_end}) and [{second_start}..{second_end})"
    )]
    OverlappingEdits {
        first_start: usize,
        first_end: usize,
        second_start: usize,
        second_end: usize,
    },

    #[error("failed to read `{path}`: {reason}")]
    Io { path: String, reason: String },

    #[error("pinned package `{package}` version mismatch: expected `{expected}`, got `{actual}`")]
    PinMismatch {
        package: String,
        expected: String,
        actual: String,
    },
}
