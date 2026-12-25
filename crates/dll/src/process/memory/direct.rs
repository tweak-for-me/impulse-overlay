//! A read without a system call: 4 ns, not 250. An address that is gone raises an exception, caught here as C's `__except` would.

use std::arch::global_asm;

// Copies `words` of 4 bytes, one at least. 1: read, 0: failed.
global_asm!(
    ".text",
    ".globl impulse_copy_words",
    ".p2align 4",
    ".seh_proc impulse_copy_words",
    "impulse_copy_words:",
    "sub rsp, 40",
    ".seh_stackalloc 40",
    ".seh_endprologue",
    "xor eax, eax",
    ".Limpulse_copy_from:",
    "mov r9d, dword ptr [rdx + rax * 4]",
    "mov dword ptr [rcx + rax * 4], r9d",
    "inc rax",
    "cmp rax, r8",
    "jb .Limpulse_copy_from",
    ".Limpulse_copy_to:",
    "mov eax, 1",
    ".Limpulse_copy_out:",
    "add rsp, 40",
    "ret",
    ".Limpulse_copy_failed:",
    "xor eax, eax",
    "jmp .Limpulse_copy_out",
    // One range, every exception (1) goes to `failed`.
    ".seh_handler __C_specific_handler, @except",
    ".seh_handlerdata",
    ".long 1",
    ".long .Limpulse_copy_from@IMGREL",
    ".long .Limpulse_copy_to@IMGREL",
    ".long 1",
    ".long .Limpulse_copy_failed@IMGREL",
    ".text",
    ".seh_endproc",
);

unsafe extern "system" {
    fn impulse_copy_words(to: *mut u32, from: *const u32, words: usize) -> i32;
}

/// `T`: numbers only.
pub fn read<T: Copy + Default>(address: usize) -> Option<T> {
    const { assert!(size_of::<T>() > 0 && size_of::<T>().is_multiple_of(4)) };
    let mut value = T::default();
    // SAFETY: a bad source is caught, the target is ours and any bytes make a number.
    let read = unsafe { impulse_copy_words((&raw mut value).cast(), address as *const u32, size_of::<T>() / 4) };
    (read != 0).then_some(value)
}
