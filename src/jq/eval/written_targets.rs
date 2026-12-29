//! The targets a `|=` has written since it last settled the alias table (#9946).

use super::Expr;
use alloc::vec::Vec;

/// Whether an update has written since the table last saw its writes and, where the document has
/// aliases, which targets it wrote.
///
/// Only a flush of the alias table reads the paths. Without a table, holding a copy of every
/// written path of a `..` fan-out cost more than half of the update's peak memory again (#9946).
#[derive(Default)]
pub(super) struct WrittenTargets {
    any: bool,
    paths: Vec<Expr>,
}

impl WrittenTargets {
    /// Notes a write at `path`, whose text is kept only for a `table`.
    ///
    /// The loop never reads a target again once it has written it, so the path is moved here
    /// (leaving `.`) unless the caller says it is `reread`.
    pub(super) fn note(&mut self, path: &mut Expr, table: bool, reread: bool) {
        self.any = true;
        if !table {
            return;
        }
        self.paths.push(if reread {
            path.clone()
        } else {
            core::mem::replace(path, Expr::Identity)
        });
    }

    /// Whether nothing was written since the last [`Self::clear`].
    pub(super) fn is_empty(&self) -> bool {
        !self.any
    }

    /// The targets written since the last [`Self::clear`], in order; none without a table.
    pub(super) fn paths(&self) -> &[Expr] {
        &self.paths
    }

    pub(super) fn clear(&mut self) {
        self.any = false;
        self.paths.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_without_a_table_keeps_no_path() {
        let mut path = Expr::Field("a".into());
        let mut written = WrittenTargets::default();
        assert!(written.is_empty());
        written.note(&mut path, false, false);
        assert!(!written.is_empty());
        assert_eq!(written.paths.capacity(), 0);
        assert_eq!(path, Expr::Field("a".into()));
        written.clear();
        assert!(written.is_empty());
    }

    #[test]
    fn a_table_gets_the_path_itself_or_a_copy_where_it_is_read_again() {
        let (mut a, mut b) = (Expr::Field("a".into()), Expr::Field("b".into()));
        let mut written = WrittenTargets::default();
        written.note(&mut a, true, false);
        written.note(&mut b, true, true);
        let kept = [Expr::Field("a".into()), Expr::Field("b".into())];
        assert_eq!(written.paths(), kept.as_slice());
        assert_eq!((a, b), (Expr::Identity, Expr::Field("b".into())));
        written.clear();
        assert!(written.is_empty() && written.paths().is_empty());
    }
}
