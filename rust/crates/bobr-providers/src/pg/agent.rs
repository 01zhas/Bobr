//! The jobs of pgAgent, which live in the tables of its extension: what there is, and the
//! statements which change it. The agent itself is a program of the server which reads them.

use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::{literal, rows};

/// One job with its steps and schedules written out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentJob {
    pub id: i32,
    pub name: String,
    pub enabled: bool,
    pub last_run: String,
    pub next_run: String,
    /// `s`uccess, `f`ailed, `r`unning and the like, of the latest run.
    pub status: String,
    pub steps: String,
    pub schedules: String,
    pub class: String,
    /// The only host whose agent runs it; empty for any.
    pub agent: String,
    pub description: String,
}

/// When a schedule runs. An empty list stands for every one, as `*` of cron.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
    pub minutes: Vec<u8>,
    pub hours: Vec<u8>,
    /// 1 to 31; 32 is the last day of a month.
    pub month_days: Vec<u8>,
    pub months: Vec<u8>,
    /// 0 is Sunday.
    pub week_days: Vec<u8>,
}

impl Schedule {
    /// Reads `HH:MM`, a daily run, or the five fields of cron: minute, hour, day of the month,
    /// month and day of the week, each `*` or a list of numbers, ranges and `*/step`. Unlike
    /// cron, the extension runs only on a day which fits both kinds of days.
    pub fn parse(text: &str) -> Option<Schedule> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        match fields[..] {
            [time] => {
                let (hour, minute) = time.split_once(':')?;
                Some(Schedule {
                    minutes: vec![minute.parse().ok().filter(|m| *m < 60)?],
                    hours: vec![hour.parse().ok().filter(|h| *h < 24)?],
                    ..Schedule::default()
                })
            }
            [minutes, hours, month_days, months, week_days] => Some(Schedule {
                minutes: numbers(minutes, 0, 59)?,
                hours: numbers(hours, 0, 23)?,
                month_days: numbers(month_days, 1, 32)?,
                months: numbers(months, 1, 12)?,
                week_days: numbers(week_days, 0, 6)?,
            }),
            _ => None,
        }
    }

    /// The five arrays of flags of the extension, in the order of `COLUMNS`.
    fn flags(&self) -> String {
        [
            (&self.minutes, 0, 59),
            (&self.hours, 0, 23),
            (&self.month_days, 1, 32),
            (&self.months, 1, 12),
            (&self.week_days, 0, 6),
        ]
        .map(|(set, first, last)| {
            let set: Vec<String> = set.iter().map(u8::to_string).collect();
            format!(
                "array(select i = any('{{{}}}'::int[]) from pg_catalog.generate_series({first}, \
                 {last}) i order by i)",
                set.join(",")
            )
        })
        .join(", ")
    }
}

const COLUMNS: &str = "jscminutes, jschours, jscmonthdays, jscmonths, jscweekdays";

/// One field of cron; `None` when it is not one, or names a number outside `first..=last`.
fn numbers(field: &str, first: u8, last: u8) -> Option<Vec<u8>> {
    if field == "*" {
        return Some(Vec::new());
    }
    let mut found = Vec::new();
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse().ok().filter(|s| *s > 0)?),
            None => (part, 1usize),
        };
        let (from, to): (u8, u8) = match range.split_once('-') {
            Some((from, to)) => (from.parse().ok()?, to.parse().ok()?),
            None if range == "*" => (first, last),
            None => {
                let at = range.parse().ok()?;
                (at, at)
            }
        };
        if from < first || to > last || from > to {
            return None;
        }
        found.extend((from..=to).step_by(step));
    }
    found.sort_unstable();
    found.dedup();
    Some(found)
}

/// What can be said about a job, a step or a schedule besides what they do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    Name,
    Description,
    /// Of a job: the only host whose agent runs it; empty for any.
    Agent,
    /// Of a job: the name of its class.
    Class,
    /// Of a step or a schedule; `true` or `false`.
    Enabled,
    /// Of a step: `f`ail, `s`ucceed or `i`gnore.
    OnError,
    /// Of a schedule: the first moment.
    Start,
    /// Of a schedule: the last moment; empty for none.
    End,
}

impl Property {
    pub const ALL: [Property; 8] = [
        Property::Name,
        Property::Description,
        Property::Agent,
        Property::Class,
        Property::Enabled,
        Property::OnError,
        Property::Start,
        Property::End,
    ];

