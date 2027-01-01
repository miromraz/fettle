//! Values of the running phone, twice a second, and the motion sensors as they come.
use crate::canvas::{Canvas, Series, draw_chart};
use adw::prelude::*;
use fettle::sys::{self, num, read};
use gtk::glib;
use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

struct Card {
    root: gtk::Box,
    now: gtk::Label,
    chart: Canvas,
    data: Rc<RefCell<Vec<Series>>>,
    keep: usize,
}

impl Card {
    fn new(title: &str, lines: &[&str], keep: usize) -> Card {
        let data = Rc::new(RefCell::new(lines.iter().map(|l| Series { name: l.to_string(), points: Default::default() }).collect::<Vec<_>>()));
        let chart = Canvas::new(120, 96, glib::clone!(#[strong] data, move |c, s, w, h| draw_chart(c, s, w, h, &data.borrow(), keep)));
        let now = gtk::Label::builder().xalign(1.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["value"]).build();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build());
        head.append(&now);
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["card", "block"]).visible(false).build();
        root.append(&head);
        root.append(&chart);
        Card { root, now, chart, data, keep }
    }
    fn push(&self, values: &[f64], text: &str) {
        for (s, v) in self.data.borrow_mut().iter_mut().zip(values) {
            s.points.push_back(*v);
            if s.points.len() > self.keep {
                s.points.pop_front();
            }
        }
        self.root.set_visible(true);
        self.now.set_label(text);
        self.chart.queue_draw();
    }
}

fn first(dir: &str, f: impl Fn(&PathBuf) -> bool) -> Option<PathBuf> {
    sys::list(dir, "").into_iter().find(f)
}

/// Busy share of all cores since the last call.
fn load(old: &mut (i64, i64)) -> Option<f64> {
    let l = read("/proc/stat")?;
    let v: Vec<i64> = l.lines().next()?.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let (all, idle) = (v.iter().take(8).sum::<i64>(), v.get(3)? + v.get(4)?);
    let share = 100.0 * (1.0 - (idle - old.1) as f64 / ((all - old.0).max(1)) as f64);
    let known = old.0 > 0;
    *old = (all, idle);
    known.then_some(share)
}

pub fn page() -> adw::NavigationPage {
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_top(10).margin_bottom(18).margin_start(12).margin_end(12).build();
    let card = |t: &str, l: &[&str], keep| {
        let c = Card::new(t, l, keep);
        body.append(&c.root);
        c
    };
    let cpu = card("Processor load", &["%"], 120);
    let policies: Vec<_> = sys::list("/sys/devices/system/cpu/cpufreq", "policy");
    let names: Vec<String> = policies.iter().map(|p| format!("cores {}", sys::name(p).trim_start_matches("policy"))).collect();
    let clock = card("Processor clock", &names.iter().map(String::as_str).collect::<Vec<_>>(), 120);
    let gpu = card("Graphics clock", &["MHz"], 120);
    let heat = card("Warmest sensor", &["°C"], 120);
    let power = card("Battery", &["W"], 120);
    let accel = card("Motion", &["x", "y", "z"], 150);
    let gyro = card("Rotation", &["x", "y", "z"], 150);
    let mag = card("Magnetic field", &["x", "y", "z"], 150);
    let air = card("Air pressure", &["hPa"], 150);
    let light = card("Light", &["lux"], 150);

    let gpu_dir = first("/sys/class/devfreq", |p| sys::name(p).contains("gpu"));
    let battery = first("/sys/class/power_supply", |p| read(p.join("type")).as_deref() == Some("Battery"));
    let mut last = (0, 0);
    let mut tick = move || {
        if let Some(l) = load(&mut last) {
            cpu.push(&[l], &format!("{l:.0}%"));
        }
        let f: Vec<f64> = policies.iter().filter_map(|p| num(p.join("scaling_cur_freq"))).map(|f| f as f64 / 1e3).collect();
        if !f.is_empty() {
            clock.push(&f, &(f.iter().map(|x| format!("{x:.0}")).collect::<Vec<_>>().join(" · ") + " MHz"));
        }
        if let Some(f) = gpu_dir.as_ref().and_then(|d| num(d.join("cur_freq"))).map(|f| f as f64 / 1e6) {
            gpu.push(&[f], &format!("{f:.0} MHz"));
        }
        if let Some((n, t)) = fettle::tests::soc::zones().into_iter().filter_map(|z| Some((z.0, z.1?))).max_by(|a, b| a.1.total_cmp(&b.1)) {
            heat.push(&[t], &format!("{t:.0} °C, {}", n.trim_end_matches("-thermal")));
        }
        if let Some(b) = &battery {
            let g = |f: &str| num(b.join(f)).map(|v| v as f64 / 1e6);
            if let (Some(v), Some(i)) = (g("voltage_now").filter(|v| *v > 0.0), g("current_now")) {
                let watts = v * i;
                let status = read(b.join("status")).map_or(String::new(), |s| format!(" · reports {}", s.to_lowercase()));
                power.push(&[watts], &format!("{watts:+.2} W{status}"));
            } else {
                power.now.set_label("No reading");
            }
        }
    };
    tick();

    // Sensors stream in a thread for as long as the page is open.
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<(String, Vec<f32>)>();
    std::thread::spawn(glib::clone!(#[strong] stop, move || {
        let Ok(mut p) = sys::spawn(&[&fettle::engine(), "motion"], Stdio::null(), Stdio::piped(), Stdio::null()) else { return };
        for line in BufReader::new(p.0.stdout.take().unwrap()).lines().map_while(Result::ok) {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if let Ok(v) = serde_json::from_str(&line) {
                let _ = tx.send(v);
            }
        }
        // It sees the closed pipe and switches the sensors off.
        sys::wait(1.0, || p.0.try_wait().ok().flatten());
    }));
    let sensors = move || {
        for (kind, v) in rx.try_iter() {
            let v: Vec<f64> = v.into_iter().map(f64::from).collect();
            let xyz = |c: &Card, unit: &str| {
                // The Pixel sends six numbers, the three axes first.
                if v.len() >= 3 {
                    c.push(&v[..3], &format!("{:.1} · {:.1} · {:.1} {unit}", v[0], v[1], v[2]));
                }
            };
            match kind.as_str() {
                "accel" => xyz(&accel, "m/s²"),
                "gyro" => xyz(&gyro, "rad/s"),
                "mag" => xyz(&mag, "µT"),
                "pressure" => air.push(&v[..1], &format!("{:.1} hPa", v[0])),
                _ => light.push(&v[..1], &format!("{:.0} lux", v[0])),
            }
        }
    };

    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&adw::Clamp::builder().maximum_size(640).child(&body).build()).build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let page = adw::NavigationPage::builder().title("Live values").child(&view).build();
    let weak = page.downgrade();
    let mut n = 0u32;
    glib::timeout_add_local(Duration::from_millis(50), move || {
        if weak.upgrade().is_none() {
            stop.store(true, Ordering::Relaxed);
            return glib::ControlFlow::Break;
        }
        sensors();
        n += 1;
        if n % 10 == 0 {
            tick();
        }
        glib::ControlFlow::Continue
    });
    page
}
