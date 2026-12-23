//! Pages for what only a person can judge: touch, colours, the camera picture, sound and calls.
use crate::canvas::{Canvas, rect, rgb};
use crate::test::judge_bar;
use crate::{app, on_main};
use adw::prelude::*;
use checkup::tests::{audio, camera};
use checkup::{Status, Test, media};
use gtk::{gdk, gio, glib, graphene, gsk};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn open(t: &'static Test) {
    let page = match t.id {
        "input.touch" => touch(t),
        "display.colours" => colours(t),
        "camera.view" => view(t),
        "audio.listen" => listen(t),
        _ => call(t),
    };
    app().nav.push(&page);
}

/// A page without bars that covers the whole screen while it is open.
fn full(title: &str, child: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let p = adw::NavigationPage::builder().title(title).child(child).css_classes(["dark-page"]).build();
    p.connect_showing(|_| app().window.fullscreen());
    p.connect_hiding(|_| app().window.unfullscreen());
    p
}

fn with_bars(title: &str, body: &impl IsA<gtk::Widget>, bar: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let v = adw::ToolbarView::builder().content(body).build();
    v.add_top_bar(&adw::HeaderBar::new());
    v.add_bottom_bar(bar);
    v.set_bottom_bar_style(adw::ToolbarStyle::Raised);
    adw::NavigationPage::builder().title(title).child(&v).build()
}

// --- touch ---

#[derive(Default)]
struct Touch {
    grid: (usize, usize),
    hit: Vec<bool>,
    /// Finished and running strokes.
    strokes: Vec<Vec<(f32, f32)>>,
    fingers: HashMap<usize, usize>,
    most: usize,
    /// Longest step between two reports of one finger, in pixels.
    jump: f32,
}

impl Touch {
    fn size(&mut self, w: f32, h: f32) {
        // Fields of about a fingertip.
        let g = ((w / 44.0).round().max(1.0) as usize, (h / 44.0).round().max(1.0) as usize);
        if g != self.grid {
            *self = Touch { grid: g, hit: vec![false; g.0 * g.1], ..Default::default() };
        }
    }
    fn mark(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let i = |v: f32, max: f32, n: usize| ((v / max * n as f32) as usize).min(n - 1);
        if (0.0..w).contains(&x) && (0.0..h).contains(&y) {
            let at = i(y, h, self.grid.1) * self.grid.0 + i(x, w, self.grid.0);
            self.hit[at] = true;
        }
    }
    fn down(&mut self, id: usize, x: f32, y: f32, w: f32, h: f32) {
        self.fingers.insert(id, self.strokes.len());
        self.strokes.push(vec![(x, y)]);
        self.most = self.most.max(self.fingers.len());
        self.mark(x, y, w, h);
    }
    fn moved(&mut self, id: usize, x: f32, y: f32, w: f32, h: f32) {
        let Some(&s) = self.fingers.get(&id) else { return };
        let (px, py) = *self.strokes[s].last().unwrap();
        self.jump = self.jump.max((x - px).hypot(y - py));
        // Fields between two reports were passed as well.
        let n = ((x - px).hypot(y - py) / 10.0).ceil().max(1.0);
        for k in 1..=n as usize {
            let f = k as f32 / n;
            self.mark(px + (x - px) * f, py + (y - py) * f, w, h);
        }
        self.strokes[s].push((x, y));
    }
    fn left(&self) -> usize {
        self.hit.iter().filter(|h| !**h).count()
    }
}

