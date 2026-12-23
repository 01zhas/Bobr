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
}

/// A new job of one SQL step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewJob {
    pub name: String,
    pub database: String,
    pub sql: String,
    /// The hour and minute of a daily run; a job without one runs only by hand.
    pub daily: Option<(u8, u8)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobChange {
    Enable(i32, bool),
    RunNow(i32),
    Delete(i32),
    Create(NewJob),
    /// Adds to a job a step, a daily schedule, or both, under one name.
    Add(i32, NewJob),
    /// Takes the steps and schedules of this name out of a job.
    Remove(i32, String),
}

const INSTALLED: &str = "select (pg_catalog.to_regclass('pgagent.pga_job') is not null)::text";

// The connection text of a step may hold a password, so only its database is read.
const JOBS: &str = "select j.jobid::text, j.jobname, j.jobenabled::text, j.joblastrun::text, \
    j.jobnextrun::text, (select l.jlgstatus::text from pgagent.pga_joblog l \
    where l.jlgjobid = j.jobid order by l.jlgid desc limit 1), \
    (select pg_catalog.string_agg(s.jstname || ' [' || s.jstdbname || ']: ' || s.jstcode, '; ' \
    order by s.jstname) from pgagent.pga_jobstep s where s.jstjobid = j.jobid), \
    (select pg_catalog.string_agg(c.jscname || ' h=' || coalesce((select \
    pg_catalog.string_agg((i - 1)::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jschours, 1) i where c.jschours[i]), '*') || ' m=' || \
    coalesce((select pg_catalog.string_agg((i - 1)::text, ',' order by i) from \
    pg_catalog.generate_subscripts(c.jscminutes, 1) i where c.jscminutes[i]), '*'), '; ' \
    order by c.jscname) from pgagent.pga_schedule c where c.jscjobid = j.jobid) \
    from pgagent.pga_job j order by j.jobname, j.jobid";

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
    read(worker, session, &change.statement()?, timeout).map(|_| ())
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

/// The hours and minutes of a daily schedule, as the arrays of flags of the extension.
fn daily(time: (u8, u8)) -> Result<String, Error> {
    let (hour, minute) = time;
    if hour >= 24 || minute >= 60 {
        return Err(invalid("There is no such time of the day"));
    }
    Ok(format!(
        "array(select i = {hour} from pg_catalog.generate_series(0, 23) i order by i), \
         array(select i = {minute} from pg_catalog.generate_series(0, 59) i order by i)"
    ))
}

fn add(id: i32, parts: &NewJob) -> Result<String, Error> {
    let (name, database, sql) = (parts.name.trim(), parts.database.trim(), parts.sql.trim());
    if name.is_empty() || (sql.is_empty() && parts.daily.is_none()) {
        return Err(invalid(
            "A step or a schedule needs a name and a statement or a time",
        ));
    }
    if !sql.is_empty() && database.is_empty() {
        return Err(invalid("A step needs a database"));
    }
    let name = literal(name);
    let step = (!sql.is_empty()).then(|| {
        format!(
            "insert into pgagent.pga_jobstep(jstjobid, jstname, jstkind, jstcode, jstdbname) \
             values ({id}, {name}, 's', {}, {})",
            literal(sql),
            literal(database)
        )
    });
    let schedule = match parts.daily {
        Some(time) => Some(format!(
            "insert into pgagent.pga_schedule(jscjobid, jscname, jschours, jscminutes) \
             select {id}, {name}, {}",
            daily(time)?
        )),
        None => None,
    };
    Ok(match (step, schedule) {
        (Some(step), Some(schedule)) => format!("with step as ({step} returning 1) {schedule}"),
        (step, schedule) => step.or(schedule).unwrap_or_default(),
    })
}

fn create(job: &NewJob) -> Result<String, Error> {
    let (name, database, sql) = (job.name.trim(), job.database.trim(), job.sql.trim());
    if name.is_empty() || database.is_empty() || sql.is_empty() {
        return Err(invalid("A job needs a name, a database and a statement"));
    }
    let schedule = match job.daily {
        None => "select pg_catalog.count(*) from step".to_owned(),
        Some(time) => format!(
            ", plan as (insert into pgagent.pga_schedule(jscjobid, jscname, jschours, \
             jscminutes) select jobid, {}, {} from job) select pg_catalog.count(*) from step",
            literal(name),
            daily(time)?
        ),
    };
    let separator = if job.daily.is_some() { "" } else { " " };
    Ok(format!(
        "with job as (insert into pgagent.pga_job(jobjclid, jobname) select jclid, {name} \
         from pgagent.pga_jobclass where jclname = 'Routine Maintenance' returning jobid), \
         step as (insert into pgagent.pga_jobstep(jstjobid, jstname, jstkind, jstcode, \
         jstdbname) select jobid, {name}, 's', {sql}, {database} from job returning 1)\
         {separator}{schedule}",
        name = literal(name),
        sql = literal(sql),
        database = literal(database),
    ))
}
