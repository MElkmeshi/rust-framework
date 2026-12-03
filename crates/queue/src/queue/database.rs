use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use tokio::sync::OnceCell;

use super::{Driver, JobId, LEASE, QueueSizes, Reservation, ReservedJob};
use crate::clock::system_timestamp;
use crate::config::queue::{DatabaseFailedJobs, DatabaseQueue};
use crate::container::{Container, ContainerInternals as _};
use crate::db::{AnyConnection, AnyRow, Builder, Condition, DatabaseManager, Decode, Expr, Value, Values, col, values};
use crate::error::Result;

/// How many jobs one `INSERT` adds at most, which keeps its bound values under every database's limit.
const BULK_ROWS: usize = 500;

const CANDIDATES: u64 = 5;

pub(crate) struct Jobs {
    database: Arc<DatabaseManager>,
    connection: Option<String>,
    table: String,
    times: OnceCell<Times>,
}

impl Jobs {
    pub(crate) fn new(database: Arc<DatabaseManager>, config: &DatabaseQueue) -> Self {
        Self {
            database,
            connection: config.connection.clone(),
            table: config.table.clone(),
            times: OnceCell::new(),
        }
    }

    fn connection(&self) -> Result<AnyConnection> {
        connection(&self.database, self.connection.as_deref())
    }

    /// The jobs table, and how it stores its times, which the store reads once.
    async fn table(&self) -> Result<Table> {
        let times = self
            .times
            .get_or_try_init(|| async { Times::detect(&self.connection()?, &self.table, "available_at").await })
            .await?;

        Ok(Table {
            jobs: self.connection()?.table(self.table.as_str()),
            times: *times,
        })
    }
}

/// How a table stores its times: as timestamps, as the framework's migrations create them, or as
/// Unix seconds, as Laravel's `jobs` migration creates them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Times {
    Timestamp,
    UnixSeconds,
}

impl Times {
    /// Read how `table` stores `column`. A table or column that doesn't exist reads as a timestamp.
    async fn detect(connection: &AnyConnection, table: &str, column: &str) -> Result<Self> {
        let columns = connection.schema().columns(table).await?;
        let integer = columns
            .iter()
            .any(|found| found.name.eq_ignore_ascii_case(column) && is_integer(&found.type_name));

        Ok(if integer { Self::UnixSeconds } else { Self::Timestamp })
    }

    /// The value that stores `time`, or compares with it. Unix seconds round down, as PHP's
    /// `time()` does.
    fn value(self, time: Timestamp) -> Value<'static> {
        match self {
            Self::Timestamp => Value::Timestamp(Some(time)),
            Self::UnixSeconds => Value::BigInteger(Some(time.as_second())),
        }
    }
}

/// Whether a type name that `Schema::columns` reports holds whole numbers, such as MySQL's
/// `int unsigned`, PostgreSQL's `integer`, or SQLite's `INTEGER`.
fn is_integer(type_name: &str) -> bool {
    let base = type_name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();

    matches!(
        base.as_str(),
        "int" | "integer" | "tinyint" | "smallint" | "mediumint" | "bigint" | "int2" | "int4" | "int8"
    )
}

/// A time that the framework's migration stores as a timestamp, or Laravel's as Unix seconds.
struct Time(Timestamp);

impl Decode for Time {
    fn decode(row: &AnyRow, index: usize) -> Result<Self> {
        match Timestamp::decode(row, index) {
            Ok(time) => Ok(Self(time)),
            Err(_) => Ok(Self(Timestamp::from_second(i64::decode(row, index)?)?)),
        }
    }
}

impl Driver for Jobs {
    type Job = Reserved;

    async fn push(&self, queue: &str, payload: String, delay: Duration) -> Result<()> {
        let table = self.table().await?;
        let now = system_timestamp();
        table
            .jobs
            .insert(table.job(queue, payload, later(now, delay), now))
            .await?;

        Ok(())
    }

    async fn reserve(&self, queues: &[String]) -> Result<Option<Reserved>> {
        let table = self.table().await?;
        for queue in queues {
            if let Some(job) = table.reserve(queue).await? {
                return Ok(Some(job));
            }
        }

        Ok(None)
    }

