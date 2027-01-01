//! Lets a yq `path` query report an integer-spelled key as the document writes it (#10106).
//!
//! A `path` names the key `0x1F` by its value, `31`, as yq's does (#2801). A write that is resolved
//! to the paths of the nodes it selects needs the key itself: `31` names another one. [`noting`]
//! tells which such keys a query met, and [`keeping`] runs it with the key's text in the path.
//!
//! `std` only, like `tostring_style`: without `std` every key is reported by its value.

pub(crate) use imp::keeps_respelled;
pub use imp::{keeping, noting};

/// Whether `text`, a key that reads as an integer, is not that integer's decimal text (`0x1F`,
/// `0o17`, `01`, `+5`, `1_0`, `-0`).
pub(crate) fn is_respelled(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.bytes().all(|byte| byte.is_ascii_digit()) || (digits.starts_with('0') && text != "0")
}

#[cfg(feature = "std")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;

    thread_local! {
        static KEEPS: Cell<bool> = const { Cell::new(false) };
        static MET: RefCell<BTreeSet<i64>> = const { RefCell::new(BTreeSet::new()) };
    }

    /// Restores [`KEEPS`] when dropped.
    struct Restore(bool);

    impl Drop for Restore {
        fn drop(&mut self) {
            KEEPS.with(|keeps| keeps.set(self.0));
        }
    }

    /// `run` with each respelled key in a path as its text.
    pub fn keeping<R>(run: impl FnOnce() -> R) -> R {
        let _restore = Restore(KEEPS.with(|keeps| keeps.replace(true)));
        run()
    }

    /// `run`, and the values of the respelled keys it met, selected or not.
    pub fn noting<R>(run: impl FnOnce() -> R) -> (R, BTreeSet<i64>) {
        MET.with(|met| met.borrow_mut().clear());
        let result = run();
        (result, MET.with(RefCell::take))
    }

    /// Notes a respelled key of the value `value`, and answers whether the path takes its text.
    pub(crate) fn keeps_respelled(value: i64) -> bool {
        MET.with(|met| met.borrow_mut().insert(value));
        KEEPS.with(Cell::get)
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use alloc::collections::BTreeSet;

    /// `run`, as without `std` no text is kept.
    pub fn keeping<R>(run: impl FnOnce() -> R) -> R {
        run()
    }

    /// `run`, as without `std` no key is noted.
    pub fn noting<R>(run: impl FnOnce() -> R) -> (R, BTreeSet<i64>) {
        (run(), BTreeSet::new())
    }

    /// Without `std` a path takes the key's value.
    pub(crate) fn keeps_respelled(_value: i64) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_decimal_text_is_not_respelled() {
        for text in ["0", "7", "31", "-3", "100"] {
            assert!(!is_respelled(text), "{text}");
        }
        for text in ["0x1F", "0o17", "01", "+5", "1_0", "-0", "-01", "00"] {
            assert!(is_respelled(text), "{text}");
        }
    }
}
