//! A throwaway prototype (LETO-1): can a browser draw a graph the size of Linux in 3D, smoothly?
//! While the camera moves, each frame draws only a share of the links, as many as the graphics card
//! keeps up with. When it stops, the next frames add the others until the picture is complete.
//! A checkbox turns this off: every frame then draws all the links.

mod camera;
mod graph;
mod renderer;

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use web_sys::{
    Element, Event, HtmlCanvasElement, HtmlInputElement, PointerEvent, WheelEvent, Window,
};

use camera::Camera;
use renderer::Renderer;

/// How long the frame rate is averaged over, in milliseconds.
const MEASURE: f64 = 500.0;

/// The share of the links drawn in the first frame, before knowing how fast the card is.
const FIRST_SHARE: f32 = 0.25;
const SMALLEST_SHARE: f32 = 0.005;

/// The function the browser calls before each frame, once it exists.
type FrameCallback = RefCell<Option<Closure<dyn FnMut(f64)>>>;

struct App {
    canvas: HtmlCanvasElement,
    info: Element,
    fewer_links: HtmlInputElement,
    camera: Camera,
    renderer: Renderer,
    /// The camera of the picture on screen.
    drawn_camera: Option<Camera>,
    share: f32,
    /// When the last frame came, if it was drawn: the time since then says how fast drawing is.
    last_frame: Option<f64>,
    moving: Measure,
    /// The last frame rate measured while moving, to show it once stopped.
    result: String,
}

fn window() -> Window {
    web_sys::window().expect("runs in a page")
}

fn element(id: &str) -> Element {
    window()
        .document()
        .and_then(|page| page.get_element_by_id(id))
        .expect("is in index.html")
}

fn main() {
    // A crash shows on the page, not only in the browser's console.
    std::panic::set_hook(Box::new(|panic| {
        element("info").set_text_content(Some(&format!("Crashed: {panic}")));
    }));
    wasm_bindgen_futures::spawn_local(async {
        if let Err(error) = start().await {
            element("info").set_text_content(Some(&error));
        }
    });
}

/// The canvas's size on screen, in real pixels.
fn wanted_size(canvas: &HtmlCanvasElement) -> (u32, u32) {
    let ratio = window().device_pixel_ratio();
    let real = |size: i32| ((size as f64 * ratio) as u32).max(1);
    (real(canvas.client_width()), real(canvas.client_height()))
}

async fn start() -> Result<(), String> {
    let canvas: HtmlCanvasElement = element("graph").unchecked_into();
    let (width, height) = wanted_size(&canvas);
    canvas.set_width(width);
    canvas.set_height(height);

    let graph = graph::fake();
    let renderer = Renderer::new(canvas.clone(), &graph).await?;
    let app = Rc::new(RefCell::new(App {
        canvas: canvas.clone(),
        info: element("info"),
        fewer_links: element("fewer-links").unchecked_into(),
        camera: Camera::new(),
        renderer,
        drawn_camera: None,
        share: FIRST_SHARE,
        last_frame: None,
        moving: Measure::default(),
        result: "Move the camera to measure".into(),
    }));
    listen_to_mouse(&canvas, &app);
    run(app);
    Ok(())
}

fn on<E: JsCast + 'static>(
    canvas: &HtmlCanvasElement,
    event: &str,
    mut action: impl FnMut(E) + 'static,
) {
    let action =
        Closure::<dyn FnMut(Event)>::new(move |event: Event| action(event.unchecked_into()));
    canvas
        .add_event_listener_with_callback(event, action.as_ref().unchecked_ref())
        .expect("the event exists");
    action.forget(); // the page listens until it closes
}

