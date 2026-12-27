# Changelog

The release workflow publishes the section of the tag's version, which must match the one in `Cargo.toml`. What is not released yet waits in `Unreleased` on top.

## [Unreleased]

- The swap chain the DLL makes to look into Direct3D 11 and 12 is on Windows' software adapter now. On the game's GPU a fault there could take the device away from a Direct3D 12 game.
- Direct3D 11 games with the EA app's overlay no longer lose their device when the DLL comes, and show the picture.
- Direct3D 11 games that make their device for one thread, such as Mass Effect Legendary Edition, show the picture.

## [0.1.0] - 2026-12-26

The first release: a DLL that draws an app's interface inside a game's own picture.

- It draws in Direct3D 9, 11 and 12, Vulkan and OpenGL games.
- `impulse_overlay.dll` is for 64-bit games, `impulse_overlay32.dll` for 32-bit ones.
- It works in games under Proton too.
- An app can take the mouse, keyboard and controller while its interface is open. The game gets them back when it closes.
- Build your app with `overlay-sdk`. Any DLL with the same first two numbers as `overlay_sdk::VERSION` works with it, others refuse it.
