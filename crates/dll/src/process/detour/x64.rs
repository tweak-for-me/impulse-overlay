//! A function's beginning in 64-bit code.

use super::{Code, PATCH};

/// `jmp [rip]`, the address follows.
const JUMP: [u8; 6] = [0xff, 0x25, 0, 0, 0, 0];
pub const STUB: usize = PATCH + JUMP.len() + size_of::<usize>();

/// Does `code`, then goes on at `to`.
pub fn stub(code: Code, to: usize) -> [u8; STUB] {
    let mut bytes = [0; STUB];
    let (first, address) = bytes.split_at_mut(PATCH + JUMP.len());
    first[..PATCH].copy_from_slice(&code);
    first[PATCH..].copy_from_slice(&JUMP);
    address.copy_from_slice(&to.to_le_bytes());
    bytes
}

/// `None` unless they are whole instructions that keep every register: then only the stack goes back.
pub fn undo(code: Code) -> Option<Code> {
    // `lea rsp, [rsp + 8 * pushed]`
    Some([0x48, 0x8d, 0x64, 0x24, 8 * pushed(code)?])
}

fn pushed(code: Code) -> Option<u8> {
    // `mov [rsp + 8..32], register`: the caller leaves that place to the function.
    if matches!(code, [0x48 | 0x4c, 0x89, to, 0x24, 8..=32] if to & 0xc7 == 0x44) {
        return Some(0);
    }
    let (mut at, mut count) = (0, 0);
    while at < PATCH {
        at += usize::from(matches!(code[at], 0x40 | 0x41));
        if !matches!(code.get(at)?, 0x50..=0x57) {
            return None;
        }
        (at, count) = (at + 1, count + 1);
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    use std::arch::global_asm;

    use super::*;

    // As dxgi.dll's in 38 builds of Windows: a register saved with the caller, or pushes. Both spoil what they saved.
    global_asm!(
        ".globl impulse_test_saves",
        ".p2align 4",
        "impulse_test_saves:",
        "mov qword ptr [rsp + 16], rbx",
        "mov qword ptr [rsp + 24], rsi",
        "push rdi",
        "sub rsp, 32",
        "mov rbx, rcx",
        "mov rsi, rdx",
        "lea rax, [rbx + 2 * rsi]",
        "add rax, r8",
        "add rsp, 32",
        "pop rdi",
        "mov rbx, qword ptr [rsp + 16]",
        "mov rsi, qword ptr [rsp + 24]",
        "ret",
        ".globl impulse_test_pushes",
        ".p2align 4",
        "impulse_test_pushes:",
        ".byte 0x40",
        "push rbp",
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r14",
        "sub rsp, 40",
        "mov rbx, rcx",
        "mov rsi, rdx",
        "xor ebp, ebp",
        "lea rax, [rbx + 2 * rsi]",
        "add rax, r8",
        "add rsp, 40",
        "pop r14",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "pop rbp",
        "ret",
    );

    #[test]
    fn only_a_beginning_that_can_be_undone_is_taken() {
        let of = |bytes: &[u8]| pushed(bytes.try_into().unwrap());
        assert_eq!(of(&[0x48, 0x89, 0x5c, 0x24, 0x10]), Some(0));
        assert_eq!(of(&[0x40, 0x55, 0x53, 0x56, 0x57]), Some(4));
        assert_eq!(of(&[0x55, 0x41, 0x54, 0x41, 0x55]), Some(3));
        // `mov rcx, [rcx + 64]; mov rax, [rcx]`, a push cut in half, a jump, `mov [rsp - 8], rbx`, `mov rax, rsp`.
        for code in [
            [0x48, 0x8b, 0x49, 0x40, 0x48],
            [0x55, 0x53, 0x56, 0x57, 0x41],
            [0xe9, 1, 2, 3, 4],
            [0x48, 0x89, 0x5c, 0x24, 0xf8],
            [0x48, 0x8b, 0xc4, 0x48, 0x89],
        ] {
            assert_eq!(of(&code), None, "{code:x?}");
        }
    }
}
