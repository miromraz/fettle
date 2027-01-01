//! Fettle for the phone screen. Tests run in the engine's processes; this program only shows them.
mod canvas;
mod home;
mod live;
mod look;
mod test;

use adw::prelude::*;
use canvas::Cell;
use fettle::{Cancel, Event, Kind, Outcome, Status, Test, store};
use gtk::{gdk, gio, glib};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

pub const ID: &str = "io.github.miromraz.Fettle";

const CSS: &str = "
.hero { font-size: 46px; font-weight: 800; letter-spacing: -1.5px; }
.block { padding: 11px 12px 12px 12px; border-radius: 12px; }
.block label { font-weight: 600; }
.legend { font-size: 12px; }
.mark { padding: 2px 3px 2px 0; }
.verdict { font-size: 24px; font-weight: 700; }
.value { font-feature-settings: 'tnum'; }
.bar { padding: 10px 14px; }
.dark-page { background: #000; color: #fff; }
.hint { background: rgba(0,0,0,.72); color: #fff; border-radius: 999px; padding: 8px 16px; font-weight: 600; }
";

/// What changed, told to every page on screen.
pub enum Change<'a> {
    /// The queue moved: a test started, ended, or the run is over.
    Queue,
    /// A running test reported something.
    Report(&'static Test, &'a Event),
}

type Watcher = (glib::WeakRef<gtk::Widget>, Rc<dyn Fn(&Change)>);

pub struct App {
    pub window: adw::ApplicationWindow,
    pub nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    pub results: RefCell<store::Results>,
    /// Tests of the current run; the first one is running.
    pub queue: RefCell<Vec<&'static Test>>,
    cancel: RefCell<Cancel>,
    watchers: RefCell<Vec<Watcher>>,
}

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

pub fn app() -> Rc<App> {
    APP.with(|a| a.get().expect("the window exists").clone())
}

/// Run something on the main thread, from any thread.
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    glib::MainContext::default().invoke(f);
}

impl App {
    /// Call `f` on every change for as long as `w` lives.
    pub fn watch(&self, w: &impl IsA<gtk::Widget>, f: impl Fn(&Change) + 'static) {
        self.watchers.borrow_mut().push((w.upcast_ref::<gtk::Widget>().downgrade(), Rc::new(f)));
    }

    fn tell(&self, c: &Change) {
        self.watchers.borrow_mut().retain(|w| w.0.upgrade().is_some());
        // A watcher may open a page, which adds watchers.
        let all: Vec<_> = self.watchers.borrow().iter().map(|w| w.1.clone()).collect();
        all.iter().for_each(|f| f(c));
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    pub fn cell(&self, t: &Test) -> Cell {
        match self.queue.borrow().iter().position(|q| q.id == t.id) {
            Some(0) => Cell::Running,
            Some(_) => Cell::Waiting,
            None => self.results.borrow().get(t.id).map_or(Cell::Idle, |r| Cell::Done(r.outcome.status)),
        }
    }

    pub fn running(&self) -> Option<&'static Test> {
        self.queue.borrow().first().copied()
    }

    pub fn run(&self, tests: Vec<&'static Test>) {
        if self.running().is_some() || tests.is_empty() {
            return;
        }
        *self.queue.borrow_mut() = tests.clone();
        let cancel = Cancel::default();
        *self.cancel.borrow_mut() = cancel.clone();
        self.tell(&Change::Queue);
        std::thread::spawn(move || {
            for t in tests {
                if cancel.is_cancelled() {
                    break;
                }
                fettle::run(t, &cancel, |e| {
                    let e = e.clone();
                    on_main(move || app().tell(&Change::Report(t, &e)));
                });
                on_main(|| {
                    let a = app();
                    *a.results.borrow_mut() = store::Results::load();
                    if !a.queue.borrow().is_empty() {
                        a.queue.borrow_mut().remove(0);
                    }
                    a.tell(&Change::Queue);
                });
            }
            on_main(|| {
                let a = app();
                a.queue.borrow_mut().clear();
                a.tell(&Change::Queue);
            });
        });
    }

    pub fn stop(&self) {
        self.cancel.borrow().cancel();
    }

    /// Store what a person decided about a test.
    pub fn judge(&self, id: &str, status: Status, summary: &str) {
        store::save(id, &Outcome { status, summary: summary.into(), kernel: vec![] }, &[], 0);
        *self.results.borrow_mut() = store::Results::load();
        self.tell(&Change::Queue);
    }

    pub fn open(&self, t: &'static Test) {
        self.nav.push(&test::page(t));
    }
}

/// Tests a full run does by itself.
pub fn automatic() -> impl Iterator<Item = &'static Test> {
    fettle::all().iter().copied().filter(|t| !matches!(t.kind, Kind::Hands | Kind::Look))
}

