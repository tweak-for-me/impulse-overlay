//! The game's input while the host has it.

mod button;
mod cursor;
mod direct;
mod ime;
mod keys;
mod messages;
mod pads;
mod raw;
mod release;

use std::{
    cell::Cell,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{
            AtomicBool,
            Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
        },
    },
    thread::Thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{ERROR_INVALID_THREAD_ID, HWND, LPARAM, LRESULT, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{
            CallNextHookEx, GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, HC_ACTION, HHOOK, IsWindow, MSG,
            PM_REMOVE, PostMessageW, PostThreadMessageW, RegisterWindowMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
            WH_GETMESSAGE, WM_INPUT, WM_KEYDOWN, WM_NULL, WM_SYSKEYDOWN,
        },
    },
    core::w,
};

use crate::{
    error::{Error, Result},
    link::{Attach, Link, Wake},
    process::detour,
};

/// How often a host that has the input is looked at, and how long it may stay silent.
const CHECK: Duration = Duration::from_millis(500);
const SILENCE: Duration = Duration::from_secs(3);
/// For the game's window thread to give the input back by itself.
const LIMIT: Duration = Duration::from_millis(500);
/// Of a key message's `lParam`: it was down before.
const REPEAT: isize = 1 << 30;

static WANTED: AtomicBool = AtomicBool::new(false);
static TAKEN: AtomicBool = AtomicBool::new(false);
static SILENT: AtomicBool = AtomicBool::new(false);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

type Dispatch = unsafe extern "system" fn(*const MSG) -> LRESULT;

static DISPATCH_A: OnceLock<Dispatch> = OnceLock::new();
static DISPATCH_W: OnceLock<Dispatch> = OnceLock::new();

