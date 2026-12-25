//! A game in front has the GPU first: beside a busy one a repaint of ours would wait 30 ms for its turn.

use std::sync::{Mutex, PoisonError};

use windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMT_SCHEDULINGPRIORITYCLASS, D3DKMT_SCHEDULINGPRIORITYCLASS_NORMAL, D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME,
        D3DKMTGetProcessSchedulingPriorityClass, D3DKMTSetProcessSchedulingPriorityClass,
    },
    Win32::System::Threading::GetCurrentProcess,
};

use crate::Result;

/// The guards, and the class before the first.
static HELD: Mutex<(usize, D3DKMT_SCHEDULINGPRIORITYCLASS)> = Mutex::new((0, D3DKMT_SCHEDULINGPRIORITYCLASS_NORMAL));

/// All GPU work of this process goes before the game's until the last one is dropped. The game pays for every repaint at once:
/// hold it only while the user works in the overlay. HIGH, one class lower, changes nothing.
pub struct GpuPriority(());

impl GpuPriority {
    pub fn realtime() -> Result<Self> {
        // It has no such functions: a call ends the process.
        if crate::wine() {
            return Err("no GPU priorities under Wine".into());
        }
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        if held.0 == 0 {
            held.1 = class()?;
            set(D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME)?;
        }
        held.0 += 1;
        Ok(Self(()))
    }
}

impl Drop for GpuPriority {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        held.0 -= 1;
        if held.0 == 0 {
            let _ = set(held.1);
        }
    }
}

fn class() -> Result<D3DKMT_SCHEDULINGPRIORITYCLASS> {
    let mut class = D3DKMT_SCHEDULINGPRIORITYCLASS::default();
    // SAFETY: the process's own pseudo handle and a local output.
    unsafe { D3DKMTGetProcessSchedulingPriorityClass(GetCurrentProcess(), &mut class) }.ok()?;
    Ok(class)
}

fn set(class: D3DKMT_SCHEDULINGPRIORITYCLASS) -> Result<()> {
    // SAFETY: the process's own pseudo handle.
    Ok(unsafe { D3DKMTSetProcessSchedulingPriorityClass(GetCurrentProcess(), class) }.ok()?)
}

#[cfg(test)]
mod tests {
    use windows::Wdk::Graphics::Direct3D::D3DKMT_SCHEDULINGPRIORITYCLASS_BELOW_NORMAL;

    use super::*;

    #[test]
    fn the_class_lasts_until_the_last_guard_goes() -> Result<()> {
        let before = D3DKMT_SCHEDULINGPRIORITYCLASS_BELOW_NORMAL;
        set(before)?;
        let (first, second) = (GpuPriority::realtime()?, GpuPriority::realtime()?);
        drop(first);
        assert_eq!(class()?, D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME);
        drop(second);
        assert_eq!(class()?, before);
        Ok(())
    }
}
