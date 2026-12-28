//! A window of ours over a game's, for all layers together.

use std::{cell::Cell, cell::RefCell, collections::VecDeque, time::Duration};

use types::{InputEvent, Layer};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::{
            Direct3D11::ID3D11Device,
            Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1},
            Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow, ScreenToClient},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::*,
        },
    },
    core::{Interface, PCWSTR, w},
};

use crate::{
    Area, Game, Result,
    canvas::Canvas,
    game::{Aware, area},
    marks::{Atlas, Place},
    place,
};

/// Lives on the thread that made it and calls `wait_for_input`: there it follows the game and gets its messages.
pub struct Window {
    canvas: Option<Canvas>,
    /// Layers, marks.
    showing: [bool; 2],
    /// Has the focus on the app's word.
    held: bool,
    /// The game's window, its area, the front window and whether ours has marks alone, as it was placed by them. `None`: it is hidden.
    placed: Option<(HWND, Area, HWND, bool)>,
    game: Game,
    adapter: u64,
    /// The app's. `None`: the window makes its own.
    device: Option<ID3D11Device>,
    window: HWND,
    inbox: Box<Inbox>,
}

/// What the window's procedure reaches.
struct Inbox {
    events: RefCell<VecDeque<InputEvent>>,
    cursor: Cell<HCURSOR>,
    /// The mouse is over it, and Windows tells when it leaves.
    hovered: Cell<bool>,
}

/// Ends the window's `wait_for_input`, from any thread.
#[derive(Clone)]
pub struct Waker(isize);

impl Waker {
    pub fn wake(&self) {
        // SAFETY: a message without a meaning; a window that is gone fails the call.
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), WM_NULL, WPARAM(0), LPARAM(0)) };
    }
}

impl Window {
    /// Hidden until layers show and the game's window does. `adapter`: the GPU their textures are on, by its LUID. `None`, the
    /// one of the game's monitor.
    pub fn over(game: Game, adapter: Option<u64>) -> Result<Self> {
        let adapter = adapter.map_or_else(|| adapter_of(game.window()), Ok)?;
        Self::open(game, adapter, None)
    }

