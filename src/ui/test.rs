//! One test: result, live curve, everything it measured, and earlier results.
use crate::canvas::{Canvas, Cell, Series, colour, draw_cell, draw_chart};
use crate::{App, Change, app, look};
use adw::prelude::*;
use checkup::{Event, Kind, Status, Test};
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

pub fn row(label: &str, value: &str) -> gtk::Box {
    let b = gtk::Box::builder().spacing(12).margin_top(9).margin_bottom(9).margin_start(12).margin_end(12).build();
    let l = gtk::Label::builder().label(label).xalign(0.0).wrap(true).css_classes(["dim-label"]).build();
    let v = gtk::Label::builder().label(value).xalign(1.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Right).css_classes(["value"]).build();
    b.append(&l);
    b.append(&v);
    b
}

fn boxed() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).visible(false).build()
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).margin_top(8).visible(false).build()
}

fn when(secs: i64) -> String {
    glib::DateTime::from_unix_local(secs).and_then(|d| d.format("%-d %b, %H:%M")).map(|s| s.to_string()).unwrap_or_default()
}

pub fn page(t: &'static Test) -> adw::NavigationPage {
    let a = app();
    let mark = Canvas::new(34, 34, move |c, s, _, _| draw_cell(s, 0.0, 0.0, 34.0, app().cell(t), &c.color()));
    mark.set_valign(gtk::Align::Center);
    let verdict = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["verdict"]).build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    top.append(&mark);
    top.append(&verdict);
    let summary = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["body"]).build();
    let what = gtk::Label::builder().label(t.what).xalign(0.0).wrap(true).css_classes(["dim-label"]).build();

    let series: Rc<RefCell<Vec<Series>>> = Rc::default();
    let chart = Canvas::new(200, 132, glib::clone!(#[strong] series, move |c, s, w, h| draw_chart(c, s, w, h, &series.borrow(), 240)));
    chart.set_visible(false);
    chart.set_margin_top(6);

    let measured = boxed();
    let kernel_title = heading("Kernel errors during the test");
    let kernel = boxed();
    let past_title = heading("On other kernels");
    let past = boxed();
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(12).margin_bottom(18).margin_start(14).margin_end(14).build();
    for w in [top.upcast_ref::<gtk::Widget>(), summary.upcast_ref(), chart.upcast_ref(), measured.upcast_ref(), kernel_title.upcast_ref(), kernel.upcast_ref(), past_title.upcast_ref(), past.upcast_ref(), what.upcast_ref()] {
        body.append(w);
    }

    let run = gtk::Button::builder().css_classes(["suggested-action"]).height_request(46).hexpand(true).build();
    run.connect_clicked(move |_| {
        let a = app();
        if a.running().is_some_and(|r| r.id == t.id) {
            a.stop();
        } else if t.kind == Kind::Look {
            look::open(t);
        } else {
            a.run(vec![t]);
        }
    });
    let bar = gtk::Box::builder().css_classes(["bar"]).spacing(10).build();
    bar.append(&run);

    let fill = glib::clone!(#[weak] mark, #[weak] verdict, #[weak] summary, #[weak] measured, #[weak] kernel, #[weak] kernel_title, #[weak] past, #[weak] past_title, #[weak] run, move |a: &App| {
        mark.queue_draw();
        let cell = a.cell(t);
        let results = a.results.borrow();
        let r = results.get(t.id);
        let busy = matches!(cell, Cell::Running | Cell::Waiting);
        verdict.set_label(match cell {
            Cell::Running => "Running",
            Cell::Waiting => "Waiting for its turn",
            Cell::Idle => "Not run yet",
            Cell::Done(s) => s.label(),
        });
        run.set_label(&match cell {
            Cell::Running => "Stop".to_string(),
            _ if t.kind == Kind::Look => "Open".into(),
            Cell::Idle => format!("Run, about {} seconds", t.secs),
            _ => "Run again".into(),
        });
        run.set_sensitive(a.running().is_none() || cell == Cell::Running);
        if busy {
            return; // the page fills with live values
        }
        measured.remove_all();
        kernel.remove_all();
        past.remove_all();
        let mut text = String::new();
        if let Some(r) = &r {
            text = r.outcome.summary.clone();
            if let Some(k) = results.regressed(t.id) {
                text += &format!("\n\nThis worked on {k}.");
            }
            for (k, v) in &r.readings {
                measured.append(&row(k, v));
            }
            measured.append(&row("Tested", &if r.ms > 0 { format!("{}, took {:.1} s", when(r.time), r.ms as f64 / 1000.0) } else { when(r.time) }));
            for m in &r.outcome.kernel {
                kernel.append(&row(m, ""));
            }
        }
        summary.set_label(&text);
        summary.set_visible(!text.is_empty());
        for (k, r) in results.earlier(t.id) {
            let b = row(&k, r.outcome.status.label());
            if let Some(l) = b.last_child().and_downcast::<gtk::Label>() {
                let c = colour(r.outcome.status);
                let attrs = gtk::pango::AttrList::new();
                let ch = |v: f32| (v * 65535.0) as u16;
                attrs.insert(gtk::pango::AttrColor::new_foreground(ch(c.red()), ch(c.green()), ch(c.blue())));
                l.set_attributes(Some(&attrs));
                l.set_tooltip_text(Some(&r.outcome.summary));
            }
            past.append(&b);
        }
        measured.set_visible(r.is_some());
        kernel.set_visible(kernel.first_child().is_some());
        kernel_title.set_visible(kernel.is_visible());
        past.set_visible(past.first_child().is_some());
        past_title.set_visible(past.is_visible());
    });
    fill(&a);
    let started = std::cell::Cell::new(false);
    a.watch(&body, move |c| match c {
        Change::Queue => {
            let running = app().running().is_some_and(|r| r.id == t.id);
            if running && !started.get() {
                series.borrow_mut().clear();
                chart.set_visible(false);
                measured.remove_all();
                measured.set_visible(false);
                kernel_title.set_visible(false);
                kernel.set_visible(false);
                summary.set_visible(false);
            }
            started.set(running);
            fill(&app());
        }
        Change::Report(x, e) if x.id == t.id => match e {
            Event::Step(s) => {
                summary.set_label(s);
                summary.set_visible(true);
            }
            Event::Reading(k, v) => {
                measured.append(&row(k, v));
                measured.set_visible(true);
            }
            Event::Sample(name, y) => {
                let mut v = series.borrow_mut();
                let i = v.iter().position(|s| s.name == *name).unwrap_or_else(|| {
                    v.push(Series { name: name.clone(), points: Default::default() });
                    v.len() - 1
                });
                v[i].points.push_back(*y);
                if v[i].points.len() > 240 {
                    v[i].points.pop_front();
                }
                drop(v);
                chart.set_visible(true);
                chart.queue_draw();
            }
            Event::Done(_) => {}
        },
        Change::Report(..) => {}
    });

    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&adw::Clamp::builder().maximum_size(640).child(&body).build()).build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&adw::HeaderBar::new());
    view.add_bottom_bar(&bar);
    view.set_bottom_bar_style(adw::ToolbarStyle::Raised);
    adw::NavigationPage::builder().title(t.title).child(&view).build()
}

/// Two buttons with which a person judges a test. Closes the page.
pub fn judge_bar(t: &'static Test) -> gtk::Box {
    let bar = gtk::Box::builder().css_classes(["bar"]).spacing(10).homogeneous(true).build();
    for (text, class, s, says) in [("Broken", "destructive-action", Status::Fail, "Judged as broken"), ("Works", "suggested-action", Status::Pass, "Judged as working")] {
        let b = gtk::Button::builder().label(text).css_classes([class]).height_request(46).build();
        b.connect_clicked(move |_| {
            let a = app();
            a.judge(t.id, s, says);
            a.nav.pop();
        });
        bar.append(&b);
    }
    bar
}
