//! A function's place in a 32-bit DLL, by its file: a 64-bit process cannot load it to ask.

/// From the address the DLL is loaded at.
pub fn place_of(file: &[u8], function: &str) -> Option<usize> {
    let half = |at: usize| Some(usize::from(u16::from_le_bytes(file.get(at..at + 2)?.try_into().ok()?)));
    let word = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize);
    let header = word(0x3c)?;
    let sections = header + 24 + half(header + 20)?;
    // Where in the file lies what is loaded at `place`.
    let at = |place: usize| {
        (0..half(header + 6)?).map(|index| sections + 40 * index).find_map(|section| {
            let (start, length, raw) = (word(section + 12)?, word(section + 16)?, word(section + 20)?);
            (start..start + length).contains(&place).then(|| place - start + raw)
        })
    };
    let table = at(word(header + 24 + 96)?)?;
    let [count, functions, names, ordinals] = [24, 28, 32, 36].map(|field| word(table + field));
    let (functions, names, ordinals) = (at(functions?)?, at(names?)?, at(ordinals?)?);
    let index = (0..count?).find(|index| {
        let name = word(names + 4 * index).and_then(at).and_then(|name| file.get(name..));
        name.and_then(|name| name.strip_prefix(function.as_bytes())).is_some_and(|rest| rest.first() == Some(&0))
    })?;
    word(functions + 4 * half(ordinals + 2 * index)?)
}