    /// For an app that draws its layers on this thread with `device`: beside a busy game twice as many pictures, as they are copied
    /// in the same turn of the GPU. Their textures need no `ready`. Once `device` is lost every call fails: open another window.
    pub fn on(game: Game, device: &ID3D11Device) -> Result<Self> {
        // SAFETY: a plain query.
        let adapter = gpu::id_of(&unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()? })?;
        Self::open(game, adapter, Some(device.clone()))
    }

    fn open(game: Game, adapter: u64, device: Option<ID3D11Device>) -> Result<Self> {
        // SAFETY: a shared cursor of the system.
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW)? };
        let inbox = Box::new(Inbox { events: RefCell::default(), cursor: Cell::new(arrow), hovered: Cell::default() });
        let _aware = Aware::new();
        // SAFETY: the class outlives the window; `inbox` does too, and its address stays.
        let window = unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let name = w!("overlay-window");
            // Fails once it is there.
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: name, ..Default::default() });
            let style = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW;
            let window = CreateWindowExW(style, name, name, WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;
            SetWindowLongPtrW(window, GWLP_USERDATA, &raw const *inbox as _);
            window
        };
        place::passive(window, true);
        let mut over = Self { canvas: None, showing: [false; 2], held: false, placed: None, game, adapter, device, window, inbox };
        over.canvas()?;
        Ok(over)
    }

    /// A new one once the GPU was lost.
    fn canvas(&mut self) -> Result<&mut Canvas> {
        // A window takes one at a time.
        self.canvas = self.canvas.take().filter(|canvas| gpu::alive(canvas.device()));
        match &mut self.canvas {
            Some(canvas) => Ok(canvas),
            none => {
                let device = self.device.clone().map_or_else(|| gpu::d3d11(self.adapter), Ok)?;
                Ok(none.insert(Canvas::new(self.window, device)?))
            }
        }
    }

    pub fn game(&self) -> &Game {
        &self.game
    }

    /// The GPU the layers' textures have to be on, by its LUID.
    pub fn adapter(&self) -> u64 {
        self.adapter
    }

    /// The device layers are copied with, for textures drawn on this thread: beside a busy game a copy that waits for another
    /// device takes twice as long. Another one once the GPU was lost.
    pub fn device(&mut self) -> Result<&ID3D11Device> {
        Ok(self.canvas()?.device())
    }

    pub fn handle(&self) -> HWND {
        self.window
    }

    /// Shows `layers`, back to front, and nothing else. `fresh`: the pixels of one changed; without it nothing is copied, and a
    /// texture not shown before always is. The GPU reads the textures until `wait_for_frame` ends. After an error the last picture
    /// stays: ask again, as fresh. A picture lost with the GPU comes back with the next call. Without layers the focus goes back to
    /// the game.
    pub fn show_layers(&mut self, layers: &[Layer], fresh: bool) -> Result<()> {
        if layers.is_empty() {
            self.take_input(false)?;
        }
        if !layers.is_empty() || self.canvas.is_some() {
            self.canvas()?.show(layers, fresh)?;
        }
        self.showing[0] = !layers.is_empty();
        self.settle();
        Ok(())
    }

    /// Parts of an atlas under the layers, back to front, instead of those before: they move without a repaint. `None` hides them.
    /// `false`: nothing has changed. Marks alone lie right above the game, as a part of its picture. After an error the last ones
    /// stay: ask again, a picture lost with the GPU comes back.
    pub fn show_marks(&mut self, marks: Option<(Atlas, &[Place])>) -> Result<bool> {
        let showing = marks.is_some();
        let changed = (showing || self.showing[1]) && self.canvas()?.show_marks(marks)?;
        self.showing[1] = showing;
        self.settle();
        Ok(changed)
    }

    /// Waits until Windows took the last picture, whole. What is painted before that is never seen: paint the next one after it.
    pub fn wait_for_frame(&self) -> Result<()> {
        self.canvas.as_ref().map_or(Ok(()), Canvas::wait)
    }

    /// Takes the focus from the game, or gives it back. Show a layer first.
    pub fn take_input(&mut self, take: bool) -> Result<()> {
        if take == self.has_input() {
            return Ok(());
        }
        if take {
            if self.placed.is_none() {
                return Err("nothing is on the screen to work in".into());
            }
            place::passive(self.window, false);
            if !place::focus(self.window) {
                place::passive(self.window, true);
                return Err("Windows did not give the focus".into());
            }
            self.held = true;
        } else {
            self.let_go();
            if let Some(game) = self.game.window() {
                place::give_back(game);
            }
        }
        self.settle();
        if take && !self.held { Err("the user went to another window at once".into()) } else { Ok(()) }
    }

    /// `false` once the user went to another window. What was pressed counts as let go then: nobody tells of it any more.
    pub fn has_input(&self) -> bool {
        // SAFETY: no arguments.
        self.held && unsafe { GetForegroundWindow() } == self.window
    }

    /// `IDC_*`
    pub fn cursor(&self, shape: PCWSTR) -> Result<()> {
        // SAFETY: a shared cursor of the system.
        unsafe {
            let cursor = LoadCursorW(None, shape)?;
            if self.inbox.cursor.replace(cursor) != cursor && self.has_input() {
                SetCursor(Some(cursor));
            }
        }
        Ok(())
    }

    pub fn waker(&self) -> Waker {
        Waker(self.window.0 as isize)
    }

    /// Takes the messages of this thread and follows the game. Returns early on any of them, on a `Waker` and to look after the
    /// game's window. Take all of `input` after it. `WM_QUIT` is left for the caller's own loop, other messages to the thread itself
    /// are lost.
    pub fn wait_for_input(&mut self, limit: Duration) {
        let limit = self.beat().map_or(limit, |beat| limit.min(beat));
        let millis = limit.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        let mut message = MSG::default();
        // SAFETY: a plain message loop of this thread.
        unsafe {
            MsgWaitForMultipleObjectsEx(None, millis, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    PostQuitMessage(message.wParam.0 as i32);
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        self.settle();
    }

    /// `wait_for_input` for a thread that takes its messages itself: places the window by the game's, and says when to call it again.
    /// Call it once the front window changes too. `None`: nothing shows.
    pub fn follow(&mut self) -> Option<Duration> {
        self.settle();
        self.beat()
    }

    fn beat(&self) -> Option<Duration> {
        self.showing.contains(&true).then(|| self.game.beat())
    }

    pub fn input(&self) -> Option<InputEvent> {
        self.inbox.events.borrow_mut().pop_front()
    }

    /// Where the game is now, and in its order.
    fn settle(&mut self) {
        // SAFETY: no arguments.
        let front = unsafe { GetForegroundWindow() };
        if self.held && front != self.window {
            self.let_go();
        }
        // Some games minimize themselves without the focus, and the user works in ours.
        let last = self.placed.filter(|_| self.held).map(|(_, area, ..)| area);
        let game = self.game.window().filter(|_| self.showing.contains(&true));
        let place = game.and_then(|game| Some((game, area(game).or(last)?, front, self.showing == [false, true])));
        // A game may put itself above ours, as one that makes itself topmost once it is in front.
        let above = |game| place::all_above(game).any(|window| window == self.window);
        let ordered = place.is_none_or(|(game, ..)| self.placed.is_some() && above(game));
        if place == self.placed && ordered {
            return;
        }
        let shown = match (place, self.placed) {
            // While the same window is in front the order is not ours to change.
            (Some((game, area, _, alone)), Some((known, _, before, was))) if ordered && (game, front, alone) == (known, before, was) => {
                place::at(self.window, area)
            }
            (Some((game, area, _, true)), _) => place::upon(self.window, game, area),
            (Some((game, area, ..)), _) => place::over(self.window, game, area),
            // SAFETY: our own window.
            (None, _) => unsafe { ShowWindow(self.window, SW_HIDE) }.as_bool(),
        };
        // What Windows refused is tried again.
        self.placed = place.filter(|_| shown);
    }

    fn let_go(&mut self) {
        self.held = false;
        place::passive(self.window, true);
        // A drag would keep the mouse.
        // SAFETY: no arguments.
        unsafe {
            if GetCapture() == self.window {
                let _ = ReleaseCapture();
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.take_input(false);
        self.canvas = None;
        // SAFETY: ours, on its thread; its procedure no longer reaches the inbox.
        unsafe {
            SetWindowLongPtrW(self.window, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.window);
        }
    }
}

impl Inbox {
    /// `None`: Windows deals with it.
    fn take(&self, window: HWND, message: u32, WPARAM(wparam): WPARAM, LPARAM(lparam): LPARAM) -> Option<LRESULT> {
        let event = InputEvent { message, wparam: wparam as u64, lparam: lparam as u64 };
        let push = |event| {
            self.events.borrow_mut().push_back(event);
            Some(LRESULT(0))
        };
        // SAFETY: plain calls on our own window, on its thread.
        unsafe {
            match message {
                WM_SETCURSOR if lparam as u16 == HTCLIENT as u16 => {
                    SetCursor(Some(self.cursor.get()));
                    Some(LRESULT(1))
                }
                // On the screen, unlike the others.
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    let [x, y] = event.point();
                    let mut point = POINT { x, y };
                    let _ = ScreenToClient(window, &mut point);
                    push(event.at([point.x, point.y]))
                }
                WM_MOUSEFIRST..=WM_MOUSELAST => {
                    // A drag goes on past the window's edge.
                    match message {
                        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => drop(SetCapture(window)),
                        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP if !event.button_down() => drop(ReleaseCapture()),
                        _ => {}
                    }
                    if !self.hovered.replace(true) {
                        let size = size_of::<TRACKMOUSEEVENT>() as u32;
                        let _ =
                            TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size, dwFlags: TME_LEAVE, hwndTrack: window, dwHoverTime: 0 });
                    }
                    push(event)
                }
                WM_MOUSELEAVE => {
                    self.hovered.set(false);
                    push(event)
                }
                WM_KEYFIRST..=WM_KEYLAST => push(event),
                // Alt+F4 is not for us: the app closes its overlay.
                WM_CLOSE => Some(LRESULT(0)),
                _ => None,
            }
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: null, or an inbox that lives as long as its window; the system's own arguments.
    unsafe {
        let inbox = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Inbox).as_ref();
        let taken = inbox.and_then(|inbox| inbox.take(window, message, wparam, lparam));
        taken.unwrap_or_else(|| DefWindowProcW(window, message, wparam, lparam))
    }
}

/// The GPU that drives the monitor of `window`, the first one when none says it does.
fn adapter_of(window: Option<HWND>) -> Result<u64> {
    // SAFETY: plain queries.
    unsafe {
        let monitor = MonitorFromWindow(window.unwrap_or_default(), MONITOR_DEFAULTTOPRIMARY);
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapters = || (0..).map_while(|at| factory.EnumAdapters(at).ok());
        let drives = |adapter: &windows::Win32::Graphics::Dxgi::IDXGIAdapter| {
            let mut outputs = (0..).map_while(|at| adapter.EnumOutputs(at).ok());
            outputs.any(|output| output.GetDesc().is_ok_and(|desc| desc.Monitor == monitor))
        };
        let adapter = adapters().find(drives).or_else(|| adapters().next()).ok_or("no GPU")?;
        gpu::id_of(&adapter)
    }
}
