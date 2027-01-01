//! Work that runs by the clock: every so often, or at the moments a cron expression names.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};

/// A cron expression of six fields: second, minute, hour, day of month, month, day of week.
/// A moment matches when every field does. Days of the week are 0-7 (both ends Sunday) or
/// their English three-letter names; months 1-12 or their names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    seconds: u64,
    minutes: u64,
    hours: u64,
    days_of_month: u64,
    months: u64,
    days_of_week: u64,
}

const MONTHS: &[&str] = &["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
const DAYS: &[&str] = &["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

impl Cron {
    /// `None` for `-`, which switches a job off.
    pub fn parse(expression: &str) -> Result<Option<Self>, String> {
        let expression = expression.trim();
        if expression == "-" {
            return Ok(None);
        }
        let fields: Vec<&str> = expression.split_whitespace().collect();
        if fields.len() != 6 {
            return Err(format!("cron expression '{expression}' must have 6 fields, has {}", fields.len()));
        }
        let field = |index: usize, min: u32, max: u32, names: &[&str], name_base: u32| {
            parse_field(fields[index], min, max, names, name_base)
                .map_err(|problem| format!("cron expression '{expression}': {problem}"))
        };
        let mut days_of_week = field(5, 0, 7, DAYS, 0)?;
        if days_of_week & (1 << 7) != 0 {
            days_of_week = (days_of_week & !(1 << 7)) | 1;
        }
        Ok(Some(Self {
            seconds: field(0, 0, 59, &[], 0)?,
            minutes: field(1, 0, 59, &[], 0)?,
            hours: field(2, 0, 23, &[], 0)?,
            days_of_month: field(3, 1, 31, &[], 0)?,
            months: field(4, 1, 12, MONTHS, 1)?,
            days_of_week,
        }))
    }

    /// The first matching moment after `after`, in the same clock; `None` when there is none
    /// within eight years (the 31st of February).
    pub fn next_after(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        let start = after.with_nanosecond(0)? + chrono::Duration::seconds(1);
        let mut date = start.date();
        let mut from = Some(start.time());
        for _ in 0..(366 * 8) {
            if self.matches_date(date)
                && let Some(time) = self.first_time(from.unwrap_or(NaiveTime::MIN))
            {
                return Some(date.and_time(time));
            }
            date = date.succ_opt()?;
            from = None;
        }
        None
    }

    fn matches_date(&self, date: NaiveDate) -> bool {
        has(self.months, date.month())
            && has(self.days_of_month, date.day())
            && has(self.days_of_week, date.weekday().num_days_from_sunday())
    }

    /// The first matching time of a day at or after `from`.
    fn first_time(&self, from: NaiveTime) -> Option<NaiveTime> {
        for hour in from.hour()..24 {
            if !has(self.hours, hour) {
                continue;
            }
            let first_minute = if hour == from.hour() { from.minute() } else { 0 };
            for minute in first_minute..60 {
                if !has(self.minutes, minute) {
                    continue;
                }
                let first_second = if hour == from.hour() && minute == from.minute() { from.second() } else { 0 };
                if let Some(second) = (first_second..60).find(|second| has(self.seconds, *second)) {
                    return NaiveTime::from_hms_opt(hour, minute, second);
                }
            }
        }
        None
    }

    /// The same, on this machine's clock. A local time that does not exist (the hour skipped
    /// in spring) is passed over.
    pub fn next_local(&self, after: DateTime<Local>) -> Option<DateTime<Local>> {
        let mut naive = after.naive_local();
        for _ in 0..8 {
            naive = self.next_after(naive)?;
            if let Some(moment) = Local.from_local_datetime(&naive).earliest()
                && moment > after
            {
                return Some(moment);
            }
        }
        None
    }
}

fn has(set: u64, value: u32) -> bool {
    set & (1 << value) != 0
}

fn parse_field(field: &str, min: u32, max: u32, names: &[&str], name_base: u32) -> Result<u64, String> {
    let number = |text: &str| -> Result<u32, String> {
        if let Some(index) = names.iter().position(|name| name.eq_ignore_ascii_case(text)) {
            return Ok(index as u32 + name_base);
        }
        let value: u32 = text.parse().map_err(|_| format!("'{text}' is not a number"))?;
        if value < min || value > max {
            return Err(format!("{value} is outside {min}-{max}"));
        }
        Ok(value)
    };
    let mut set = 0u64;
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step.parse().map_err(|_| format!("'{step}' is not a step"))?;
                if step == 0 {
                    return Err("a step of 0".to_string());
                }
                (range, Some(step))
            }
            None => (part, None),
        };
        let (first, last) = if range == "*" || range == "?" {
            (min, max)
        } else if let Some((first, last)) = range.split_once('-') {
            (number(first)?, number(last)?)
        } else {
            let first = number(range)?;
            // `5/10` is "from 5 on, every 10".
            (first, if step.is_some() { max } else { first })
        };
        if first > last {
            return Err(format!("range {first}-{last} runs backwards"));
        }
        let mut value = first;
        while value <= last {
            set |= 1 << value;
            value += step.unwrap_or(1);
        }
    }
    Ok(set)
}