    /// The columns of a job, of a step and of a schedule which hold it.
    fn columns(self) -> [Option<&'static str>; 3] {
        match self {
            Property::Name => [Some("jobname"), Some("jstname"), Some("jscname")],
            Property::Description => [Some("jobdesc"), Some("jstdesc"), Some("jscdesc")],
            Property::Agent => [Some("jobhostagent"), None, None],
            Property::Class => [Some("jobjclid"), None, None],
            Property::Enabled => [None, Some("jstenabled"), Some("jscenabled")],
            Property::OnError => [None, Some("jstonerror"), None],
            Property::Start => [None, None, Some("jscstart")],
            Property::End => [None, None, Some("jscend")],
        }
    }
}

/// A new job of one step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewJob {
    pub name: String,
    pub database: String,
    pub sql: String,
    /// The step is a batch of the shell of the agent's host, not SQL; it has no database.
    pub batch: bool,
    /// A job without a schedule runs only by hand.
    pub when: Option<Schedule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobChange {
    Enable(i32, bool),
    RunNow(i32),
    Delete(i32),
    Create(NewJob),
    /// Adds to a job a step, a daily schedule, or both, under one name.
    Add(i32, NewJob),
    /// Gives the step of this name another statement and database, the schedule of this name
    /// another time, or both. What is not given stays.
    Edit(i32, NewJob),
    /// Sets a property of the job, or with a name of the step and the schedule of that name.
    Set(i32, String, Property, String),
    /// Takes the steps and schedules of this name out of a job.
    Remove(i32, String),
}

const INSTALLED: &str = "select (pg_catalog.to_regclass('pgagent.pga_job') is not null)::text";

// The connection text of a step may hold a password, so only its database is read.
const JOBS: &str = "select j.jobid::text, j.jobname, j.jobenabled::text, j.joblastrun::text, \
    j.jobnextrun::text, (select l.jlgstatus::text from pgagent.pga_joblog l \
    where l.jlgjobid = j.jobid order by l.jlgid desc limit 1), \
    (select pg_catalog.string_agg(s.jstname || case s.jstkind when 'b' then ' (batch): ' \
    else ' [' || s.jstdbname || ']: ' end || s.jstcode || case when s.jstenabled then '' \
    else ' (off)' end, '; ' order by s.jstname) from pgagent.pga_jobstep s where s.jstjobid = j.jobid), \
    (select pg_catalog.string_agg(c.jscname || ' h=' || coalesce((select \
    pg_catalog.string_agg((i - 1)::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jschours, 1) i where c.jschours[i]), '*') || ' m=' || \
    coalesce((select pg_catalog.string_agg((i - 1)::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jscminutes, 1) i where c.jscminutes[i]), '*') || \
    coalesce(' d=' || (select pg_catalog.string_agg(i::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jscmonthdays, 1) i where c.jscmonthdays[i]), '') || \
    coalesce(' mon=' || (select pg_catalog.string_agg(i::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jscmonths, 1) i where c.jscmonths[i]), '') || \
    coalesce(' w=' || (select pg_catalog.string_agg((i - 1)::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jscweekdays, 1) i where c.jscweekdays[i]), '') || \
    case when c.jscenabled then '' else ' (off)' end, '; ' \
    order by c.jscname) from pgagent.pga_schedule c where c.jscjobid = j.jobid), \
    (select l.jclname from pgagent.pga_jobclass l where l.jclid = j.jobjclid), \
    j.jobhostagent, j.jobdesc from pgagent.pga_job j order by j.jobname, j.jobid";

fn read(
    worker: &Supervisor,
    session: Session,
    sql: &str,
    timeout: Duration,
) -> Result<Vec<Vec<String>>, Error> {
    let found =
        rows::run(worker, session, sql.to_owned(), timeout).map_err(super::plan::error_of)?;
    Ok(found
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| rows::text(value).unwrap_or_default())
                .collect()
        })
        .collect())
}

/// Runs one change.
pub fn change(
    worker: &Supervisor,
    session: Session,
    change: &JobChange,
    timeout: Duration,
) -> Result<(), Error> {
    let found = read(worker, session, &change.statement()?, timeout)?;
    // an edit counts what it found by the name
    let missed = found
        .first()
        .and_then(|row| row.first())
        .is_some_and(|n| n == "0");
    if matches!(change, JobChange::Edit(..) | JobChange::Set(..)) && missed {
        return Err(invalid("The job has no step or schedule of this name"));
    }
    Ok(())
}

