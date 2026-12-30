//! What the app wants. Its calls set the latest state from any thread and wake the overlay's own.

use std::{
    collections::BTreeMap,
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use overlay_scan::Memory;
use types::{Rect, Shape};

use crate::{Aim, Cursor, Event, Mark, Picture, Pixels, world::Lens};

/// Back to front: the app's order, then the older first.
pub type Key = (i32, u32);

#[derive(Default)]
pub struct Desk(Mutex<State>);

#[derive(Default)]
struct State {
    wishes: BTreeMap<Key, Wish>,
    made: u32,
    /// Counts the calls that ask for the input: each one asks anew.
    asked: u32,
    interactive: bool,
    hidden: bool,
    button: u8,
    changed: bool,
    fresh: bool,
    closed: bool,
    wake: Option<Box<dyn Fn() + Send>>,
    /// Counts the worlds, the last one is shown.
    world: u32,
    scene: Scene,
    picks: u32,
    /// Of the game.
    frame: Option<(u32, u32)>,
    bodies: bool,
    told: Vec<Event>,
}

/// What a world wants shown.
#[derive(Clone, Default)]
pub struct Scene {
    /// Of the game.
    pub memory: Option<Arc<Memory>>,
    pub lens: Option<Lens>,
    pub atlas: Option<Arc<Pixels>>,
    pub marks: Arc<[Mark]>,
    /// How much of one shows behind what stands before it.
    pub dim: f32,
    /// Of the marks with a body.
    pub shape: Shape,
    pub aim: Option<Aim>,
    /// With its number.
    pub pick: Option<(u32, [u32; 2])>,
}

pub struct Wish {
    pub at: [i32; 2],
    picture: Option<Picture>,
    /// Of its pixels, since the overlay's thread took them.
    damage: Option<Rect>,
    pub input: bool,
    pub cursor: Cursor,
}

/// A layer that shows.
pub struct Wanted {
    pub key: Key,
    pub at: [i32; 2],
    pub picture: Picture,
    pub damage: Option<Rect>,
    pub input: bool,
    pub cursor: Cursor,
}

#[derive(Default)]
pub struct Order {
    /// Back to front.
    pub layers: Vec<Wanted>,
    /// One has a new picture.
    pub fresh: bool,
    /// The call that asks for the input. `None`: the game keeps it, never lost to nothing shown.
    pub ask: Option<u32>,
    /// From captures of the screen.
    pub hidden: bool,
    /// Hidden from the game.
    pub button: u8,
    pub scene: Scene,
    /// By others than the overlay's thread, for the app.
    pub told: Vec<Event>,
}

impl Wish {
    pub fn show(&mut self, at: [i32; 2], picture: Option<Picture>) {
        self.damage = match (&self.picture, &picture) {
            (Some(Picture::Pixels(old)), Some(Picture::Pixels(new))) if old.size == new.size => {
                let new = new.damage.filter(|damage| damage.valid(old.size)).unwrap_or(Rect::full(old.size));
                Some(self.damage.map_or(new, |owed| owed.union(new)))
            }
            (_, Some(new)) => Some(Rect::full(new.size())),
            (_, None) => None,
        };
        (self.at, self.picture) = (at, picture);
    }
}

impl State {
    fn enter(&mut self) -> u32 {
        self.world += 1;
        self.scene = Scene::default();
        self.told.clear();
        self.world
    }
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.lock();
        let result = change(&mut state);
        state.changed = true;
        if let Some(wake) = &state.wake {
            wake();
        }
        result
    }

    pub fn add(&self, order: i32) -> Key {
        self.change(|state| {
            state.made += 1;
            let wish = Wish { at: [0; 2], picture: None, damage: None, input: true, cursor: Cursor::default() };
            state.wishes.insert((order, state.made), wish);
            (order, state.made)
        })
    }

    pub fn remove(&self, key: Key) {
        self.change(|state| state.wishes.remove(&key));
    }

    /// `fresh`: with a new picture.
    pub fn wish(&self, key: Key, fresh: bool, change: impl FnOnce(&mut Wish)) {
        self.change(|state| {
            state.fresh |= fresh;
            state.wishes.get_mut(&key).map(change)
        });
    }

    pub fn interact(&self, on: bool) {
        self.change(|state| {
            state.interactive = on;
            state.asked += u32::from(on);
        });
    }

    pub fn hide_from_capture(&self, on: bool) {
        self.change(|state| state.hidden = on);
    }

    pub fn hide_button(&self, button: u8) {
        self.change(|state| state.button = button);
    }

    pub fn close(&self) {
        self.change(|state| state.closed = true);
    }

    pub fn closed(&self) -> bool {
        self.lock().closed
    }

    /// The world's number: the one before has ended.
    pub fn enter(&self) -> u32 {
        self.change(State::enter)
    }

    pub fn leave(&self, world: u32) {
        self.change(|state| (state.world == world).then(|| state.enter()));
    }

    pub fn scene(&self, world: u32, change: impl FnOnce(&mut Scene)) {
        self.change(|state| {
            if state.world == world {
                change(&mut state.scene);
            }
        });
    }

    pub fn pick(&self, world: u32, at: [u32; 2]) {
        self.change(|state| {
            if state.world == world {
                state.picks += 1;
                state.scene.pick = Some((state.picks, at));
            }
        });
    }

    pub fn tell(&self, world: u32, event: Event) {
        self.change(|state| state.told.extend((state.world == world).then_some(event)));
    }

    pub fn framed(&self, size: (u32, u32), bodies: bool) {
        let mut state = self.lock();
        (state.frame, state.bodies) = (Some(size), bodies);
    }

    pub fn draws_bodies(&self) -> bool {
        self.lock().bodies
    }

    /// `None`: this world has ended. `Some(None)`: the game shows nothing yet.
    pub fn frame(&self, world: u32) -> Option<Option<(u32, u32)>> {
        let state = self.lock();
        (state.world == world && !state.closed).then_some(state.frame)
    }

    /// The camera chosen, and the frame it shows.
    pub fn lens(&self, world: u32) -> Option<(Lens, (u32, u32))> {
        let state = self.lock();
        (state.world == world && !state.closed).then_some(state.scene.lens.zip(state.frame)).flatten()
    }

    /// From now on. What was wanted before is found by the first look.
    pub fn wake_by(&self, wake: Box<dyn Fn() + Send>) {
        self.lock().wake = Some(wake);
    }

    /// The input went elsewhere, unless the app asked for it anew meanwhile.
    pub fn lose(&self, ask: u32) {
        self.change(|state| state.interactive &= state.asked != ask);
    }

    pub fn changed(&self) -> bool {
        self.lock().changed
    }

    pub fn order(&self) -> Order {
        let mut state = self.lock();
        state.changed = false;
        let (fresh, interactive, asked) = (mem::take(&mut state.fresh), state.interactive, state.asked);
        let layer = |(&key, wish): (&Key, &mut Wish)| {
            let picture = wish.picture.clone()?;
            Some(Wanted { key, at: wish.at, picture, damage: wish.damage.take(), input: wish.input, cursor: wish.cursor })
        };
        let layers: Vec<_> = state.wishes.iter_mut().filter_map(layer).collect();
        let ask = (interactive && layers.iter().any(|layer| layer.input)).then_some(asked);
        let (scene, told) = (state.scene.clone(), mem::take(&mut state.told));
        Order { layers, fresh, ask, hidden: state.hidden, button: state.button, scene, told }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pixels;

    fn pixels(damage: Option<Rect>) -> Option<Picture> {
        Some(Pixels { size: (8, 8), bgra: vec![0; 256], damage }.into())
    }

    #[test]
    fn a_picture_not_shown_yet_leaves_its_damage_to_the_next() {
        let desk = Desk::default();
        let card = desk.add(0);
        let damage = |desk: &Desk| desk.order().layers.first().and_then(|layer| layer.damage);
        desk.wish(card, true, |wish| wish.show([0, 0], pixels(Some(Rect(0, 0, 1, 1)))));
        assert_eq!(damage(&desk), Some(Rect::full((8, 8))), "the first one is new as a whole");
        desk.wish(card, true, |wish| wish.show([0, 0], pixels(Some(Rect(0, 0, 1, 1)))));
        desk.wish(card, true, |wish| wish.show([0, 0], pixels(Some(Rect(4, 4, 6, 6)))));
        assert_eq!(damage(&desk), Some(Rect(0, 0, 6, 6)));
        desk.wish(card, false, |wish| wish.at = [5, 5]);
        assert_eq!(damage(&desk), None, "a move changes no pixels");
        for unknown in [None, Some(Rect(4, 4, 9, 9))] {
            desk.wish(card, true, |wish| wish.show([0, 0], pixels(unknown)));
            assert_eq!(damage(&desk), Some(Rect::full((8, 8))));
        }
        desk.wish(card, false, |wish| wish.show([0, 0], None));
        assert!(desk.order().layers.is_empty());
        desk.wish(card, true, |wish| wish.show([0, 0], pixels(Some(Rect(0, 0, 1, 1)))));
        assert_eq!(damage(&desk), Some(Rect::full((8, 8))), "hidden, its pixels are let go of");
    }

    #[test]
    fn the_game_loses_its_input_only_to_a_layer_that_shows_and_wants_it() {
        let desk = Desk::default();
        let card = desk.add(0);
        desk.interact(true);
        assert_eq!(desk.order().ask, None);
        desk.wish(card, true, |wish| wish.show([0, 0], pixels(None)));
        assert_eq!(desk.order().ask, Some(1));
        desk.wish(card, false, |wish| wish.input = false);
        assert_eq!(desk.order().ask, None);
        desk.wish(card, false, |wish| wish.input = true);
        desk.interact(true);
        desk.lose(1);
        assert_eq!(desk.order().ask, Some(2), "asked anew before the loss was seen");
        desk.lose(2);
        assert_eq!(desk.order().ask, None);
    }

    #[test]
    fn layers_come_back_to_front() {
        let desk = Desk::default();
        let keys = [3, -1, 3, 0].map(|order| desk.add(order));
        for key in keys {
            desk.wish(key, true, |wish| wish.show([key.1 as i32, 0], pixels(None)));
        }
        desk.remove(keys[3]);
        assert_eq!(desk.order().layers.iter().map(|layer| layer.key).collect::<Vec<_>>(), [(-1, 2), (3, 1), (3, 3)]);
    }
}
