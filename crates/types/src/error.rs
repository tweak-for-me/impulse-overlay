use std::fmt;

/// Why an overlay did not start or ended, as far as an app may act on it. The crates box it with their other errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The game has a host already, of this app or another.
    Busy,
    /// This way never works here: a 32-bit game, no DirectComposition.
    Unsupported(String),
    /// The game holds a DLL of another version until it ends.
    Version(String),
    /// The game ended.
    Gone,
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("the game has a host already"),
            Self::Gone => f.write_str("the game ended"),
            Self::Unsupported(why) | Self::Version(why) | Self::Other(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

impl From<Box<dyn std::error::Error>> for Error {
    fn from(error: Box<dyn std::error::Error>) -> Self {
        error.downcast().map_or_else(|other| Self::Other(other.to_string()), |known| *known)
    }
}

#[cfg(test)]
#[test]
fn a_boxed_error_comes_back_as_it_was() {
    let boxed = |error: Error| Error::from(Box::<dyn std::error::Error>::from(error));
    assert_eq!(boxed(Error::Busy), Error::Busy);
    assert_eq!(Error::from(Box::<dyn std::error::Error>::from("some text")), Error::Other("some text".into()));
}
