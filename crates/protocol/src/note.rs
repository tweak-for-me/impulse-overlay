use std::sync::atomic::{AtomicU8, Ordering};

/// A line for the log. Torn when read while written, never invalid.
#[repr(C)]
pub struct Note([AtomicU8; 256]);

impl Note {
    pub fn write(&self, text: &str) {
        let bytes = text.bytes().chain(std::iter::repeat(0));
        self.0.iter().zip(bytes).for_each(|(cell, byte)| cell.store(byte, Ordering::Relaxed));
    }

    pub fn read(&self) -> String {
        let bytes: Vec<u8> = self.0.iter().map(|cell| cell.load(Ordering::Relaxed)).take_while(|&byte| byte != 0).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_note_is_cut_and_a_short_one_replaces_it_whole() {
        let note = Note(std::array::from_fn(|_| AtomicU8::new(0)));
        note.write(&"a".repeat(1000));
        assert_eq!(note.read().len(), 256);
        note.write("short");
        assert_eq!(note.read(), "short");
    }
}
