//! Private IME context on the window thread. Windows draws the candidates; the host gets composition and commit events.

use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{Arc, Weak, atomic::Ordering::Acquire},
};

use protocol::InputEvent;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::Ime::{
            CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM, CPS_CANCEL, GCS_COMPSTR, GCS_CURSORPOS, GCS_RESULTSTR, HIMC,
            IME_COMPOSITION_STRING, IME_CONVERSION_MODE, IME_SENTENCE_MODE, ImmAssociateContext, ImmCreateContext, ImmDestroyContext,
            ImmGetCompositionStringW, ImmGetContext, ImmGetConversionStatus, ImmGetOpenStatus, ImmNotifyIME, ImmReleaseContext,
            ImmSetCandidateWindow, ImmSetCompositionWindow, ImmSetConversionStatus, ImmSetOpenStatus, NI_COMPOSITIONSTR,
        },
        Input::KeyboardAndMouse::GetFocus,
        WindowsAndMessaging::{
            CWPSTRUCT, CallNextHookEx, GA_ROOT, GetAncestor, GetClientRect, GetWindowThreadProcessId, HC_ACTION, HHOOK, IsWindow, MSG,
            SetWindowsHookExW, UnhookWindowsHookEx, WH_CALLWNDPROC, WM_CHAR, WM_IME_CHAR, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
            WM_IME_KEYDOWN, WM_IME_KEYUP, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_SETFOCUS, WM_SYSKEYDOWN,
        },
    },
};

use crate::link::Link;

/// What of a preedit reaches the host: its ring holds 256 events.
const MAX_PREEDIT: usize = 64;
/// What one query of a string reads, in UTF-16 units.
const MAX_UNITS: usize = 1024;

thread_local! {
    /// Of the window's thread. Borrowed for no longer than a call: a sent message may come in through the hook meanwhile, and finds
    /// it taken.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct State {
    link: Weak<Link>,
    root: HWND,
    target: HWND,
    /// Ours, and the game's own: null when it had none.
    ours: HIMC,
    saved: HIMC,
    /// Sees what is sent to the window, which no `GetMessage` sees.
    hook: Option<HHOOK>,
    composing: bool,
    /// What the host was told of the preedit, `None` where it may have missed some.
    shown: Option<(Vec<u16>, u32)>,
    /// What a commit sent to the host and a default window procedure may send again as `WM_CHAR`: those are not for the host twice.
    pending: VecDeque<u16>,
}

/// A previous session may have timed out while this thread was hung.
pub fn take(root: HWND, link: &Arc<Link>) {
    // SAFETY: plain query.
    if unsafe { GetWindowThreadProcessId(root, None) != GetCurrentThreadId() } {
        return;
    }
    let _ = STATE.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        if let Some(before) = slot.take() {
            release(before);
        }
        *slot = acquire(root, link);
    });
}

/// On the window's thread: its context, the way it was.
pub fn give_back(root: HWND) {
    let _ = STATE.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        if slot.as_ref().is_some_and(|state| state.root == root)
            && let Some(state) = slot.take()
        {
            release(state);
        }
    });
}

/// For a message of the selected window, from its queue. True when it is ours: the game is not to see it.
pub fn event(message: &MSG, removed: bool, link: &Link) -> bool {
    let id = message.message;
    let composition = matches!(id, WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION);
    let key = matches!(id, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !composition && !key && !matches!(id, WM_CHAR | WM_IME_CHAR | WM_IME_KEYDOWN | WM_IME_KEYUP) {
        return false;
    }
    STATE
        .try_with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else { return false };
            let Some(state) = slot.as_mut() else { return false };
            // SAFETY: a plain query.
            if unsafe { GetAncestor(message.hwnd, GA_ROOT) } != state.root {
                return false;
            }
            if key {
                if removed {
                    state.pending.clear();
                    state.ensure();
                }
                return false;
            }
            if id == WM_CHAR {
                return state.repeated(message.wParam.0 as u16, removed);
            }
            // One that is only peeked at comes again.
            if composition && removed {
                state.apply(&mut Out(link, false), id, message.lParam.0 as u32);
            }
            true
        })
        .unwrap_or(false)
}

fn focused(root: HWND) -> HWND {
    // SAFETY: only the owning thread can associate an IME context.
    unsafe {
        let focus = GetFocus();
        if GetAncestor(focus, GA_ROOT) == root && GetWindowThreadProcessId(focus, None) == GetCurrentThreadId() { focus } else { root }
    }
}

fn acquire(root: HWND, link: &Arc<Link>) -> Option<State> {
    let target = focused(root);
    // SAFETY: the window's own thread; handles are checked as they come.
    unsafe {
        let ours = ImmCreateContext();
        if ours.is_invalid() {
            return None;
        }
        let before = ImmGetContext(target);
        if !before.is_invalid() {
            let (mut conversion, mut sentence) = (IME_CONVERSION_MODE(0), IME_SENTENCE_MODE(0));
            if ImmGetConversionStatus(before, Some(&mut conversion), Some(&mut sentence)).as_bool() {
                let _ = ImmSetConversionStatus(ours, conversion, sentence);
            }
            let _ = ImmSetOpenStatus(ours, ImmGetOpenStatus(before).as_bool());
        }
        let _ = ImmReleaseContext(target, before);
        let saved = ImmAssociateContext(target, ours);
        place(ours, target);
        let hook = SetWindowsHookExW(WH_CALLWNDPROC, Some(on_sent), None, GetCurrentThreadId()).ok();
        Some(State {
            link: Arc::downgrade(link),
            root,
            target,
            ours,
            saved,
            hook,
            composing: false,
            shown: Some((Vec::new(), 0)),
            pending: VecDeque::new(),
        })
    }
}

