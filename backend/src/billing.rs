//! Billing summary, ported from `services/billing_service.py`.
//!
//! Self-hosted installs (`SELF_HOST=true`, the default) are never metered:
//! every task is allowed and nothing is downscaled. A hosted install reads the
//! plan row and the month's minute ledger, exactly like the Python service.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Timelike, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::config::Config;

pub const PAID_PLAN_STATUSES: [&str; 2] = ["active", "trialing"];
/// Short side, in pixels, of the clips each plan receives.
pub const FULL_HD_SHORT_SIDE: i64 = 1080;
pub const HD_SHORT_SIDE: i64 = 720;
pub const SCHEDULING_PLANS: [&str; 2] = ["scale", "team"];
pub const LIVE_CLIPPING_PLANS: [&str; 2] = ["scale", "team"];
/// Periods longer than this are annual; their allowance still resets monthly.
pub const MAX_MONTHLY_PERIOD_DAYS: i64 = 32;

#[derive(Debug, Clone, Default)]
struct BillingRow {
    name: Option<String>,
    plan: String,
    subscription_status: String,
    subscription_provider: Option<String>,
    seat_limit: Option<i64>,
    billing_period_start: Option<DateTime<Utc>>,
    billing_period_end: Option<DateTime<Utc>>,
    trial_ends_at: Option<DateTime<Utc>>,
    cancel_at: Option<DateTime<Utc>>,
    legacy_hd: bool,
}

/// The `users` billing columns, in `load_user_billing_row` order.
type UserBillingTuple = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<bool>,
);

/// The `teams` billing columns, in `load_team_billing_row` order.
type TeamBillingTuple = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

