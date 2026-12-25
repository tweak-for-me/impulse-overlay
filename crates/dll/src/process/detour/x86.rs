//! A function's beginning in 32-bit code: only the one with room for a jump, which most of Windows' have.

use super::{Code, PATCH};

/// `mov edi, edi; push ebp; mov ebp, esp`
const BEGINNING: Code = [0x8b, 0xff, 0x55, 0x8b, 0xec];
/// `pop ebp`, then nothing.
const UNDO: Code = [0x5d, 0x90, 0x90, 0x90, 0x90];
pub const STUB: usize = PATCH + 6;

/// Does `code`, then goes on at `to`: `push to; ret`, which keeps every register.
pub fn stub(code: Code, to: usize) -> [u8; STUB] {
    let mut bytes = [0; STUB];
    let (first, jump) = bytes.split_at_mut(PATCH);
    first.copy_from_slice(&code);
    jump[0] = 0x68;
    jump[1..5].copy_from_slice(&to.to_le_bytes());
    jump[5] = 0xc3;
    bytes
}

pub fn undo(code: Code) -> Option<Code> {
    (code == BEGINNING).then_some(UNDO)
}

#[cfg(test)]
mod tests {
    use std::arch::global_asm;

    // Two alike: each is hooked in another order.
    macro_rules! sum {
        ($name:literal) => {
            global_asm!(
                concat!(".globl ", $name),
                ".p2align 4",
                concat!($name, ":"),
                ".byte 0x8b, 0xff, 0x55, 0x8b, 0xec",
                "push esi",
                "mov esi, dword ptr [ebp + 12]",
                "mov eax, dword ptr [ebp + 8]",
                "lea eax, [eax + 2 * esi]",
                "add eax, dword ptr [ebp + 16]",
                "pop esi",
                "pop ebp",
                "ret 12",
            );
        };
    }
    sum!("_impulse_test_saves@12");
    sum!("_impulse_test_pushes@12");
}
