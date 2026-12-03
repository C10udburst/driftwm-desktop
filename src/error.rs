//! One error type for the whole program: everything the CLI prints and everything
//! the D-Bus service returns as a D-Bus error goes through here.

use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{context}: {source}")]
    Io {
        context: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid TOML in {path}: {source}")]
    Toml {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    /// Settings or menu config the user wrote that we refuse to act on.
    #[error("config error: {0}")]
    Config(String),

    /// A `driftwm msg`-style request the compositor refused or could not be sent.
    #[error("driftwm IPC: {0}")]
    Driftwm(String),

    /// No Wayland display / no compositor to talk to. The non-UI CLI paths turn this
    /// into a graceful message instead of a GTK initialisation failure.
    #[error("no driftwm session: {0}")]
    NoSession(String),

    /// `org.driftwm.Desktop` is not on the bus: no instance to forward a command to.
    #[error("no driftwm-desktop instance is running ({0})")]
    NoInstance(&'static str),

    /// A GTK/GDK call that can fail, with the operation named.
    #[error("{context}: {detail}")]
    Gui {
        context: &'static str,
        detail: String,
    },

    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn io(context: &'static str, source: std::io::Error) -> Self {
        Self::Io { context, source }
    }

    pub fn gui(context: &'static str, detail: impl Into<String>) -> Self {
        Self::Gui {
            context,
            detail: detail.into(),
        }
    }

    pub fn other(detail: impl Into<String>) -> Self {
        Self::Other(detail.into())
    }

    /// Whether this failure means "nothing is running to ask", which callers report
    /// as advice rather than as a fault.
    pub fn is_no_session(&self) -> bool {
        matches!(self, Self::NoSession(_) | Self::NoInstance(_))
    }
}

impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Self::Io {
            context: "i/o",
            source,
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(source: serde_json::Error) -> Self {
        Self::Json {
            path: PathBuf::from("<memory>"),
            source,
        }
    }
}

impl From<zbus::Error> for Error {
    fn from(source: zbus::Error) -> Self {
        Self::Other(format!("dbus: {source}"))
    }
}

impl From<zbus::fdo::Error> for Error {
    fn from(source: zbus::fdo::Error) -> Self {
        Self::Other(format!("dbus: {source}"))
    }
}

/// Attach an operation name to a failure whose own message is too bare to act on.
pub trait Context<T> {
    fn with_context(self, context: &'static str) -> Result<T>;
}

impl<T, E: std::fmt::Display> Context<T> for std::result::Result<T, E> {
    fn with_context(self, context: &'static str) -> Result<T> {
        self.map_err(|e| Error::Other(format!("{context}: {e}")))
    }
}