type Job = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send + Sync>;
/// Told of every run of every job: its name and how it went.
pub type Observer = Arc<dyn Fn(&'static str, &anyhow::Result<()>) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

enum When {
    /// A fixed pause between the end of one run and the start of the next.
    Delay { initial: Duration, delay: Duration },
    /// A fixed interval between starts; a run that takes longer makes the next start at once.
    Rate { initial: Duration, period: Duration },
    Cron(Cron),
}

/// The jobs of a node. Each runs on its own task; a run that fails is reported and the job
/// goes on with its next turn.
#[derive(Default)]
pub struct Scheduler {
    jobs: Vec<(&'static str, When, Job)>,
    observer: Option<Observer>,
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, observer: Observer) -> &mut Self {
        self.observer = Some(observer);
        self
    }

    pub fn fixed_delay<F, Fut>(&mut self, name: &'static str, initial: Duration, delay: Duration, job: F) -> &mut Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.jobs.push((name, When::Delay { initial, delay }, Arc::new(move || Box::pin(job()))));
        self
    }

    pub fn fixed_rate<F, Fut>(&mut self, name: &'static str, initial: Duration, period: Duration, job: F) -> &mut Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.jobs.push((name, When::Rate { initial, period }, Arc::new(move || Box::pin(job()))));
        self
    }

    /// `expression` of `-` leaves the job out.
    pub fn cron<F, Fut>(&mut self, name: &'static str, expression: &str, job: F) -> Result<&mut Self, String>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        match Cron::parse(expression)? {
            Some(cron) => self.jobs.push((name, When::Cron(cron), Arc::new(move || Box::pin(job())))),
            None => tracing::info!("Scheduled job {name} is switched off"),
        }
        Ok(self)
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Starts every job; they stop when the returned handles are aborted or the runtime ends.
    pub fn start(self) -> Vec<tokio::task::JoinHandle<()>> {
        let observer = self.observer;
        self.jobs
            .into_iter()
            .map(|(name, when, job)| {
                let observer = observer.clone();
                tokio::spawn(async move {
                    let run = || async {
                        // A panic in a job must not end its schedule.
                        let result = match tokio::spawn(job()).await {
                            Ok(result) => result,
                            Err(panic) => Err(anyhow::anyhow!("scheduled job {name} panicked: {panic}")),
                        };
                        if let Err(error) = &result {
                            tracing::error!("Scheduled job {name} failed: {error:#}");
                        }
                        if let Some(observer) = &observer {
                            observer(name, &result).await;
                        }
                    };
                    match when {
                        When::Delay { initial, delay } => {
                            tokio::time::sleep(initial).await;
                            loop {
                                run().await;
                                tokio::time::sleep(delay).await;
                            }
                        }
                        When::Rate { initial, period } => {
                            let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + initial, period);
                            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                            loop {
                                ticks.tick().await;
                                run().await;
                            }
                        }
                        When::Cron(cron) => loop {
                            let now = Local::now();
                            let Some(next) = cron.next_local(now) else {
                                tracing::warn!("Scheduled job {name} has no next moment; it stops");
                                return;
                            };
                            tokio::time::sleep((next - now).to_std().unwrap_or(Duration::ZERO)).await;
                            run().await;
                        },
                    }
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    fn next(expression: &str, after: &str) -> String {
        let cron = Cron::parse(expression).unwrap().unwrap();
        cron.next_after(at(after)).map_or("never".to_string(), |moment| moment.format("%Y-%m-%d %H:%M:%S").to_string())
    }

    #[test]
    fn the_expressions_the_server_uses() {
        assert_eq!(next("0 30 4 * * *", "2027-01-01 04:29:59"), "2027-01-01 04:30:00");
        assert_eq!(next("0 30 4 * * *", "2027-01-01 04:30:00"), "2027-01-02 04:30:00");
        assert_eq!(next("0 */15 * * * *", "2027-01-01 10:14:59"), "2027-01-01 10:15:00");
        assert_eq!(next("5 */15 * * * *", "2027-01-01 10:45:05"), "2027-01-01 11:00:05");
        assert_eq!(next("0 10 * * * *", "2027-01-01 23:10:00"), "2027-01-02 00:10:00");
        // 2027-01-01 is a Friday.
        assert_eq!(next("0 0 5 * * SUN", "2027-01-01 00:00:00"), "2027-01-03 05:00:00");
        assert_eq!(next("0 0 5 * * 7", "2027-01-01 00:00:00"), "2027-01-03 05:00:00");
        assert_eq!(next("0 0 5 * * 0", "2027-01-03 05:00:00"), "2027-01-10 05:00:00");
    }

    #[test]
    fn ranges_lists_steps_names_and_the_edges_of_months_and_years() {
        assert_eq!(next("0 0 9-17/4 * * MON-FRI", "2027-01-01 13:00:00"), "2027-01-01 17:00:00");
        assert_eq!(next("0 0 9-17/4 * * MON-FRI", "2027-01-01 17:00:00"), "2027-01-04 09:00:00");
        assert_eq!(next("0 0 0 1 JAN,jul ?", "2027-01-01 00:00:00"), "2027-07-01 00:00:00");
        assert_eq!(next("0 0 0 29 2 *", "2027-01-01 00:00:00"), "2028-02-29 00:00:00");
        assert_eq!(next("0 0 0 31 2 *", "2027-01-01 00:00:00"), "never");
        assert_eq!(next("10/20 * * * * *", "2027-01-01 00:00:31"), "2027-01-01 00:00:50");
        assert_eq!(next("59 59 23 31 12 *", "2027-12-31 23:59:59"), "2028-12-31 23:59:59");
        // Day of month and day of week must both match.
        assert_eq!(next("0 0 0 13 * FRI", "2027-01-01 00:00:00"), "2027-08-13 00:00:00");
    }

    #[test]
    fn a_dash_switches_off_and_nonsense_is_refused() {
        assert_eq!(Cron::parse("-"), Ok(None));
        for bad in ["* * * * *", "61 * * * * *", "* * * * * XYZ", "*/0 * * * * *", "5-1 * * * * *", ""] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_job_is_reported_and_runs_again() {
        let runs = Arc::new(AtomicUsize::new(0));
        let failures = Arc::new(AtomicUsize::new(0));
        let mut scheduler = Scheduler::new();
        let seen = failures.clone();
        scheduler.observe(Arc::new(move |name, result| {
            assert_eq!(name, "flaky");
            if result.is_err() {
                seen.fetch_add(1, Ordering::SeqCst);
            }
            Box::pin(async {})
        }));
        let counter = runs.clone();
        scheduler.fixed_delay("flaky", Duration::from_secs(1), Duration::from_secs(10), move || {
            let run = counter.fetch_add(1, Ordering::SeqCst);
            async move {
                match run {
                    0 => anyhow::bail!("first run fails"),
                    1 => panic!("second run panics"),
                    _ => Ok(()),
                }
            }
        });
        assert!(scheduler.cron("off", "-", || async { Ok(()) }).is_ok());
        assert_eq!(scheduler.len(), 1);
        let handles = scheduler.start();
        tokio::time::sleep(Duration::from_secs(25)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert_eq!(failures.load(Ordering::SeqCst), 2);
        handles.into_iter().for_each(|handle| handle.abort());
    }
}