fn release(state: State) {
    if let Some(hook) = state.hook {
        // SAFETY: our hook, removed once.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    if state.composing
        && super::TAKEN.load(Acquire)
        && let Some(link) = state.link.upgrade()
    {
        Out(&link, false).push(InputEvent { message: WM_IME_ENDCOMPOSITION, wparam: 0, lparam: 0 });
    }
    // SAFETY: the window's thread; the window may be gone, and then the context goes with it.
    unsafe {
        let _ = ImmNotifyIME(state.ours, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
        state.restore();
        let _ = ImmDestroyContext(state.ours);
    }
}

/// Where Windows draws its lists: the middle of the window, the host does not say where its text is.
fn place(himc: HIMC, root: HWND) {
    let mut area = RECT::default();
    // SAFETY: plain calls on the window at hand.
    unsafe {
        if GetClientRect(root, &mut area).is_err() {
            return;
        }
        let at = POINT { x: area.right / 2, y: area.bottom / 2 };
        let composition = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: at, rcArea: RECT::default() };
        let candidate = CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_CANDIDATEPOS, ptCurrentPos: at, rcArea: RECT::default() };
        let _ = ImmSetCompositionWindow(himc, &composition);
        let _ = ImmSetCandidateWindow(himc, &candidate);
    }
}

/// Events for the host, and its call once if any came.
struct Out<'a>(&'a Link, bool);

impl Out<'_> {
    fn push(&mut self, event: InputEvent) -> bool {
        let pushed = self.0.block().input.push(event);
        self.1 |= pushed;
        pushed
    }
}

impl Drop for Out<'_> {
    fn drop(&mut self) {
        if self.1 {
            self.0.tell();
        }
    }
}

impl State {
    fn associated(&self) -> bool {
        // SAFETY: a query on the window thread.
        unsafe {
            let current = ImmGetContext(self.target);
            let _ = ImmReleaseContext(self.target, current);
            current == self.ours
        }
    }

    fn restore(&self) {
        // SAFETY: do not displace a context the game has installed meanwhile.
        unsafe {
            if IsWindow(Some(self.target)).as_bool() && self.associated() {
                ImmAssociateContext(self.target, self.saved);
            }
        }
    }

    fn ensure(&mut self) {
        let target = focused(self.root);
        if target != self.target {
            self.restore();
            self.target = target;
        }
        if !self.associated() {
            // SAFETY: the focus belongs to this thread.
            self.saved = unsafe { ImmAssociateContext(target, self.ours) };
            place(self.ours, target);
        }
    }

    fn apply(&mut self, out: &mut Out, message: u32, flags: u32) {
        match message {
            WM_IME_STARTCOMPOSITION => self.start(out),
            WM_IME_ENDCOMPOSITION => self.end(out),
            _ => {
                self.start(out);
                if flags & GCS_RESULTSTR.0 != 0 {
                    self.pending.clear();
                    for event in commit_events(&read(self.ours, GCS_RESULTSTR)) {
                        if !out.push(event) {
                            break;
                        }
                        self.pending.push_back(event.wparam as u16);
                    }
                }
                // A commit leaves nothing of it, a cancel too: the context is what is asked, not the flags.
                let units = read(self.ours, GCS_COMPSTR);
                // SAFETY: a plain query.
                let cursor = unsafe { ImmGetCompositionStringW(self.ours, GCS_CURSORPOS, None, 0) }.max(0) as u32;
                self.preedit(out, &units, cursor);
            }
        }
    }

    /// True for a `WM_CHAR` that is a commit's again.
    fn repeated(&mut self, unit: u16, removed: bool) -> bool {
        if self.pending.front() != Some(&unit) {
            self.pending.clear();
            return false;
        }
        if removed {
            self.pending.pop_front();
        }
        true
    }

    fn start(&mut self, out: &mut Out) {
        if !self.composing {
            self.composing = true;
            out.push(InputEvent { message: WM_IME_STARTCOMPOSITION, wparam: 0, lparam: 0 });
        }
    }

    fn end(&mut self, out: &mut Out) {
        if self.composing {
            self.composing = false;
            out.push(InputEvent { message: WM_IME_ENDCOMPOSITION, wparam: 0, lparam: 0 });
        }
        self.shown = Some((Vec::new(), 0));
    }

    fn preedit(&mut self, out: &mut Out, units: &[u16], cursor: u32) {
        let units = fit(units);
        let cursor = cursor.min(units.len() as u32);
        if self.shown.as_ref().is_some_and(|(shown, at)| shown == units && *at == cursor) {
            return;
        }
        let sent = preedit_events(units, cursor).all(|event| out.push(event));
        self.shown = sent.then(|| (units.to_vec(), cursor));
    }
}

