use thiserror::Error;

#[doc = " Errors returned by the Norn TypeScript authoring compiler and formatter."]
#[derive(Debug, Error)]
pub enum AuthoringError {
    #[doc = " The embedded authoring profile JSON could not be parsed or failed structural validation."]
    #[error("invalid authoring profile: {0}")]
    InvalidProfile(String),

    #[doc = " A virtual filesystem quota (file count or byte budget) was exceeded."]
    #[error("virtual filesystem quota exceeded: {0}")]
    VfsQuotaExceeded(String),

    #[doc = " A virtual filesystem path was malformed or attempted directory traversal."]
    #[error("invalid virtual path `{path}`: {reason}")]
    InvalidPath {
        #[doc = " The rejected virtual path."]
        path: String,
        #[doc = " Why the path was rejected."]
        reason: String,
    },

    #[doc = " A requested source file was not loaded in the compiled program."]
    #[error("source file not found in program: {0}")]
    SourceFileNotFound(String),

    #[doc = " Formatting or non-destructive import organization failed."]
    #[error("formatting failed: {0}")]
    FormatFailed(String),

    #[doc = " A text edit range was out of bounds or not aligned to `UTF-8` character boundaries."]
    #[error("invalid text edit range [{start}..{end}) for document of {len} bytes")]
    InvalidEditRange {
        #[doc = " Byte start offset of the edit."]
        start: usize,
        #[doc = " Byte end offset of the edit."]
        end: usize,
        #[doc = " Total `UTF-8` byte length of the source document."]
        len: usize,
    },

    #[doc = " Two text edits in the same batch overlapped."]
    #[error(
        "overlapping text edit ranges [{first_start}..{first_end}) and [{second_start}..{second_end})"
    )]
    OverlappingEdits {
        #[doc = " Byte start offset of the first edit."]
        first_start: usize,
        #[doc = " Byte end offset of the first edit."]
        first_end: usize,
        #[doc = " Byte start offset of the second edit."]
        second_start: usize,
        #[doc = " Byte end offset of the second edit."]
        second_end: usize,
    },

    #[doc = " Reading a host directory or declaration file into a virtual mount failed."]
    #[error("failed to read `{path}`: {reason}")]
    Io {
        #[doc = " Host filesystem path that failed to load."]
        path: String,
        #[doc = " Underlying error description."]
        reason: String,
    },

    #[doc = " A mounted dependency package version did not match the pinned profile version."]
    #[error("pinned package `{package}` version mismatch: expected `{expected}`, got `{actual}`")]
    PinMismatch {
        #[doc = " Package name (for example `effect`)."]
        package: String,
        #[doc = " Version required by the profile."]
        expected: String,
        #[doc = " Version found in the mounted `package.json`."]
        actual: String,
    },
}
