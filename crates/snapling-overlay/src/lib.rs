//! Selection overlay on winit and softbuffer, for systems without the Win32 one: a fullscreen
//! window showing the shot. All behavior is in [`Session`]; this file only feeds it events.

mod pin;

pub use pin::run as pin;
pub use snapling_scene::session::{
    Key, Mods, Options, Outcome, Pointer, Prefs, Session, Shot, Step,
};

use snapling_core::annotate::Element;
use snapling_core::selection::Point;
use snapling_scene::live::{Found, ReadFn};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WinitKey, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Fullscreen, Window, WindowId};

const DOUBLE_CLICK_MS: u128 = 400;

/// Request number and what was found.
struct Reply(u64, Found);

struct App {
    session: Session,
    width: u32,
    height: u32,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    back: Vec<u8>,
    mods: Mods,
    last_click: Option<std::time::Instant>,
    last_at: Point,
    done: Option<Step>,
    worker: Option<mpsc::Sender<snapling_scene::session::Lookup>>,
    /// Number of the request still waited for; 0: none.
    wanted: Arc<AtomicU64>,
}

fn pointer(p: Pointer) -> CursorIcon {
    match p {
        Pointer::Cross => CursorIcon::Crosshair,
        Pointer::Hand => CursorIcon::Pointer,
        Pointer::Move => CursorIcon::Move,
        Pointer::Text => CursorIcon::Text,
        Pointer::ResizeNwSe => CursorIcon::NwseResize,
        Pointer::ResizeNeSw => CursorIcon::NeswResize,
        Pointer::ResizeEw => CursorIcon::EwResize,
        Pointer::ResizeNs => CursorIcon::NsResize,
    }
}

fn physical_char(code: KeyCode) -> Option<char> {
    let name = format!("{code:?}");
    let rest = name
        .strip_prefix("Key")
        .or_else(|| name.strip_prefix("Digit"))?;
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c.to_ascii_lowercase()),
        _ => None,
    }
}

fn map_key(key: &WinitKey) -> Option<Key> {
    match key {
        WinitKey::Named(NamedKey::Escape) => Some(Key::Escape),
        WinitKey::Named(NamedKey::Enter) => Some(Key::Enter),
        WinitKey::Named(NamedKey::Backspace) => Some(Key::Backspace),
        WinitKey::Named(NamedKey::Delete) => Some(Key::Delete),
        WinitKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
        WinitKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
        WinitKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
        WinitKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
        WinitKey::Named(NamedKey::Space) => Some(Key::Char(' ')),
        WinitKey::Character(s) => s.chars().next().map(Key::Char),
        _ => None,
    }
}

impl App {
    fn finish(&mut self, step: Step, event_loop: &ActiveEventLoop) {
        if step != Step::Stay {
            self.done = Some(step);
            event_loop.exit();
        } else {
            let lookup = self.session.take_lookup();
            self.wanted
                .store(self.session.lookup_seq(), Ordering::Relaxed);
            if let (Some(lookup), Some(worker)) = (lookup, &self.worker) {
                let _ = worker.send(lookup);
            }
            // Wake up to take the warning off.
            event_loop.set_control_flow(match self.session.warning_left() {
                Some(left) => ControlFlow::WaitUntil(std::time::Instant::now() + left),
                None => ControlFlow::Wait,
            });
            if let Some(w) = &self.window {
                w.set_cursor(pointer(self.session.cursor()));
                w.request_redraw();
            }
        }
    }

    fn redraw(&mut self) {
        let (Some(surface), Some(window)) = (&mut self.surface, &self.window) else {
            return;
        };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if surface.resize(w, h).is_err() {
            return;
        }
        self.session.render(&mut self.back);
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        // The shot and the window can differ by a few pixels: a bar on the screen, a rounding.
        let (cw, ch) = (
            size.width.min(self.width) as usize,
            size.height.min(self.height) as usize,
        );
        let (bw, sw) = (size.width as usize, self.width as usize);
        for y in 0..ch {
            let src = &self.back[y * sw * 4..(y * sw + cw) * 4];
            let dst = &mut buffer[y * bw..y * bw + cw];
            for (d, s) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                *d = u32::from_le_bytes([s[0], s[1], s[2], 0]);
            }
        }
        window.pre_present_notify();
        let _ = buffer.present();
    }
}

