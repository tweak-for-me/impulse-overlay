//! Needs a desktop and a GPU.

use std::{env::var_os, process::Command, sync::Once};

/// `cargo test` makes no DLL: the one beside the demo may be older than the code. With `IMPULSE_X86` the game is a 32-bit one.
fn build() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        cargo(&["--package", "overlay-dll"]);
        if var_os("IMPULSE_X86").is_some() {
            cargo(&["--package", "overlay-dll", "--package", "demo", "--target", "i686-pc-windows-msvc"]);
        }
    });
}

fn cargo(what: &[&str]) {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "--quiet", "--features", "overlay-dll/depth"]).args(what);
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(cargo.status().is_ok_and(|status| status.success()));
}

fn demo(args: &[&str]) {
    assert!(Command::new(env!("CARGO_BIN_EXE_demo")).args(args).status().is_ok_and(|status| status.success()));
}

fn draws(api: &str) {
    build();
    demo(&["check", api]);
    demo(&["regions", api, "check"]);
}

#[test]
fn draws_in_opengl() {
    draws("opengl");
}

#[test]
fn draws_in_opengl_core() {
    draws("opengl-core");
}

#[test]
fn draws_in_d3d9() {
    draws("d3d9");
}

#[test]
fn draws_in_d3d9ex() {
    draws("d3d9ex");
}

#[test]
fn picks_a_point_of_every_scene_before_any_marks_are_visible() {
    build();
    demo(&["check", "pick"]);
}

#[test]
fn a_mark_from_analytic_depth_stays_put_as_the_camera_moves() {
    build();
    demo(&["check", "depth", "d3d11"]);
}

#[test]
fn an_app_of_the_sdk_marks_the_world_of_every_game() {
    build();
    std::thread::scope(|scope| {
        for api in ["d3d9", "d3d11", "d3d12", "opengl", "vulkan"] {
            scope.spawn(move || demo(&["check", "world", api]));
        }
        for scene in ["d3d11", "d3d12", "vulkan"] {
            scope.spawn(move || demo(&["check", "world", "pick", scene]));
        }
        scope.spawn(|| demo(&["check", "world", "over"]));
    });
}

#[test]
fn draws_in_d3d11() {
    draws("d3d11");
}

#[test]
fn draws_in_old_d3d11() {
    draws("d3d11-old");
}

#[test]
fn draws_in_d3d12() {
    draws("d3d12");
}

#[test]
fn draws_in_vulkan() {
    draws("vulkan");
}

#[test]
fn takes_the_input_and_gives_it_back() {
    build();
    demo(&["check", "input"]);
}

#[test]
fn lies_over_a_game_without_a_dll() {
    build();
    demo(&["check", "over"]);
}

#[test]
fn an_app_of_the_sdk_shows_the_same_in_every_game_and_over_it() {
    build();
    std::thread::scope(|scope| {
        for way in ["over", "d3d9", "d3d9ex", "d3d11", "d3d11-old", "d3d12", "opengl", "opengl-core", "vulkan"] {
            scope.spawn(move || demo(&["check", "sdk", way]));
        }
    });
}
