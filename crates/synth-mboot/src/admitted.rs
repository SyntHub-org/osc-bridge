//! The firmwares whose return to the maker's firmware is proven on a real device, one
//! `sum, version, identity, date` a line in `admitted.tsv`.

use std::sync::OnceLock;

use crate::Admitted;

const LIST: &str = include_str!("admitted.tsv");

/// The firmwares admitted.
pub fn admitted() -> &'static [Admitted] {
    static ADMITTED: OnceLock<Vec<Admitted>> = OnceLock::new();
    ADMITTED.get_or_init(|| {
        LIST.lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                Some(Admitted {
                    sha256: fields.next()?,
                    version: fields.next()?,
                    identity: fields.next()?,
                    date: fields.next()?,
                })
            })
            .collect()
    })
}
