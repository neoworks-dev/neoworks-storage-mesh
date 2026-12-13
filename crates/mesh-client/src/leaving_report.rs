//! What `mesh` says about coordinators that announced they leave: the warning
//! every command with a coordinator prints, and the report of
//! `mesh rescue-tokens`.

use mesh_client::leaving_coordinators::{RESCUE_WINDOW_SECONDS, Rescue, RescueOutcome};
use mesh_core::node_list::CoordinatorList;
use mesh_core::tokens::TokenKind;

/// The warning for a coordinator at `url` that leaves at `leaves_at`, as of
/// `now`, both in Unix seconds.
pub fn warning(url: &str, leaves_at: u64, now: u64) -> String {
    if now >= leaves_at {
        return format!(
            "warning: the coordinator {url} was due to leave {} ago; tokens held there can no longer be taken out",
            duration_text(now - leaves_at)
        );
    }
    format!(
        "warning: the coordinator {url} leaves in {}, and the tokens you hold there go with it. \
         `mesh rescue-tokens <email>` takes them out in the last {} before then: run it once a day",
        duration_text(leaves_at - now),
        duration_text(RESCUE_WINDOW_SECONDS)
    )
}

/// The warning `mesh take-tokens` prints before it takes tokens of `kind`
/// from the coordinator at `url`, if `coordinators` lists that coordinator as
/// leaving, as of `now` in Unix seconds.
///
/// Paid tokens taken from a leaving coordinator are valid for this month and
/// the next, which may end before its date does, and the balance there is lost
/// when it goes; allowance tokens are spent at their issuer alone and stop
/// working when it goes.
pub fn take_tokens_warning(
    coordinators: &CoordinatorList,
    url: &str,
    kind: TokenKind,
    now: u64,
) -> Option<String> {
    let (_, leaves_at) = coordinators
        .leaving()
        .into_iter()
        .find(|(coordinator, _)| {
            coordinator.url.trim_end_matches('/') == url.trim_end_matches('/')
        })?;
    let when = if now >= leaves_at {
        format!("was due to leave {} ago", duration_text(now - leaves_at))
    } else {
        format!("leaves in {}", duration_text(leaves_at - now))
    };
    let consequence = match kind {
        TokenKind::Allowance => {
            "allowance tokens only work at the coordinator that issued them, so these stop working when it goes"
        }
        TokenKind::Paid => {
            "tokens taken now are valid this month and the next, and what is left of your balance there is lost when it goes"
        }
    };
    Some(format!(
        "warning: the coordinator {url} {when}, and {consequence}. \
         Take tokens from a coordinator that stays; `mesh rescue-tokens <email>` takes a balance out of this one"
    ))
}

/// One line about what `rescue` did, as of `now` in Unix seconds.
pub fn rescue_line(rescue: &Rescue, now: u64) -> String {
    let url = &rescue.coordinator.url;
    let leaves_at = rescue.leaves_at;
    match &rescue.outcome {
        RescueOutcome::AlreadyLeft => format!(
            "{url} was due to leave {} ago: nothing attempted",
            duration_text(now.saturating_sub(leaves_at))
        ),
        RescueOutcome::TooEarly { balance } => format!(
            "{url} leaves in {} and holds {balance} of your tokens: they are taken in the last {}, run this once a day",
            duration_text(leaves_at.saturating_sub(now)),
            duration_text(RESCUE_WINDOW_SECONDS)
        ),
        RescueOutcome::Taken { tokens } => format!(
            "{url} leaves in {}: took {} tokens into the wallet, 0 left there",
            duration_text(leaves_at.saturating_sub(now)),
            tokens.len()
        ),
        RescueOutcome::Failed { taken, left, error } => {
            let left = match left {
                Some(left) => format!("{left} left there"),
                None => "the balance there is unknown".to_string(),
            };
            format!(
                "{url} leaves in {}: took {} tokens into the wallet, {left}: {error}; run it again",
                duration_text(leaves_at.saturating_sub(now)),
                taken.len()
            )
        }
    }
}

