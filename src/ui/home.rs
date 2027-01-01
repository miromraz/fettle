//! The first page: the whole phone at a glance, one block per part, one cell per test.
use crate::canvas::{Canvas, Cell, draw_cell};
use crate::{App, Change, app, automatic, minutes};
use adw::prelude::*;
use fettle::{Event, GROUPS, Kind, Status, Test, all, device, sys};
use gtk::{gio, glib};
use std::rc::Rc;

const SIDE: f32 = 13.0;
const GAP: f32 = 4.0;

pub fn tests(group: &str) -> Vec<&'static Test> {
    all().iter().copied().filter(|t| t.group() == group).collect()
}

/// The cells of one group, wrapped to the width it gets.
fn cells(list: Vec<&'static Test>) -> Canvas {
    let per_row = 8;
    let rows = list.len().div_ceil(per_row).max(1) as f32;
    let w = per_row as f32 * (SIDE + GAP) - GAP;
    Canvas::new(w as i32, (rows * (SIDE + GAP) - GAP) as i32, move |c, s, _, _| {
        let (fg, a) = (c.color(), app());
        for (i, t) in list.iter().enumerate() {
            let (x, y) = ((i % per_row) as f32, (i / per_row) as f32);
            draw_cell(s, x * (SIDE + GAP), y * (SIDE + GAP), SIDE, a.cell(t), &fg);
        }
    })
}

fn count(a: &App, list: &[&'static Test], f: impl Fn(Cell) -> bool) -> usize {
    list.iter().filter(|t| f(a.cell(t))).count()
}

/// A group in words, for screen readers and the group page.
pub fn summary(a: &App, list: &[&'static Test]) -> String {
    let n = |s| count(a, list, |c| c == Cell::Done(s));
    let mut parts = Vec::new();
    for (s, word) in [(Status::Pass, "work"), (Status::Warn, "partly"), (Status::Fail, "broken"), (Status::Skip, "not testable now")] {
        if n(s) > 0 {
            parts.push(format!("{} {word}", n(s)));
        }
    }
    if parts.is_empty() { "not tested yet".into() } else { parts.join(", ") }
}

fn block(a: &App, key: &'static (&str, &str)) -> gtk::Button {
    let list = tests(key.0);
    let title = gtk::Label::builder().label(key.1).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
    let strip = cells(list.clone());
    strip.set_halign(gtk::Align::Start);
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 9);
    inner.append(&title);
    inner.append(&strip);
    let b = gtk::Button::builder().child(&inner).css_classes(["card", "block"]).hexpand(true).build();
    b.connect_clicked(move |_| app().nav.push(&group(key)));
    let say = glib::clone!(#[weak] b, move |a: &App| {
        b.update_property(&[gtk::accessible::Property::Label(&format!("{}: {}", key.1, summary(a, &tests(key.0))))]);
    });
    say(a);
    a.watch(&strip.clone(), move |c| {
        if matches!(c, Change::Queue) {
            strip.queue_draw();
            say(&app());
        }
    });
    b
}

/// One entry of the legend: the cell and how many there are.
fn legend(s: Status, word: &str) -> (gtk::Box, gtk::Label) {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let c = Canvas::new(13, 13, move |c, sn, _, _| draw_cell(sn, 0.0, 0.0, 13.0, Cell::Done(s), &c.color()));
    c.set_valign(gtk::Align::Center);
    c.set_accessible_role(gtk::AccessibleRole::Presentation);
    let n = gtk::Label::builder().css_classes(["legend", "value"]).build();
    n.set_tooltip_text(Some(word));
    b.append(&c);
    b.append(&n);
    (b, n)
}

