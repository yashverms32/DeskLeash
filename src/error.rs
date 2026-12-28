use std::fmt;

#[derive(Debug)]
pub enum Error {
    Message(String),
    Vanished(String),
}

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(s) | Self::Vanished(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}
