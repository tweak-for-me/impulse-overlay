//! What an overlay needs of D3D11, inside a game or over it.

mod completion;
mod device;
mod priority;
mod shared;
mod sheet;

pub use completion::Completion;
pub use device::{adapter, alive, d3d11, id_of};
pub use priority::GpuPriority;
pub use shared::{Source, open_shared};
pub use sheet::{Sheet, write};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