/// About how long these tests take.
pub fn minutes(tests: impl Iterator<Item = &'static Test>) -> String {
    let s: u32 = tests.map(|t| t.secs).sum();
    if s < 90 { format!("about {} seconds", s.div_ceil(5) * 5) } else { format!("about {} minutes", (s + 30) / 60) }
}

fn actions(a: &Rc<App>) {
    let add = |name: &str, f: fn(&App)| {
        let act = gio::SimpleAction::new(name, None);
        act.connect_activate(move |_, _| f(&app()));
        a.window.add_action(&act);
    };
    add("copy", |a| {
        a.window.clipboard().set_text(&store::report(&a.results.borrow()));
        a.toast("Report copied");
    });
    add("save", |a| {
        let text = store::report(&a.results.borrow());
        let ask = gtk::FileDialog::builder().initial_name(format!("fettle-{}.md", fettle::sys::kernel())).build();
        ask.save(Some(&a.window), gio::Cancellable::NONE, move |file| {
            let Ok(file) = file else { return };
            match file.replace_contents(text.as_bytes(), None, false, gio::FileCreateFlags::NONE, gio::Cancellable::NONE) {
                Ok(_) => app().toast("Report saved"),
                Err(e) => app().toast(&format!("Could not save the report: {e}")),
            }
        });
    });
    add("live", |a| a.nav.push(&live::page()));
    add("run-quiet", |a| a.run(automatic().filter(|t| t.kind == Kind::Auto).collect()));
    add("run-failed", |a| {
        let bad: Vec<_> = automatic().filter(|t| matches!(a.cell(t), Cell::Done(Status::Fail | Status::Warn))).collect();
        if bad.is_empty() {
            a.toast("No test has failed");
        }
        a.run(bad);
    });
    add("run-new", |a| {
        let new: Vec<_> = automatic().filter(|t| a.cell(t) == Cell::Idle).collect();
        if new.is_empty() {
            a.toast("Every test has run");
        }
        a.run(new);
    });
}

fn build(gtk_app: &adw::Application) {
    if let Some(w) = gtk_app.active_window() {
        w.present();
        return;
    }
    mark("build");
    let css = gtk::CssProvider::new();
    css.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(&gdk::Display::default().unwrap(), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

    let nav = adw::NavigationView::new();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&nav));
    let window = adw::ApplicationWindow::builder().application(gtk_app).title("Fettle").default_width(392).default_height(800).width_request(320).height_request(294).content(&toasts).build();
    let a = Rc::new(App {
        window,
        nav,
        toasts,
        results: RefCell::new(store::Results::load()),
        queue: RefCell::default(),
        cancel: RefCell::default(),
        watchers: RefCell::default(),
    });
    APP.with(|x| x.set(a.clone()).ok());
    actions(&a);
    a.nav.add(&home::page(&a));
    // Closing the window ends a running test, which then restores what it changed.
    a.window.connect_close_request(|_| {
        app().stop();
        glib::Propagation::Proceed
    });
    a.window.connect_realize(|w| {
        let once = std::cell::Cell::new(false);
        w.frame_clock().unwrap().connect_after_paint(move |_| {
            if !once.replace(true) {
                mark("first frame");
            }
        });
    });
    mark("window built");
    // For screenshots and shortcuts: open one page directly.
    match std::env::var("FETTLE_PAGE").as_deref() {
        Ok("live") => a.nav.push(&live::page()),
        Ok(id) => {
            if let Some(t) = id.strip_prefix("open:").and_then(fettle::find) {
                look::open(t);
            } else if let Some(t) = fettle::find(id) {
                a.open(t);
            } else if fettle::GROUPS.iter().any(|g| g.0 == id) {
                a.nav.push(&home::group(fettle::GROUPS.iter().find(|g| g.0 == id).unwrap()));
            }
        }
        Err(_) => {}
    }
    a.window.present();
}

/// Print how long it took from the start of the process to the first finished frame.
/// With FETTLE_TIMING set: how long after the start of the program it got this far.
fn mark(what: &str) {
    if std::env::var_os("FETTLE_TIMING").is_some() {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let start = stat.rsplit(')').next().and_then(|s| s.split_whitespace().nth(19)?.parse::<i64>().ok()).unwrap_or(0) * 10;
        eprintln!("{what} {} ms after the start", fettle::sys::clock_ms(libc::CLOCK_BOOTTIME) - start);
    }
}

fn main() -> glib::ExitCode {
    mark("main");
    let a = adw::Application::builder().application_id(ID).build();
    a.connect_startup(|_| mark("toolkit ready"));
    a.connect_activate(build);
    a.set_accels_for_action("window.close", &["<Control>q"]);
    a.run()
}
