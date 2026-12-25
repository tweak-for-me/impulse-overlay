//! What went wrong, in the system's words or ours. Ours never become a `windows::core::Error`: its `new` tells WinRT too, by a
//! function Wine before 11 does not have, and such a call ends the game.

use std::fmt::{Display, Formatter};

use windows::core::HRESULT;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, PartialEq)]
pub enum Error {
    System(windows::core::Error),
    Ours(String),
}

impl Error {
    pub fn new(words: impl Into<String>) -> Self {
        Self::Ours(words.into())
    }

    pub fn empty() -> Self {
        windows::core::Error::empty().into()
    }

    pub fn from_thread() -> Self {
        windows::core::Error::from_thread().into()
    }

    pub fn code(&self) -> Option<HRESULT> {
        if let Self::System(error) = self { Some(error.code()) } else { None }
    }
}

impl From<windows::core::Error> for Error {
    fn from(error: windows::core::Error) -> Self {
        Self::System(error)
    }
}

impl Display for Error {
    fn fmt(&self, to: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::System(error) => error.fmt(to),
            Self::Ours(words) => words.fmt(to),
        }
    }
}
