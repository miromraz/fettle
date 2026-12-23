//! One widget that draws with a closure, and the shapes shared by all pages.
use checkup::Status;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use std::cell::RefCell;
use std::collections::VecDeque;

type Draw = Box<dyn Fn(&Canvas, &gtk::Snapshot, f32, f32)>;

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Canvas {
        pub draw: RefCell<Option<Draw>>,
        pub size: std::cell::Cell<(i32, i32)>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "CheckupCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
        fn class_init(c: &mut Self::Class) {
            c.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }
    impl ObjectImpl for Canvas {}
    impl WidgetImpl for Canvas {
        fn measure(&self, o: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (w, h) = self.size.get();
            let n = if o == gtk::Orientation::Horizontal { w } else { h };
            (n, n, -1, -1)
        }
        fn snapshot(&self, s: &gtk::Snapshot) {
            let o = self.obj();
            if let Some(d) = &*self.draw.borrow() {
                d(&o, s, o.width() as f32, o.height() as f32);
            }
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new(w: i32, h: i32, draw: impl Fn(&Canvas, &gtk::Snapshot, f32, f32) + 'static) -> Canvas {
        let c: Canvas = glib::Object::new();
        c.imp().size.set((w, h));
        c.imp().draw.replace(Some(Box::new(draw)));
        c
    }
    pub fn text(&self, s: &gtk::Snapshot, x: f32, y: f32, css_px: i32, colour: &gdk::RGBA, text: &str) {
        let l = self.create_pango_layout(Some(text));
        let mut f = self.pango_context().font_description().unwrap_or_default();
        f.set_absolute_size((css_px * gtk::pango::SCALE) as f64);
        l.set_font_description(Some(&f));
        s.save();
        s.translate(&graphene::Point::new(x, y));
        s.append_layout(&l, colour);
        s.restore();
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> graphene::Rect {
    graphene::Rect::new(x, y, w, h)
}

pub fn rgb(hex: u32) -> gdk::RGBA {
    let c = |s: u32| ((hex >> s) & 255) as f32 / 255.0;
    gdk::RGBA::new(c(16), c(8), c(0), 1.0)
}

pub fn colour(s: Status) -> gdk::RGBA {
    let dark = adw::StyleManager::default().is_dark();
    rgb(match s {
        Status::Pass => if dark { 0x33c481 } else { 0x1f9e62 },
        Status::Warn => if dark { 0xf0b429 } else { 0xc98a00 },
        Status::Fail => if dark { 0xf0524f } else { 0xd0242b },
        Status::Skip => 0x8a8f98,
    })
}

fn rounded(s: &gtk::Snapshot, r: &graphene::Rect, radius: f32, c: &gdk::RGBA) {
    s.push_rounded_clip(&gsk::RoundedRect::from_rect(*r, radius));
    s.append_color(c, r);
    s.pop();
}

/// What a cell shows. Each state has its own shape, so that colour is never the only sign.
#[derive(Clone, Copy, PartialEq)]
pub enum Cell {
    Idle,
    Waiting,
    Running,
    Done(Status),
}

pub fn draw_cell(s: &gtk::Snapshot, x: f32, y: f32, a: f32, cell: Cell, fg: &gdk::RGBA) {
    let r = rect(x, y, a, a);
    let radius = a * 0.24;
    let fade = |alpha: f32| gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), alpha);
    let ring = |c: &gdk::RGBA| {
        let w = (a * 0.13).max(1.5);
        s.append_border(&gsk::RoundedRect::from_rect(r, radius), &[w; 4], &[*c; 4]);
    };
    match cell {
        Cell::Idle => rounded(s, &r, radius, &fade(0.13)),
        Cell::Waiting => rounded(s, &r, radius, &fade(0.28)),
        Cell::Running => {
            let c = adw::StyleManager::default().accent_color_rgba();
            rounded(s, &r, radius, &c);
        }
        Cell::Done(st) => {
            let c = colour(st);
            match st {
                Status::Pass => rounded(s, &r, radius, &c),
                Status::Warn => {
                    ring(&c);
                    s.push_rounded_clip(&gsk::RoundedRect::from_rect(r, radius));
                    s.append_color(&c, &rect(x, y + a / 2.0, a, a / 2.0));
                    s.pop();
                }
                Status::Fail => {
                    rounded(s, &r, radius, &c);
                    s.append_color(&gdk::RGBA::WHITE, &rect(x + a * 0.22, y + a * 0.42, a * 0.56, a * 0.16));
                }
                Status::Skip => ring(&c),
            }
        }
    }
}

/// Values over time for one curve.
pub struct Series {
    pub name: String,
    pub points: VecDeque<f64>,
}

pub const LINES: [u32; 4] = [0x3584e4, 0xe66100, 0x2ec27e, 0xc061cb];

/// Curves on one scale, newest at the right, with the highest and lowest value written beside it.
pub fn draw_chart(c: &Canvas, s: &gtk::Snapshot, w: f32, h: f32, series: &[Series], keep: usize) {
    let fg = c.color();
    let dim = gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), 0.55);
    let all = || series.iter().flat_map(|x| x.points.iter().copied());
    let (mut lo, mut hi) = all().fold((f64::MAX, f64::MIN), |a, v| (a.0.min(v), a.1.max(v)));
    if lo > hi {
        return;
    }
    // A flat line belongs in the middle, not blown up to full height.
    let least = (hi.abs().max(lo.abs()) * 0.02).max(1e-3);
    if hi - lo < least {
        (lo, hi) = (lo - least, hi + least);
    }
    let (top, bottom) = (18.0, h - 18.0);
    let y = |v: f64| bottom - ((v - lo) / (hi - lo)) as f32 * (bottom - top);
    let line = gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), 0.12);
    for v in [lo, hi] {
        s.append_color(&line, &rect(0.0, y(v), w, 1.0));
    }
    let digits = if hi.abs().max(lo.abs()) >= 100.0 { 0 } else if hi.abs().max(lo.abs()) >= 10.0 { 1 } else { 2 };
    c.text(s, 0.0, 0.0, 12, &dim, &format!("{hi:.digits$}"));
    c.text(s, 0.0, h - 16.0, 12, &dim, &format!("{lo:.digits$}"));
    for (i, x) in series.iter().enumerate() {
        let n = x.points.len();
        let keep = keep.max(2);
        let step = w / (keep.min(n.max(24)) - 1) as f32;
        let p = gsk::PathBuilder::new();
        for (k, v) in x.points.iter().enumerate() {
            let px = w - (n - 1 - k) as f32 * step;
            if k == 0 { p.move_to(px, y(*v)) } else { p.line_to(px, y(*v)) }
        }
        let stroke = gsk::Stroke::new(2.0);
        stroke.set_line_join(gsk::LineJoin::Round);
        s.append_stroke(&p.to_path(), &stroke, &rgb(LINES[i % LINES.len()]));
        // Names on the right, one after the other, in the colour of their curve.
        if series.len() > 1 {
            let short = x.name.rsplit(' ').next().unwrap_or("");
            c.text(s, w - 24.0 * (series.len() - i) as f32, 0.0, 12, &rgb(LINES[i % LINES.len()]), short);
        }
    }
}