fn touch(t: &'static Test) -> adw::NavigationPage {
    let state = Rc::new(RefCell::new(Touch::default()));
    let canvas = Canvas::new(0, 0, glib::clone!(#[strong] state, move |_, s, w, h| {
        state.borrow_mut().size(w, h);
        let t = state.borrow();
        let (cw, ch) = (w / t.grid.0 as f32, h / t.grid.1 as f32);
        for (i, hit) in t.hit.iter().enumerate() {
            let (x, y) = ((i % t.grid.0) as f32 * cw, (i / t.grid.0) as f32 * ch);
            s.append_color(&if *hit { rgb(0x17624a) } else { rgb(0x23262b) }, &rect(x + 1.0, y + 1.0, cw - 2.0, ch - 2.0));
        }
        let pen = gsk::Stroke::new(3.0);
        for line in t.strokes.iter().rev().take(40) {
            let p = gsk::PathBuilder::new();
            p.move_to(line[0].0, line[0].1);
            line.iter().for_each(|q| p.line_to(q.0, q.1));
            s.append_stroke(&p.to_path(), &pen, &rgb(0x7ee2b8));
        }
        for (x, y) in t.fingers.values().filter_map(|i| t.strokes[*i].last()) {
            let p = gsk::PathBuilder::new();
            p.add_circle(&graphene::Point::new(*x, *y), 38.0);
            s.append_stroke(&p.to_path(), &pen, &gdk::RGBA::WHITE);
        }
    }));
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);

    // How often the panel itself reports, straight from the driver.
    let (rate, open) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(true)));
    std::thread::spawn(glib::clone!(#[strong] rate, #[strong] open, move || {
        let Some(mut e) = checkup::input::touchscreen().and_then(|d| d.open().ok()) else { return };
        let (mut n, mut since) = (0usize, Instant::now());
        while open.load(Ordering::Relaxed) {
            n += e.read().iter().filter(|e| e.kind == 0).count();
            if since.elapsed() >= Duration::from_millis(500) {
                rate.fetch_max((n as f64 / since.elapsed().as_secs_f64()) as usize, Ordering::Relaxed);
                (n, since) = (0, Instant::now());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }));

    let info = gtk::Label::builder().label("Draw over the whole screen, also with several fingers").css_classes(["hint"]).halign(gtk::Align::Center).valign(gtk::Align::Start).margin_top(56).can_target(false).wrap(true).justify(gtk::Justification::Center).margin_start(16).margin_end(16).build();
    let done = gtk::Button::builder().label("Finish").css_classes(["pill"]).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
    let over = gtk::Overlay::builder().child(&canvas).build();
    over.add_overlay(&info);
    over.add_overlay(&done);

    let finish: Rc<dyn Fn()> = Rc::new(glib::clone!(#[strong] state, #[strong] rate, #[strong] open, move || {
        if !open.swap(false, Ordering::Relaxed) {
            return;
        }
        let s = state.borrow();
        let hz = rate.load(Ordering::Relaxed);
        let (all, left) = (s.hit.len(), s.left());
        let facts = format!("{} fingers at once{}", s.most, if hz > 0 { format!(", {hz} reports per second") } else { String::new() });
        let a = app();
        if s.strokes.is_empty() {
            a.nav.pop();
            return;
        }
        match left {
            0 => a.judge(t.id, Status::Pass, &format!("All {all} fields answered, {facts}")),
            _ => a.judge(t.id, Status::Fail, &format!("{left} of {all} fields were not touched or did not answer, {facts}")),
        }
        a.nav.pop();
    }));
    done.connect_clicked(glib::clone!(#[strong] finish, move |_| finish()));

    let events = gtk::EventControllerLegacy::new();
    events.connect_event(glib::clone!(#[strong] state, #[strong] finish, #[weak] canvas, #[weak] info, #[weak] done, #[upgrade_or] glib::Propagation::Proceed, move |_, e| {
        use gdk::EventType::*;
        let kind = e.event_type();
        let Some((x, y)) = e.position() else { return glib::Propagation::Proceed };
        // Event positions count from the window, which this page fills.
        let (x, y, w, h) = (x as f32, y as f32, canvas.width() as f32, canvas.height() as f32);
        let id = e.event_sequence().as_ptr() as usize;
        let mut s = state.borrow_mut();
        if s.grid.0 == 0 {
            s.size(w, h);
        }
        match kind {
            TouchBegin | ButtonPress => s.down(id, x, y, w, h),
            TouchUpdate | MotionNotify => {
                for p in e.history() {
                    // GDK_AXIS_X and GDK_AXIS_Y
                    if let (Some(px), Some(py)) = (p.axes().get(1), p.axes().get(2)) {
                        s.moved(id, *px as f32, *py as f32, w, h);
                    }
                }
                s.moved(id, x, y, w, h);
            }
            TouchEnd | TouchCancel | ButtonRelease => {
                s.fingers.remove(&id);
            }
            _ => return glib::Propagation::Proceed,
        }
        let left = s.left();
        let hz = rate.load(Ordering::Relaxed);
        info.set_label(&format!("{left} fields left · {} fingers{}", s.fingers.len().max(s.most), if hz > 0 { format!(" · {hz} reports per second") } else { String::new() }));
        done.set_visible(s.fingers.is_empty());
        drop(s);
        canvas.queue_draw();
        if left == 0 {
            let f = finish.clone();
            glib::idle_add_local_once(move || f());
        }
        glib::Propagation::Stop
    }));
    canvas.add_controller(events);
    let p = full(t.title, &over);
    p.connect_hidden(move |_| open.store(false, Ordering::Relaxed));
    p
}