fn listen_to_mouse(canvas: &HtmlCanvasElement, app: &Rc<RefCell<App>>) {
    let target = canvas.clone();
    on(canvas, "pointerdown", move |event: PointerEvent| {
        // Keeps the drag going when the mouse leaves the window.
        let _ = target.set_pointer_capture(event.pointer_id());
    });
    let moved = app.clone();
    on(canvas, "pointermove", move |event: PointerEvent| {
        let app = &mut *moved.borrow_mut();
        let (dx, dy) = (event.movement_x() as f32, event.movement_y() as f32);
        match event.buttons() {
            1 => app.camera.rotate(dx, dy),
            2 | 4 => app
                .camera
                .pan(dx, dy, app.canvas.client_height().max(1) as f32),
            _ => {}
        }
    });
    let zoomed = app.clone();
    on(canvas, "wheel", move |event: WheelEvent| {
        event.prevent_default();
        let pixels = if event.delta_mode() == WheelEvent::DOM_DELTA_LINE {
            33.0
        } else {
            1.0
        };
        zoomed
            .borrow_mut()
            .camera
            .zoom(event.delta_y() as f32 * pixels);
    });
    // The right button moves the view, so it must not open the browser's menu.
    on(canvas, "contextmenu", |event: Event| {
        event.prevent_default()
    });
}

fn run(app: Rc<RefCell<App>>) {
    let next: Rc<FrameCallback> = Rc::default();
    let request = |next: &FrameCallback| {
        let next = next.borrow();
        let callback = next.as_ref().expect("set below").as_ref().unchecked_ref();
        window()
            .request_animation_frame(callback)
            .expect("the page is open");
    };
    let again = next.clone();
    *next.borrow_mut() = Some(Closure::new(move |now| {
        app.borrow_mut().frame(now);
        request(&again);
    }));
    request(&next);
}

#[derive(Default)]
struct Measure {
    frames: u32,
    time: f64,
    slowest: f64,
}

impl App {
    fn frame(&mut self, now: f64) {
        let (width, height) = wanted_size(&self.canvas);
        let resized = self.renderer.resize(width, height);
        let moved = self.drawn_camera != Some(self.camera);
        if !moved && !resized && self.renderer.progress() >= 1.0 {
            // The picture is complete: it stays on screen, and the graphics card rests.
            self.last_frame = None;
            return;
        }
        if let Some(last) = self.last_frame.replace(now) {
            if self.fewer_links.checked() {
                self.adapt(now - last);
            }
            if moved {
                self.measure(now - last);
            }
        }

        let (width, height) = self.renderer.size();
        let camera = (moved || resized).then(|| self.camera.matrix(width as f32 / height as f32));
        self.renderer.draw(camera, self.share());
        self.drawn_camera = Some(self.camera);
        self.show();
    }

    /// The share of the links to draw in each frame.
    fn share(&self) -> f32 {
        if self.fewer_links.checked() {
            self.share
        } else {
            1.0
        }
    }

    /// Changes the share of the links to stay between 36 and 50 fps, a step at a time since the
    /// graphics card answers a few frames late.
    fn adapt(&mut self, milliseconds: f64) {
        let step = match milliseconds {
            100.0.. => 0.5,
            28.0.. => 0.93,
            20.0.. => 1.0,
            _ => 1.03,
        };
        self.share = (self.share * step).clamp(SMALLEST_SHARE, 1.0);
    }

    fn measure(&mut self, milliseconds: f64) {
        let share = self.share();
        let moving = &mut self.moving;
        moving.frames += 1;
        moving.time += milliseconds;
        moving.slowest = moving.slowest.max(milliseconds);
        if moving.time >= MEASURE {
            self.result = format!(
                "{:.0} fps while moving, with {:.0}% of the links (slowest frame: {:.0} ms)",
                moving.frames as f64 * 1000.0 / moving.time,
                share * 100.0,
                moving.slowest,
            );
            self.moving = Measure::default();
        }
    }

    fn show(&self) {
        let (width, height) = self.renderer.size();
        self.info.set_text_content(Some(&format!(
            "{}\nOn screen: {:.0}% of the links\n{} points, {} links\n{}, {width}x{height}\n\n\
             drag: turn   right drag: move   wheel: zoom",
            self.result,
            self.renderer.progress() * 100.0,
            graph::POINTS,
            graph::LINKS,
            self.renderer.description,
        )));
    }
}
