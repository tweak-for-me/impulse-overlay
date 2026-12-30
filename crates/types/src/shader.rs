//! What draws the bodies of a world, ready for every driver: no game may have to load a compiler for it.

use std::borrow::Cow;

/// `overlay-shader` makes it out of WGSL, in the app's build or as it runs.
#[derive(Clone, PartialEq, Eq)]
pub struct Shader(Cow<'static, [u8]>);

/// What one driver takes, by its place in a `Shader`.
#[derive(Clone, Copy, Debug)]
pub enum Code {
    /// Direct3D 11: a game may ask for a device of level 10.
    Vertex4,
    Pixel4,
    /// Direct3D 12.
    Vertex5,
    Pixel5,
    /// Vulkan, both entries.
    SpirV,
}

const CODES: usize = 5;
const WORD: usize = size_of::<u32>();

impl Shader {
    /// Of the file `overlay_shader::build` left, by `include_bytes!`.
    pub const fn built(bytes: &'static [u8]) -> Self {
        Self(Cow::Borrowed(bytes))
    }

    /// In the order of `Code`.
    pub fn pack(codes: [&[u8]; CODES]) -> Self {
        let sizes = codes.iter().flat_map(|code| (code.len() as u32).to_le_bytes());
        Self(sizes.chain(codes.iter().flat_map(|code| code.iter().copied())).collect())
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// `None`: these are no bytes of a `Shader`.
    pub fn code(&self, code: Code) -> Option<&[u8]> {
        let size = |at: usize| Some(u32::from_le_bytes(*self.0.get(at * WORD..)?.first_chunk()?) as usize);
        let from = (0..code as usize).try_fold(CODES * WORD, |from, at| from.checked_add(size(at)?))?;
        self.0.get(from..from.checked_add(size(code as usize)?)?).filter(|code| !code.is_empty())
    }
}

impl From<Vec<u8>> for Shader {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes.into())
    }
}

#[test]
fn each_driver_finds_its_code_and_damaged_bytes_give_none() {
    let shader = Shader::pack([&[1, 2, 3], &[4], &[5, 6], &[], &[7; 9]]);
    let of = |shader: &Shader| {
        [Code::Vertex4, Code::Pixel4, Code::Vertex5, Code::Pixel5, Code::SpirV].map(|code| shader.code(code).map(<[u8]>::to_vec))
    };
    assert_eq!(of(&shader), [Some(vec![1, 2, 3]), Some(vec![4]), Some(vec![5, 6]), None, Some(vec![7; 9])]);
    assert_eq!(of(&Shader::from(shader.bytes()[..24].to_vec())), [Some(vec![1, 2, 3]), Some(vec![4]), None, None, None]);
    assert_eq!(of(&Shader::from(vec![255; 21])), [None, None, None, None, None]);
}
