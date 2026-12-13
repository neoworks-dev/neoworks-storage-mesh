//! The arithmetic behind the dashboard's estimated returns: a price per TB
//! and month, times a number of bytes.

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

#[cfg(test)]
mod tests {
    use super::*;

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
