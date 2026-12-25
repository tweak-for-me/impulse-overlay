//! Only unacquired devices of already loaded Windows runtimes.

use std::{ffi::c_void, mem::transmute, ptr::null_mut, sync::OnceLock};

use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::*,
        Foundation::HINSTANCE,
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    },
    core::{GUID, HRESULT, Interface, s},
};

use super::{Data, Kind, State, data, state};
use crate::{
    error::{Error, Result},
    process::{
        detour,
        library::{loaded, module_at},
        memory,
    },
};

type Create = unsafe extern "system" fn(HINSTANCE, u32, *const GUID, *mut *mut c_void, *mut c_void) -> HRESULT;

struct Methods {
    table: usize,
    state: State,
    data: Data,
    info: unsafe fn(*mut c_void, u32) -> Option<(GUID, u32)>,
}

pub(super) unsafe fn accepts(this: *mut c_void, kind: Kind, offset: u32) -> bool {
    let Some(table) = memory::read(this as usize) else { return false };
    let Some(api) = SLOTS.iter().filter_map(|slot| slot.methods.get()).find(|m| m.table == table) else { return false };
    let (guid, instance) = match kind {
        Kind::Keyboard => (GUID_Key, offset),
        Kind::Mouse => (GUID_Button, offset - 12),
    };
    // SAFETY: same A/W device interface as the probe. Custom formats can omit or remap buttons.
    unsafe { (api.info)(this, offset) == Some((guid, instance)) }
}

pub(super) struct Slot {
    methods: OnceLock<Methods>,
    pub state: OnceLock<State>,
    pub data: OnceLock<Data>,
}

pub(super) static SLOTS: [Slot; 8] = [const { Slot { methods: OnceLock::new(), state: OnceLock::new(), data: OnceLock::new() } }; 8];

pub fn install() -> Result<()> {
    static EIGHT: OnceLock<()> = OnceLock::new();
    static OLDER: OnceLock<()> = OnceLock::new();
    for (done, name, version) in [(&EIGHT, "dinput8.dll", 0x800), (&OLDER, "dinput.dll", 0x700)] {
        if done.get().is_some() {
            continue;
        }
        let Some(module) = loaded(name) else { continue };
        let export = if version == 0x800 { s!("DirectInput8Create") } else { s!("DirectInputCreateEx") };
        // SAFETY: these factories have the same signature. The module stays pinned.
        let create: Create = unsafe { transmute(GetProcAddress(module, export).ok_or_else(Error::from_thread)?) };
        // SAFETY: the current executable's instance.
        let instance = unsafe { GetModuleHandleW(None)? }.into();
        macro_rules! probe {
            ($interface:ty, $device:ty, $object:ty, $keyboard:literal, $mouse:literal) => {{
                unsafe fn info(this: *mut c_void, offset: u32) -> Option<(GUID, u32)> {
                    let mut object = <$object>::default();
                    object.dwSize = size_of::<$object>() as u32;
                    // SAFETY: a live device with the probed vtable, including its character width.
                    unsafe { <$device>::from_raw_borrowed(&this)?.GetObjectInfo(&mut object, offset, DIPH_BYOFFSET).ok()? };
                    Some((object.guidType, (object.dwType & DIDFT_INSTANCEMASK) >> 8))
                }
                let mut api: Option<$interface> = None;
                // SAFETY: the output matches the requested IID. No acquisition or cooperative level changes.
                unsafe { create(instance, version, &<$interface>::IID, (&raw mut api).cast(), null_mut()).ok()? };
                let api = api.ok_or_else(Error::empty)?;
                for guid in [GUID_SysKeyboard, GUID_SysMouse] {
                    let mut device = None;
                    // SAFETY: our own DirectInput instance and device.
                    if unsafe { api.CreateDevice(&guid, &mut device, None) }.is_err() {
                        continue;
                    }
                    let Some(device) = device else { continue };
                    let v = device.vtable();
                    let methods = Methods { table: std::ptr::from_ref(v) as usize, state: v.GetDeviceState, data: v.GetDeviceData, info };
                    if guid == GUID_SysKeyboard {
                        bind::<$keyboard>(methods, name)?;
                    } else {
                        bind::<$mouse>(methods, name)?;
                    }
                }
            }};
        }
        if version == 0x800 {
            probe!(IDirectInput8W, IDirectInputDevice8W, DIDEVICEOBJECTINSTANCEW, 0, 1);
            probe!(IDirectInput8A, IDirectInputDevice8A, DIDEVICEOBJECTINSTANCEA, 2, 3);
        } else {
            probe!(IDirectInput7W, IDirectInputDeviceW, DIDEVICEOBJECTINSTANCEW, 4, 5);
            probe!(IDirectInput7A, IDirectInputDeviceA, DIDEVICEOBJECTINSTANCEA, 6, 7);
        }
        detour::enable()?;
        let _ = done.set(());
    }
    Ok(())
}