impl ApplicationHandler<Reply> for App {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, Reply(seq, found): Reply) {
        if self.session.set_lookup(seq, vec![found]) {
            self.finish(Step::Stay, event_loop);
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.finish(Step::Stay, event_loop);
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Snapling")
            .with_fullscreen(Some(Fullscreen::Borderless(None)))
            .with_decorations(false);
        let Ok(window) = event_loop.create_window(attrs) else {
            self.done = Some(Step::Cancel);
            return event_loop.exit();
        };
        let window = Rc::new(window);
        let surface = softbuffer::Context::new(window.clone())
            .and_then(|c| softbuffer::Surface::new(&c, window.clone()));
        match surface {
            Ok(s) => self.surface = Some(s),
            Err(_) => {
                self.done = Some(Step::Cancel);
                return event_loop.exit();
            }
        }
        self.session.set_scale(window.scale_factor() as f32);
        window.set_cursor(CursorIcon::Crosshair);
        window.request_redraw();
        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                let step = self.session.close();
                self.finish(step, event_loop);
            }
            WindowEvent::RedrawRequested => self.redraw(),
            // The key may be let go in another window.
            WindowEvent::Focused(false) if self.session.peek(false) => {
                self.finish(Step::Stay, event_loop);
            }
            WindowEvent::ModifiersChanged(m) => {
                let state: ModifiersState = m.state();
                let shift = state.shift_key();
                if shift != self.mods.shift {
                    self.session.shift(shift);
                }
                self.mods = Mods {
                    shift,
                    ctrl: state.control_key(),
                };
                self.finish(Step::Stay, event_loop);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = Point {
                    x: position.x as i32,
                    y: position.y as i32,
                };
                self.session.moved(p, self.mods);
                self.finish(Step::Stay, event_loop);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let step = match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => {
                        let now = std::time::Instant::now();
                        let double = self
                            .last_click
                            .is_some_and(|t| t.elapsed().as_millis() < DOUBLE_CLICK_MS);
                        let p = self.session.mouse();
                        let near = (p.x - self.last_at.x).abs() + (p.y - self.last_at.y).abs() < 8;
                        self.last_click = Some(now);
                        self.last_at = p;
                        if double && near {
                            self.session.double_click(p, self.mods)
                        } else {
                            self.session.press(p, self.mods)
                        }
                    }
                    (MouseButton::Left, ElementState::Released) => self.session.release(),
                    (MouseButton::Right | MouseButton::Middle, ElementState::Pressed) => {
                        self.session.cancel_click()
                    }
                    _ => Step::Stay,
                };
                self.finish(step, event_loop);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.logical_key == WinitKey::Named(NamedKey::Space) {
                    self.session.set_pan(event.state == ElementState::Pressed);
                }
                if event.logical_key == WinitKey::Named(NamedKey::Tab)
                    && self.session.peek(event.state == ElementState::Pressed)
                {
                    self.finish(Step::Stay, event_loop);
                }
                let key = match event.physical_key {
                    PhysicalKey::Code(code)
                        if !self.session.typing()
                            && matches!(&event.logical_key, WinitKey::Character(s) if !s.is_ascii()) =>
                    {
                        physical_char(code)
                            .map(Key::Char)
                            .or_else(|| map_key(&event.logical_key))
                    }
                    _ => map_key(&event.logical_key),
                };
                // A held key must not answer the «press again» plate by itself.
                let held = event.repeat
                    && !self.session.typing()
                    && matches!(key, Some(Key::Escape | Key::Char('i' | 'I' | 'c' | 'C')));
                if event.state == ElementState::Pressed
                    && !held
                    && let Some(key) = key
                {
                    let step = self.session.key(key, self.mods);
                    if matches!(key, Key::Left | Key::Right | Key::Up | Key::Down)
                        && let Some(w) = &self.window
                    {
                        let p = self.session.mouse();
                        let _ = w.set_cursor_position(winit::dpi::PhysicalPosition::new(p.x, p.y));
                    }
                    self.finish(step, event_loop);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                if dy != 0.0 && self.session.scroll(dy > 0.0) {
                    self.finish(Step::Stay, event_loop);
                }
            }
            _ => {}
        }
    }
}

/// What an overlay ended with, and what its panels should keep for the next one.
pub struct Ended {
    pub result: Option<(Shot, Outcome)>,
    /// With `Outcome::Edit` over drawings: the clean picture and them apart.
    pub layers: Option<(Vec<u8>, Vec<Element>)>,
    pub prefs: Prefs,
}

/// Shows the shot and blocks until the user is done.
pub fn run(shot: Shot, opts: Options, lookup: Option<ReadFn>) -> Result<Ended, String> {
    let (width, height) = (shot.width, shot.height);
    let event_loop = EventLoop::<Reply>::with_user_event()
        .build()
        .map_err(|e| e.to_string())?;
    let wanted = Arc::new(AtomicU64::new(0));
    let worker = lookup.map(|read| {
        let wanted = wanted.clone();
        let (tx, rx) = mpsc::channel::<snapling_scene::session::Lookup>();
        let proxy = event_loop.create_proxy();
        std::thread::spawn(move || {
            while let Ok(mut job) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    job = newer;
                }
                let stale = || wanted.load(Ordering::Relaxed) != job.seq;
                let tell = |found| {
                    let _ = proxy.send_event(Reply(job.seq, found));
                };
                read(&job, &tell, &stale);
            }
        });
        tx
    });
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App {
        session: Session::new(shot, opts),
        width,
        height,
        window: None,
        surface: None,
        back: vec![0; width as usize * height as usize * 4],
        mods: Mods::default(),
        last_click: None,
        last_at: Point { x: 0, y: 0 },
        done: None,
        worker,
        wanted,
    };
    let ran = event_loop.run_app(&mut app).map_err(|e| e.to_string());
    app.wanted.store(0, Ordering::Relaxed);
    ran?;
    let prefs = app.session.prefs();
    let result = match app.done {
        Some(Step::Done(out)) => app.session.result(out).map(|img| (img, out)),
        _ => None,
    };
    let layers = match app.done {
        Some(Step::Done(Outcome::Edit)) => app.session.layers(),
        _ => None,
    };
    Ok(Ended {
        result,
        layers,
        prefs,
    })
}
