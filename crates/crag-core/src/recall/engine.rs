//! One embedding engine per process, shared by every ledger it serves.
//!
//! Why this exists. Recall degraded to words alone whenever embedding could not
//! keep up, and it could not keep up because the unit of scale was wrong: every
//! ledger was its own daemon, with its own copy of the model and its own thread
//! pool, so N ledgers on one machine meant N models competing for the cores with
//! nothing deciding who goes first. A query then waited behind other ledgers'
//! saves until a timeout gave up on meaning. On a 256-core box, 124 ledgers made
//! 76% of recalls words-only.
//!
//! The engine fixes the unit: the model is loaded once, into a fixed number of
//! workers sized to the machine, and every request from every ledger goes
//! through one scheduler with three classes:
//!
//! - [`Priority::Query`]: a recall's query. Always taken first, and batched: all
//!   queries waiting when a worker frees up are embedded in one call.
//! - [`Priority::Write`]: what a save or an observation needs before it is
//!   searchable. Taken next.
//! - [`Priority::Background`]: re-embedding old rows (a model change, the
//!   sentences of old notes). Taken only when nothing else waits, and never by
//!   the last idle worker, so a query always finds a worker within one batch.
//!
//! Long jobs run one batch at a time and go back into the queue between
//! batches, so a query arriving during a 500-text backfill waits for at most one
//! batch, not the whole job. Nothing here times out: a caller gets its vectors,
//! or an error from the model. Load is visible in [`EmbedEngine::stats`].

use super::embed::{TextEmbedder, DIMS};
use anyhow::{anyhow, bail, Result};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};

/// Who is waiting for a vector, which decides who is served first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Query,
    Write,
    Background,
}

/// Texts per inference call. Bounds how long a query can wait behind a batch
/// already running.
pub const BATCH: usize = 16;

/// Queries embedded together in one call when several wait at once.
const QUERY_BATCH: usize = 32;

/// What a job's caller is handed when it is done. A callback, not a thread
/// parked on a channel: a caller that awaits it (the daemon) holds no thread
/// while the job waits its turn, however long the queue.
type Reply = Box<dyn FnOnce(Result<Vec<Vec<f32>>>) + Send>;

struct Job {
    texts: Vec<String>,
    done: Vec<Vec<f32>>,
    query: bool,
    reply: Reply,
}

#[derive(Default)]
struct Queues {
    query: VecDeque<Job>,
    write: VecDeque<Job>,
    background: VecDeque<Job>,
    idle: usize,
    /// Write chunks taken since background last had a turn.
    writes_since_background: usize,
    /// The engine was dropped: workers finish what is queued and exit.
    closed: bool,
}

/// Under writes that never stop, background work still gets one chunk in
/// every `BACKGROUND_SHARE + 1`. Without it, background ran only on an empty
/// write queue, and a busy daemon never embedded passages at all: 150
/// LongMemEval questions writing at once left some questions' passages
/// unembedded after 15 minutes (2026-12-01).
pub const BACKGROUND_SHARE: usize = 4;

impl Queues {
    fn is_empty(&self) -> bool {
        self.query.is_empty() && self.write.is_empty() && self.background.is_empty()
    }
}

struct Shared {
    queues: Mutex<Queues>,
    ready: Condvar,
    workers: usize,
    embedded: [AtomicU64; 3],
}

/// The shared engine. Cheap to clone through its `Arc`.
pub struct EmbedEngine {
    model: String,
    min_similarity: f32,
    shared: Arc<Shared>,
}

/// A snapshot of the engine's load, for `/health`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Stats {
    pub workers: usize,
    pub idle: usize,
    pub queued_query: usize,
    pub queued_write: usize,
    pub queued_background: usize,
    pub embedded_query: u64,
    pub embedded_write: u64,
    pub embedded_background: u64,
}

