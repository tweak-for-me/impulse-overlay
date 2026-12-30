//! The depth textures of a frame, for an API whose game says when it is done writing one.

use std::cmp::Reverse;

use super::{
    Click, Net, POINTS, SIDE, Sample, Spot,
    patch::{WIDEST, shows},
};

/// How a depth texel lies in a buffer.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Texel {
    Unorm16,
    Unorm24,
    Float,
}

impl Texel {
    pub fn bytes(self) -> u64 {
        if self == Self::Unorm16 { 2 } else { 4 }
    }

    pub fn value(self, bits: u32) -> f32 {
        match self {
            Self::Unorm16 => (bits & 0xffff) as f32 / 65535.,
            Self::Unorm24 => (f64::from(bits & 0xff_ffff) / 16_777_215.) as f32,
            Self::Float => f32::from_bits(bits),
        }
    }
}

/// The textures of the frame, for an API whose game says when it is done writing one. Each writing has its room in a buffer of `PLACES`
/// words that the CPU reads: a word for the click's texel and for each of its points, then the rows of the net with the texels between its
/// own. Lists recorded side by side run in an order of their own: a word for each texture, before the rooms, says which of its writings
/// ran last.
#[derive(Default)]
pub struct Written {
    /// Where the frame's part of the buffer begins.
    first: usize,
    all: Vec<One>,
    rooms: Vec<Room>,
    /// The likeliest of all, and those as likely.
    scenes: Vec<usize>,
    /// Its frame is the one under way: the game's next ones would write over it, and for nobody.
    open: bool,
}

struct One {
    texture: u64,
    size: [u32; 2],
    spot: Spot,
    texel: Texel,
    times: u32,
}

struct Room {
    /// Of all.
    one: usize,
    spot: Spot,
    /// How many were written before it.
    after: usize,
}

/// Of one writing, in words.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub room: usize,
    /// Takes the number behind the copy.
    pub last: usize,
    pub number: u32,
}

/// What a room and the word of a texture begin with until the GPU has written them: nothing drawn, in every format.
const NOTHING: u32 = u32::MAX;

impl Written {
    pub const MOST: usize = 16;
    const ROW: usize = SIDE * WIDEST;
    const WORDS: usize = 1 + POINTS;
    pub(super) const ROOM: usize = Self::WORDS + SIDE * Self::ROW;
    pub(super) const TURN: usize = Self::MOST * (1 + Self::ROOM);
    pub const PLACES: usize = 4 * Self::TURN;

    /// Another part for every click: the game may run a list again, or have one on its way, that writes to those before.
    ///
    /// # Safety
    /// `at` has `PLACES`.
    pub unsafe fn next(&mut self, at: *mut u32) {
        *self = Self { first: (self.first + Self::TURN) % Self::PLACES, open: true, ..Self::default() };
        let words = (0..Self::MOST).flat_map(|at| (0..Self::WORDS).map(move |word| (at, word)));
        for place in (0..Self::MOST).map(|at| self.first + at).chain(words.map(|(at, word)| self.room(at) + word)) {
            // SAFETY: as the caller says.
            unsafe { at.add(place).write_volatile(NOTHING) };
        }
    }

    pub fn place(&mut self, texture: u64, size: [u32; 2], spot: Spot, texel: Texel) -> Option<Place> {
        if !self.open {
            return None;
        }
        let known = self.all.iter().position(|one| one.texture == texture);
        let one = known.unwrap_or(self.all.len());
        let new = Room { one, spot, after: self.all.iter().map(|one| one.times as usize).sum() };
        let number = if self.rooms.len() < Self::MOST {
            self.rooms.push(new);
            self.rooms.len() - 1
        } else {
            // Its own oldest gives way.
            let (oldest, room) =
                self.rooms.iter_mut().enumerate().filter(|(_, room)| room.one == one).min_by_key(|(_, room)| room.after)?;
            *room = new;
            oldest
        };
        match self.all.get_mut(one) {
            Some(one) => (one.times, one.spot) = (one.times + 1, spot),
            None => self.all.push(One { texture, size, spot, texel, times: 1 }),
        }
        Some(Place { room: self.room(number), last: self.first + one, number: number as u32 })
    }

