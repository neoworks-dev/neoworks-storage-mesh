//! The arithmetic behind the dashboard's estimated returns: a price per TB
//! and month, times a number of bytes, and which class a speed reaches.

use mesh_core::prices::{ClassRule, PriceTable};
use mesh_core::tokens::MICROTOKENS_PER_TOKEN;

/// The bytes in a TB, as prices count them.
const BYTES_PER_TB: u128 = 1_000_000_000_000;

/// What `bytes` of pieces earn in a month at `tokens_per_tb_month`, in
/// millionths of a token, rounded down. A TB is 10^12 bytes.
pub(crate) fn microtokens_per_month(tokens_per_tb_month: u64, bytes: u64) -> u64 {
    // Both factors are below 2^64 and the token factor is 10^6, so the
    // product fits in 128 bits unless the bytes and the price are both
    // absurd; saturating then only caps an estimate.
    let microtokens = u128::from(tokens_per_tb_month)
        .saturating_mul(u128::from(MICROTOKENS_PER_TOKEN))
        .saturating_mul(u128::from(bytes))
        / BYTES_PER_TB;
    u64::try_from(microtokens).unwrap_or(u64::MAX)
}

/// The most demanding class of `table` that a node uploading at
/// `bits_per_second` reaches by speed, assuming it is up and passes audits as
/// much as the class asks. `None` when the table has no class for the speed.
pub(crate) fn class_by_speed(table: &PriceTable, bits_per_second: u64) -> Option<&ClassRule> {
    // The rules run from the most demanding to the least, so the first one
    // the speed meets is the best class.
    table
        .rules
        .iter()
        .find(|rule| bits_per_second >= rule.min_bits_per_second)
}

#[cfg(test)]
mod tests {
    use mesh_core::prices::NodeClass;

    use super::*;

    #[test]
    fn the_best_class_the_speed_allows_is_chosen() {
        let table = PriceTable::starting(0);

        let at =
            |megabits: u64| class_by_speed(&table, megabits * 1_000_000).map(|rule| rule.class);

        assert_eq!(at(25), Some(NodeClass::Archive));
        assert_eq!(at(49), Some(NodeClass::Archive));
        assert_eq!(at(50), Some(NodeClass::Standard));
        assert_eq!(at(999), Some(NodeClass::Standard));
        assert_eq!(at(1_000), Some(NodeClass::Fast));
    }

    #[test]
    fn a_table_without_a_class_for_the_speed_has_none() {
        let mut table = PriceTable::starting(0);
        table.rules.retain(|rule| rule.min_bits_per_second > 0);

        assert!(class_by_speed(&table, 1_000_000).is_none());
    }

    #[test]
    fn a_tb_earns_the_price() {
        assert_eq!(
            microtokens_per_month(5_333, 1_000_000_000_000),
            5_333_000_000
        );
    }

    #[test]
    fn a_part_of_a_tb_earns_its_share() {
        // 500 GB at 5,333 tokens per TB is 2,666.5 tokens.
        assert_eq!(microtokens_per_month(5_333, 500_000_000_000), 2_666_500_000);
        // A byte is a fraction of a millionth of a token, which rounds down.
        assert_eq!(microtokens_per_month(5_333, 1), 0);
    }

    #[test]
    fn nothing_earns_nothing() {
        assert_eq!(microtokens_per_month(5_333, 0), 0);
        assert_eq!(microtokens_per_month(0, 1_000_000_000_000), 0);
    }

    #[test]
    fn absurd_numbers_cap_instead_of_wrapping() {
        assert_eq!(microtokens_per_month(u64::MAX, u64::MAX), u64::MAX);
    }
}
