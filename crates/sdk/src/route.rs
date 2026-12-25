//! Which layer an event of the game's window is for.

use types::InputEvent;
use windows::Win32::UI::{
    Controls::WM_MOUSELEAVE,
    WindowsAndMessaging::{WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEFIRST, WM_MOUSELAST, WM_RBUTTONDOWN, WM_XBUTTONDOWN},
};

use crate::{
    Event,
    desk::{Key, Wanted},
};

#[derive(Default)]
pub struct Route {
    /// Under the mouse.
    pub over: Option<Key>,
    /// Pressed last: the keys are its.
    pressed: Option<Key>,
    /// A button is down since a press of ours.
    drag: bool,
}

impl Route {
    pub fn send(&mut self, event: InputEvent, layers: &[Wanted], tell: &mut impl FnMut(Event)) {
        let mut tell = |layer: &Wanted, event| tell(Event::Input { layer: layer.key.0, corner: layer.at, event });
        let mut front = layers.iter().rev().filter(|layer| layer.input);
        let known = |key| layers.iter().find(|layer| Some(layer.key) == key && layer.input);
        let last = known(self.over);
        let left = InputEvent { message: WM_MOUSELEAVE, wparam: 0, lparam: 0 };
        if event.message == WM_MOUSELEAVE {
            self.over = None;
            if let Some(last) = last {
                tell(last, left);
            }
            return;
        }
        if !(WM_MOUSEFIRST..=WM_MOUSELAST).contains(&event.message) {
            if let Some(layer) = known(self.pressed).or_else(|| front.next()) {
                tell(layer, event);
            }
            return;
        }
        let from = |layer: &Wanted| [0, 1].map(|side| event.point()[side].saturating_sub(layer.at[side]));
        let under = |layer: &&Wanted| {
            let ([x, y], (width, height)) = (from(layer), layer.picture.size());
            (0..width as i32).contains(&x) && (0..height as i32).contains(&y)
        };
        // Outside of all: the one it left.
        let next = last.filter(|_| self.drag).or_else(|| front.clone().find(under)).or(last).or_else(|| front.next());
        let Some(layer) = next else { return };
        if self.over != Some(layer.key) {
            if let Some(last) = last {
                tell(last, left);
            }
            self.over = Some(layer.key);
        }
        // One held since before the input was ours was pressed in the game.
        let press = matches!(event.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN);
        if press && !self.drag && under(&layer) {
            self.pressed = self.over;
        }
        self.drag = event.button_down() && (self.drag || press);
        tell(layer, event.at(from(layer)));
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};

    use super::*;
    use crate::{Cursor, Pixels};

    fn layer(order: i32, at: [i32; 2], size: (u32, u32), input: bool) -> Wanted {
        let bgra = Vec::new();
        Wanted { key: (order, 0), at, picture: Pixels { size, bgra, damage: None }.into(), damage: None, input, cursor: Cursor::Arrow }
    }

    /// The layer, the message and the place of each event told.
    fn sent(route: &mut Route, layers: &[Wanted], message: u32, buttons: u32, point: [i32; 2]) -> Vec<(i32, u32, [i32; 2])> {
        let mut seen = Vec::new();
        let event = InputEvent { message, wparam: buttons.into(), lparam: 0 }.at(point);
        route.send(event, layers, &mut |event| match event {
            Event::Input { layer, event, .. } => seen.push((layer, event.message, event.point())),
            other => panic!("{other:?}"),
        });
        seen
    }