    async fn clear(&self, queue: &str) -> Result<u64> {
        self.table().await?.jobs.filter(col("queue").eq(queue)).delete().await
    }

    async fn bulk(&self, queue: &str, payloads: Vec<String>) -> Result<()> {
        let table = self.table().await?;
        let now = system_timestamp();
        let mut payloads = payloads.into_iter().peekable();
        while payloads.peek().is_some() {
            let rows: Vec<Values> = payloads
                .by_ref()
                .take(BULK_ROWS)
                .map(|payload| table.job(queue, payload, now, now))
                .collect();
            table.jobs.insert(rows).await?;
        }

        Ok(())
    }

    async fn sizes(&self, queue: &str) -> Result<Option<QueueSizes>> {
        let table = self.table().await?;
        let now = system_timestamp();
        let jobs = table.jobs.clone().filter(col("queue").eq(queue)).use_write_connection();
        let pending = jobs.clone().filter(table.available(now));
        let delayed = jobs
            .clone()
            .filter(col("reserved_at").is_null() & col("available_at").gt(table.times.value(now)));
        let reserved = jobs.filter(col("reserved_at").gt(table.times.value(lease_start(now))));

        Ok(Some(QueueSizes {
            pending: pending.count().await?,
            delayed: delayed.count().await?,
            reserved: reserved.count().await?,
            oldest_pending: pending
                .order_by("id")
                .value::<Time>("created_at")
                .await?
                .map(|Time(created_at)| created_at),
            approximate: false,
        }))
    }
}

/// When a reservation made now would have to have started to still hold.
fn lease_start(now: Timestamp) -> Timestamp {
    now.checked_sub(LEASE).unwrap_or(Timestamp::MIN)
}

/// When a job delayed by `delay` from `now` becomes available.
fn later(now: Timestamp, delay: Duration) -> Timestamp {
    now.checked_add(delay).unwrap_or(Timestamp::MAX)
}

#[derive(Clone)]
struct Table {
    jobs: Builder,
    times: Times,
}

impl Table {
    /// A new job's row, available to workers from `available_at`.
    fn job(&self, queue: &str, payload: String, available_at: Timestamp, created_at: Timestamp) -> Values {
        values! {
            queue: queue,
            payload: payload,
            attempts: 0,
            available_at: self.times.value(available_at),
            created_at: self.times.value(created_at),
        }
    }

    /// Whether a worker can take a job now: it's past its delay and unreserved, or its reservation lapsed.
    fn available(&self, now: Timestamp) -> Condition {
        (col("reserved_at").is_null() & col("available_at").le(self.times.value(now)))
            | col("reserved_at").le(self.times.value(lease_start(now)))
    }

    /// The job with `id`, while it's on its `attempts`th attempt. A worker that claims it moves it to the next
    /// attempt, so a stale reservation matches nothing.
    fn attempt(&self, id: i64, attempts: i64) -> Builder {
        self.jobs
            .clone()
            .filter(col("id").eq(id) & col("attempts").eq(attempts))
    }

    async fn reserve(&self, queue: &str) -> Result<Option<Reserved>> {
        loop {
            let now = system_timestamp();
            let candidates: Vec<(i64, i64)> = self
                .jobs
                .clone()
                .select(["id", "attempts"])
                .filter(col("queue").eq(queue) & self.available(now))
                .order_by("id")
                .limit(CANDIDATES)
                .use_write_connection()
                .get()
                .await?;
            if candidates.is_empty() {
                return Ok(None);
            }

            for (id, attempts) in candidates {
                if let Some(reserved) = self.claim(id, attempts, now).await? {
                    return Ok(Some(reserved));
                }
            }
        }
    }

