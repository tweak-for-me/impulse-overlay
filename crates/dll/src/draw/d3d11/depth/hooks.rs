//! Depth binds and clears of the game's own contexts, the immediate and the deferred ones.

use std::{ffi::c_void, sync::OnceLock};

use windows::{Win32::Graphics::Direct3D11::*, core::Interface};

use super::{PICKER, Picker};
use crate::{
    draw::depth::Hooks,
    error::Result,
    process::{
        detour::{enable, put_before},
        library::lies_in,
    },
};

type Set = unsafe extern "system" fn(*mut c_void, u32, *const c_void, *mut c_void);
type SetBoth = unsafe extern "system" fn(*mut c_void, u32, *const c_void, *mut c_void, u32, u32, *const c_void, *const u32);
type Views = unsafe extern "system" fn(*mut c_void, u32, *const D3D11_VIEWPORT);
type Clear = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, f32, u8);

static HOOKS: Hooks = Hooks::new();
const IMMEDIATE: usize = 0;
const DEFERRED: usize = 1;
static SET: [OnceLock<Set>; 2] = [const { OnceLock::new() }; 2];
static SET_BOTH: [OnceLock<SetBoth>; 2] = [const { OnceLock::new() }; 2];
static VIEWS: [OnceLock<Views>; 2] = [const { OnceLock::new() }; 2];
/// Of the immediate context alone: what a deferred one clears is not cleared yet.
static CLEAR: OnceLock<Clear> = OnceLock::new();

pub(super) type Methods = [usize; 4];

/// On the thread that presents.
pub fn ready(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<bool> {
    HOOKS.ready(|| {
        settle(context);
        let mut deferred = None;
        // SAFETY: the game's live device. A single-threaded one has none.
        let _ = unsafe { device.CreateDeferredContext(0, Some(&mut deferred)) };
        let (own, deferred) = (methods(context), deferred.as_ref().map(methods));
        Ok(move || {
            hook::<IMMEDIATE>(own)?;
            // One code for both would count each call twice.
            if let Some(deferred) = deferred.filter(|deferred| deferred.iter().zip(own).all(|(other, own)| *other != own)) {
                hook::<DEFERRED>(deferred)?;
            }
            enable()
        })
    })
}

/// After `SwapDeviceContextState`, ours or another overlay's, the context has other methods for its next call only: make that call. It
/// takes 4 us, so only for a click.
pub(super) fn settle(context: &ID3D11DeviceContext) {
    // SAFETY: asks for no viewport, on the thread that draws.
    unsafe { context.RSGetViewports(&mut 0, None) };
}

pub(super) fn methods(context: &ID3D11DeviceContext) -> Methods {
    let table = context.vtable();
    [
        table.OMSetRenderTargets as usize,
        table.OMSetRenderTargetsAndUnorderedAccessViews as usize,
        table.RSSetViewports as usize,
        table.ClearDepthStencilView as usize,
    ]
}

fn hook<const KIND: usize>(methods: Methods) -> Result<()> {
    methods.into_iter().try_for_each(|address| lies_in("d3d11.dll", address))?;
    let [bind, both, view, erase] = methods.map(|address| address as *mut c_void);
    // SAFETY: each has the signature of the method at its address.
    unsafe {
        put_before(bind, set::<KIND> as Set, &SET[KIND])?;
        put_before(both, set_both::<KIND> as SetBoth, &SET_BOTH[KIND])?;
        put_before(view, set_views::<KIND> as Views, &VIEWS[KIND])?;
        if KIND == IMMEDIATE { put_before(erase, clear as Clear, &CLEAR) } else { Ok(()) }
    }
}

unsafe extern "system" fn set<const KIND: usize>(context: *mut c_void, count: u32, views: *const c_void, depth: *mut c_void) {
    bound(depth);
    if let Some(original) = SET[KIND].get() {
        // SAFETY: the game's own arguments.
        unsafe { original(context, count, views, depth) };
    }
}

unsafe extern "system" fn set_both<const KIND: usize>(
    context: *mut c_void,
    count: u32,
    views: *const c_void,
    depth: *mut c_void,
    start: u32,
    others: u32,
    unordered: *const c_void,
    counts: *const u32,
) {
    // D3D11_KEEP_RENDER_TARGETS_AND_DEPTH_STENCIL ignores the depth given.
    if count != u32::MAX {
        bound(depth);
    }
    if let Some(original) = SET_BOTH[KIND].get() {
        // SAFETY: the game's own arguments.
        unsafe { original(context, count, views, depth, start, others, unordered, counts) };
    }
}

unsafe extern "system" fn set_views<const KIND: usize>(context: *mut c_void, count: u32, views: *const D3D11_VIEWPORT) {
    PICKER.try_with(|picker| {
        // SAFETY: the game's own array, alive for its call.
        if let Some(view) = unsafe { views.as_ref() }.filter(|_| count > 0) {
            picker.click.view([view.TopLeftX, view.TopLeftY], [view.Width, view.Height]);
        }
    });
    if let Some(original) = VIEWS[KIND].get() {
        // SAFETY: the game's own arguments.
        unsafe { original(context, count, views) };
    }
}

unsafe extern "system" fn clear(context: *mut c_void, view: *mut c_void, flags: u32, depth: f32, stencil: u8) {
    if flags & D3D11_CLEAR_DEPTH.0 != 0 {
        PICKER.try_with(|picker| note(picker, view, true));
    }
    if let Some(original) = CLEAR.get() {
        // SAFETY: the game's own arguments.
        unsafe { original(context, view, flags, depth, stencil) };
    }
}

// The game may hold its device's lock in these, and the renderer needs that one with the slot in hand: they never wait for it.
fn bound(view: *mut c_void) {
    PICKER.try_with(|picker| {
        picker.click.pass(!view.is_null());
        note(picker, view, false);
    });
}

fn note(picker: &mut Picker, view: *mut c_void, clearing: bool) {
    // SAFETY: the game keeps the view alive for its own call. Null borrows nothing.
    if let Some(view) = unsafe { ID3D11DepthStencilView::from_raw_borrowed(&view) }.filter(|_| picker.open) {
        picker.see(view, clearing);
    }
}
