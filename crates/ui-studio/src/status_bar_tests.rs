//! The status bar with a line longer than it: the line gives way, never what is beside it, and its
//! hover has the whole text (#877).

use crate::{Services, StudioApp};
use egui::{Event, Pos2, Rect, Shape, pos2, vec2};

const SIZE: egui::Vec2 = vec2(1000.0, 700.0);

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    pointer: Option<Pos2>,
}

/// One painted text: its whole source text, where it is, and whether it was cut to fit.
struct Ink {
    text: String,
    rect: Rect,
    cut: bool,
}

fn inks(shape: &Shape, out: &mut Vec<Ink>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|s| inks(s, out)),
        Shape::Text(s) => {
            out.push(Ink { text: s.galley.text().to_string(), rect: s.galley.rect.translate(s.pos.to_vec2()), cut: s.galley.elided });
        }
        _ => {}
    }
}

impl T {
    fn new() -> T {
        T {
            app: StudioApp::new(transit_engine::Engine::default(), None, Services::default()),
            ctx: egui::Context::default(),
            time: 0.0,
            pointer: None,
        }
    }

    /// Draw `n` frames; the texts painted in the last.
    fn frames(&mut self, n: usize) -> Vec<Ink> {
        let mut last = Vec::new();
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)), time: Some(self.time), ..Default::default() };
            raw.events.extend(self.pointer.take().map(Event::PointerMoved));
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            last.clear();
            out.shapes.iter().for_each(|s| inks(&s.shape, &mut last));
        }
        last
    }
}

fn readout(inks: &[Ink]) -> Rect {
    inks.iter().find(|i| i.text.starts_with("Cursor ")).map(|i| i.rect).expect("the cursor readout is drawn")
}

fn long() -> String {
    (1..=40).map(|bar| format!("3/4 from bar {bar}, beat 2 to the start of bar {bar}")).collect::<Vec<_>>().join("; ")
}

#[test]
fn a_long_status_line_is_cut_before_the_cursor_readout() {
    let mut t = T::new();
    let home = readout(&t.frames(4));
    let text = long();
    t.app.status.set(text.as_str());
    let drawn = t.frames(4);
    assert_eq!(readout(&drawn), home, "the readout stays where it is");
    let line = drawn.iter().find(|i| i.text == text).expect("the line is drawn");
    assert!(line.cut, "it ends with an ellipsis");
    assert!(line.rect.right() <= home.left(), "{:?} ends before {home:?}", line.rect);
    // A line that fits is drawn whole.
    t.app.status.set("Saved");
    let drawn = t.frames(4);
    assert!(drawn.iter().any(|i| i.text == "Saved" && !i.cut));
}

#[test]
fn a_long_status_line_leaves_room_for_the_update_notice() {
    let mut t = T::new();
    t.app.update.notice = Some(crate::update::UpdateNotice { version: "9.9.9".into(), url: "https://example.org".into() });
    let short = t.frames(4);
    let notice = t.app.update.notice.as_ref().unwrap().line();
    assert!(short.iter().any(|i| i.text == notice));
    let text = long();
    t.app.status.set(text.as_str());
    let drawn = t.frames(6);
    let link = drawn.iter().find(|i| i.text == "Open release page").expect("the link is drawn").rect;
    let line = drawn.iter().find(|i| i.text == text).unwrap().rect;
    let said = drawn.iter().find(|i| i.text == notice).unwrap().rect;
    assert!(line.right() <= said.left() && said.right() <= link.left() && link.right() <= readout(&drawn).left(), "{line:?} {said:?} {link:?}");
}

#[test]
fn hovering_a_cut_status_line_shows_all_of_it() {
    let mut t = T::new();
    let text = long();
    t.app.status.set(text.as_str());
    let line = t.frames(4).into_iter().find(|i| i.text == text).unwrap().rect;
    t.pointer = Some(pos2(40.0, line.center().y));
    let drawn = t.frames(90);
    assert!(drawn.iter().any(|i| i.text == text && !i.cut && i.rect.bottom() <= line.top()), "the whole text is shown above the bar");
}