pub fn page(a: &Rc<App>) -> adw::NavigationPage {
    let big = gtk::Label::builder().css_classes(["hero", "value"]).valign(gtk::Align::Baseline).build();
    let of = gtk::Label::builder().css_classes(["title-3"]).valign(gtk::Align::Baseline).xalign(0.0).hexpand(true).wrap(true).build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    top.append(&big);
    top.append(&of);
    // Large letters take a second line.
    let marks = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).min_children_per_line(2).max_children_per_line(4).column_spacing(2).halign(gtk::Align::Start).build();
    let words = [(Status::Pass, "work"), (Status::Warn, "partly"), (Status::Fail, "broken"), (Status::Skip, "no result")];
    let counts: Vec<_> = words.iter().map(|(s, w)| {
        let (b, l) = legend(*s, w);
        marks.append(&gtk::FlowBoxChild::builder().child(&b).focusable(false).css_classes(["mark"]).build());
        (*s, *w, l)
    }).collect();
    let hero = gtk::Box::new(gtk::Orientation::Vertical, 6);
    hero.append(&top);
    hero.append(&marks);
    hero.set_margin_start(4);

    let grid = gtk::Grid::builder().row_spacing(8).column_spacing(8).column_homogeneous(true).build();
    let blocks: Vec<_> = GROUPS.iter().filter(|g| !tests(g.0).is_empty()).map(|g| block(a, g)).collect();
    let arrange = glib::clone!(#[weak] grid, move |columns: usize| {
        for (i, b) in blocks.iter().enumerate() {
            if b.parent().is_some() {
                grid.remove(b);
            }
            // The last one fills its row.
            let wide = if i + 1 == blocks.len() { columns - i % columns } else { 1 };
            grid.attach(b, (i % columns) as i32, (i / columns) as i32, wide as i32, 1);
        }
    });
    arrange(2);
    // A screen held sideways, as on the Gemini.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::parse("min-width: 720sp").unwrap());
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(16).margin_top(6).margin_bottom(14).margin_start(12).margin_end(12).build();
    body.append(&hero);
    body.append(&grid);
    let clamp = adw::Clamp::builder().maximum_size(640).child(&body).build();
    wide.add_setter(&clamp, "maximum-size", Some(&1100.to_value()));
    wide.connect_apply(glib::clone!(#[strong] arrange, move |_| arrange(4)));
    wide.connect_unapply(move |_| arrange(2));
    a.window.add_breakpoint(wide);
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build();

    // Bottom bar: start, or what is going on now.
    let menu = gio::Menu::new();
    menu.append(Some("Only quiet tests, screen stays on"), Some("win.run-quiet"));
    menu.append(Some("Only what has not run yet"), Some("win.run-new"));
    menu.append(Some("Only what failed"), Some("win.run-failed"));
    let start = adw::SplitButton::builder().label("Test everything").menu_model(&menu).css_classes(["suggested-action"]).direction(gtk::ArrowType::Up).hexpand(true).height_request(46).dropdown_tooltip("More ways to run").build();
    start.connect_clicked(|_| app().run(automatic().collect()));
    let now = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["heading"]).build();
    let step = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["dim-label", "caption"]).build();
    let bar = gtk::ProgressBar::builder().hexpand(true).margin_top(6).build();
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
    text.append(&now);
    text.append(&step);
    text.append(&bar);
    let stop = gtk::Button::builder().label("Stop").valign(gtk::Align::Center).css_classes(["pill"]).build();
    stop.connect_clicked(|b| {
        b.set_sensitive(false);
        app().stop();
    });
    let busy = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    busy.append(&text);
    busy.append(&stop);
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).css_classes(["bar"]).vhomogeneous(true).build();
    stack.add_named(&start, Some("start"));
    stack.add_named(&busy, Some("busy"));

    let title = adw::WindowTitle::new(&device::model(), &format!("{} · Linux {}", device::soc(), sys::kernel()));
    let head = adw::HeaderBar::builder().title_widget(&title).build();
    let live = gtk::Button::builder().label("Live").tooltip_text("Live values").action_name("win.live").build();
    head.pack_start(&live);
    let more = gio::Menu::new();
    more.append(Some("Copy report"), Some("win.copy"));
    more.append(Some("Save report"), Some("win.save"));
    head.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").tooltip_text("Report").menu_model(&more).build());
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&head);
    view.add_bottom_bar(&stack);
    view.set_bottom_bar_style(adw::ToolbarStyle::Raised);

    let total = std::cell::Cell::new(0);
    let refresh = move |a: &App| {
        let list = all();
        let n = |s| count(a, list, |c| c == Cell::Done(s));
        let tested: usize = [Status::Pass, Status::Warn, Status::Fail, Status::Skip].into_iter().map(n).sum();
        if tested == 0 && a.running().is_none() {
            big.set_label(&list.len().to_string());
            of.set_label(&format!("tests, {}", minutes(automatic())));
        } else {
            big.set_label(&n(Status::Pass).to_string());
            of.set_label(&format!("of {} work", list.len()));
        }
        marks.set_visible(tested > 0);
        for (s, w, l) in &counts {
            l.set_label(&format!("{} {w}", n(*s)));
        }
        match a.running() {
            Some(t) => {
                let left = a.queue.borrow().len();
                total.set(total.get().max(left));
                stack.set_visible_child_name("busy");
                now.set_label(t.title);
                step.set_label(&format!("{} left", left - 1));
                bar.set_fraction(1.0 - left as f64 / total.get() as f64);
            }
            None => {
                total.set(0);
                stop.set_sensitive(true);
                stack.set_visible_child_name("start");
            }
        }
    };
    refresh(a);
    let step2 = view.clone();
    let steps = text.last_child().and_then(|b| b.prev_sibling()).and_downcast::<gtk::Label>().unwrap();
    a.watch(&step2, move |c| match c {
        Change::Queue => refresh(&app()),
        Change::Report(_, Event::Step(s)) => steps.set_label(s),
        _ => {}
    });
    adw::NavigationPage::builder().title("Fettle").tag("home").child(&view).build()
}