/// `seconds` as the biggest whole unit of days, hours or minutes.
fn duration_text(seconds: u64) -> String {
    let days = seconds / 86_400;
    if days > 0 {
        return plural(days, "day");
    }
    let hours = seconds / 3600;
    if hours > 0 {
        return plural(hours, "hour");
    }
    plural(seconds / 60, "minute")
}

fn plural(count: u64, unit: &str) -> String {
    if count == 1 {
        return format!("1 {unit}");
    }
    format!("{count} {unit}s")
}

#[cfg(test)]
mod tests {
    use mesh_core::node_list::{CoordinatorKey, ListedCoordinator};

    use super::*;

    /// A list of two coordinators, the first leaving at `leaves_at` if given.
    fn list_with_leaving(leaves_at: Option<u64>) -> CoordinatorList {
        CoordinatorList {
            version: 1,
            coordinators: vec![
                ListedCoordinator {
                    key: CoordinatorKey([1; 32]),
                    url: "https://leaving.example.org".into(),
                    leaving_at: leaves_at,
                },
                ListedCoordinator {
                    key: CoordinatorKey([2; 32]),
                    url: "https://staying.example.org".into(),
                    leaving_at: None,
                },
            ],
        }
    }

    #[test]
    fn taking_tokens_from_a_leaving_coordinator_warns_per_kind() {
        let list = list_with_leaving(Some(1_000_000 + 3 * 86_400));
        let url = "https://leaving.example.org";

        let paid = take_tokens_warning(&list, url, TokenKind::Paid, 1_000_000).unwrap();
        let allowance = take_tokens_warning(&list, url, TokenKind::Allowance, 1_000_000).unwrap();

        assert!(paid.contains("leaves in 3 days"));
        assert!(paid.contains("balance there is lost"));
        assert!(allowance.contains("leaves in 3 days"));
        assert!(allowance.contains("only work at the coordinator that issued them"));
    }

    #[test]
    fn the_warning_matches_the_url_without_a_trailing_slash() {
        let list = list_with_leaving(Some(2_000_000));

        let warning = take_tokens_warning(
            &list,
            "https://leaving.example.org/",
            TokenKind::Paid,
            1_000_000,
        );

        assert!(warning.is_some());
    }

    #[test]
    fn taking_tokens_from_a_coordinator_that_stays_does_not_warn() {
        let list = list_with_leaving(Some(2_000_000));

        let staying = take_tokens_warning(
            &list,
            "https://staying.example.org",
            TokenKind::Paid,
            1_000_000,
        );
        let unannounced = take_tokens_warning(
            &list_with_leaving(None),
            "https://leaving.example.org",
            TokenKind::Paid,
            1_000_000,
        );

        assert_eq!(staying, None);
        assert_eq!(unannounced, None);
    }

    #[test]
    fn a_date_that_has_passed_is_said_in_the_take_tokens_warning() {
        let list = list_with_leaving(Some(1_000_000));

        let warning = take_tokens_warning(
            &list,
            "https://leaving.example.org",
            TokenKind::Paid,
            1_000_000 + 2 * 86_400,
        )
        .unwrap();

        assert!(warning.contains("was due to leave 2 days ago"));
    }

    #[test]
    fn durations_are_written_in_the_biggest_whole_unit() {
        assert_eq!(duration_text(14 * 86_400 + 5), "14 days");
        assert_eq!(duration_text(86_400), "1 day");
        assert_eq!(duration_text(5 * 3600 + 59), "5 hours");
        assert_eq!(duration_text(90), "1 minute");
        assert_eq!(duration_text(10), "0 minutes");
    }

    #[test]
    fn the_warning_says_when_and_what_to_run() {
        let text = warning("https://c.example.org", 1_000_000 + 3 * 86_400, 1_000_000);

        assert!(text.contains("leaves in 3 days"));
        assert!(text.contains("mesh rescue-tokens"));
    }

    #[test]
    fn a_date_that_has_passed_says_nothing_can_be_taken() {
        let text = warning("https://c.example.org", 1_000_000, 1_000_000 + 2 * 86_400);

        assert!(text.contains("was due to leave 2 days ago"));
        assert!(text.contains("can no longer be taken out"));
    }
}
