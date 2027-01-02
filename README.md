# impulse-overlay

A Rust library for drawing an app's interface over a Windows game.
Draw inside the game's frames with a DLL, or in a separate window without loading anything into the game.
Your app supplies the interface, with or without a UI toolkit.
The library was made for [Impulse](https://github.com/tweak-for-me/impulse) but works without it.

## What it does

- Stack layers of premultiplied BGRA pixels or shared GPU textures.
- Route mouse and keyboard events to the open interface. The DLL can also keep controller input from reaching the game.
- Place marks and models at points in the game world. They stay in place as the camera moves.
- Use the game's depth buffer to fade marks behind walls or pick the world point under a pixel.

The app is 64-bit for both 64-bit and 32-bit games.

| Renderer | Overlay | Marks | Depth | Models |
| --- | --- | --- | --- | --- |
| Windows DLL, Direct3D 9 or 9Ex | Yes | Yes | No | No |
| Windows DLL, Direct3D 10 via 11 | Yes | Yes | No | Via 11 |
| Windows DLL, Direct3D 11 or 12 | Yes | Yes | Yes | Yes |
| Windows or Proton DLL, Vulkan | Yes | Yes | Yes | Yes |
| Windows or Proton DLL, OpenGL | Yes | Yes | No | No |
| Proton DLL, Direct3D via Vulkan | Yes | Yes | Direct3D 11 or 12 | Via Vulkan |
| Separate window on Windows | Yes | Yes | No | No |

World features need a camera the SDK can find. Models need a shader from your app.
The separate window uses DirectComposition and cannot appear over exclusive fullscreen games.

## Use it

```toml
[dependencies]
overlay-sdk = { git = "https://github.com/tweak-for-me/impulse-overlay", tag = "v0.2.0" }
```

Get `impulse_overlay.dll` (64-bit games) and `impulse_overlay32.dll` (32-bit games) from [Releases](https://github.com/tweak-for-me/impulse-overlay/releases).
The first two numbers of the DLL version must match `overlay_sdk::VERSION`.

```rust
use overlay_sdk::{Dll, Event, Layer, Overlay, Pixels};

fn show(pid: u32) -> std::io::Result<(Overlay, Layer)> {
    let dll = Dll::at("impulse_overlay.dll").or_x86("impulse_overlay32.dll");
    let on_event = |event| {
        if let Event::Closed(why) = event { println!("Overlay closed: {why:?}"); }
    };
    let overlay = Overlay::inside(pid, dll, on_event)?;
    let card = overlay.layer(0);
    card.show([24, 24], Pixels { size: (320, 100), bgra: vec![255; 320 * 100 * 4], damage: None });
    Ok((overlay, card))
}
```

Pass the game's process ID and keep both handles alive to show the white rectangle.
For a separate window, use `Overlay::over(pid, on_event)` with the same callback and no DLL.

## Crates

- `overlay-sdk` - layers, input, events and world marks in both modes.
- `overlay-host` - the app's connection to the DLL and its image uploads.
- `overlay-dll` - the renderer loaded into the game.
- `overlay-window` - the separate DirectComposition window.
- `overlay-inject` - finds a process and loads the DLL into it.
- `overlay-scan` - finds and tracks the camera in game memory.
- `overlay-camera` - converts between world and screen coordinates.
- `overlay-shader` - compiles WGSL shaders for Direct3D and Vulkan.
- `overlay-gpu` - shared Direct3D 11 devices, textures and fences.
- `overlay-types` - common image, input and model types.
- `overlay-protocol` - the shared memory layout for the app and DLL.
- `demo` - tests the overlay in windows that stand in for games.

## Custom marks

Use `overlay_shader::safe::marks(text, host)` in a time and memory limited worker. Only `text` comes from the package.
The app owns `host`: the vertex and pixel entries, `Numbers`, the box, step limit and lighting. Supply `ink() -> vec3f`
for the default tint. Optional helpers are `number`, `tracked` and `aimed`. Each author function has a 256-unit expanded
IR limit. All calls in a pixel share 32 loop credits, charged per eight units, rounded up. The same checked module
produces shader models 4 and 5 and SPIR-V. Pass its result to `Dll::shader` on entry. Changing numbers needs only
`World::stand`, not another entry. Do not accept shader bytes from a package.

## Build and check

Use 64-bit Rust, MSVC and the Windows SDK. These commands run without a desktop.
The full `cargo test --workspace` suite opens windows and needs a desktop and GPU.

```sh
cargo build --release --locked
rustup target add i686-pc-windows-msvc
cargo build --release --locked -p overlay-dll --target i686-pc-windows-msvc
cargo test --locked -p overlay-protocol -p overlay-camera -p overlay-types
```

## What the DLL does in the game

The SDK loads the DLL into the process your app selects. The DLL hooks frame presentation and, on request, input functions.
It routes mouse and keyboard events to the app while the interface is interactive. The app can also reserve a mouse button.
The app can ask to keep the overlay out of screenshots and recordings.
When the app disconnects, the DLL returns input to the game and stays loaded until the game exits.

For world marks, the SDK searches game memory for the camera in either mode. The DLL can also read positions at addresses the app supplies.
The DLL communicates through local shared memory. It writes no files, modifies no game files and makes no network connections.
The SDK loader can keep a copy of the DLL in an `injected` folder beside the original.

**Use only with offline, single-player games without anti-cheat.** The overlay does not hide from or bypass anti-cheat.
Antivirus software sometimes flags an unsigned DLL loaded into another process.
[GitHub Actions](.github/workflows/release.yml) builds both release DLLs from the Git tag.
To report a false alarm, [open an issue](https://github.com/tweak-for-me/impulse-overlay/issues/new) with the tag, DLL name and detection name.

License: [GPL-3.0-only](LICENSE)