impl EmbedEngine {
    /// An engine running one worker per embedder. Every embedder must be the
    /// same model: they are interchangeable workers.
    pub fn new(embedders: Vec<Box<dyn TextEmbedder>>) -> Result<Arc<EmbedEngine>> {
        let first = embedders
            .first()
            .ok_or_else(|| anyhow!("an engine needs at least one worker"))?;
        let model = first.model().to_string();
        let min_similarity = first.min_similarity();
        if embedders.iter().any(|e| e.model() != model) {
            bail!("every worker of one engine must run the same model");
        }
        let shared = Arc::new(Shared {
            queues: Mutex::new(Queues::default()),
            ready: Condvar::new(),
            workers: embedders.len(),
            embedded: Default::default(),
        });
        for (i, embedder) in embedders.into_iter().enumerate() {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name(format!("crag-embed-{i}"))
                .spawn(move || work(shared, embedder))?;
        }
        Ok(Arc::new(EmbedEngine {
            model,
            min_similarity,
            shared,
        }))
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn min_similarity(&self) -> f32 {
        self.min_similarity
    }

    /// One vector per text, served in `priority`'s turn. Blocks until done.
    pub fn embed(&self, texts: &[String], priority: Priority) -> Result<Vec<Vec<f32>>> {
        self.wait(texts.to_vec(), false, priority)
    }

    /// The vector for a query, served first. Blocks until done.
    pub fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        self.wait(vec![query.to_string()], true, Priority::Query)?
            .pop()
            .ok_or_else(|| anyhow!("the model returned no vector"))
    }

    /// Queue `texts` (as queries when `query`) and return at once; `done` is
    /// called with the vectors, on an engine worker. Nothing waits on a thread.
    pub fn submit(
        &self,
        texts: Vec<String>,
        query: bool,
        priority: Priority,
        done: impl FnOnce(Result<Vec<Vec<f32>>>) + Send + 'static,
    ) {
        if texts.is_empty() {
            done(Ok(Vec::new()));
            return;
        }
        let job = Job {
            done: Vec::with_capacity(texts.len()),
            texts,
            query,
            reply: Box::new(done),
        };
        {
            let mut q = self.shared.queues.lock().unwrap();
            match priority {
                Priority::Query => q.query.push_back(job),
                Priority::Write => q.write.push_back(job),
                Priority::Background => q.background.push_back(job),
            }
        }
        self.shared.ready.notify_all();
    }

    fn wait(&self, texts: Vec<String>, query: bool, priority: Priority) -> Result<Vec<Vec<f32>>> {
        let (tx, rx) = mpsc::channel();
        self.submit(texts, query, priority, move |r| {
            let _ = tx.send(r);
        });
        rx.recv()
            .map_err(|_| anyhow!("the embedding engine stopped"))?
    }

    pub fn stats(&self) -> Stats {
        let q = self.shared.queues.lock().unwrap();
        let n = |i: usize| self.shared.embedded[i].load(Ordering::Relaxed);
        Stats {
            workers: self.shared.workers,
            idle: q.idle,
            queued_query: q.query.len(),
            queued_write: q.write.len(),
            queued_background: q.background.len(),
            embedded_query: n(0),
            embedded_write: n(1),
            embedded_background: n(2),
        }
    }
}

impl Drop for EmbedEngine {
    fn drop(&mut self) {
        self.shared.queues.lock().unwrap().closed = true;
        self.shared.ready.notify_all();
    }
}

/// What a worker takes next: a batch of queries, or one batch of one job.
enum Turn {
    Queries(Vec<Job>),
    Chunk(Job, Priority),
}

fn next(q: &mut Queues, workers: usize) -> Option<Turn> {
    if !q.query.is_empty() {
        let n = q.query.len().min(QUERY_BATCH);
        return Some(Turn::Queries(q.query.drain(..n).collect()));
    }
    let background_due = q.writes_since_background >= BACKGROUND_SHARE && !q.background.is_empty();
    if !background_due {
        if let Some(job) = q.write.pop_front() {
            q.writes_since_background += 1;
            return Some(Turn::Chunk(job, Priority::Write));
        }
    }
    // Background work never takes the last idle worker: one stays free for
    // the next query. `idle` still counts this worker here.
    if workers == 1 || q.idle > 1 || background_due {
        if let Some(job) = q.background.pop_front() {
            q.writes_since_background = 0;
            return Some(Turn::Chunk(job, Priority::Background));
        }
    }
    // Background was due but this worker may not take it: writes go on.
    if let Some(job) = q.write.pop_front() {
        q.writes_since_background += 1;
        return Some(Turn::Chunk(job, Priority::Write));
    }
    None
}