    async fn claim(&self, id: i64, attempts: i64, now: Timestamp) -> Result<Option<Reserved>> {
        let claimed = self
            .attempt(id, attempts)
            .filter(self.available(now))
            .update(values! { attempts: col("attempts") + 1, reserved_at: self.times.value(now) })
            .await?;
        if claimed == 0 {
            return Ok(None);
        }

        let row = self
            .attempt(id, attempts + 1)
            .select(["queue", "payload"])
            .use_write_connection()
            .first::<(String, String)>()
            .await?;
        let Some((queue, payload)) = row else {
            return Ok(None);
        };

        Ok(Some(Reserved {
            table: self.clone(),
            id,
            queue,
            payload,
            attempts: count(attempts + 1),
        }))
    }
}

pub(crate) struct Reserved {
    table: Table,
    id: i64,
    queue: String,
    payload: String,
    attempts: u32,
}

impl Reserved {
    fn reservation(&self) -> Builder {
        self.table.attempt(self.id, i64::from(self.attempts))
    }
}

impl ReservedJob for Reserved {
    fn queue(&self) -> &str {
        &self.queue
    }

    fn payload(&self) -> &str {
        &self.payload
    }

    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> Result<Reservation> {
        let renewed = self
            .reservation()
            .filter(!col("reserved_at").is_null())
            .update(values! { reserved_at: self.table.times.value(system_timestamp()) })
            .await?;

        Ok(Reservation::held_if(renewed > 0))
    }

    async fn delete(&self) -> Result<Reservation> {
        let deleted = self.reservation().delete().await?;

        Ok(Reservation::held_if(deleted > 0))
    }

    async fn release(&self, delay: Duration) -> Result<Reservation> {
        let released = self
            .reservation()
            .update(values! {
                reserved_at: None::<Expr>,
                available_at: self.table.times.value(later(system_timestamp(), delay)),
            })
            .await?;

        Ok(Reservation::held_if(released > 0))
    }
}

#[derive(Debug)]
pub(crate) struct FailedJob {
    pub(crate) id: JobId,
    pub(crate) connection: String,
    pub(crate) queue: String,
    pub(crate) payload: String,
    pub(crate) error: String,
    pub(crate) failed_at: Timestamp,
}

type FailedRow = (String, String, String, String, String, Timestamp);

pub(crate) struct Failed {
    connection: AnyConnection,
    table: String,
    columns: OnceCell<FailedColumns>,
}

/// The names of the columns that hold a failed job's ID and its error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FailedColumns {
    id: &'static str,
    error: &'static str,
}

impl FailedColumns {
    /// The framework's migration names them `job_id` and `error`.
    const FRAMEWORK: Self = Self {
        id: "job_id",
        error: "error",
    };
    /// Laravel's `failed_jobs` migration names them `uuid` and `exception`.
    const LARAVEL: Self = Self {
        id: "uuid",
        error: "exception",
    };

    fn select(self) -> [&'static str; 6] {
        [self.id, "connection", "queue", "payload", self.error, "failed_at"]
    }
}

impl Failed {
    pub(crate) fn new(database: &DatabaseManager, config: &DatabaseFailedJobs) -> Result<Self> {
        Ok(Self {
            connection: connection(database, config.connection.as_deref())?,
            table: config.table.clone(),
            columns: OnceCell::new(),
        })
    }

    fn table(&self) -> Builder {
        self.connection.table(self.table.as_str())
    }

    /// Which names the table uses, read once: a table with a `uuid` column has Laravel's names.
    async fn columns(&self) -> Result<FailedColumns> {
        let columns = self
            .columns
            .get_or_try_init(|| async {
                let columns = self.connection.schema().columns(self.table.as_str()).await?;
                let laravel = columns.iter().any(|column| column.name.eq_ignore_ascii_case("uuid"));

                Ok::<_, crate::Error>(if laravel {
                    FailedColumns::LARAVEL
                } else {
                    FailedColumns::FRAMEWORK
                })
            })
            .await?;

        Ok(*columns)
    }

    async fn job(&self, id: JobId) -> Result<Builder> {
        let columns = self.columns().await?;

        Ok(self.table().filter(col(columns.id).eq(id.to_string())))
    }

