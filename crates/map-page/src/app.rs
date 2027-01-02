//! The page in the browser: what the mouse does, and when to draw.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use glam::Vec2;
use model::{Drawing, FileNumber};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Event, EventTarget, HtmlCanvasElement, KeyboardEvent, PointerEvent, Response, WheelEvent,
};

use crate::camera::scale;
use crate::page::{self, Page, element, window};
use crate::renderer::{Renderer, View};
use crate::scene::{Lit, Scene};
use crate::state::{Message, State};

/// The part of the links in the first picture, before knowing how fast the graphics card is.
const FIRST_SHARE: f32 = 0.25;
const SMALLEST_SHARE: f32 = 0.005;

/// How often the page asks whether the map is ready, in milliseconds.
const ASK: i32 = 250;

/// A click that moves more than this, in pixels, is not a click.
const STILL: f32 = 5.0;

/// The function that the browser calls before each picture, once it is there.
type OnFrame = RefCell<Option<Closure<dyn FnMut(f64)>>>;

struct App {
    canvas: HtmlCanvasElement,
    state: State,
    page: Page,
    renderer: Renderer,
    share: f32,
    /// What is on the screen: the view, the selected file and the tip.
    shown: Option<(View, Option<FileNumber>)>,
    tip: Option<(Option<FileNumber>, Vec2)>,
    /// When the last picture came, if one was drawn: the time since then says how fast it is.
    last: Option<f64>,
}

pub fn main() {
    // A mistake is shown in the page, and not only in the console of the browser.
    std::panic::set_hook(Box::new(|panic| {
        page::wait(Some(&format!("The page has stopped: {panic}")));
    }));
    wasm_bindgen_futures::spawn_local(async {
        if let Err(error) = start().await {
            page::wait(Some(&error));
        }
    });
}

/// The real pixels in one of the page.
fn density() -> f32 {
    window().device_pixel_ratio() as f32
}

/// The size of the drawing, in the pixels of the page.
fn size_of(canvas: &HtmlCanvasElement) -> Vec2 {
    let (width, height) = (canvas.client_width(), canvas.client_height());
    Vec2::new(width as f32, height as f32).max(Vec2::ONE)
}

async fn start() -> Result<(), String> {
    let drawing = ask().await?;
    page::wait(Some("drawing the map"));
    let canvas: HtmlCanvasElement = element("map").unchecked_into();
    let size = size_of(&canvas);
    let real = (size * density()).as_uvec2();
    canvas.set_width(real.x);
    canvas.set_height(real.y);
    let state = State::new(drawing, size);
    let scene = Scene::new(&state);
    let renderer = Renderer::new(canvas.clone(), &scene, state.drawing.accent).await?;
    drop(scene);
    let app = Rc::new(RefCell::new(App {
        page: Page::new(&state),
        canvas: canvas.clone(),
        state,
        renderer,
        share: FIRST_SHARE,
        shown: None,
        tip: None,
        last: None,
    }));
    page::wait(None);
    listen(&canvas, &app);
    run(app);
    Ok(())
}

/// The map, once it is ready. In the meantime, shows what is being done.
async fn ask() -> Result<Drawing, String> {
    const GONE: &str =
        "letoscope has stopped: start `letoscope map` again, and open its new address";
    loop {
        let answer = JsFuture::from(window().fetch_with_str("drawing")).await;
        let answer: Response = answer.map_err(|_| GONE)?.unchecked_into();
        let status = answer.status();
        let body = answer.array_buffer().map_err(|_| GONE)?;
        let body = JsFuture::from(body).await.map_err(|_| GONE)?;
        let bytes = js_sys::Uint8Array::new(&body).to_vec();
        let text = || String::from_utf8_lossy(&bytes).into_owned();
        match status {
            200 => return Drawing::from_bytes(&bytes).map_err(|error| error.to_string()),
            202 => page::wait(Some(&text())),
            _ => return Err(text()),
        }
        let later = js_sys::Promise::new(&mut |done, _| {
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&done, ASK);
        });
        let _ = JsFuture::from(later).await;
    }
}

fn on<E: JsCast + 'static>(target: &EventTarget, event: &str, mut action: impl FnMut(E) + 'static) {
    let action =
        Closure::<dyn FnMut(Event)>::new(move |event: Event| action(event.unchecked_into()));
    target
        .add_event_listener_with_callback(event, action.as_ref().unchecked_ref())
        .expect("the event exists");
    // The page listens until it is closed.
    action.forget();
}

fn place(event: &PointerEvent) -> Vec2 {
    Vec2::new(event.client_x() as f32, event.client_y() as f32)
}