fn work(shared: Arc<Shared>, embedder: Box<dyn TextEmbedder>) {
    loop {
        let turn = {
            let mut q = shared.queues.lock().unwrap();
            q.idle += 1;
            let turn = loop {
                if let Some(t) = next(&mut q, shared.workers) {
                    break t;
                }
                if q.closed && q.is_empty() {
                    return;
                }
                q = shared.ready.wait(q).unwrap();
            };
            q.idle -= 1;
            turn
        };
        match turn {
            Turn::Queries(jobs) => {
                let texts: Vec<String> = jobs.iter().map(|j| j.texts[0].clone()).collect();
                let out = embed_queries(embedder.as_ref(), &texts);
                shared.embedded[0].fetch_add(texts.len() as u64, Ordering::Relaxed);
                match out {
                    Ok(vectors) => {
                        for (job, v) in jobs.into_iter().zip(vectors) {
                            (job.reply)(Ok(vec![v]));
                        }
                    }
                    Err(e) => {
                        for job in jobs {
                            (job.reply)(Err(anyhow!("{e:#}")));
                        }
                    }
                }
            }
            Turn::Chunk(mut job, priority) => {
                let from = job.done.len();
                let to = (from + BATCH).min(job.texts.len());
                let out = if job.query {
                    embed_queries(embedder.as_ref(), &job.texts[from..to])
                } else {
                    embedder
                        .embed(&job.texts[from..to])
                        .and_then(|v| v.into_iter().map(checked).collect::<Result<Vec<_>>>())
                };
                let slot = if priority == Priority::Write { 1 } else { 2 };
                shared.embedded[slot].fetch_add((to - from) as u64, Ordering::Relaxed);
                match out {
                    Err(e) => {
                        (job.reply)(Err(e));
                    }
                    Ok(v) if v.len() != to - from => {
                        (job.reply)(Err(anyhow!("{} texts gave {} vectors", to - from, v.len())));
                    }
                    Ok(v) => {
                        job.done.extend(v);
                        if job.done.len() == job.texts.len() {
                            (job.reply)(Ok(job.done));
                        } else {
                            // Back to the front of its own queue: a query that
                            // arrived meanwhile goes first, then this resumes.
                            let mut q = shared.queues.lock().unwrap();
                            match priority {
                                Priority::Write => q.write.push_front(job),
                                _ => q.background.push_front(job),
                            }
                            drop(q);
                            shared.ready.notify_one();
                        }
                    }
                }
            }
        }
    }
}

fn embed_queries(embedder: &dyn TextEmbedder, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    embedder
        .embed_queries(texts)?
        .into_iter()
        .map(checked)
        .collect()
}

fn checked(v: Vec<f32>) -> Result<Vec<f32>> {
    if v.len() != DIMS {
        bail!("the model returned a {}-long vector, not {DIMS}", v.len());
    }
    Ok(super::embed::normalise(v))
}

