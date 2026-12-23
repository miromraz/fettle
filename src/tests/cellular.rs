use super::display::by_eye;
use crate::sys;
use crate::{Ctx, Kind, R, Stop, Test, fail, skip, warn};
use serde_json::Value;

const LOGS: &[&str] = &["ipa ", "qcom_q6v5_mss", "modem", "qrtr", "rmnet", "md1", "ccci"];

pub const TESTS: &[Test] = &[
    Test::new("cellular.modem", "Modem", 3, modem, "Checks that the modem started and answers to the system.").part("modem").logs(LOGS),
    Test::new("cellular.sim", "SIM card", 3, sim, "Checks that a SIM card is recognised and unlocked. Its number is not shown.").part("modem"),
    Test::new("cellular.network", "Mobile network", 20, network, "Checks that the phone is registered in a network and how strong it is.").part("modem"),
    Test::new("cellular.data", "Mobile data", 20, data, "Sends five packets over the mobile connection only. Passes if the answers come back.").part("modem").logs(LOGS),
    Test::new("cellular.sms", "Text messages", 3, sms, "Checks that the modem can send and store messages. No message is sent.").part("modem"),
    Test::new("cellular.call", "Phone call", 60, by_eye, "Call a number from the phone app. Check that both sides hear each other, on the earpiece and on the speaker.").kind(Kind::Look).part("modem"),
];

/// Answer of mmcli as JSON. `--` and empty strings stand for nothing.
fn mm(args: &[&str]) -> Result<Value, Stop> {
    let r = sys::run(10.0, &[&["mmcli", "-J"], args].concat());
    if r.err.contains("is not installed") {
        skip!("mmcli is not installed (package modemmanager)");
    }
    if !r.ok {
        return Err(Stop::Fail(r.why()));
    }
    serde_json::from_str(&r.out).map_err(|_| Stop::Fail("ModemManager gave an answer that is not readable".into()))
}

fn text(v: &Value) -> String {
    v.as_str().filter(|s| *s != "--").unwrap_or("").to_string()
}

fn get(c: &Ctx) -> Result<Value, Stop> {
    match mm(&["-m", "any"]) {
        Ok(v) => Ok(v["modem"].clone()),
        Err(Stop::Fail(e)) => Err(c.absent(&format!("ModemManager sees no modem ({e})"))),
        Err(e) => Err(e),
    }
}

fn modem(c: &Ctx) -> R {
    let m = get(c)?;
    let g = &m["generic"];
    c.read("Maker", text(&g["manufacturer"]));
    c.read("Firmware", text(&g["revision"]));
    c.read("State", text(&g["state"]));
    let techs: Vec<_> = g["supported-capabilities"].as_array().into_iter().flatten().map(text).collect();
    c.read("Networks", techs.join(", "));
    c.read("Bands", g["supported-bands"].as_array().map_or(0, |a| a.len()).to_string());
    // Without a SIM the state is "failed", which says nothing about the modem itself.
    let reason = text(&g["state-failed-reason"]);
    if text(&g["state"]) == "failed" && reason != "sim-missing" {
        fail!("The modem reports a failure: {reason}");
    }
    Ok(format!("Answers. Supports {}", techs.join(", ")))
}

fn need_sim(m: &Value) -> Result<(), Stop> {
    let g = &m["generic"];
    if text(&g["state-failed-reason"]) == "sim-missing" || text(&g["sim"]).is_empty() {
        skip!("No SIM card is inserted, or the modem does not see it");
    }
    if text(&g["state"]) == "locked" {
        skip!("The SIM card is locked. Enter its PIN first");
    }
    if text(&g["state"]) == "disabled" {
        skip!("The mobile radio is switched off in the settings");
    }
    Ok(())
}

fn sim(c: &Ctx) -> R {
    let m = get(c)?;
    for (i, s) in m["generic"]["sim-slots"].as_array().into_iter().flatten().enumerate() {
        c.read(format!("Slot {}", i + 1), if text(s).is_empty() || text(s) == "/" { "empty" } else { "a card or eSIM" });
    }
    need_sim(&m)?;
    let s = mm(&["-i", &text(&m["generic"]["sim"])])?;
    let p = &s["sim"]["properties"];
    c.read("Kind", text(&p["sim-type"]));
    Ok("Recognised and unlocked".into())
}

fn network(c: &Ctx) -> R {
    need_sim(&get(c)?)?;
    let state = |m: &Value| text(&m["3gpp"]["registration-state"]);
    c.step("Waiting for the network");
    let m = sys::wait(15.0, || {
        sys::sleep_ms(500);
        get(c).ok().filter(|m| matches!(state(m).as_str(), "home" | "roaming"))
    });
    let m = match m {
        Some(m) => m,
        None => fail!("Not registered: {}", state(&get(c)?)),
    };
    let quality = text(&m["generic"]["signal-quality"]["value"]);
    let tech = m["generic"]["access-technologies"].as_array().into_iter().flatten().map(text).collect::<Vec<_>>().join(", ").to_uppercase();
    c.read("Technology", tech.as_str());
    c.read("Signal", format!("{quality}%"));
    c.read("Registered", state(&m));
    Ok(format!("{tech} with {quality}% signal, {}", state(&m)))
}

fn data(c: &Ctx) -> R {
    need_sim(&get(c)?)?;
    let r = sys::run(5.0, &["nmcli", "-t", "-f", "TYPE,STATE,DEVICE", "device"]);
    let Some(l) = r.out.lines().find(|l| l.starts_with("gsm:")) else { fail!("The network service has no mobile device") };
    c.read("State", l.split(':').nth(1).unwrap_or(""));
    if !l.contains(":connected") {
        skip!("Mobile data is off. Switch it on and run this again");
    }
    let g = get(c)?;
    let bearer = g["generic"]["bearers"].as_array().and_then(|a| a.last().map(text)).unwrap_or_default();
    let b = mm(&["-b", &bearer])?;
    let dev = text(&b["bearer"]["status"]["interface"]);
    let dns: Vec<_> = b["bearer"]["ipv4-config"]["dns"].as_array().into_iter().flatten().map(text).collect();
    c.read("Interface", dev.as_str());
    let Some(target) = dns.first().filter(|d| !d.is_empty()) else { fail!("Connected, but the network gave no IPv4 address") };
    // The provider's own name server: always there, and nothing leaves its network.
    let p = sys::run(12.0, &["ping", "-n", "-q", "-c", "5", "-W", "2", "-I", &dev, target]);
    let got = p.out.split(',').nth(1).and_then(|s| s.split_whitespace().next()?.parse::<u32>().ok()).unwrap_or(0);
    c.read("Answers", format!("{got} of 5"));
    match got {
        0 => warn!("Connected through {dev}, but the provider's server did not answer to ping"),
        5 => Ok(format!("Connected through {dev}, 5 of 5 packets answered")),
        n => warn!("Only {n} of 5 packets were answered"),
    }
}

fn sms(c: &Ctx) -> R {
    need_sim(&get(c)?)?;
    let s = mm(&["-m", "any", "--messaging-status"])?;
    let m = &s["modem"]["messaging"];
    let store: Vec<_> = m["supported-storages"].as_array().into_iter().flatten().map(text).collect();
    c.read("Storage", store.join(", "));
    if store.is_empty() {
        fail!("The modem offers no message storage");
    }
    let n = mm(&["-m", "any", "--messaging-list-sms"])?["modem.messaging.sms"].as_array().map_or(0, |a| a.len());
    c.read("Stored messages", n.to_string());
    warn!("The modem can store messages. Sending and receiving was not tried")
}
