use windows::Win32::{
    Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
    UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE},
};

use super::*;
use crate::tests::{FAR, Stand, alone};

#[test]
fn a_game_is_where_its_frame_is() -> Result<()> {
    let _alone = alone();
    let stand = Stand::new((300, 200));
    let game = Game::at(stand.window)?;
    let area = game.area().ok_or("no area")?;
    // Inside its border and under its title.
    assert!(area.left > FAR && area.top > FAR && (1..300).contains(&area.width) && (1..200).contains(&area.height), "{area:?}");
    stand.show(SW_SHOWMINNOACTIVE);
    assert_eq!((game.area(), game.window()), (None, Some(stand.window)));
    stand.show(SW_SHOWNOACTIVATE);
    assert_eq!(game.area(), Some(area));
    // As on another virtual desktop.
    for cloaked in [true, false] {
        let value = BOOL::from(cloaked);
        // SAFETY: a window of this process and a value of the told size.
        unsafe { DwmSetWindowAttribute(stand.window, DWMWA_CLOAK, (&raw const value).cast(), size_of::<BOOL>() as u32)? };
        assert_eq!(game.window().is_none(), cloaked);
    }
    stand.show(SW_HIDE);
    assert_eq!(game.window(), None);
    assert!(!game.in_front());
    assert!(Game::at(HWND::default()).is_err());
    Ok(())
}

#[test]
fn the_largest_window_of_a_process_is_the_game() -> Result<()> {
    let _alone = alone();
    let game = Game::of(std::process::id())?;
    assert_eq!(game.window(), None);
    let splash = Stand::new((200, 100));
    assert_eq!(game.window(), Some(splash.window));
    let main = Stand::new((400, 300));
    main.show(SW_SHOWMINNOACTIVE);
    let small = Stand::new((150, 100));
    assert_eq!(game.window(), Some(splash.window));
    std::thread::sleep(PICK);
    assert_eq!(game.window(), Some(main.window), "a minimized one is as large as it will be");
    let larger = Stand::new((500, 400));
    std::thread::sleep(PICK);
    assert_eq!(game.window(), Some(main.window), "and stays the game meanwhile");
    drop((splash, larger));
    assert_eq!(game.window(), Some(main.window));
    drop(main);
    assert_eq!(game.window(), Some(small.window));
    drop(small);
    assert_eq!(game.window(), None);
    Ok(())
}