// --- colours ---

const SHOWN: [&str; 10] = ["Red", "Green", "Blue", "White: look for dark spots and stains", "Black: look for bright spots", "Grey: look for stains and stripes", "Grey steps: every bar must differ from the next", "Colour ramps: they must be smooth", "Fine lines: they must be even, not wavy", "Moving bar: it must not tear or stutter"];

fn colours(t: &'static Test) -> adw::NavigationPage {
    let at = Rc::new(Cell::new(0usize));
    let start = Instant::now();
    let canvas = Canvas::new(0, 0, glib::clone!(#[strong] at, move |c, s, w, h| {
        let fill = |hex: u32| s.append_color(&rgb(hex), &rect(0.0, 0.0, w, h));
        match at.get() {
            0 => fill(0xff0000),
            1 => fill(0x00ff00),
            2 => fill(0x0000ff),
            3 => fill(0xffffff),
            4 => fill(0x000000),
            5 => fill(0x808080),
            6 => (0..32).for_each(|i| s.append_color(&rgb(0x080808 * i as u32), &rect(0.0, h * i as f32 / 32.0, w, h / 32.0 + 1.0))),
            7 => {
                for (i, end) in [0xff0000, 0x00ff00, 0x0000ff, 0xffffff].into_iter().enumerate() {
                    let r = rect(w * i as f32 / 4.0, 0.0, w / 4.0 + 1.0, h);
                    s.append_linear_gradient(&r, &graphene::Point::new(0.0, 0.0), &graphene::Point::new(0.0, h), &[gsk::ColorStop::new(0.0, gdk::RGBA::BLACK), gsk::ColorStop::new(1.0, rgb(end))]);
                }
            }
            8 => {
                // One real pixel on, one off.
                fill(0x000000);
                let px = 1.0 / c.native().and_then(|n| n.surface()).map_or(1.0, |s| s.scale()) as f32;
                let mut x = 0.0;
                while x < w {
                    s.append_color(&gdk::RGBA::WHITE, &rect(x, 0.0, px, h));
                    x += px * 2.0;
                }
            }
            _ => {
                fill(0x101214);
                let x = (start.elapsed().as_secs_f32() * 0.6).fract() * (w + 40.0) - 40.0;
                s.append_color(&gdk::RGBA::WHITE, &rect(x, 0.0, 40.0, h));
            }
        }
    }));
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    canvas.add_tick_callback(glib::clone!(#[strong] at, move |c, _| {
        if at.get() == 9 {
            c.queue_draw();
        }
        glib::ControlFlow::Continue
    }));
    let hint = gtk::Label::builder().label(format!("{}. Tap for the next one", SHOWN[0])).css_classes(["hint"]).halign(gtk::Align::Center).valign(gtk::Align::End).margin_bottom(72).wrap(true).justify(gtk::Justification::Center).margin_start(16).margin_end(16).can_target(false).build();
    let bar = judge_bar(t);
    bar.set_valign(gtk::Align::End);
    bar.set_visible(false);
    let over = gtk::Overlay::builder().child(&canvas).build();
    over.add_overlay(&hint);
    over.add_overlay(&bar);
    let tap = gtk::GestureClick::new();
    // The note fades so that it does not cover a dead pixel.
    let hide = glib::clone!(#[weak] hint, #[strong] at, move || {
        let shown = at.get();
        glib::timeout_add_local_once(Duration::from_millis(2500), glib::clone!(#[strong] at, move || {
            if at.get() == shown && shown != 9 {
                hint.set_visible(false);
            }
        }));
    });
    hide();
    tap.connect_released(glib::clone!(#[weak] canvas, move |_, _, _, _| {
        if at.get() < 9 {
            at.set(at.get() + 1);
            hint.set_label(SHOWN[at.get()]);
            hint.set_visible(true);
            hint.set_margin_bottom(if at.get() == 9 { 96 } else { 72 });
            bar.set_visible(at.get() == 9);
            hide();
            canvas.queue_draw();
        }
    }));
    canvas.add_controller(tap);
    full(t.title, &over)
}

// --- camera picture ---

/// The newest picture and what the reader thread measured.
#[derive(Default)]
struct Shot {
    texture: Option<gdk::Texture>,
    turn: u32,
    note: String,
}

/// Number of the running stream once the page is closed.
const CLOSED: usize = usize::MAX;

