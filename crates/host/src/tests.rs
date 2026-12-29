use std::{
    sync::atomic::Ordering::{Relaxed, Release},
    time::Duration,
};

use protocol::Status;
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::{
            Direct3D11::*,
            Dxgi::{CreateDXGIFactory1, IDXGIFactory4},
        },
        System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent},
    },
    core::{HSTRING, Interface, Owned},
};

use super::*;

/// Up to 63: a process id is a multiple of 4.
pub(crate) fn target(test: u32) -> u32 {
    std::process::id() | (test << 28) | (test >> 4)
}

pub(crate) fn ready(host: &Host, api: Api, adapter: u64) {
    let block = host.session.block();
    block.width.store(640, Relaxed);
    block.height.store(480, Relaxed);
    block.adapter.store(adapter, Relaxed);
    block.generation.store(1, Relaxed);
    block.api.store(api as u32, Release);
    block.header.status.store(Status::Ready as u32, Release);
}

#[test]
fn session_is_exclusive_and_has_a_bounded_handshake() -> Result<()> {
    let pid = target(1);
    assert!(Host::connect(0).is_err());
    assert!(Host::with_options(pid, "bad/path", Options::default()).is_err());
    let host = Host::connect(pid)?;
    assert_eq!(Host::connect(pid).err().map(Error::from), Some(Error::Busy));
    let block = host.session.block();
    let session = block.session.load(Relaxed);
    assert_ne!(session, 0);
    assert_eq!(block.header.version.load(Relaxed), protocol::VERSION);
    assert!(host.game()?.is_none());
    assert!(host.wait_until_ready(Duration::ZERO).is_err());
    // SAFETY: the host owns the named event, this handle is a second reference.
    unsafe {
        let event = Owned::new(OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(protocol::input_name(pid)))?);
        SetEvent(*event)?;
    }
    host.wait_for_input(Duration::ZERO);
    ready(&host, Api::OpenGl, 0);
    let game = host.wait_until_ready(Duration::ZERO)?;
    assert_eq!((game.api, game.width, game.height), (Api::OpenGl, 640, 480));
    for (status, error) in [(Status::Failed, Error::Other("why".into())), (Status::Version, Error::Version("why".into()))] {
        block.header.end(status, "why");
        assert_eq!(host.game().err().map(Error::from), Some(error));
    }
    drop(host);
    let next = Host::connect(pid)?;
    assert_ne!(next.session.block().session.load(Relaxed), session);
    assert!(next.game()?.is_none());
    Ok(())
}

#[test]
fn marks_need_a_renderer_that_draws_them() -> Result<()> {
    let host = Host::connect(target(19))?;
    let world = WorldCopy { matrix: 1, ..WorldCopy::default() };
    assert!(host.show(&world).is_err());
    ready(&host, Api::D3D12, 0);
    assert!(host.show(&world).is_err());
    host.session.block().features.store(protocol::Block::WORLD, Relaxed);
    host.show(&world)
}

#[test]
fn a_pick_needs_a_dll_and_an_api_with_depth() -> Result<()> {
    let host = Host::connect(target(47))?;
    assert!(host.pick([0, 0]).is_err());
    let features = &host.session.block().features;
    assert_eq!(features.load(Relaxed), protocol::Block::OFFERS_PICKS);
    features.store(protocol::Block::WORLD, Relaxed);
    ready(&host, Api::D3D11, 0);
    assert!(host.pick([0, 0]).is_err());
    features.store(protocol::Block::WORLD | protocol::Block::DEPTH, Relaxed);
    assert!(host.pick([640, 0]).is_err());
    assert!(host.pick([0, 480]).is_err());
    host.pick([639, 479])?;
    host.aim(Some(crate::Aim::default()))?;
    assert!(host.picked().is_none());
    ready(&host, Api::Vulkan, 0);
    host.pick([0, 0])?;
    ready(&host, Api::OpenGl, 0);
    assert!(host.pick([0, 0]).is_err());
    assert!(host.aim(Some(crate::Aim::default())).is_err());
    host.aim(None)
}

