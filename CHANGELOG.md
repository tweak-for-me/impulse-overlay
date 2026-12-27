# Changelog

The release workflow publishes the section of the tag's version, which must match the one in `Cargo.toml`. What is not released yet waits in `Unreleased` on top.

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