/// How many workers this machine runs: one per eight cores, at least one, at
/// most eight; `CRAG_EMBED_WORKERS` overrides. Each worker uses
/// [`THREADS_PER_WORKER`] threads, so the engine never takes more than half the
/// machine and the default on a 32-core laptop is four workers.
pub fn default_workers() -> usize {
    if let Some(n) = std::env::var("CRAG_EMBED_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
    {
        return n;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    (cores / 8).clamp(1, 8)
}

/// Threads each worker's inference uses.
pub const THREADS_PER_WORKER: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::embed::Hashed;
    use std::time::{Duration, Instant};

    /// A worker that takes `delay` per call: long enough to see the order.
    struct Slow(Duration, Arc<Mutex<Vec<&'static str>>>);

    impl TextEmbedder for Slow {
        fn model(&self) -> &str {
            "slow"
        }
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            std::thread::sleep(self.0);
            self.1.lock().unwrap().push("doc");
            Hashed.embed(texts)
        }
        fn embed_queries(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            std::thread::sleep(self.0);
            self.1.lock().unwrap().push("query");
            Hashed.embed(texts)
        }
    }

    #[test]
    fn every_text_gets_its_own_vector_in_order() {
        let engine = EmbedEngine::new(vec![Box::new(Hashed), Box::new(Hashed)]).unwrap();
        let texts: Vec<String> = (0..100)
            .map(|i| format!("note number {i} about kettles"))
            .collect();
        let v = engine.embed(&texts, Priority::Write).unwrap();
        assert_eq!(v.len(), 100);
        assert_eq!(
            v[7],
            Hashed
                .embed(&texts[7..8])
                .unwrap()
                .into_iter()
                .map(|x| checked(x).unwrap())
                .next()
                .unwrap()
        );
    }

    #[test]
    fn a_query_waits_for_at_most_one_batch_of_a_long_background_job() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let engine =
            EmbedEngine::new(vec![Box::new(Slow(Duration::from_millis(20), log.clone()))]).unwrap();
        let e2 = engine.clone();
        // 40 batches of 20 ms: 800 ms of backfill, so a slow CI runner's noise
        // cannot blur the difference between one batch and the whole job.
        let texts: Vec<String> = (0..BATCH * 40).map(|i| format!("old note {i}")).collect();
        let bg = std::thread::spawn(move || e2.embed(&texts, Priority::Background).unwrap().len());
        std::thread::sleep(Duration::from_millis(30));
        let t = Instant::now();
        engine.embed_query("kettle").unwrap();
        // At most the batch already running, then the query: about 40 ms, not
        // the ~770 ms of backfill still to go.
        assert!(
            t.elapsed() < Duration::from_millis(400),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(bg.join().unwrap(), BATCH * 40);
        let order = log.lock().unwrap().clone();
        let q = order.iter().position(|s| *s == "query").unwrap();
        assert!(
            q < order.len() - 1,
            "the query ran before the backfill finished: {order:?}"
        );
    }

    #[test]
    fn queries_waiting_together_are_embedded_in_one_call() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let engine =
            EmbedEngine::new(vec![Box::new(Slow(Duration::from_millis(50), log.clone()))]).unwrap();
        // Occupy the only worker, then queue ten queries behind it.
        let e0 = engine.clone();
        let busy =
            std::thread::spawn(move || e0.embed(&["x".to_string()], Priority::Write).unwrap());
        std::thread::sleep(Duration::from_millis(10));
        let hs: Vec<_> = (0..10)
            .map(|i| {
                let e = engine.clone();
                std::thread::spawn(move || e.embed_query(&format!("query {i}")).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        busy.join().unwrap();
        let queries = log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| **s == "query")
            .count();
        assert!(queries <= 2, "ten waiting queries took {queries} calls");
    }

    #[test]
    fn background_gets_its_share_under_writes_that_never_stop() {
        let job = || Job {
            texts: vec!["a".into()],
            done: vec![],
            query: false,
            reply: Box::new(|_| {}),
        };
        let mut q = Queues {
            idle: 1,
            ..Default::default()
        };
        for _ in 0..20 {
            q.write.push_back(job());
        }
        q.background.push_back(job());
        let kinds: Vec<Priority> = (0..BACKGROUND_SHARE + 1)
            .map(|_| match next(&mut q, 4) {
                Some(Turn::Chunk(_, p)) => p,
                _ => panic!("no turn"),
            })
            .collect();
        assert_eq!(kinds[BACKGROUND_SHARE], Priority::Background, "{kinds:?}");
        assert!(kinds[..BACKGROUND_SHARE]
            .iter()
            .all(|p| *p == Priority::Write));
        // Queries still go first, always.
        q.query.push_back(Job {
            query: true,
            ..job()
        });
        assert!(matches!(next(&mut q, 4), Some(Turn::Queries(_))));
    }

    #[test]
    fn background_never_takes_the_last_idle_worker() {
        let mut q = Queues {
            idle: 1,
            ..Default::default()
        };
        q.background.push_back(Job {
            texts: vec!["a".into()],
            done: vec![],
            query: false,
            reply: Box::new(|_| {}),
        });
        assert!(next(&mut q, 2).is_none());
        q.idle = 2;
        assert!(matches!(
            next(&mut q, 2),
            Some(Turn::Chunk(_, Priority::Background))
        ));
    }
}