/// Every job. An error says when the extension is not in this database.
pub fn jobs(
    worker: &Supervisor,
    session: Session,
    timeout: Duration,
) -> Result<Vec<AgentJob>, Error> {
    let installed = read(worker, session, INSTALLED, timeout)?;
    if installed
        .first()
        .and_then(|row| row.first())
        .map(String::as_str)
        != Some("true")
    {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "pgAgent is not installed in this database. It is usually in the database postgres",
        ));
    }
    let found = read(worker, session, JOBS, timeout)?;
    Ok(found
        .into_iter()
        .filter_map(|row| {
            let mut cells = row.into_iter();
            let mut next = || cells.next().unwrap_or_default();
            Some(AgentJob {
                id: next().parse().ok()?,
                name: next(),
                enabled: next() == "true",
                last_run: next(),
                next_run: next(),
                status: next(),
                steps: next(),
                schedules: next(),
                class: next(),
                agent: next(),
                description: next(),
            })
        })
        .collect())
}

impl JobChange {
    /// The one statement which makes the change.
    pub fn statement(&self) -> Result<String, Error> {
        Ok(match self {
            // an empty next run makes the triggers of the extension count it anew
            JobChange::Enable(id, on) => format!(
                "update pgagent.pga_job set jobenabled = {on}, jobnextrun = null \
                 where jobid = {id}"
            ),
            JobChange::RunNow(id) => format!(
                "update pgagent.pga_job set jobnextrun = pg_catalog.now() \
                 where jobid = {id} and jobenabled"
            ),
            JobChange::Delete(id) => format!("delete from pgagent.pga_job where jobid = {id}"),
            JobChange::Create(job) => create(job)?,
            JobChange::Add(id, parts) => add(*id, parts)?,
            JobChange::Edit(id, parts) => edit(*id, parts)?,
            JobChange::Set(id, part, property, value) => set(*id, part, *property, value)?,
            JobChange::Remove(id, name) => {
                let name = literal(name.trim());
                format!(
                    "with step as (delete from pgagent.pga_jobstep where jstjobid = {id} \
                     and jstname = {name} returning 1) delete from pgagent.pga_schedule \
                     where jscjobid = {id} and jscname = {name}"
                )
            }
        })
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// The columns of a step of this kind: its kind, statement and database.
fn step(parts: &NewJob) -> String {
    let (kind, database) = match parts.batch {
        true => ('b', ""),
        false => ('s', parts.database.trim()),
    };
    format!(
        "'{kind}', {}, {}",
        literal(parts.sql.trim()),
        literal(database)
    )
}

fn add(id: i32, parts: &NewJob) -> Result<String, Error> {
    let (name, database, sql) = (parts.name.trim(), parts.database.trim(), parts.sql.trim());
    if name.is_empty() || (sql.is_empty() && parts.when.is_none()) {
        return Err(invalid(
            "A step or a schedule needs a name and a statement or a time",
        ));
    }
    if !sql.is_empty() && !parts.batch && database.is_empty() {
        return Err(invalid("A step needs a database"));
    }
    let name = literal(name);
    let step = (!sql.is_empty()).then(|| {
        format!(
            "insert into pgagent.pga_jobstep(jstjobid, jstname, jstkind, jstcode, jstdbname) \
             values ({id}, {name}, {})",
            step(parts)
        )
    });
    let schedule = parts.when.as_ref().map(|when| {
        format!(
            "insert into pgagent.pga_schedule(jscjobid, jscname, {COLUMNS}) select {id}, \
             {name}, {}",
            when.flags()
        )
    });
    Ok(match (step, schedule) {
        (Some(step), Some(schedule)) => format!("with step as ({step} returning 1) {schedule}"),
        (step, schedule) => step.or(schedule).unwrap_or_default(),
    })
}

fn edit(id: i32, parts: &NewJob) -> Result<String, Error> {
    let (name, database, sql) = (parts.name.trim(), parts.database.trim(), parts.sql.trim());
    if name.is_empty() || (sql.is_empty() && database.is_empty() && parts.when.is_none()) {
        return Err(invalid("A change needs a name and what becomes of it"));
    }
    let name = literal(name);
    let columns = [("jstcode", sql), ("jstdbname", database)];
    let set: Vec<String> = columns
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(column, value)| format!("{column} = {}", literal(value)))
        .collect();
    let mut parts_of = Vec::new();
    let mut counted = Vec::new();
    if !set.is_empty() {
        parts_of.push(format!(
            "step as (update pgagent.pga_jobstep set {} where jstjobid = {id} \
             and jstname = {name} returning 1)",
            set.join(", ")
        ));
        counted.push("(select pg_catalog.count(*) from step)");
    }
    if let Some(when) = &parts.when {
        parts_of.push(format!(
            "plan as (update pgagent.pga_schedule set ({COLUMNS}) = (select {}) \
             where jscjobid = {id} and jscname = {name} returning 1)",
            when.flags()
        ));
        counted.push("(select pg_catalog.count(*) from plan)");
    }
    Ok(format!(
        "with {} select {}",
        parts_of.join(", "),
        counted.join(" + ")
    ))
}

fn set(id: i32, part: &str, property: Property, value: &str) -> Result<String, Error> {
    let (part, value) = (part.trim(), value.trim());
    let [job, step, schedule] = property.columns();
    let text = match (property, value) {
        (Property::Name, "") => return Err(invalid("A name cannot be empty")),
        (Property::Class, "") => return Err(invalid("A job needs a class")),
        (Property::Class, value) => format!(
            "(select jclid from pgagent.pga_jobclass where jclname = {})",
            literal(value)
        ),
        (Property::End, "") => "null".to_owned(),
        (_, value) => literal(value),
    };
    let update = |table: &str, column: &str, key: &str, filter: &str| {
        format!(
            "{key} as (update pgagent.{table} set {column} = {text} where {filter} returning 1)"
        )
    };
    let mut parts = Vec::new();
    if part.is_empty() {
        let column = job.ok_or_else(|| invalid("Name the step or the schedule"))?;
        parts.push((
            "job",
            update("pga_job", column, "job", &format!("jobid = {id}")),
        ));
    } else {
        for (column, table, key, owner, name) in [
            (step, "pga_jobstep", "step", "jstjobid", "jstname"),
            (schedule, "pga_schedule", "plan", "jscjobid", "jscname"),
        ] {
            if let Some(column) = column {
                let filter = format!("{owner} = {id} and {name} = {}", literal(part));
                parts.push((key, update(table, column, key, &filter)));
            }
        }
        if parts.is_empty() {
            return Err(invalid("A step and a schedule have no such property"));
        }
    }
    let counted: Vec<String> = parts
        .iter()
        .map(|(key, _)| format!("(select pg_catalog.count(*) from {key})"))
        .collect();
    let parts: Vec<String> = parts.into_iter().map(|(_, sql)| sql).collect();
    Ok(format!(
        "with {} select {}",
        parts.join(", "),
        counted.join(" + ")
    ))
}

fn create(job: &NewJob) -> Result<String, Error> {
    let (name, database, sql) = (job.name.trim(), job.database.trim(), job.sql.trim());
    if name.is_empty() || sql.is_empty() || (database.is_empty() && !job.batch) {
        return Err(invalid("A job needs a name, a database and a statement"));
    }
    let schedule = match &job.when {
        None => " select pg_catalog.count(*) from step".to_owned(),
        Some(when) => format!(
            ", plan as (insert into pgagent.pga_schedule(jscjobid, jscname, {COLUMNS}) \
             select jobid, {}, {} from job) select pg_catalog.count(*) from step",
            literal(name),
            when.flags()
        ),
    };
    Ok(format!(
        "with job as (insert into pgagent.pga_job(jobjclid, jobname) select jclid, {name} \
         from pgagent.pga_jobclass where jclname = 'Routine Maintenance' returning jobid), \
         step as (insert into pgagent.pga_jobstep(jstjobid, jstname, jstkind, jstcode, \
         jstdbname) select jobid, {name}, {step} from job returning 1){schedule}",
        name = literal(name),
        step = step(job),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_is_a_time_or_the_fields_of_cron() {
        let daily = Schedule::parse("03:30").unwrap();
        assert_eq!((daily.hours, daily.minutes), (vec![3], vec![30]));
        let cron = Schedule::parse("*/20 8-9 1,32 * 1-5/2").unwrap();
        assert_eq!(cron.minutes, [0, 20, 40]);
        assert_eq!(cron.hours, [8, 9]);
        assert_eq!(cron.month_days, [1, 32]);
        assert!(cron.months.is_empty());
        assert_eq!(cron.week_days, [1, 3, 5]);
        for wrong in [
            "",
            "24:00",
            "3",
            "60 * * * *",
            "* * 0 * *",
            "* * * *",
            "a * * * *",
        ] {
            assert_eq!(Schedule::parse(wrong), None, "{wrong}");
        }
    }
}
