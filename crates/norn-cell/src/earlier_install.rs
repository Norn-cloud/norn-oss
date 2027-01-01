use std::cell::Cell;

thread_local! {
    static EARLIER: Cell<bool> = const { Cell::new(false) };
}

struct Before(bool);

impl Drop for Before {
    fn drop(&mut self) {
        EARLIER.set(self.0);
    }
}

pub(crate) fn earlier_install_checks() -> bool {
    EARLIER.get()
}

pub fn with_earlier_install_checks<T>(install: impl FnOnce() -> T) -> T {
    let _before = Before(EARLIER.replace(true));
    install()
}