#[test]
fn windows_devices_expose_both_read_methods() -> Result<()> {
    use windows::{
        Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        core::w,
    };
    // SAFETY: a test-only device created before installation and never acquired.
    let keyboard = unsafe {
        let mut api: Option<IDirectInput8W> = None;
        DirectInput8Create(GetModuleHandleW(None)?.into(), 0x800, &IDirectInput8W::IID, (&raw mut api).cast(), None)?;
        let mut keyboard = None;
        api.ok_or_else(Error::empty)?.CreateDevice(&GUID_SysKeyboard, &mut keyboard, None)?;
        let keyboard = keyboard.ok_or_else(Error::empty)?;
        let mut key = DIOBJECTDATAFORMAT { pguid: &GUID_Key, dwOfs: DIK_W, dwType: (DIK_W << 8) | DIDFT_BUTTON, dwFlags: 0 };
        keyboard.SetDataFormat(&mut DIDATAFORMAT {
            dwSize: size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_RELAXIS,
            dwDataSize: 256,
            dwNumObjs: 1,
            rgodf: &mut key,
        })?;
        keyboard
    };
    let status = || {
        let mut bytes = [0xffu8; 256];
        let mut count = u32::MAX;
        // SAFETY: the device has no acquisition; the output sizes match its format.
        unsafe {
            let v = keyboard.vtable();
            let raw = keyboard.as_raw();
            [(v.GetDeviceState)(raw, 256, bytes.as_mut_ptr().cast()), (v.GetDeviceData)(raw, super::FULL, null_mut(), &mut count, 0)]
        }
    };
    let before = status();
    install()?;
    // SAFETY: only the test process loads the legacy runtime.
    unsafe { LoadLibraryExW(w!("dinput.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)? };
    install()?;
    // SAFETY: the test owns this device throughout.
    unsafe {
        assert!(accepts(keyboard.as_raw(), Kind::Keyboard, DIK_W));
        assert!(!accepts(keyboard.as_raw(), Kind::Keyboard, DIK_A));
    }
    super::TAKEN.store(true, super::Release);
    let during = status();
    super::TAKEN.store(false, super::Release);
    assert!(before[0].is_err());
    assert_eq!(before, during);
    assert!(SLOTS.iter().all(|slot| slot.methods.get().is_some()));
    for slot in [&SLOTS[0], &SLOTS[4]] {
        assert!(slot.state.get().is_some() && slot.data.get().is_some());
    }
    Ok(())
}

fn bind<const I: usize>(methods: Methods, name: &str) -> Result<()> {
    let own = |at| module_at(at).is_some_and(|module| module == name);
    if !own(methods.state as usize) || !own(methods.data as usize) {
        return Err(Error::new("unexpected DirectInput implementation"));
    }
    // A/W interfaces and different device classes can share either method.
    let earlier = || SLOTS[..I].iter().filter_map(|slot| slot.methods.get());
    let slot = &SLOTS[I];
    let methods = slot.methods.get_or_init(|| methods);
    // SAFETY: these methods share the same ABI across all four interfaces.
    unsafe {
        if !earlier().any(|m| std::ptr::fn_addr_eq(m.state, methods.state)) {
            detour::put_before(methods.state as *mut _, state::<I> as State, &slot.state)?;
        }
        if !earlier().any(|m| std::ptr::fn_addr_eq(m.data, methods.data)) {
            detour::put_before(methods.data as *mut _, data::<I> as Data, &slot.data)?;
        }
    }
    Ok(())
}
