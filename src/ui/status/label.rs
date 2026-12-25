//! Fit one centered caption without wrapping into the last column.
use super::super::clip;
use crate::activity::LOW_SHORT;
use chrono::{DateTime, Local};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, PartialEq)]
pub(super) enum Action {
    Checking,
    Selected(String),
    Queued {
        next: Option<(i64, String)>,
        low_balance: bool,
    },
    Switching {
        from: String,
        to: String,
    },
}

fn timer(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

fn fit(width: usize, choices: &[&str]) -> String {
    let text = choices
        .iter()
        .find(|s| s.width() <= width)
        .unwrap_or_else(|| choices.last().unwrap());
    clip(text, width)
}

impl Action {
    pub(super) fn title(&self, project: &str) -> String {
        match self {
            Self::Selected(account) => format!("codex-relay · {account} · {project}"),
            Self::Switching { from, to } => format!("codex-relay · {from} → {to} · {project}"),
            _ => format!("codex-relay · {project}"),
        }
    }

    pub(super) fn caption(&self, width: usize, elapsed: u64) -> String {
        match self {
            Self::Checking => fit(width, &["Checking accounts", "Checking", "…"]),
            Self::Selected(account) => fit(
                width,
                &[
                    &format!("Account {account} selected"),
                    &format!("Account {account}"),
                    account,
                ],
            ),
            Self::Switching { from, to } => {
                let route = format!("{from} → {to}");
                fit(
                    width,
                    &[
                        &format!("Switching accounts · {route}"),
                        &format!("Switching {route}"),
                        &route,
                        &format!("→ {to}"),
                        to,
                    ],
                )
            }
            Self::Queued { next, low_balance } => {
                queue_label(next.as_ref(), Local::now(), width, *low_balance, elapsed)
            }
        }
    }
}

fn queue_label(
    next: Option<&(i64, String)>,
    now: DateTime<Local>,
    width: usize,
    low_balance: bool,
    elapsed: u64,
) -> String {
    let need = format!("need >{LOW_SHORT}% (5h)");
    let waiting = "Waiting for an account";
    // Show elapsed time only when we don't have a confirmed reset for this slot.
    let Some((at, account, reset)) = next.and_then(|(at, name)| {
        let reset = DateTime::from_timestamp(*at, 0)?.with_timezone(&Local);
        Some((*at, name, reset))
    }) else {
        let duration = timer(elapsed);
        let plain = format!("{waiting} · {duration}");
        let reason = if low_balance {
            format!("{waiting} · {need} · {duration}")
        } else {
            plain.clone()
        };
        return fit(
            width,
            &[&reason, &plain, &format!("Waiting · {duration}"), "Waiting"],
        );
    };
    let left = timer(at.saturating_sub(now.timestamp()).max(0) as u64);
    let time = reset.format(if reset.date_naive() == now.date_naive() {
        "%H:%M:%S"
    } else {
        "%d %b %H:%M:%S"
    });
    let full = format!("{waiting} · next reset {time} · {left}");
    let named = format!("{full} · account {account}");
    if low_balance {
        let reason = format!("{named} · {need}");
        if reason.width() <= width {
            return reason;
        }
    }
    fit(
        width,
        &[
            &named,
            &full,
            &format!("{waiting} · {left}"),
            &format!("Waiting · {left}"),
            &left,
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_uses_local_dates_and_never_goes_negative() {
        let now = Local::now();
        let later = now + chrono::Duration::seconds(90_061);
        let next = (later.timestamp(), "work".to_owned());
        let wide = queue_label(Some(&next), now, 100, true, 0);
        assert!(wide.contains(&later.format("%d %b %H:%M:%S").to_string()));
        assert!(wide.contains("25:01:01 · account work · need >5% (5h)"));
        assert_eq!(
            queue_label(Some(&next), now, 24, true, 0),
            "Waiting · 25:01:01"
        );
        let final_minute = later - chrono::Duration::seconds(23);
        assert_eq!(
            queue_label(Some(&next), final_minute, 18, false, 0),
            "Waiting · 00:23"
        );
        assert_eq!(
            queue_label(
                Some(&next),
                later + chrono::Duration::seconds(1),
                18,
                false,
                0
            ),
            "Waiting · 00:00"
        );
        assert_eq!(
            queue_label(None, now, 50, false, 62),
            "Waiting for an account · 01:02"
        );
    }

    #[test]
    fn every_caption_fits_a_split_pane() {
        for width in 0..100 {
            for action in [
                Action::Selected("very-long-profile-name".into()),
                Action::Checking,
                Action::Queued {
                    next: None,
                    low_balance: false,
                },
                Action::Queued {
                    next: None,
                    low_balance: true,
                },
                Action::Queued {
                    next: Some((Local::now().timestamp() + 450, "2".into())),
                    low_balance: true,
                },
                Action::Switching {
                    from: "1".into(),
                    to: "long-profile-name".into(),
                },
                Action::Switching {
                    from: "1".into(),
                    to: "東京".into(),
                },
            ] {
                let label = action.caption(width, 1);
                assert!(label.width() <= width && !label.contains('\x1b'));
            }
        }
    }
}