#[test]
fn cpu_updates_preserve_the_last_picture_and_leave_the_atlas_alone() -> Result<()> {
    let mut host = Host::with_options(target(2), "test.dll", Options { force_pixels: true, ..Options::default() })?;
    let size = (2, 2);
    let mut pixels = [32; 16];
    assert!(host.update(size, None, &pixels).is_err());
    ready(&host, Api::OpenGl, 1);
    assert!(host.update(size, None, &pixels)?);
    assert_eq!(host.transport(), "pixels");
    assert!(!host.update(size, None, &pixels)?);
    pixels[0] = 17;
    assert!(host.update(size, Some(Rect(0, 0, 1, 1)), &pixels)?);
    let current = host.publication();
    assert_eq!(current.revision, 2);
    assert!(host.update_atlas(size, None, &pixels)?);
    let atlas = host.session.block().atlas.picture().ok_or("no atlas")?;
    assert_ne!(atlas.surface, current.surface);
    assert!(host.replace(size, &[]).is_err());
    assert!(host.update((4, 1), None, &[]).is_err());
    assert!(host.render(size, paint).is_err());
    assert_eq!(host.publication(), current);
    host.replace(size, &pixels)?;
    let next = host.publication();
    assert_ne!(current.surface, next.surface);
    assert_eq!(next.revision, 1);
    assert!(host.update((4, 1), None, &pixels)?);
    assert_ne!(host.publication().surface, next.surface);
    host.hide();
    assert_eq!(host.publication(), Publication::default());
    assert!(host.session.block().picture.picture().is_none());
    assert_eq!(host.session.block().atlas.picture(), Some(atlas));
    assert!(host.update(size, None, &pixels)?);
    Ok(())
}

fn paint(ctx: &ID3D11DeviceContext, image: &ID3D11Texture2D) -> Result<()> {
    let mut view = None;
    // SAFETY: the host reserved this target on the context's device.
    unsafe {
        ctx.GetDevice()?.CreateRenderTargetView(image, None, Some(&mut view))?;
        ctx.ClearRenderTargetView(&view.ok_or("no view")?, &[1., 0., 1., 1.]);
    }
    Ok(())
}

pub(crate) fn adapter() -> Result<u64> {
    // SAFETY: a plain query.
    gpu::id_of(&unsafe { CreateDXGIFactory1::<IDXGIFactory4>()?.EnumAdapters(0)? })
}

#[test]
fn gpu_replacements_keep_the_last_frame_until_commit() -> Result<()> {
    let adapter = adapter()?;
    let mut host = Host::connect(target(3))?;
    ready(&host, Api::D3D11, adapter);
    let size = (8, 8);
    assert!(host.update(size, None, &[32; 256])?);
    let cpu = host.publication();
    assert!(!host.copy_queue());
    assert!(host.render(size, paint)?);
    assert!(!host.update(size, None, &[32; 256])?);
    assert!(host.pending());
    assert!(host.render(size, paint)?);
    assert!(!host.render(size, |_, _| panic!("busy slot"))?);
    assert_eq!(host.publication(), cpu);
    let first = host.wait()?.ok_or("no first frame")?;
    assert!(host.pending());
    assert_ne!(first.surface, cpu.surface);
    let second = host.wait()?.ok_or("no second frame")?;
    assert_eq!(second, Publication { revision: 2, ..first });
    let block = host.session.block();
    let last = block.picture.picture().ok_or("no picture")?;
    let name = HSTRING::from(protocol::texture_name(block.session.load(Relaxed), last.surface, last.slot.into()));
    assert!(host.render((8, 9), paint)?);
    assert!(host.render((8, 10), paint)?);
    assert_eq!(host.publication(), second);
    assert_eq!(host.session.block().picture.picture(), Some(last));
    let device = gpu::d3d11(adapter)?;
    // SAFETY: open the last committed texture from a second device on the same adapter.
    let _reader: ID3D11Texture2D = unsafe { device.cast::<ID3D11Device1>()?.OpenSharedResourceByName(&name, GENERIC_READ.0)? };
    let resized = host.wait()?.ok_or("missing replacement")?;
    assert_eq!(host.session.block().picture.picture().map(|p| p.height), Some(10));
    assert!(host.render((8, 10), |_, _| Err("paint failed".into())).is_err());
    assert!(!host.pending());
    assert_eq!(host.publication(), resized);
    // SAFETY: the test serializes the external device and all polls on this thread.
    assert!(unsafe { host.render_on(&device, size, paint)? });
    assert!(host.wait()?.is_some());
    assert!(host.render(size, paint)?);
    assert!(host.update(size, None, &[64; 256])?);
    assert_eq!(host.wait()?, None);
    assert!(host.render(size, paint)?);
    host.hide();
    assert_eq!(host.poll()?, None);
    assert_eq!(host.publication(), Publication::default());
    assert!(host.render(size, paint)?);
    drop(host);
    Ok(())
}
