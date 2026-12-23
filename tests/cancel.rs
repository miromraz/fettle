//! In a file of its own: a cancel is for the whole process.
use checkup::sys;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn a_cancel_waits_until_the_settings_are_back() {
    sys::unwind_on_signal();
    let mut back = String::new();
    let body = catch_unwind(AssertUnwindSafe(|| {
        let _back = sys::Guard(|| back = sys::run(5.0, &["echo", "back"]).out);
        unsafe { libc::raise(libc::SIGTERM) };
    }));
    assert!(body.is_ok() && back == "back\n", "{back:?}");
    assert!(catch_unwind(sys::checkpoint).is_err());
}
