//! Command line of Fettle. The app runs the same tests through `fettle exec`.
use fettle::{Cancel, Event, GROUPS, Kind, Status, all, exec, find, run, store};
use std::io::{IsTerminal, Write};
use std::process::ExitCode;

const HELP: &str = "\
Fettle tests every part of a phone running mainline Linux.

  fettle list              all tests
  fettle run [NAME...]     run tests, or whole groups such as `gpu`. Without a name:
                            every test that needs no person
  fettle report            the latest results as Markdown

Options for run:
  --quiet-only              leave out sound, vibration, lights and sleep
  --json                    one JSON object per line instead of text

Exit status: 0 if nothing failed, 1 if a test failed, 2 for a wrong command.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let by_pkexec = std::env::var_os("PKEXEC_UID").is_some();
    if matches!(words[..], ["list"] | ["report"]) {
        // End quietly when the reader has seen enough, as in `fettle list | head`.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    match words[..] {
        [w, ..] if by_pkexec && w != "exec" => usage("Only single tests run with the rights of the password"),
        // What the app and `run` start: one test in this process.
        ["exec", id] => match find(id) {
            // The password was given for the tests that need it, not for anything else.
            Some(t) if by_pkexec && !t.root && t.needs.is_empty() => usage(&format!("`{id}` does not need administrator rights")),
            Some(t) => {
                if by_pkexec {
                    // Without it the next test asks for the password again, nothing worse.
                    let _ = fettle::keep_rights();
                }
                exec(t);
                ExitCode::SUCCESS
            }
            None => usage(&format!("There is no test `{id}`")),
        },
        // The same for the app, which cannot ask for the password itself.
        ["ask", id] => match find(id) {
            Some(t) => {
                fettle::ask(t);
                ExitCode::SUCCESS
            }
            None => usage(&format!("There is no test `{id}`")),
        },
        ["motion"] => match fettle::motion() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        // Helper of the camera and video tests, which run as the user.
        ["pipe", line] if !by_pkexec => match fettle::gst::run(line) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("ERROR: {e}");
                ExitCode::FAILURE
            }
        },
        ["list"] => {
            for (key, title) in GROUPS {
                println!("\n{title}");
                for t in all().iter().filter(|t| t.group() == *key) {
                    let note = match t.kind {
                        Kind::Auto => "",
                        Kind::Loud => "sound, light or vibration",
                        Kind::Dark => "screen off",
                        Kind::Hands => "needs your hands",
                        Kind::Look => "in the app only",
                    };
                    println!("  {:<20} {:<32} {note}", t.id, t.title);
                }
            }
            ExitCode::SUCCESS
        }
        ["report"] => {
            print!("{}", store::report(&store::Results::load()));
            ExitCode::SUCCESS
        }
        ["run", ref rest @ ..] => run_some(rest),
        ["-h" | "--help" | "help"] | [] => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => usage("Unknown command"),
    }
}

fn usage(msg: &str) -> ExitCode {
    eprintln!("{msg}\n\n{HELP}");
    ExitCode::from(2)
}

fn run_some(args: &[&str]) -> ExitCode {
    let (opts, names): (Vec<&str>, Vec<&str>) = args.iter().partition(|a| a.starts_with("--"));
    if let Some(o) = opts.iter().find(|o| !["--json", "--quiet-only"].contains(o)) {
        return usage(&format!("Unknown option {o}"));
    }
    let (json, quiet) = (opts.contains(&"--json"), opts.contains(&"--quiet-only"));
    if let Some(n) = names.iter().find(|n| !all().iter().any(|t| t.id == **n || t.group() == **n)) {
        return usage(&format!("There is no test or group `{n}` for this phone"));
    }
    let picked: Vec<_> = all()
        .iter()
        .filter(|t| names.contains(&t.id) || (names.is_empty() || names.contains(&t.group())) && !matches!(t.kind, Kind::Hands | Kind::Look))
        .filter(|t| !quiet || t.kind == Kind::Auto)
        .collect();
    store::Results::load(); // turns a note left by a crash into a result
    let live = std::io::stderr().is_terminal() && !json;
    let mut failed = false;
    for t in picked {
        let mut readings = Vec::new();
        let o = run(t, &Cancel::default(), |e| {
            if json {
                let mut v = e.to_json();
                v["test"] = t.id.into();
                println!("{v}");
            }
            match e {
                Event::Step(s) if live => eprint!("\r\x1b[K{}: {s}", t.title),
                Event::Step(s) if t.kind == Kind::Hands && !json => println!("       {s}"),
                Event::Reading(k, v) => readings.push(format!("         {k}: {v}")),
                _ => {}
            }
        });
        let Some(o) = o else { continue };
        failed |= o.status == Status::Fail;
        if live {
            eprint!("\r\x1b[K");
        }
        if !json {
            let mark = match o.status {
                Status::Pass => "works ",
                Status::Warn => "partly",
                Status::Fail => "FAILED",
                Status::Skip => "skip  ",
            };
            println!("{mark} {:<20} {}", t.id, o.summary);
            // One test was asked for: show what it measured.
            if names.len() == 1 && names[0] == t.id {
                readings.iter().chain(&o.kernel.iter().map(|k| format!("         kernel: {k}")).collect::<Vec<_>>()).for_each(|r| println!("{r}"));
            }
        }
        let _ = std::io::stdout().flush();
    }
    ExitCode::from(failed as u8)
}