fn view(t: &'static Test) -> adw::NavigationPage {
    let shot: Rc<RefCell<Shot>> = Rc::default();
    let canvas = Canvas::new(200, 200, glib::clone!(#[strong] shot, move |_, s, w, h| {
        let shot = shot.borrow();
        let Some(tx) = &shot.texture else { return };
        let (tw, th) = (tx.width() as f32, tx.height() as f32);
        let (rw, rh) = if shot.turn % 180 == 90 { (th, tw) } else { (tw, th) };
        let k = (w / rw).min(h / rh);
        s.translate(&graphene::Point::new(w / 2.0, h / 2.0));
        s.rotate(shot.turn as f32);
        s.append_texture(tx, &rect(-tw * k / 2.0, -th * k / 2.0, tw * k, th * k));
    }));
    canvas.set_vexpand(true);
    let note = gtk::Label::builder().label("Looking for cameras").css_classes(["dim-label", "value"]).wrap(true).build();
    let pick = gtk::Box::builder().halign(gtk::Align::Center).css_classes(["linked"]).build();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_top(6).margin_bottom(10).margin_start(12).margin_end(12).build();
    body.append(&canvas);
    body.append(&note);
    body.append(&pick);

    // One slot: a slow screen skips pictures instead of falling behind.
    let slot: Arc<Mutex<Option<Shot>>> = Arc::default();
    let current = Arc::new(AtomicUsize::new(0));
    let start: Rc<dyn Fn(camera::Found)> = Rc::new(glib::clone!(#[strong] slot, #[strong] current, move |f: camera::Found| {
        let me = current.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::spawn(glib::clone!(#[strong] slot, #[strong] current, move || stream(&f, &slot, || current.load(Ordering::SeqCst) == me)));
    }));
    glib::spawn_future_local(glib::clone!(#[weak] note, #[weak] pick, #[strong] current, async move {
        let list = match gio::spawn_blocking(camera::found).await.unwrap_or_else(|_| Err("The camera search crashed".into())) {
            Err(e) => return note.set_label(&e),
            Ok(l) if l.is_empty() => return note.set_label("No camera is offered to apps"),
            Ok(l) => l,
        };
        if current.load(Ordering::SeqCst) == CLOSED {
            return;
        }
        let mut group: Option<gtk::ToggleButton> = None;
        for f in list {
            let b = gtk::ToggleButton::builder().label(match f.part { "back" => "Back", "front" => "Front", "wide" => "Wide", "depth" => "Depth", _ => "Close-up" }).height_request(44).width_request(84).build();
            b.set_group(group.as_ref());
            b.connect_toggled(glib::clone!(#[strong] start, #[weak] note, move |b| {
                if b.is_active() {
                    note.set_label("Starting");
                    start(f.clone());
                }
            }));
            pick.append(&b);
            if group.is_none() {
                b.set_active(true);
                group = Some(b);
            }
        }
    }));
    glib::timeout_add_local(Duration::from_millis(16), glib::clone!(#[weak] canvas, #[weak] note, #[strong] current, #[upgrade_or] glib::ControlFlow::Break, move || {
        if current.load(Ordering::SeqCst) == CLOSED {
            return glib::ControlFlow::Break;
        }
        if let Some(s) = slot.lock().unwrap().take() {
            note.set_label(&s.note);
            if s.texture.is_some() {
                *shot.borrow_mut() = s;
                canvas.queue_draw();
            }
        }
        glib::ControlFlow::Continue
    }));
    let p = with_bars(t.title, &body, &judge_bar(t));
    p.connect_hidden(move |_| current.store(CLOSED, Ordering::SeqCst));
    p
}