/// On the window's thread, for what is sent to it.
unsafe extern "system" fn on_sent(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: Windows' own structure, read until the return.
        sent(unsafe { &*(lparam.0 as *const CWPSTRUCT) });
    }
    // SAFETY: the system's own arguments.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn sent(call: &CWPSTRUCT) {
    if !matches!(call.message, WM_SETFOCUS | WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION) {
        return;
    }
    let _ = STATE.try_with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return };
        let Some(state) = slot.as_mut() else { return };
        // SAFETY: a plain query.
        if unsafe { GetAncestor(call.hwnd, GA_ROOT) } != state.root {
            return;
        }
        if !super::TAKEN.load(Acquire) || !super::WANTED.load(Acquire) {
            return;
        }
        if call.message == WM_SETFOCUS {
            state.ensure();
            return;
        }
        let Some(link) = state.link.upgrade() else { return };
        state.apply(&mut Out(&link, false), call.message, call.lParam.0 as u32);
    });
}

fn read(himc: HIMC, what: IME_COMPOSITION_STRING) -> Vec<u16> {
    // SAFETY: the buffer is as long as the call is told.
    unsafe {
        let mut units = vec![0; units_len(ImmGetCompositionStringW(himc, what, None, 0))];
        if units.is_empty() {
            return units;
        }
        let got = ImmGetCompositionStringW(himc, what, Some(units.as_mut_ptr().cast()), (units.len() * 2) as u32);
        units.truncate(units_len(got));
        units
    }
}

/// UTF-16 units in a size in bytes that may be an error.
fn units_len(bytes: i32) -> usize {
    (bytes.max(0) as usize / 2).min(MAX_UNITS)
}

fn commit_events(units: &[u16]) -> impl Iterator<Item = InputEvent> {
    units.iter().filter(|&&unit| unit != 0).map(|&unit| InputEvent { message: WM_CHAR, wparam: unit.into(), lparam: 1 })
}

/// As much of a preedit as the host takes, never with half a pair at its end.
fn fit(units: &[u16]) -> &[u16] {
    let mut end = units.len().min(MAX_PREEDIT);
    if end < units.len() && end > 0 && (0xd800..0xdc00).contains(&units[end - 1]) {
        end -= 1;
    }
    &units[..end]
}

/// One event per unit; for an empty string one, with the length 0. The host knows a string whole when it has `len` of them.
fn preedit_events(units: &[u16], cursor: u32) -> impl Iterator<Item = InputEvent> {
    (0..units.len().max(1)).map(move |index| InputEvent {
        message: WM_IME_COMPOSITION,
        wparam: units.get(index).copied().unwrap_or(0).into(),
        lparam: pack(cursor as usize, index, units.len()),
    })
}

/// The `lparam` of a preedit's unit: `GCS_*` flags in bits 0..16, the caret's place (in units) in 16..32, the unit's index in 32..48
/// and the string's length in 48..64.
fn pack(cursor: usize, index: usize, len: usize) -> u64 {
    u64::from(GCS_COMPSTR.0 | GCS_CURSORPOS.0)
        | (cursor as u64 & 0xffff) << 16
        | (index as u64 & 0xffff) << 32
        | (len as u64 & 0xffff) << 48
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_in_bytes_is_units() {
        assert_eq!(units_len(-1), 0);
        assert_eq!(units_len(7), 3);
        assert_eq!(units_len(i32::MAX), MAX_UNITS);
    }

    #[test]
    fn a_commit_is_one_char_per_unit() {
        // U+1F600 is a pair; a zero unit says nothing.
        let units = "a\u{1f600}".encode_utf16().chain([0]).collect::<Vec<_>>();
        let sent = commit_events(&units).map(|event| (event.message, event.wparam)).collect::<Vec<_>>();
        assert_eq!(sent, [(WM_CHAR, 0x61), (WM_CHAR, 0xd83d), (WM_CHAR, 0xde00)]);
    }

    #[test]
    fn a_long_preedit_is_cut_between_pairs() {
        let mut units = vec![0x61; MAX_PREEDIT - 1];
        units.extend("\u{1f600}".encode_utf16());
        assert_eq!(fit(&units).len(), MAX_PREEDIT - 1);
        units.truncate(MAX_PREEDIT);
        assert_eq!(fit(&units).len(), MAX_PREEDIT);
        assert_eq!(fit(&[0x61; 500]).len(), MAX_PREEDIT);
    }

    #[test]
    fn a_preedit_tells_its_length_and_caret() {
        let events: Vec<_> = preedit_events(&[0x3042, 0x3044], 2).collect();
        let at = |index: usize| (events[index].wparam, events[index].lparam >> 16);
        assert_eq!(events.len(), 2);
        assert_eq!(at(1), (0x3044, 2 | 1 << 16 | 2 << 32));
        let empty: Vec<_> = preedit_events(&[], 0).collect();
        assert_eq!((empty.len(), empty[0].lparam >> 48), (1, 0));
    }
}