    fn room(&self, number: usize) -> usize {
        self.first + Self::MOST + number * Self::ROOM
    }

    /// What to copy into a room: to which of its words, from which texel on and how many. The click's own comes last: it tells that all
    /// are there.
    pub fn copies(click: &Click, spot: Spot) -> impl Iterator<Item = (usize, [u32; 2], u32)> {
        let Net { corner: [left, top], sides: [columns, rows], step } = spot.net();
        let row = move |row: u32| (Self::row(row as usize), [left, top + row * step], columns * step);
        let points = click.texels(spot).enumerate().map(|(at, texel)| (1 + at, texel, 1));
        (0..rows).map(row).chain(points).chain([(0, spot.texel, 1)])
    }

    fn row(row: usize) -> usize {
        Self::WORDS + row * Self::ROW
    }

    /// The largest, written the most: a copy in half the size is the interface's or an effect's. When the frame has ended. Why there is
    /// none, if so.
    pub fn choose(&mut self, click: &Click) -> Option<String> {
        self.open = false;
        let rank = |(index, one): (usize, &One)| {
            let spot = click.settled(one.size)?;
            Some(((spot.size[0] * spot.size[1], one.times), index, spot))
        };
        let ranked: Vec<_> = self.all.iter().enumerate().filter_map(rank).collect();
        let Some(best) = ranked.iter().map(|&(rank, ..)| rank).max() else { return Some(click.why()) };
        let scenes = ranked.into_iter().filter(|&(rank, ..)| rank == best);
        self.scenes = scenes.clone().map(|(_, index, _)| index).collect();
        scenes.filter(|&(_, index, spot)| self.all[index].spot != spot).map(|(.., spot)| click.changed(spot)).next()
    }

    /// Of the chosen one, as its last writing left it. If nothing is under the click then, as one before that did: a game may clear it for
    /// its interface. None while the GPU has not written it, as when another queue than the one that presents still draws.
    ///
    /// # Safety
    /// `at` has `PLACES`.
    pub unsafe fn scene(&self, click: &Click, at: *const u32) -> Option<Sample> {
        // SAFETY: as the caller says.
        let word = |place: usize| unsafe { at.add(place) };
        let mut rooms = Vec::new();
        for &one in &self.scenes {
            // SAFETY: as the caller says.
            let last = unsafe { word(self.first + one).read_volatile() };
            if last == NOTHING {
                return None;
            }
            let own = |(_, room): &(usize, &Room)| room.one == one && room.spot == self.all[one].spot;
            let mut own: Vec<_> = self.rooms.iter().enumerate().filter(own).collect();
            own.sort_by_key(|&(number, room)| Reverse((number == last as usize, room.after)));
            rooms.extend(own);
        }
        let value = |number: usize, texel: Texel, place: usize, at: usize| {
            let bytes = texel.bytes() as usize;
            // SAFETY: as the caller says; a texel lies on a multiple of its size.
            let bits = unsafe {
                let place = word(self.room(number) + place).byte_add(at * bytes);
                if bytes == 2 { place.cast::<u16>().read_volatile().into() } else { place.read_volatile() }
            };
            texel.value(bits)
        };
        // One that was not written yet has nothing there either.
        let alone = |&(number, room): &(usize, &Room), word| value(number, self.all[room.one].texel, word, 0);
        let found = rooms.iter().find(|room| shows(alone(room, 0))).or(rooms.first())?;
        let (depth, (number, Room { one, spot, .. })) = (alone(found, 0), found);
        let (texel, step) = (self.all[*one].texel, spot.net().step as usize);
        let same = || rooms.iter().filter(|(_, room)| room.one == *one);
        let point = |at| same().map(|room| alone(room, 1 + at)).find(|&depth| shows(depth)).unwrap_or_default();
        Some(click.sample(*spot, depth, |column, row| value(*number, texel, Self::row(row), column * step), point))
    }
}