fn stream(f: &camera::Found, slot: &Mutex<Option<Shot>>, wanted: impl Fn() -> bool) {
    // Half size is enough for the screen and keeps the colour conversion cheap.
    let (w, h) = ((f.size.0 / 2) & !3, (f.size.1 / 2) & !1);
    let say = |note: String| *slot.lock().unwrap() = Some(Shot { note, ..Default::default() });
    let line = format!("{} ! videoscale method=nearest-neighbour ! video/x-raw,width={w},height={h} ! videoconvert n-threads=2 ! video/x-raw,format=RGBx ! fdsink fd=1", camera::pipeline(f, ""));
    let mut p = match media::Pipe::open(&line) {
        Ok(p) => p,
        Err(e) => return say(e),
    };
    let (mut n, mut since, mut fps) = (0, Instant::now(), 0.0);
    let stride = w as usize * 4;
    while wanted() {
        let mut buf = vec![0u8; stride * h as usize];
        if !p.frame(&mut buf, 8.0) {
            let e = p.finish();
            if wanted() {
                say(format!("The camera stopped: {e}"));
            }
            return;
        }
        n += 1;
        if since.elapsed().as_secs() >= 1 {
            fps = n as f64 / since.elapsed().as_secs_f64();
            (n, since) = (0, Instant::now());
        }
        let tx = gdk::MemoryTexture::new(w as i32, h as i32, gdk::MemoryFormat::R8g8b8x8, &glib::Bytes::from_owned(buf), stride);
        *slot.lock().unwrap() = Some(Shot { texture: Some(tx.upcast()), turn: f.turn, note: if fps > 0.0 { format!("{} × {}, {fps:.0} pictures per second", f.size.0, f.size.1) } else { "Starting".into() } });
    }
    p.finish();
}

// --- sound ---

fn listen(t: &'static Test) -> adw::NavigationPage {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let buttons: Rc<RefCell<Vec<gtk::Button>>> = Rc::default();
    type Job = fn() -> Result<(), String>;
    let items: [(&str, &str, &str, Job); 4] = [
        ("Left speaker", "A tone for one second", "Play", || audio::play(true, false, false)),
        ("Right speaker", "A tone for one second", "Play", || audio::play(false, true, false)),
        ("Low to high", "Listen for rattling and gaps", "Play", || audio::play(true, true, true)),
        ("Your voice", "Speak for three seconds, then listen", "Record", || audio::echo(3.0, || on_main(|| app().toast("Now playing your voice")))),
    ];
    for (title, sub, verb, job) in items {
        let r = adw::ActionRow::builder().title(title).subtitle(sub).build();
        let b = gtk::Button::builder().label(verb).valign(gtk::Align::Center).build();
        b.connect_clicked(glib::clone!(#[strong] buttons, move |_| {
            glib::spawn_future_local(glib::clone!(#[strong] buttons, async move {
                let enable = |on| buttons.borrow().iter().for_each(|b| b.set_sensitive(on));
                enable(false);
                if let Ok(Err(e)) = gio::spawn_blocking(job).await {
                    app().toast(&e);
                }
                enable(true);
            }));
        }));
        r.add_suffix(&b);
        buttons.borrow_mut().push(b);
        list.append(&r);
    }
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(12).margin_start(12).margin_end(12).build();
    body.append(&list);
    body.append(&gtk::Label::builder().label(t.what).wrap(true).xalign(0.0).css_classes(["dim-label"]).build());
    with_bars(t.title, &adw::Clamp::builder().maximum_size(640).child(&body).build(), &judge_bar(t))
}

// --- phone call ---

fn call(t: &'static Test) -> adw::NavigationPage {
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).margin_top(12).margin_start(14).margin_end(14).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for (a, b) in [("Call a number you know", "Not an emergency number"), ("Hold the phone to your ear", "Do both sides hear each other?"), ("Switch to the speaker", "Do both sides still hear each other?")] {
        list.append(&adw::ActionRow::builder().title(a).subtitle(b).build());
    }
    body.append(&list);
    let b = gtk::Button::builder().label("Open the phone app").height_request(46).build();
    b.connect_clicked(|_| {
        if let Err(e) = gio::AppInfo::launch_default_for_uri("tel:", None::<&gio::AppLaunchContext>) {
            app().toast(&format!("No phone app: {}", e.message()));
        }
    });
    body.append(&b);
    with_bars(t.title, &adw::Clamp::builder().maximum_size(640).child(&body).build(), &judge_bar(t))
}

#[cfg(test)]
mod tests {
    use super::Touch;
    #[test]
    fn a_fast_swipe_marks_the_fields_between() {
        let mut t = Touch::default();
        t.size(440.0, 880.0);
        assert_eq!(t.grid, (10, 20));
        t.down(1, 5.0, 5.0, 440.0, 880.0);
        t.moved(1, 435.0, 5.0, 440.0, 880.0);
        assert_eq!(t.left(), 190);
        t.down(2, 5.0, 100.0, 440.0, 880.0);
        assert_eq!((t.most, t.jump), (2, 430.0));
        t.moved(9, 0.0, 0.0, 440.0, 880.0); // a finger that never came down
        t.mark(-5.0, 900.0, 440.0, 880.0);
        assert_eq!(t.left(), 189);
    }
}
