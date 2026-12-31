# Changelog

The release workflow publishes the section of the tag's version, which must match the one in `Cargo.toml`. What is not released yet waits in `Unreleased` on top.

## [0.2.0] - 2026-12-31

- A new wire: this DLL goes with `overlay-sdk` 0.2, and refuses an app built with 0.1.
- `Host::pick` and `Host::picked` give the point of the world under a pixel, out of the game's own depth: Direct3D 11 with MSAA too, Direct3D 12 with either kind of barriers, and Vulkan. Dynamic resolution, generated frames and Unity's upside-down picture are no obstacle, nor is a game that draws with reversed depth but keeps the usual matrix. Needs the game's camera. Nothing waits for the GPU, and nothing of the game's drawing is looked at before the first request.
- `World::aim` shows where a mark would go: a ring that wraps the relief under a pixel and stays under it whatever the camera does, with the distance beside it. Past `Aim::reach` it shows nothing: scenery has a depth too. `Host::aim` does the same. `Overlay::hide_button` and `Host::hide_button` keep one mouse button out of the game's raw input.
- Marks behind a wall fade: `Mark::slack` says how much nearer than a mark something may be before that, `World::dim` how much of it still shows. The DLL looks at the game's depth for it about ten times a second, where `Host::pick` works. A mark with none never fades.
- Models can stand in the game's world, in Direct3D 11, 12 and Vulkan, drawn by a shader of the app's: `Dll::shader` takes it. The new crate `overlay-shader` makes one out of WGSL, in the app's build or as it runs, for all three at once. `World::stand` gives the marks and one `Shape` for all of them: how large it is, and 128 numbers for the shader. `Stand::Body` puts it at a mark, with the mark's sprite and four bytes for the shader, `Stand::Over` puts a sprite over its head. They lie below all the sprites. `World::draws_bodies` tells whether the game shows them, `View::body` where to aim at one. A shader the driver refuses costs only the models, and `Host::note` says why.
- A point can be picked while another window covers the game.
- `overlay-camera` can place a world mark from a screen position and a matching depth sample, including reversed Z.
- `overlay-scan` prefers the orientation of most live views over a reflection in water, and a matrix with reversed depth over its copy with the usual one.
- Marks and picks work in Unreal 5 games: `overlay-scan` finds a matrix of doubles too, and the DLL reads it. The lowest bit of `WorldCopy::matrix` says it is one.
- `overlay-scan` leaves out a matrix relative to the metre the camera is in: marks went along with the player.
- `overlay-scan` takes a third of the processor time, on one core and behind the game's own threads, and no longer makes the game's unused memory resident.
- `Memory::paths_to` gives the ways to a camera that was found, as text to keep. With them `Memory::find_camera` finds it at once, without a turn, after a restart of the game or when the game moved it. It has a new first argument, `&[]` for none, `shape` ends the search with `None`, `ready` in place of `scanned` holds the scans, and after the camera it gives the other places the game has it in, for `paths_to`.
- `Overlay::world` of `overlay-sdk` puts marks on points of the game's world: it finds the camera, follows it, and finds it again when it is lost. `World::view` tells where the camera is and looks, `World::pick` the point under a pixel. It searches the game's memory while someone plays, `Start::InPlay`, or at once, `Start::Now`, and gives up after a minute. `Event::Sight` says how the search goes, and gives the ways to the camera to keep.
- `Overlay::over` shows a world's marks too, in its window over the game with nothing in it. `Window::show_marks` of `overlay-window` moves parts of one atlas without a repaint. `Overlay::hide_from_capture` keeps that window out of recordings, `World::frame` tells the size of the game's frame.
- `Sprite::anchor` may lie outside its sprite: a label goes beside its mark.
- A small second window of a Vulkan game no longer takes the overlay when the main one changes its size.
- Under Proton, a second window of the game no longer keeps the mouse and the keyboard from the overlay for up to a second.

## [0.1.1] - 2026-12-27

- Direct3D 12 games such as Ravenswatch no longer crash when the DLL comes. It looks into Direct3D on Windows' software adapter now, away from the game's GPU.
- Direct3D 11 games with the EA app's overlay no longer lose their device when the DLL comes, and show the picture.
- Direct3D 11 games that make their device for one thread, such as Mass Effect Legendary Edition, show the picture.
- The game no longer freezes when the EA app's overlay opens over ours.
- Direct3D 10 games and Direct3D 11 games of feature level 10 show the picture.
- Direct3D 12 games with a runtime of their own, such as Godot's, show the picture. The same change should help beside ReShade, which was not tried in a game yet.
- A Direct3D 12 game can recover after its GPU was reset.
- Games that show frames without a window of their own (DirectComposition) give the overlay the mouse and the keyboard.
- A game that shows no frames for three seconds gets its mouse and keyboard back until it does.

## [0.1.0] - 2026-12-26

The first release: a DLL that draws an app's interface inside a game's own picture.

- It draws in Direct3D 9, 11 and 12, Vulkan and OpenGL games.
- `impulse_overlay.dll` is for 64-bit games, `impulse_overlay32.dll` for 32-bit ones.
- It works in games under Proton too.
- An app can take the mouse, keyboard and controller while its interface is open. The game gets them back when it closes.
- Build your app with `overlay-sdk`. Any DLL with the same first two numbers as `overlay_sdk::VERSION` works with it, others refuse it.