thread_local! {
    /// A message that comes from inside our own look at one is let through: the lock is held.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// One window whose messages pass through us. It stays past the end of `WANTED` until the window's thread has given back what only
/// it can, however long the game hangs.
struct Session {
    link: Weak<Link>,
    /// The one drawn into, and the one it lies in.
    surface: HWND,
    root: HWND,
    /// Of `root`: the hook is its.
    thread: u32,
    hook: HHOOK,
    waiter: Thread,
    /// Down since before we took the input: the game must see them go up.
    held: [bool; 256],
}

// SAFETY: window and hook handles serve any thread.
unsafe impl Send for Session {}

/// The host has the input but hangs: its picture hides.
pub fn silent() -> bool {
    SILENT.load(Relaxed)
}

/// Follows the host's wishes until it exits. `window`: the one drawn into, 0 before the first frame.
pub fn serve(link: &Arc<Link>, attach: &Attach, window: impl Fn() -> isize, idle: impl Fn()) {
    let input = &link.block().input;
    let (mut beat, mut heard) = (0, Instant::now());
    let (mut frames, mut shown) = (0, heard);
    let mut checked = heard;
    loop {
        let wake = attach.wait_beside(link, Some(CHECK.saturating_sub(checked.elapsed())));
        if wake == Wake::HostGone {
            break;
        }
        if wake == Wake::Timeout || checked.elapsed() >= CHECK {
            idle();
            checked = Instant::now();
        }
        let now = input.beat.load(Relaxed);
        if wake == Wake::Called || now != beat {
            (beat, heard) = (now, Instant::now());
        }
        let now = link.block().presents.load(Relaxed);
        if now != frames {
            (frames, shown) = (now, Instant::now());
        }
        let request = input.wanted.load(Acquire);
        // With no frames caught, as when frame generation takes them another way, the user sees nothing to use.
        let wanted = request & protocol::Input::KEYS != 0 && shown.elapsed() <= SILENCE;
        let silent = wanted && heard.elapsed() > SILENCE;
        let hidden = protocol::Input::hidden(request);
        if hidden != 0
            && let Err(error) = install()
        {
            link.block().header.note.write(&format!("a button to hide: {error}"));
        }
        button::hide(hidden);
        SILENT.store(silent, Relaxed);
        if let Err(error) = pads::follow(wanted && !silent && request & protocol::Input::PADS != 0) {
            link.block().header.note.write(&format!("controllers: {error}"));
        }
        if wanted
            && !silent
            && let Err(error) = direct::install()
        {
            link.block().header.note.write(&format!("DirectInput: {error}"));
        }
        if let Err(error) = follow(link, HWND(window() as *mut _), wanted && !silent) {
            link.block().header.note.write(&format!("input: {error}"));
        }
    }
    close(link);
    button::hide(0);
    let _ = pads::follow(false);
    SILENT.store(false, Relaxed);
}

fn follow(link: &Arc<Link>, surface: HWND, want: bool) -> Result<()> {
    let Ok(slot) = SESSION.try_lock() else {
        if !want && WANTED.load(Acquire) {
            close(link);
        }
        return Ok(());
    };
    let open = slot.as_ref().filter(|_| WANTED.load(Acquire)).map(|session| session.surface);
    drop(slot);
    // SAFETY: a plain query.
    let stays = open.is_some_and(|open| want && open == surface && unsafe { IsWindow(Some(open)) }.as_bool());
    if open.is_some() && !stays {
        close(link);
    }
    // A timed-out session still needs its original hook to restore the cursor and IME.
    if want && !stays && SESSION.try_lock().is_ok_and(|slot| slot.is_none()) {
        return open_on(surface, link);
    }
    look();
    Ok(())
}

fn open_on(surface: HWND, link: &Arc<Link>) -> Result<()> {
    install()?;
    // SAFETY: plain calls, a window that is gone makes them fail; the hook's procedure lives as long as the game.
    unsafe {
        let root = GetAncestor(surface, GA_ROOT);
        let thread = GetWindowThreadProcessId(root, None);
        if thread == 0 {
            return Err(Error::new("no window"));
        }
        let mut slot = session();
        let hook = SetWindowsHookExW(WH_GETMESSAGE, Some(on_message), None, thread)?;
        let (link, waiter) = (Arc::downgrade(link), std::thread::current());
        *slot = Some(Session { link, surface, root, thread, hook, waiter, held: [false; 256] });
        WANTED.store(true, Release);
    }
    look();
    Ok(())
}

/// By the window's own thread. When it hangs or is gone, the keys and raw input come back from here, the cursor once it wakes.
fn close(link: &Link) {
    WANTED.store(false, SeqCst);
    look();
    let started = Instant::now();
    while TAKEN.load(SeqCst) && started.elapsed() < LIMIT {
        std::thread::park_timeout(LIMIT.saturating_sub(started.elapsed()));
    }
    open_up(Some(link));
}

/// What any thread can give back.
fn open_up(link: Option<&Link>) {
    if TAKEN.load(Acquire) {
        direct::give_back();
    }
    if TAKEN.swap(false, AcqRel) {
        keys::forget();
        raw::give_back();
        if let Some(link) = link {
            link.block().input.taken.store(0, Release);
            link.tell();
        }
    }
}

/// Has the window's thread look at what the host wants. The window may be gone and its thread not.
fn look() {
    let Some((root, thread)) = SESSION.try_lock().ok().and_then(|slot| slot.as_ref().map(|s| (s.root, s.thread))) else { return };
    let (message, none) = (look_message(), (WPARAM(0), LPARAM(0)));
    // SAFETY: plain calls.
    let gone = unsafe {
        PostMessageW(Some(root), message, none.0, none.1).is_err()
            && PostThreadMessageW(thread, message, none.0, none.1).is_err_and(|e| e.code() == ERROR_INVALID_THREAD_ID.to_hresult())
    };
    if gone && !WANTED.load(Acquire) {
        session().take_if(|session| session.thread == thread);
        cursor::forget();
    }
}

fn look_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: a plain call.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("impulse-overlay-look")) })
}

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// On the window's thread, for each message it takes or peeks at, but a pointer's: of those Windows tells no hook.
unsafe extern "system" fn on_message(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: Windows' own message, ours to change until the return.
        let message = unsafe { &mut *(lparam.0 as *mut MSG) };
        if filter(message, wparam.0 as u32 & PM_REMOVE.0 != 0) || message.message == look_message() {
            message.message = WM_NULL;
        }
    }
    // SAFETY: the system's own arguments.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn dispatch_a(message: *const MSG) -> LRESULT {
    // SAFETY: the game's own message.
    unsafe { dispatch(message, &DISPATCH_A) }
}

unsafe extern "system" fn dispatch_w(message: *const MSG) -> LRESULT {
    // SAFETY: the game's own message.
    unsafe { dispatch(message, &DISPATCH_W) }
}

