//! What is around the drawing: the names, the cards. It only shows the state.

use glam::Vec2;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, HtmlElement, Window};

use crate::scene::color;
use crate::state::{Name, State};

pub fn window() -> Window {
    web_sys::window().expect("runs in a page")
}

fn document() -> Document {
    window().document().expect("runs in a page")
}

pub fn element(id: &str) -> HtmlElement {
    let found = document().get_element_by_id(id);
    found.expect("is in index.html").unchecked_into()
}

/// Shows what is being done, or what went wrong. `None` when there is nothing to wait for.
pub fn wait(text: Option<&str>) {
    let card = element("wait");
    card.set_hidden(text.is_none());
    card.set_text_content(text);
}

pub struct Page {
    /// One for each area of the drawing.
    names: Vec<HtmlElement>,
    tip: HtmlElement,
    selected: HtmlElement,
}

fn child(of: &Element, tag: &str, text: &str) -> HtmlElement {
    let new = document().create_element(tag).expect("the tag exists");
    new.set_text_content(Some(text));
    of.append_child(&new).expect("it is a new element");
    new.unchecked_into()
}

fn hex([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

fn style(of: &HtmlElement, name: &str, value: &str) {
    let _ = of.style().set_property(name, value);
}

/// The folders are quieter than the end of the path.
fn path_in(of: &Element, path: &str, tag: &str) {
    let (before, last) = match path.rfind('/') {
        Some(at) => path.split_at(at + 1),
        None => ("", path),
    };
    child(of, "span", before);
    child(of, tag, last);
}

fn count(count: u32, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

impl Page {
    pub fn new(state: &State) -> Self {
        let drawing = &state.drawing;
        document().set_title(&format!("{} · letoscope", drawing.name));
        if let Some(root) = document().document_element() {
            style(root.unchecked_ref(), "--accent", &hex(drawing.accent));
        }
        let project = element("project");
        child(&project, "b", &drawing.name);
        child(&project, "br", "");
        let (files, links) = (drawing.places.len(), drawing.outline.links.len());
        child(&project, "span", &format!("{files} files, {links} links"));
        project.set_hidden(false);
        let all = element("names");
        let names = drawing.areas.iter().map(|area| {
            let name = child(&all, "div", "");
            path_in(&name, &area.path, "b");
            style(&name, "color", &hex(color(area.color)));
            name.set_hidden(true);
            name
        });
        Self {
            names: names.collect(),
            tip: element("tip"),
            selected: element("selected"),
        }
    }

    /// Once the camera has moved.
    pub fn show_names(&self, names: &[Name]) {
        for name in &self.names {
            name.set_hidden(true);
        }
        for Name { area, at } in names {
            let name = &self.names[*area];
            let Vec2 { x, y } = *at;
            let place = format!("translate({x:.1}px, {y:.1}px) translate(-50%, -50%)");
            style(name, "transform", &place);
            name.set_hidden(false);
        }
    }

    pub fn show_tip(&self, state: &State) {
        self.tip.set_hidden(state.hovered.is_none());
        let Some(file) = state.hovered else {
            return;
        };
        self.tip.set_text_content(None);
        path_in(&self.tip, state.path(file), "b");
        // It goes on the other side of the mouse when it has no room.
        let Vec2 { x, y } = state.mouse;
        let (width, height) = (
            self.tip.offset_width() as f32,
            self.tip.offset_height() as f32,
        );
        let x = if x + 16.0 + width > state.size.x {
            x - 12.0 - width
        } else {
            x + 16.0
        };
        let y = (y + 16.0).min(state.size.y - height - 8.0);
        let place = format!("translate({:.0}px, {y:.0}px)", x.max(4.0));
        style(&self.tip, "transform", &place);
    }

    pub fn show_selected(&self, state: &State) {
        self.selected.set_hidden(state.selected.is_none());
        let Some(file) = state.selected else {
            return;
        };
        self.selected.set_text_content(None);
        path_in(&self.selected, state.path(file), "b");
        child(&self.selected, "br", "");
        let (uses, used_by) = state.counts(file);
        let text = format!(
            "uses {}, used by {}",
            count(uses, "file", "files"),
            count(used_by, "file", "files")
        );
        child(&self.selected, "span", &text);
    }
}
