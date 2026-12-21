//! The error type of the crate's document-level entry points.

use std::path::PathBuf;

/// Why [`crate::parse_pdf`] or [`crate::resolve_output_paths`] could not run.
///
/// Per-page trouble is deliberately *not* an error: a page that fails to parse
/// becomes a comment in the Markdown and is counted in
/// [`crate::Metrics::failures`], so one bad page never costs the document. This
/// type is for what stops the whole run — unusable input, no working libpdfium,
/// an output location that cannot be written, workers that cannot start.
///
/// `Display` describes this error only; the underlying cause, when there is one,
/// is its [`std::error::Error::source`]. Print the chain (`{:#}` through `anyhow`,
/// or walk `source()`) to see both.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The input path could not be resolved: it does not exist or is unreadable.
    #[error("cannot open input {}", path.display())]
    Input {
        /// The path as given.
        path: PathBuf,
        /// Why resolving it failed.
        source: std::io::Error,
    },

    /// The input path exists but is not a regular file.
    #[error("input is not a file: {}", .0.display())]
    NotAFile(PathBuf),

    /// A [`crate::ParseOptions`] value is out of range.
    #[error("invalid option: {0}")]
    InvalidOption(String),

    /// libpdfium could not be bound, or could not open the document.
    #[error("{0}")]
    Pdfium(String),

    /// The document has no pages.
    #[error("document has no pages: {}", .0.display())]
    EmptyDocument(PathBuf),

    /// A worker subprocess could not be located, started or talked to.
    #[error("worker process: {what}")]
    Worker {
        /// What was being attempted.
        what: String,
        /// Why it failed.
        source: std::io::Error,
    },

    /// Creating a directory or writing the output failed.
    #[error("{what} {}", path.display())]
    Io {
        /// What was being attempted, e.g. `cannot create directory`.
        what: &'static str,
        /// The path it was attempted on.
        path: PathBuf,
        /// Why it failed.
        source: std::io::Error,
    },

    /// JSON serialization failed.
    #[error("json serialization failed: {0}")]
    Json(String),

    /// An embedding request or callback failed.
    #[error("embedding failed: {0}")]
    Embedding(String),
}

impl Error {
    pub(crate) fn io(
        what: &'static str,
        path: impl Into<PathBuf>,
    ) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Error::Io { what, path, source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_describes_the_error_and_source_carries_the_cause() {
        use std::error::Error as _;
        let err = Error::Input {
            path: PathBuf::from("/nope.pdf"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "gone"),
        };
        // Not repeated in Display, or `{:#}` through anyhow would print it twice.
        assert_eq!(err.to_string(), "cannot open input /nope.pdf");
        assert_eq!(
            err.source().map(ToString::to_string).as_deref(),
            Some("gone")
        );
    }
}
