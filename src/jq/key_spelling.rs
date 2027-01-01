//! Lets a yq `path` query report an integer-spelled key as the document writes it (#10106).
//!
//! A `path` names the key `0x1F` by its value, `31`, as yq's does (#2801). A write that is resolved
//! to the paths of the nodes it selects needs the key itself: `31` names another one. [`noting`]
//! tells whether a query met such a key, and [`keeping`] runs it with the key's text in the path.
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
    use std::cell::Cell;

    thread_local! {
        static KEEPS: Cell<bool> = const { Cell::new(false) };
        static MET: Cell<bool> = const { Cell::new(false) };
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

    /// `run`, and whether it put a respelled key in a path.
    pub fn noting<R>(run: impl FnOnce() -> R) -> (R, bool) {
        MET.with(|met| met.set(false));
        let result = run();
        (result, MET.with(Cell::get))
    }

    /// Notes a respelled key, and answers whether the path takes its text.
    pub(crate) fn keeps_respelled() -> bool {
        MET.with(|met| met.set(true));
        KEEPS.with(Cell::get)
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    /// `run`, as without `std` no text is kept.
    pub fn keeping<R>(run: impl FnOnce() -> R) -> R {
        run()
    }

    /// `run`, as without `std` no key is noted.
    pub fn noting<R>(run: impl FnOnce() -> R) -> (R, bool) {
        (run(), false)
    }

    /// Without `std` a path takes the key's value.
    pub(crate) fn keeps_respelled() -> bool {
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
