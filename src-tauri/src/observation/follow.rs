use super::{Error, MeterStream, Report, SetReport, Tool, tail::Tail};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Kind {
    StepBegin,
    StepEnd,
    LoopUsage,
    UsageRecord,
    SessionMeta,
    TaskStarted,
    TaskComplete,
    TokenCount,
    Usage,
    TokenUsage,
    Gap,
}

pub(super) struct Mark {
    pub kind: Kind,
    pub id: Option<[u8; 32]>,
    pub source_ms: Option<i64>,
    pub output: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum TimeBasis {
    Missing,
    BeforeStart,
    AfterRead,
    InRun,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Point {
    kind: Kind,
    time_basis: TimeBasis,
    source_time_ms: Option<u64>,
    first_read_time_ms: u64,
    response_alias: Option<String>,
    segment: u32,
    has_output: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowReport {
    pub meters: Report,
    timeline: Vec<Point>,
    polls: u64,
    last_read_time_ms: Option<u64>,
    max_poll_gap_ms: Option<u64>,
}

pub(super) const MAX_POINTS: usize = 512;
const MAX_RUN_MS: u64 = 120_000;

fn epoch_ms() -> Result<i64, Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?;
    i64::try_from(now.as_millis()).map_err(|_| Error::Unavailable)
}

struct Clock {
    origin_ms: i64,
    start: Instant,
    deadline: Instant,
    previous_ms: u64,
}
impl Clock {
    fn read(&mut self) -> Result<u64, Error> {
        // Use the same millisecond origin for source and arrival; reject a wall-clock jump.
        let ms = u64::try_from(epoch_ms()? - self.origin_ms).map_err(|_| Error::Changed)?;
        let elapsed = self.start.elapsed().as_millis();
        if Instant::now() >= self.deadline
            || ms < self.previous_ms
            || elapsed.abs_diff(ms.into()) > 100
            || ms >= MAX_RUN_MS
        {
            return Err(Error::Changed);
        }
        self.previous_ms = ms;
        Ok(ms)
    }
}

#[derive(Default)]
struct Timeline {
    points: Vec<Point>,
    aliases: BTreeMap<[u8; 32], String>,
    assigned: u32,
    file_number: Option<usize>,
    segment: u32,
    last_total: Option<(i64, u64)>,
}

impl Timeline {
    fn record(&mut self, mark: Mark, origin: i64, read_ms: u64) -> Result<(), Error> {
        if self.points.len() >= MAX_POINTS {
            return Err(Error::TooLarge);
        }
        // Segments only flag discontinuities, never prove a response-level counter.
        match mark.kind {
            Kind::Gap | Kind::SessionMeta => {
                self.segment += 1;
                self.last_total = None;
                self.aliases.clear();
            }
            Kind::TokenCount => {
                let current = mark.source_ms.zip(mark.output);
                if current.is_none()
                    || self
                        .last_total
                        .zip(current)
                        .is_some_and(|((t, n), (next, count))| next <= t || count < n)
                {
                    self.segment += 1;
                }
                self.last_total = current;
            }
            _ => {}
        }
        let alias = mark.id.map(|key| {
            self.aliases
                .entry(key)
                .or_insert_with(|| {
                    self.assigned += 1;
                    match self.file_number {
                        Some(n) => format!("f{n}-r{}", self.assigned),
                        None => format!("r{}", self.assigned),
                    }
                })
                .clone()
        });
        let (time_basis, source_time_ms) = match mark.source_ms {
            None => (TimeBasis::Missing, None),
            Some(ms) if ms < origin => (TimeBasis::BeforeStart, None),
            Some(ms) if (ms - origin) as u64 > read_ms => (TimeBasis::AfterRead, None),
            Some(ms) => (TimeBasis::InRun, Some((ms - origin) as u64)),
        };
        self.points.push(Point {
            kind: mark.kind,
            time_basis,
            source_time_ms,
            first_read_time_ms: read_ms,
            response_alias: alias,
            segment: self.segment,
            has_output: mark.output.is_some(),
        });
        Ok(())
    }
}

struct Recording {
    tail: Tail,
    meters: MeterStream,
    partial: bool,
    polls: u64,
    last_read_time_ms: Option<u64>,
    max_poll_gap_ms: u64,
    timeline: Timeline,
}

impl Recording {
    fn poll(&mut self, tool: Tool, clock: &mut Clock) -> Result<(), Error> {
        clock.read()?;
        let origin = clock.origin_ms;
        let (partial, stamp) = self.tail.poll(
            || clock.read(),
            |line, read_ms| {
                for mark in self.meters.push(tool, line) {
                    self.timeline.record(mark, origin, read_ms)?;
                }
                Ok(())
            },
        )?;
        self.partial = partial;
        self.polls += 1;
        self.max_poll_gap_ms = self
            .max_poll_gap_ms
            .max(stamp - self.last_read_time_ms.unwrap_or(0));
        self.last_read_time_ms = Some(stamp);
        Ok(())
    }

    fn finish(self) -> FollowReport {
        FollowReport {
            meters: self.meters.finish(self.partial),
            timeline: self.timeline.points,
            polls: self.polls,
            last_read_time_ms: self.last_read_time_ms,
            max_poll_gap_ms: self.last_read_time_ms.map(|_| self.max_poll_gap_ms),
        }
    }
}

/// All selected files share one time origin. A failure cancels the entire run.
pub struct FollowSet {
    tool: Tool,
    files: Vec<Recording>,
    clock: Clock,
    failure: Option<Error>,
}

impl FollowSet {
    pub fn start(tool: Tool, paths: &[&Path], version: &str) -> Result<Self, Error> {
        Self::open(tool, paths, version, MeterStream::tracked)
    }

    fn open(
        tool: Tool,
        paths: &[&Path],
        version: &str,
        meters: fn() -> MeterStream,
    ) -> Result<Self, Error> {
        let files = Tail::open_set(tool, paths, version)?
            .into_iter()
            .enumerate()
            .map(|(index, tail)| Recording {
                tail,
                meters: meters(),
                partial: false,
                polls: 0,
                last_read_time_ms: None,
                max_poll_gap_ms: 0,
                timeline: Timeline {
                    file_number: (paths.len() > 1).then_some(index + 1),
                    ..Timeline::default()
                },
            })
            .collect();
        let start = Instant::now();
        Ok(Self {
            tool,
            files,
            clock: Clock {
                start,
                deadline: start + Duration::from_millis(MAX_RUN_MS),
                origin_ms: epoch_ms()?,
                previous_ms: 0,
            },
            failure: None,
        })
    }

    pub fn poll_before(&mut self, deadline: Instant) -> Result<(), Error> {
        self.clock.deadline = self.clock.deadline.min(deadline);
        self.poll()
    }

    pub fn poll(&mut self) -> Result<(), Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let result = self
            .files
            .iter_mut()
            .try_for_each(|file| file.poll(self.tool, &mut self.clock));
        self.failure = result.err();
        result
    }

    pub fn finish(mut self) -> Result<SetReport<FollowReport>, Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let comparison = super::compare(self.files.iter_mut().map(|f| &mut f.meters));
        Ok(SetReport {
            files: self.files.into_iter().map(Recording::finish).collect(),
            comparison,
        })
    }
}

pub struct Follow(FollowSet);

impl Follow {
    pub fn start(tool: Tool, path: &Path, version: &str) -> Result<Self, Error> {
        FollowSet::open(tool, &[path], version, MeterStream::default).map(Self)
    }

    pub fn poll_before(&mut self, deadline: Instant) -> Result<(), Error> {
        self.0.poll_before(deadline)
    }

    pub fn poll(&mut self) -> Result<(), Error> {
        self.0.poll()
    }

    pub fn finish(mut self) -> Result<FollowReport, Error> {
        if let Some(error) = self.0.failure {
            return Err(error);
        }
        Ok(self.0.files.remove(0).finish())
    }
}