fn normalized(value: Option<String>, fallback: &str) -> String {
    value
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Whether this row may spend its plan allowance. Stripe keeps `past_due`
/// access while it retries the invoice.
pub fn grants_paid_access(plan: &str, status: &str, provider: Option<&str>) -> bool {
    let plan = plan.to_ascii_lowercase();
    if !["pro", "scale", "team"].contains(&plan.as_str()) {
        return false;
    }
    let status = status.to_ascii_lowercase();
    if PAID_PLAN_STATUSES.contains(&status.as_str()) {
        return true;
    }
    status == "past_due" && provider.is_some_and(|p| p.eq_ignore_ascii_case("stripe"))
}

/// Minutes charged for a source video: every started minute counts.
pub fn source_minutes(duration_seconds: Option<f64>) -> i64 {
    match duration_seconds {
        Some(seconds) if seconds > 0.0 => (seconds / 60.0).ceil() as i64,
        _ => 0,
    }
}

/// `_plan_limit`: a cap for the plan only while the subscription is entitled.
fn plan_limit(
    plan: &str,
    status: &str,
    provider: Option<&str>,
    default: i64,
    pro: i64,
    scale: i64,
    team: i64,
) -> i64 {
    let entitled = PAID_PLAN_STATUSES.contains(&status.to_ascii_lowercase().as_str())
        || (status.eq_ignore_ascii_case("past_due")
            && provider.is_some_and(|p| p.eq_ignore_ascii_case("stripe")));
    if !entitled {
        return default;
    }
    match plan.to_ascii_lowercase().as_str() {
        "team" => team,
        "scale" => scale,
        "pro" => pro,
        _ => default,
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let first_next = NaiveDate::from_ymd_opt(next_year, next_month, 1).expect("a valid date");
    first_next.pred_opt().expect("a valid date").day()
}

fn add_months(moment: DateTime<Utc>, months: i64) -> DateTime<Utc> {
    let total = moment.month0() as i64 + months;
    let year = moment.year() + (total.div_euclid(12)) as i32;
    let month = total.rem_euclid(12) as u32 + 1;
    let day = moment.day().min(days_in_month(year, month));
    NaiveDate::from_ymd_opt(year, month, day)
        .expect("a clamped date stays valid")
        .and_hms_nano_opt(
            moment.hour(),
            moment.minute(),
            moment.second(),
            moment.nanosecond(),
        )
        .expect("the copied time is valid")
        .and_utc()
}

fn month_window(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
        .expect("a valid month start")
        .and_hms_opt(0, 0, 0)
        .expect("a valid midnight")
        .and_utc();
    let end = add_months(start, 1) - Duration::microseconds(1);
    (start, end)
}

fn usage_window(
    period_start: Option<DateTime<Utc>>,
    period_end: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let (Some(period_start), Some(period_end)) = (period_start, period_end) else {
        return month_window(now);
    };
    if (period_end - period_start).num_days() <= MAX_MONTHLY_PERIOD_DAYS {
        return (period_start, period_end);
    }

    let mut months = (now.year() - period_start.year()) as i64 * 12 + now.month() as i64
        - period_start.month() as i64;
    let mut start = add_months(period_start, months);
    if start > now {
        months -= 1;
        start = add_months(period_start, months);
    }
    let end = add_months(period_start, months + 1).min(period_end);
    (start, end)
}

async fn load_user_billing_row(pool: &PgPool, user_id: &str) -> BillingRow {
    let row: Result<Option<UserBillingTuple>, sqlx::Error> = sqlx::query_as(
        r#"SELECT plan, subscription_status, subscription_provider,
                      billing_period_start, billing_period_end, trial_ends_at,
                      subscription_cancel_at, legacy_hd
               FROM users WHERE id = $1"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await;

    match row {
        Ok(Some((
            plan,
            status,
            provider,
            period_start,
            period_end,
            trial_ends_at,
            cancel_at,
            legacy_hd,
        ))) => BillingRow {
            plan: normalized(plan, "free"),
            subscription_status: normalized(status, "inactive"),
            subscription_provider: provider.map(|p| p.to_ascii_lowercase()),
            billing_period_start: period_start,
            billing_period_end: period_end,
            trial_ends_at,
            cancel_at,
            legacy_hd: legacy_hd.unwrap_or(false),
            ..BillingRow::default()
        },
        _ => {
            let (start, end) = month_window(Utc::now());
            BillingRow {
                plan: "free".to_string(),
                subscription_status: "inactive".to_string(),
                billing_period_start: Some(start),
                billing_period_end: Some(end),
                ..BillingRow::default()
            }
        }
    }
}

async fn load_team_billing_row(
    pool: &PgPool,
    team_id: &str,
    config: &Config,
) -> Result<BillingRow, sqlx::Error> {
    let row: Option<TeamBillingTuple> = sqlx::query_as(
        r#"SELECT name, plan, subscription_status, subscription_provider,
                      seat_limit, billing_period_start, billing_period_end,
                      subscription_cancel_at
               FROM teams WHERE id = $1"#,
    )
    .bind(team_id)
    .fetch_optional(pool)
    .await?;

    let Some((name, plan, status, provider, seat_limit, period_start, period_end, cancel_at)) = row
    else {
        return Err(sqlx::Error::RowNotFound);
    };

    Ok(BillingRow {
        name,
        plan: normalized(plan, "free"),
        subscription_status: normalized(status, "inactive"),
        subscription_provider: provider.map(|p| p.to_ascii_lowercase()),
        seat_limit: Some(seat_limit.unwrap_or(config.team_included_seats).max(1)),
        billing_period_start: period_start,
        billing_period_end: period_end,
        trial_ends_at: None,
        cancel_at,
        legacy_hd: false,
    })
}

async fn count_usage(
    pool: &PgPool,
    user_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    team_id: Option<&str>,
) -> Result<(i64, i64), sqlx::Error> {
    let row: (i64, i64) = if let Some(team_id) = team_id {
        sqlx::query_as(
            r#"SELECT COUNT(*), COALESCE(SUM(minutes), 0)
               FROM minute_usage_events
               WHERE team_id = $1 AND created_at >= $2 AND created_at <= $3
                 AND refunded_at IS NULL"#,
        )
        .bind(team_id)
        .bind(start)
        .bind(end)
        .fetch_one(pool)
        .await?
    } else {
        sqlx::query_as(
            r#"SELECT COUNT(*), COALESCE(SUM(minutes), 0)
               FROM minute_usage_events
               WHERE user_id = $1 AND team_id IS NULL AND created_at >= $2
                 AND created_at <= $3 AND refunded_at IS NULL"#,
        )
        .bind(user_id)
        .bind(start)
        .bind(end)
        .fetch_one(pool)
        .await?
    };
    Ok(row)
}

async fn count_member_usage(
    pool: &PgPool,
    team_id: &str,
    user_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    let row: (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*), COALESCE(SUM(minutes), 0)
           FROM minute_usage_events
           WHERE team_id = $1 AND user_id = $2 AND created_at >= $3
             AND created_at <= $4 AND refunded_at IS NULL"#,
    )
    .bind(team_id)
    .bind(user_id)
    .bind(start)
    .bind(end)
    .fetch_one(pool)
    .await?;
    Ok(row.1)
}

/// `(monthly_minute_limit, monthly_ai_edit_limit)` for a team member; owners
/// are never subject to per-member caps.
async fn load_member_limits(
    pool: &PgPool,
    team_id: &str,
    user_id: &str,
) -> Result<(Option<i64>, Option<i64>), sqlx::Error> {
    let row: Option<(Option<String>, Option<i32>, Option<i32>)> = sqlx::query_as(
        r#"SELECT role, monthly_minute_limit, monthly_ai_edit_limit
           FROM team_members WHERE team_id = $1 AND user_id = $2"#,
    )
    .bind(team_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    Ok(match row {
        Some((role, minute_limit, ai_limit)) => {
            let is_owner = role
                .as_deref()
                .map(|role| role.eq_ignore_ascii_case("owner"))
                .unwrap_or(false);
            if is_owner {
                (None, None)
            } else {
                (minute_limit.map(i64::from), ai_limit.map(i64::from))
            }
        }
        None => (None, None),
    })
}

fn team_minute_limit_for_seats(config: &Config, seat_limit: Option<i64>) -> i64 {
    if config.team_plan_minute_limit <= 0 {
        return 0;
    }
    let seats = seat_limit
        .unwrap_or(config.team_included_seats)
        .max(config.team_included_seats);
    let extra_seats = (seats - config.team_included_seats).max(0);
    config.team_plan_minute_limit + extra_seats * config.team_extra_seat_minute_limit
}

/// `GET /tasks/billing/summary` for the caller's workspace.
pub async fn get_usage_summary(
    pool: &PgPool,
    config: &Config,
    user_id: &str,
    team_id: Option<&str>,
) -> Result<Value, sqlx::Error> {
    if !config.monetization_enabled {
        let mut summary = Map::new();
        summary.insert("monetization_enabled".into(), json!(false));
        summary.insert(
            "workspace_type".into(),
            json!(if team_id.is_some() {
                "team"
            } else {
                "personal"
            }),
        );
        summary.insert("team_id".into(), json!(team_id));
        summary.insert("plan".into(), json!("self_host"));
        summary.insert("max_youtube_duration_seconds".into(), Value::Null);
        summary.insert("max_upload_duration_seconds".into(), Value::Null);
        summary.insert(
            "max_upload_bytes".into(),
            json!(config.max_video_upload_bytes),
        );
        summary.insert("subscription_status".into(), json!("inactive"));
        summary.insert("subscription_provider".into(), Value::Null);
        summary.insert("period_start".into(), Value::Null);
        summary.insert("period_end".into(), Value::Null);
        summary.insert("usage_count".into(), json!(0));
        summary.insert("usage_limit".into(), Value::Null);
        summary.insert("remaining".into(), Value::Null);
        summary.insert("usage_minutes".into(), json!(0));
        summary.insert("minute_limit".into(), Value::Null);
        summary.insert("remaining_minutes".into(), Value::Null);
        summary.insert("output_short_side".into(), Value::Null);
        summary.insert("legacy_hd".into(), json!(false));
        summary.insert("can_schedule_posts".into(), json!(true));
        summary.insert("can_clip_live".into(), json!(true));
        summary.insert("can_create_task".into(), json!(true));
        summary.insert("upgrade_required".into(), json!(false));
        summary.insert("reason".into(), Value::Null);

        if let Some(team_id) = team_id {
            if let Ok(team_row) = load_team_billing_row(pool, team_id, config).await {
                summary.insert("team_name".into(), json!(team_row.name));
                summary.insert("seat_limit".into(), json!(team_row.seat_limit));
                summary.insert("included_seats".into(), json!(config.team_included_seats));
            }
        }
        return Ok(Value::Object(summary));
    }

    let row = if let Some(team_id) = team_id {
        load_team_billing_row(pool, team_id, config).await?
    } else {
        load_user_billing_row(pool, user_id).await
    };
    let now = Utc::now();
    let (start, end) = usage_window(row.billing_period_start, row.billing_period_end, now);
    let (usage_count, usage_minutes) = count_usage(pool, user_id, start, end, team_id).await?;

    let plan = row.plan.clone();
    let status = row.subscription_status.clone();
    let provider = row.subscription_provider.clone();
    let mut is_paid = grants_paid_access(&plan, &status, provider.as_deref());
    if team_id.is_some() && plan != "team" {
        is_paid = false;
    }

    let max_duration = plan_limit(
        &plan,
        &status,
        provider.as_deref(),
        config.max_video_duration,
        config.pro_youtube_max_video_duration,
        config.scale_youtube_max_video_duration,
        config.team_youtube_max_video_duration,
    );
    let max_upload_bytes = plan_limit(
        &plan,
        &status,
        provider.as_deref(),
        config.max_video_upload_bytes,
        config.pro_max_video_upload_bytes,
        config.scale_max_video_upload_bytes,
        config.team_max_video_upload_bytes,
    );

    let mut common = Map::new();
    common.insert("monetization_enabled".into(), json!(true));
    common.insert(
        "workspace_type".into(),
        json!(if team_id.is_some() {
            "team"
        } else {
            "personal"
        }),
    );
    common.insert("team_id".into(), json!(team_id));
    common.insert("plan".into(), json!(plan));
    common.insert("max_youtube_duration_seconds".into(), json!(max_duration));
    common.insert("max_upload_duration_seconds".into(), json!(max_duration));
    common.insert(
        "plan_max_duration_seconds".into(),
        json!({
            "pro": config.pro_youtube_max_video_duration,
            "scale": config.scale_youtube_max_video_duration,
        }),
    );
    common.insert("max_upload_bytes".into(), json!(max_upload_bytes));
    common.insert("subscription_status".into(), json!(status));
    common.insert("subscription_provider".into(), json!(provider));
    common.insert("period_start".into(), json!(start));
    common.insert("period_end".into(), json!(end));
    common.insert("trial_ends_at".into(), json!(row.trial_ends_at));
    common.insert("cancel_at".into(), json!(row.cancel_at));
    common.insert("usage_count".into(), json!(usage_count));
    common.insert("usage_minutes".into(), json!(usage_minutes));
    if team_id.is_some() {
        common.insert("team_name".into(), json!(row.name));
        common.insert("seat_limit".into(), json!(row.seat_limit));
        common.insert("included_seats".into(), json!(config.team_included_seats));
    }

    if !is_paid {
        common.insert("usage_limit".into(), json!(0));
        common.insert("remaining".into(), json!(0));
        common.insert("minute_limit".into(), json!(0));
        common.insert("remaining_minutes".into(), json!(0));
        common.insert("output_short_side".into(), json!(HD_SHORT_SIDE));
        common.insert("legacy_hd".into(), json!(false));
        common.insert("can_schedule_posts".into(), json!(false));
        common.insert("can_clip_live".into(), json!(false));
        common.insert("can_create_task".into(), json!(false));
        common.insert("upgrade_required".into(), json!(true));
        common.insert(
            "reason".into(),
            json!(if team_id.is_some() {
                "Start a Team subscription to process videos in this team workspace."
            } else {
                "Choose a paid plan to process videos."
            }),
        );
        return Ok(Value::Object(common));
    }

    let plan_name = common
        .get("plan")
        .and_then(Value::as_str)
        .unwrap_or("free")
        .to_string();
    let minute_limit = if plan_name == "team" {
        team_minute_limit_for_seats(config, row.seat_limit)
    } else {
        match plan_name.as_str() {
            "pro" => config.pro_plan_minute_limit,
            "scale" => config.scale_plan_minute_limit,
            "team" => config.team_plan_minute_limit,
            _ => 0,
        }
    };
    let unlimited = minute_limit <= 0;
    let remaining_minutes = if unlimited {
        None
    } else {
        Some((minute_limit - usage_minutes).max(0))
    };
    let team_exhausted = remaining_minutes.is_some_and(|remaining| remaining <= 0);

    let mut member_minute_limit = None;
    let mut member_usage_minutes = None;
    let mut member_remaining_minutes = None;
    let mut member_limit_reached = false;
    if let Some(team_id) = team_id {
        let (limit, _) = load_member_limits(pool, team_id, user_id).await?;
        member_minute_limit = limit;
        if let Some(limit) = limit {
            let used = count_member_usage(pool, team_id, user_id, start, end).await?;
            member_usage_minutes = Some(used);
            let remaining = (limit - used).max(0);
            member_remaining_minutes = Some(remaining);
            member_limit_reached = remaining <= 0;
        }
    }

    let can_create = !team_exhausted && !member_limit_reached;
    let billing_interval = match (row.billing_period_start, row.billing_period_end) {
        (Some(start), Some(end)) if (end - start).num_days() > MAX_MONTHLY_PERIOD_DAYS => "year",
        _ => "month",
    };
    let legacy_hd = plan_name == "pro" && row.legacy_hd;
    let full_hd = plan_name != "pro" || legacy_hd;
    let reason: Option<String> = if team_exhausted {
        Some(if team_id.is_some() {
            "Your team has used this month's pooled video minutes. Add seats to increase the monthly allowance."
                .to_string()
        } else {
            "You've used this month's video minutes.".to_string()
        })
    } else if member_limit_reached {
        Some(match member_minute_limit {
            Some(0) => "Video generation is currently paused for your seat by a team admin."
                .to_string(),
            limit => format!(
                "You've reached your monthly team limit of {} minutes ({} min used). Ask a team admin to raise your limit.",
                limit.unwrap_or(0),
                member_usage_minutes.unwrap_or(0)
            ),
        })
    } else {
        None
    };

    common.insert("billing_interval".into(), json!(billing_interval));
    common.insert("usage_limit".into(), Value::Null);
    common.insert("remaining".into(), Value::Null);
    common.insert(
        "minute_limit".into(),
        if unlimited {
            Value::Null
        } else {
            json!(minute_limit)
        },
    );
    common.insert("remaining_minutes".into(), json!(remaining_minutes));
    common.insert(
        "output_short_side".into(),
        json!(if full_hd {
            FULL_HD_SHORT_SIDE
        } else {
            HD_SHORT_SIDE
        }),
    );
    common.insert("legacy_hd".into(), json!(legacy_hd));
    common.insert(
        "can_schedule_posts".into(),
        json!(SCHEDULING_PLANS.contains(&plan_name.as_str())),
    );
    common.insert(
        "can_clip_live".into(),
        json!(LIVE_CLIPPING_PLANS.contains(&plan_name.as_str())),
    );
    common.insert("can_create_task".into(), json!(can_create));
    common.insert("upgrade_required".into(), json!(team_exhausted));
    common.insert("reason".into(), json!(reason));
    if team_id.is_some() {
        common.insert("member_minute_limit".into(), json!(member_minute_limit));
        common.insert("member_usage_minutes".into(), json!(member_usage_minutes));
        common.insert(
            "member_remaining_minutes".into(),
            json!(member_remaining_minutes),
        );
        common.insert("member_limit_reached".into(), json!(member_limit_reached));
    }

    Ok(Value::Object(common))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::default()
    }

    #[test]
    fn paid_access_needs_an_entitled_plan() {
        assert!(grants_paid_access("pro", "active", None));
        assert!(grants_paid_access("scale", "trialing", None));
        assert!(grants_paid_access("pro", "past_due", Some("stripe")));
        assert!(!grants_paid_access("pro", "past_due", Some("apple")));
        assert!(!grants_paid_access("free", "active", None));
        assert!(!grants_paid_access("pro", "canceled", None));
    }

    #[test]
    fn plan_limits_require_entitlement() {
        let cfg = config();
        assert_eq!(
            plan_limit("pro", "active", None, 5400, 7200, 10800, 10800),
            cfg.pro_youtube_max_video_duration
        );
        assert_eq!(
            plan_limit("free", "active", None, 5400, 7200, 10800, 10800),
            5400
        );
        assert_eq!(
            plan_limit("pro", "canceled", None, 5400, 7200, 10800, 10800),
            5400
        );
    }

    #[test]
    fn source_minutes_round_up_a_started_minute() {
        assert_eq!(source_minutes(None), 0);
        assert_eq!(source_minutes(Some(0.0)), 0);
        assert_eq!(source_minutes(Some(1.0)), 1);
        assert_eq!(source_minutes(Some(60.0)), 1);
        assert_eq!(source_minutes(Some(60.1)), 2);
    }

    #[test]
    fn month_windows_start_on_the_first_and_end_on_the_last_microsecond() {
        let now = NaiveDate::from_ymd_opt(2026, 2, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc();
        let (start, end) = month_window(now);
        assert_eq!(start.to_string(), "2026-02-01 00:00:00 UTC");
        assert_eq!(end.to_string(), "2026-02-28 23:59:59.999999 UTC");
    }

    #[test]
    fn monthly_periods_use_their_own_window() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 10)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        let end = NaiveDate::from_ymd_opt(2026, 2, 10)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        let now = NaiveDate::from_ymd_opt(2026, 1, 20)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        assert_eq!(usage_window(Some(start), Some(end), now), (start, end));
    }

    #[test]
    fn team_minute_limits_add_extra_seats() {
        let cfg = config();
        assert_eq!(team_minute_limit_for_seats(&cfg, None), 3600);
        assert_eq!(team_minute_limit_for_seats(&cfg, Some(5)), 3600 + 2 * 900);
        let unlimited = Config {
            team_plan_minute_limit: 0,
            ..config()
        };
        assert_eq!(team_minute_limit_for_seats(&unlimited, Some(9)), 0);
    }
}