/// The tests of one group with their results.
pub fn group(g: &'static (&str, &str)) -> adw::NavigationPage {
    let a = app();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).valign(gtk::Align::Start).build();
    let tests = tests(g.0);
    for t in tests.iter().copied() {
        let row = adw::ActionRow::builder().title(t.title).activatable(true).use_markup(false).subtitle_lines(3).build();
        let mark = Canvas::new(20, 20, move |c, s, _, _| draw_cell(s, 0.0, 0.0, 20.0, app().cell(t), &c.color()));
        mark.set_valign(gtk::Align::Center);
        row.add_prefix(&mark);
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.connect_activated(move |_| app().open(t));
        let fill = glib::clone!(#[weak] row, #[weak] mark, move |a: &App| {
            mark.queue_draw();
            let r = a.results.borrow().get(t.id);
            row.set_subtitle(&match (a.cell(t), r) {
                (Cell::Running, _) => "Running…".into(),
                (Cell::Waiting, _) => "Waiting".into(),
                (_, Some(r)) => r.outcome.summary,
                _ if t.kind == Kind::Hands => "Needs your hands".into(),
                _ if t.kind == Kind::Look => "Needs your eyes or ears".into(),
                _ => "Not run".into(),
            });
        });
        fill(&a);
        a.watch(&row, move |c| match c {
            Change::Queue => fill(&app()),
            Change::Report(..) => {}
        });
        list.append(&row);
    }
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_top(12).margin_bottom(18).margin_start(12).margin_end(12).build();
    body.append(&list);
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&adw::Clamp::builder().maximum_size(640).child(&body).build()).build();
    let title = adw::WindowTitle::new(g.1, &summary(&a, &tests));
    let head = adw::HeaderBar::builder().title_widget(&title).build();
    let auto: Vec<_> = tests.iter().copied().filter(|t| !matches!(t.kind, Kind::Hands | Kind::Look)).collect();
    let run = gtk::Button::builder().label(format!("Test these, {}", minutes(auto.iter().copied()))).css_classes(["suggested-action"]).height_request(46).sensitive(a.running().is_none()).build();
    run.connect_clicked(move |_| app().run(auto.clone()));
    let bar = gtk::Box::builder().css_classes(["bar"]).build();
    run.set_hexpand(true);
    bar.append(&run);
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&head);
    view.add_bottom_bar(&bar);
    view.set_bottom_bar_style(adw::ToolbarStyle::Raised);
    a.watch(&view, move |c| {
        if matches!(c, Change::Queue) {
            let a = app();
            title.set_subtitle(&summary(&a, &tests));
            run.set_sensitive(a.running().is_none());
        }
    });
    adw::NavigationPage::builder().title(g.1).child(&view).build()
}