fn listen(canvas: &HtmlCanvasElement, app: &Rc<RefCell<App>>) {
    let send = |app: &Rc<RefCell<App>>| {
        let app = app.clone();
        move |message| app.borrow_mut().state.update(message)
    };
    // How far the mouse went since its button is down. `None` without any button.
    let way: Rc<Cell<Option<f32>>> = Rc::default();
    let (target, pressed) = (canvas.clone(), way.clone());
    on(canvas, "pointerdown", move |event: PointerEvent| {
        pressed.set((event.button() == 0).then_some(0.0));
        // The move goes on when the mouse leaves the window.
        let _ = target.set_pointer_capture(event.pointer_id());
    });
    let (to, moved, last) = (send(app), way.clone(), Cell::new(Vec2::ZERO));
    on(canvas, "pointermove", move |event: PointerEvent| {
        let now = place(&event);
        let step = now - last.replace(now);
        if let Some(way) = moved.get() {
            moved.set(Some(way + step.length()));
        }
        to(match event.buttons() {
            0 => Message::Point(now),
            1 if !event.shift_key() => Message::Turn(step.x, step.y),
            _ => Message::Slide(step.x, step.y),
        });
    });
    let to = send(app);
    on(canvas, "pointerup", move |event: PointerEvent| {
        if way.take().is_some_and(|way| way < STILL) {
            to(Message::Click(place(&event)));
        }
    });
    let to = send(app);
    on(canvas, "pointerleave", move |_: Event| to(Message::Leave));
    let to = send(app);
    on(canvas, "wheel", move |event: WheelEvent| {
        event.prevent_default();
        let is_lines = event.delta_mode() == WheelEvent::DOM_DELTA_LINE;
        let pixels = if is_lines { 33.0 } else { 1.0 };
        to(Message::Zoom(event.delta_y() as f32 * pixels));
    });
    // The right button moves the map: it can't open the menu of the browser.
    on(canvas, "contextmenu", |event: Event| {
        event.prevent_default()
    });
    let to = send(app);
    on(&window(), "keydown", move |event: KeyboardEvent| {
        if event.key() == "Escape" {
            to(Message::Escape);
        }
    });
}

fn run(app: Rc<RefCell<App>>) {
    let next: Rc<OnFrame> = Rc::default();
    let request = |next: &OnFrame| {
        let next = next.borrow();
        let action = next.as_ref().expect("is set below");
        window()
            .request_animation_frame(action.as_ref().unchecked_ref())
            .expect("the page is open");
    };
    let again = next.clone();
    *next.borrow_mut() = Some(Closure::new(move |now| {
        app.borrow_mut().frame(now);
        request(&again);
    }));
    request(&next);
}

impl App {
    /// Shows what has changed since the last time. When nothing has, the graphics card rests.
    fn frame(&mut self, now: f64) {
        let size = size_of(&self.canvas);
        if size != self.state.size {
            self.state.update(Message::Resize(size));
        }
        let tip = (self.state.hovered, self.state.mouse);
        if self.tip != Some(tip) {
            self.tip = Some(tip);
            self.page.show_tip(&self.state);
        }
        let density = density();
        let real = (size * density).as_uvec2();
        let is_resized = self.renderer.resize(real.x, real.y);
        let view = View {
            camera: self.state.matrix(),
            point_size: self.state.point_size() * scale(size.y),
            density,
        };
        let selected = self.state.selected;
        let (old_view, old_selected) = match self.shown {
            Some((view, selected)) => (Some(view), Some(selected)),
            None => (None, None),
        };
        let has_moved = old_view != Some(view);
        if old_selected != Some(selected) {
            let lit = selected.map(|file| Lit::new(&self.state, file));
            self.renderer.light(lit.as_ref());
            self.page.show_selected(&self.state);
        }
        let is_new = is_resized || has_moved || old_selected != Some(selected);
        if !is_new && self.renderer.is_complete() {
            self.last = None;
            return;
        }
        if has_moved || is_resized {
            self.page.show_names(&self.state.names());
        }
        if let Some(last) = self.last.replace(now) {
            self.adapt(now - last);
        }
        self.renderer.draw(is_new.then_some(view), self.share);
        self.shown = Some((view, selected));
    }

    /// Changes the part of the links in a picture, to have between 36 and 50 of them in a second. Slowly, since the graphics card answers some
    /// pictures later.
    fn adapt(&mut self, milliseconds: f64) {
        let step = match milliseconds {
            100.0.. => 0.5,
            28.0.. => 0.93,
            20.0.. => 1.0,
            _ => 1.03,
        };
        self.share = (self.share * step).clamp(SMALLEST_SHARE, 1.0);
    }
}