/// The last place on a pointer message's way to the game's window procedure.
unsafe fn dispatch(message: *const MSG, original: &OnceLock<Dispatch>) -> LRESULT {
    // SAFETY: the game's own message, or null.
    let pointer = unsafe { message.as_ref() }.filter(|message| messages::is_pointer(message.message));
    if (WANTED.load(Acquire) || TAKEN.load(Acquire)) && pointer.is_some_and(|message| filter(message, true)) {
        return LRESULT(0);
    }
    // SAFETY: as above.
    original.get().map_or(LRESULT(0), |original| unsafe { original(message) })
}

/// True for a message the game must not see.
fn filter(message: &MSG, removed: bool) -> bool {
    if BUSY.replace(true) {
        return false;
    }
    let kept = judge(message, removed);
    BUSY.set(false);
    kept
}

fn judge(message: &MSG, removed: bool) -> bool {
    let mut slot = session();
    // SAFETY: a plain query.
    let Some(session) = slot.as_mut().filter(|session| session.thread == unsafe { GetCurrentThreadId() }) else { return false };
    // Not every game's pump takes our own message, so any will do for a change of the host's wish.
    if (message.message == look_message() || !WANTED.load(Acquire) || !TAKEN.load(Acquire)) && session.look() {
        // SAFETY: our hook, removed once.
        let _ = unsafe { UnhookWindowsHookEx(session.hook) };
        *slot = None;
        return false;
    }
    session.keeps(message, removed)
}

impl Session {
    /// False for a message of the game's. One that is only peeked at comes again.
    fn keeps(&mut self, message: &MSG, removed: bool) -> bool {
        if message.message == WM_INPUT {
            return raw::pending(message, removed);
        }
        // SAFETY: a plain call.
        if unsafe { GetAncestor(message.hwnd, GA_ROOT) } != self.root {
            return false;
        }
        let Some(link) = self.link.upgrade() else { return false };
        if ime::event(message, removed, &link) {
            return true;
        }
        if !messages::is_input(message.message) {
            return false;
        }
        if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            let held = &mut self.held[message.wParam.0 as u8 as usize];
            // Of a press of the game's: the host would never hear it go up.
            if *held && message.lParam.0 & REPEAT != 0 {
                return true;
            }
            *held &= !removed;
        }
        let block = link.block();
        let frame = (block.width.load(Relaxed), block.height.load(Relaxed));
        let event = messages::event(message, self.surface, frame);
        if let Some(held) = event.and_then(|event| messages::released(&event)).map(|key| &mut self.held[key as usize])
            && *held
        {
            *held = !removed;
            return false;
        }
        if removed {
            if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                // SAFETY: the game's message; the character comes as one more.
                let _ = unsafe { TranslateMessage(message) };
            }
            if event.is_some_and(|event| block.input.push(event)) {
                link.tell();
            }
        }
        true
    }

    /// True once all is given back.
    fn look(&mut self) -> bool {
        let link = self.link.upgrade();
        if let Some(link) = link.as_ref().filter(|_| WANTED.load(Acquire)) {
            let input = &link.block().input;
            let shape = input.cursor.load(Relaxed);
            if TAKEN.load(Acquire) {
                cursor::show(self.root, shape);
                return false;
            }
            // SAFETY: a plain query.
            self.held = keys::held(unsafe { GetForegroundWindow() } == self.root);
            direct::take(&self.held);
            raw::take(self.root, &self.held);
            cursor::take(self.root, shape);
            ime::take(self.root, link);
            input.taken.store(1, Release);
            link.tell();
            TAKEN.store(true, SeqCst);
            // Else `close` may have found nothing taken yet, and nobody but us gives it back.
            if WANTED.load(SeqCst) {
                return false;
            }
        }
        ime::give_back(self.root);
        open_up(link.as_deref());
        cursor::give_back(self.root);
        self.waiter.unpark();
        true
    }
}

/// Once per game, and only in a game whose input was ever wanted.
fn install() -> Result<()> {
    static DONE: Mutex<bool> = Mutex::new(false);
    let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*done {
        keys::install()?;
        cursor::install()?;
        raw::install()?;
        detour::detour("user32.dll", c"DispatchMessageA", dispatch_a as Dispatch, &DISPATCH_A)?;
        detour::detour("user32.dll", c"DispatchMessageW", dispatch_w as Dispatch, &DISPATCH_W)?;
        detour::enable()?;
        *done = true;
    }
    Ok(())
}