    pub(crate) async fn record(&self, job: &FailedJob) -> Result<()> {
        self.forget(job.id).await?;
        let columns = self.columns().await?;
        self.table()
            .insert(
                values! {
                    connection: job.connection.as_str(),
                    queue: job.queue.as_str(),
                    payload: job.payload.as_str(),
                    failed_at: job.failed_at,
                }
                .set(columns.id, job.id.to_string())
                .set(columns.error, job.error.as_str()),
            )
            .await?;

        Ok(())
    }

    pub(crate) async fn all(&self) -> Result<Vec<FailedJob>> {
        let columns = self.columns().await?;
        let rows: Vec<FailedRow> = self
            .table()
            .select(columns.select())
            .order_by(col("id").desc())
            .get()
            .await?;

        rows.into_iter().map(failed_job).collect()
    }

    pub(crate) async fn find(&self, id: JobId) -> Result<Option<FailedJob>> {
        let columns = self.columns().await?;
        let row: Option<FailedRow> = self
            .job(id)
            .await?
            .select(columns.select())
            .use_write_connection()
            .first()
            .await?;

        row.map(failed_job).transpose()
    }

    pub(crate) async fn forget(&self, id: JobId) -> Result<bool> {
        Ok(self.job(id).await?.delete().await? > 0)
    }

    pub(crate) async fn flush(&self, before: Option<Timestamp>) -> Result<u64> {
        self.table()
            .filter(before.map(|before| col("failed_at").lt(before)))
            .delete()
            .await
    }
}

fn failed_job((id, connection, queue, payload, error, failed_at): FailedRow) -> Result<FailedJob> {
    Ok(FailedJob {
        id: id
            .parse()
            .map_err(|error| crate::error::fail(format!("the failed job ID `{id}` isn't a job ID: {error}")))?,
        connection,
        queue,
        payload,
        error,
        failed_at,
    })
}

pub(crate) fn manager(services: &Container) -> Result<Arc<DatabaseManager>> {
    services
        .built::<DatabaseManager>()
        .ok_or_else(|| crate::error::fail("the database queue needs the database manager"))
}

pub(crate) fn connection(database: &DatabaseManager, name: Option<&str>) -> Result<AnyConnection> {
    name.map_or_else(|| database.default_connection(), |name| database.connection(name))
}

fn count(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "database-sqlite")]
    #[tokio::test]
    async fn a_renewal_landing_after_a_release_leaves_the_job_released() {
        use crate::config::database::{ConnectionConfig, Database};

        let directory = std::env::temp_dir().join(format!("laravel-queue-renew-{}", JobId::generate()));
        std::fs::create_dir_all(&directory).unwrap();
        let mut config = Database {
            default: "sqlite".into(),
            ..Database::default()
        };
        let url = format!("sqlite://{}?mode=rwc", directory.join("queue.sqlite").display());
        config.add_connection("sqlite", ConnectionConfig::new(url));
        let database = Arc::new(DatabaseManager::new(&config, &directory));
        database
            .default_connection()
            .unwrap()
            .query(
                "CREATE TABLE jobs (id INTEGER PRIMARY KEY AUTOINCREMENT, queue VARCHAR(255) NOT NULL, \
                 payload TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, reserved_at DATETIME, \
                 available_at DATETIME NOT NULL, created_at DATETIME NOT NULL)",
            )
            .statement()
            .await
            .unwrap();
        let jobs = Jobs::new(database, &DatabaseQueue::new());
        let queues = ["default".to_owned()];

        jobs.push("default", "{}".into(), Duration::ZERO).await.unwrap();
        let reserved = jobs.reserve(&queues).await.unwrap().unwrap();
        assert_eq!(
            reserved.release(Duration::from_secs(600)).await.unwrap(),
            Reservation::Held
        );

        assert_eq!(
            reserved.renew().await.unwrap(),
            Reservation::Lost,
            "a released job has no reservation to renew"
        );
        let sizes = jobs.sizes("default").await.unwrap().unwrap();
        assert_eq!((sizes.reserved, sizes.delayed), (0, 1), "{sizes:?}");

        std::fs::remove_dir_all(directory).unwrap();
    }
}