    #[test]
    fn the_mouse_goes_to_the_layer_under_it_and_a_drag_stays_with_its_own() {
        let layers = [layer(0, [0, 0], (100, 100), true), layer(1, [10, 20], (30, 30), true), layer(2, [0, 0], (100, 100), false)];
        let mut route = Route::default();
        let mut at = |message, buttons, point| sent(&mut route, &layers, message, buttons, point);
        assert_eq!(at(WM_MOUSEMOVE, 0, [15, 25]), [(1, WM_MOUSEMOVE, [5, 5])]);
        assert_eq!(at(WM_MOUSEMOVE, 0, [5, 5]), [(1, WM_MOUSELEAVE, [0, 0]), (0, WM_MOUSEMOVE, [5, 5])]);
        assert_eq!(at(WM_MOUSEMOVE, 0, [-3, 5]), [(0, WM_MOUSEMOVE, [-3, 5])], "outside of all: the one it left");
        assert_eq!(at(WM_LBUTTONDOWN, 1, [5, 5]), [(0, WM_LBUTTONDOWN, [5, 5])]);
        assert_eq!(at(WM_MOUSEMOVE, 1, [15, 25]), [(0, WM_MOUSEMOVE, [15, 25])]);
        assert_eq!(at(WM_LBUTTONUP, 0, [15, 25]), [(0, WM_LBUTTONUP, [15, 25])]);
        assert_eq!(at(WM_MOUSEMOVE, 0, [15, 25]).last(), Some(&(1, WM_MOUSEMOVE, [5, 5])));
        assert_eq!(at(WM_MOUSELEAVE, 0, [0, 0]), [(1, WM_MOUSELEAVE, [0, 0])], "out of the window");
        assert!(at(WM_MOUSELEAVE, 0, [0, 0]).is_empty());
    }

    #[test]
    fn a_button_the_game_was_pressed_with_presses_nothing_of_ours() {
        let layers = [layer(0, [0, 0], (10, 10), true), layer(1, [20, 0], (10, 10), true)];
        let mut route = Route::default();
        let mut at = |message, buttons, point| sent(&mut route, &layers, message, buttons, point);
        assert_eq!(at(WM_MOUSEMOVE, 1, [5, 5]), [(0, WM_MOUSEMOVE, [5, 5])]);
        assert_eq!(at(WM_MOUSEMOVE, 1, [25, 5]).last(), Some(&(1, WM_MOUSEMOVE, [5, 5])), "no drag of the first");
        assert_eq!(at(WM_MOUSEMOVE, 1, [5, 5]).last(), Some(&(0, WM_MOUSEMOVE, [5, 5])));
        assert_eq!(at(WM_KEYDOWN, 65, [1, 30]), [(1, WM_KEYDOWN, [1, 30])], "the front one still");
    }

    #[test]
    fn no_click_lands_in_a_layer_far_out_of_the_frame() {
        for far in [65536, i32::MAX, i32::MIN] {
            let layers = [layer(0, [far, 0], (100, 100), true)];
            let [(_, _, [x, _])] = sent(&mut Route::default(), &layers, WM_LBUTTONDOWN, 1, [5, 5])[..] else { panic!("one event") };
            assert!(!(0..100).contains(&x), "{far}: {x}");
        }
    }

    #[test]
    fn keys_go_as_they_are_to_the_layer_pressed_last() {
        let layers = [layer(0, [50, 50], (10, 10), true), layer(1, [10, 20], (10, 10), true)];
        let mut route = Route::default();
        assert_eq!(sent(&mut route, &layers, WM_KEYDOWN, 65, [1, 30]), [(1, WM_KEYDOWN, [1, 30])], "the front one before a press");
        sent(&mut route, &layers, WM_LBUTTONDOWN, 1, [55, 55]);
        sent(&mut route, &layers, WM_LBUTTONUP, 0, [55, 55]);
        sent(&mut route, &layers, WM_MOUSEMOVE, 0, [15, 25]);
        assert_eq!(sent(&mut route, &layers, WM_KEYDOWN, 65, [1, 30]), [(0, WM_KEYDOWN, [1, 30])]);
        sent(&mut route, &layers, WM_LBUTTONDOWN, 1, [90, 90]);
        sent(&mut route, &layers, WM_LBUTTONUP, 0, [90, 90]);
        assert_eq!(sent(&mut route, &layers, WM_KEYDOWN, 65, [1, 30]), [(0, WM_KEYDOWN, [1, 30])], "a click past all of them");
        assert_eq!(sent(&mut route, &layers[1..], WM_KEYDOWN, 65, [1, 30]), [(1, WM_KEYDOWN, [1, 30])], "it went");
        assert!(sent(&mut route, &[], WM_KEYDOWN, 65, [1, 30]).is_empty());
    }
}
