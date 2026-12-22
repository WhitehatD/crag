//! The model that says how close in meaning two texts are. What was said
//! ([`crate::observe::passages`]) is found by it, beside its words, and each
//! note has a vector here so the notes a question finds lead to the passages
//! near them. Notes themselves are found without it ([`crate::index`]).
//!
//! The model is optional twice over. A build without the `embed` feature has
//! no model at all, and a build with it may still find none: offline on first
//! run, the files cannot be fetched. In both cases what was said is found by its
//! words alone.
//!
//! Vectors are stored little-endian `f32`, normalised to unit length, so the
//! cosine of two of them is their dot product.

use super::engine::{EmbedEngine, Priority};
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// The model whose vectors this build writes and reads. A stored row naming
/// any other model is treated as missing and embedded again.
pub const MODEL: &str = "BAAI/bge-small-en-v1.5";

/// Length of one [`MODEL`] vector.
pub const DIMS: usize = 384;

/// How many sources the backfill embeds per batch.
pub const BACKFILL_BATCH: usize = 64;

/// Something that turns text into vectors.
pub trait TextEmbedder: Send + Sync {
    /// The model's name, as stored in `source_embeddings.model`.
    fn model(&self) -> &str;
    /// One vector per stored text.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    /// The vector for a query. A model trained with a query instruction
    /// prepends it here.
    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        let mut v = self.embed_queries(&[query.to_string()])?;
        v.pop()
            .ok_or_else(|| anyhow::anyhow!("the model returned no vector"))
    }
    /// Vectors for several queries in one call. A model trained with a query
    /// instruction prepends it to each.
    fn embed_queries(&self, queries: &[String]) -> Result<Vec<Vec<f32>>> {
        self.embed(queries)
    }
}

/// The text a source is embedded from: its tags, then its story.
pub fn text_of(content: &str, tags: Option<&str>) -> String {
    match tags.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{t}\n{content}"),
        None => content.to_string(),
    }
}

/// Scale a vector to unit length. A zero vector stays zero.
pub fn normalise(mut v: Vec<f32>) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        v.iter_mut().for_each(|x| *x /= norm);
    }
    v
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn encode(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn decode(blob: &[u8]) -> Vec<f32> {
    blob.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

/// A model, and every stored vector it wrote, held in memory.
///
/// The vectors are loaded once per process ([`Semantic::load`]) and kept in
/// step by [`Semantic::put`] on every write, so a recall never reads the
/// table.
pub struct Semantic {
    /// The process's one embedding engine, shared with every other ledger.
    engine: Arc<EmbedEngine>,
    vectors: RwLock<HashMap<i64, Vec<f32>>>,
    /// Vectors of what was said ([`crate::observe::passages`]), by passage id.
    passages: RwLock<HashMap<i64, Vec<f32>>>,
}

impl Semantic {
    /// A ledger's vectors, embedded by one private worker running `embedder`.
    /// For tests and tools; a daemon shares one engine ([`Semantic::with_engine`]).
    pub fn new(embedder: Box<dyn TextEmbedder>) -> Self {
        Self::with_engine(EmbedEngine::new(vec![embedder]).expect("one worker"))
    }

    /// A ledger's vectors, embedded by the process's shared `engine`.
    pub fn with_engine(engine: Arc<EmbedEngine>) -> Self {
        Semantic {
            engine,
            vectors: RwLock::new(HashMap::new()),
            passages: RwLock::new(HashMap::new()),
        }
    }

    /// The engine this ledger embeds with.
    pub fn engine(&self) -> &Arc<EmbedEngine> {
        &self.engine
    }

    /// The real model, fetched into `cache_dir` on first use and read from
    /// there after, as a private engine. `Err` when it cannot be had.
    #[cfg(feature = "embed")]
    pub fn open(cache_dir: &std::path::Path) -> Result<Self> {
        Ok(Self::with_engine(open_engine(cache_dir, 1)?))
    }

    /// Built without the `embed` feature: there is no model to open.
    #[cfg(not(feature = "embed"))]
    pub fn open(_cache_dir: &std::path::Path) -> Result<Self> {
        anyhow::bail!("this crag was built without the `embed` feature")
    }

    pub fn model(&self) -> &str {
        self.engine.model()
    }

    /// How many sources have a vector in memory.
    pub fn len(&self) -> usize {
        self.vectors.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Read every stored vector this model wrote. Returns how many.
    pub fn load(&self, conn: &Connection) -> Result<usize> {
        let mut stmt = conn.prepare(
            "SELECT source_id, vector FROM source_embeddings WHERE model = ?1 AND dims = ?2",
        )?;
        let rows = stmt
            .query_map(params![self.model(), DIMS as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut map = self.vectors.write().unwrap();
        for (id, blob) in rows {
            map.insert(id, decode(&blob));
        }
        Ok(map.len())
    }

    /// Hold `vector` as passage `id`'s, in memory only.
    pub fn put_passage(&self, id: i64, vector: Vec<f32>) {
        self.passages.write().unwrap().insert(id, vector);
    }

    /// Every passage with a vector, by cosine to `query`, best first, at most `n`.
    pub fn nearest_passages(&self, query: &[f32], n: usize) -> Vec<(i64, f32)> {
        let map = self.passages.read().unwrap();
        let mut all: Vec<(i64, f32)> = map.iter().map(|(id, v)| (*id, dot(query, v))).collect();
        all.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.0.cmp(&a.0)));
        all.truncate(n);
        all
    }

    /// The vector held for note `source_id`, if any.
    pub fn note_vector(&self, source_id: i64) -> Option<Vec<f32>> {
        self.vectors.read().unwrap().get(&source_id).cloned()
    }

    pub fn passage_similarity(&self, query: &[f32], id: i64) -> Option<f32> {
        self.passages
            .read()
            .unwrap()
            .get(&id)
            .map(|v| dot(query, v))
    }

    /// Hold `vector` as `source_id`'s, in memory only.
    pub fn put(&self, source_id: i64, vector: Vec<f32>) {
        self.vectors.write().unwrap().insert(source_id, vector);
    }

    /// Normalised vectors for `texts`, served as a write: what a save or an
    /// observation needs before it is searchable.
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.engine.embed(texts, Priority::Write)
    }

    /// Normalised vectors for `texts`, served only when nothing else waits.
    pub fn embed_background(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.engine.embed(texts, Priority::Background)
    }

    /// The normalised vector for a query, served before anything else.
    pub fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        self.engine.embed_query(query)
    }
}

/// Write one source's vector, replacing any it had.
pub fn store(conn: &Connection, source_id: i64, model: &str, vector: &[f32]) -> Result<()> {
    conn.execute(
        "INSERT INTO source_embeddings (source_id, model, dims, vector, at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(source_id) DO UPDATE
            SET model = excluded.model, dims = excluded.dims,
                vector = excluded.vector, at = excluded.at",
        params![
            source_id,
            model,
            vector.len() as i64,
            encode(vector),
            crate::store::stamp::utcnow_iso()
        ],
    )?;
    Ok(())
}

/// One source waiting for a vector.
pub struct Pending {
    pub id: i64,
    pub text: String,
}

/// Up to `limit` recallable ledger sources with no vector from `model`,
/// newest first.
pub fn pending(conn: &Connection, model: &str, limit: usize) -> Result<Vec<Pending>> {
    let mut stmt = conn.prepare(
        "SELECT i.id, i.content, i.tags
           FROM insights i
           LEFT JOIN source_embeddings e ON e.source_id = i.id
          WHERE i.origin = 'ledger'
            AND i.content <> ''
            AND i.status = 'active'
            AND i.superseded_by IS NULL
            AND (e.source_id IS NULL OR e.model <> ?1)
          ORDER BY i.id DESC
          LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![model, limit as i64], |r| {
            Ok(Pending {
                id: r.get(0)?,
                text: text_of(
                    &r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?.as_deref(),
                ),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Write a batch of vectors in one transaction, then hold them in memory.
pub fn store_batch(conn: &Connection, sem: &Semantic, rows: Vec<(i64, Vec<f32>)>) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for (id, v) in &rows {
        store(&tx, *id, sem.model(), v)?;
    }
    tx.commit()?;
    for (id, v) in rows {
        sem.put(id, v);
    }
    Ok(())
}

/// A model-free embedder: each word of three or more characters lands on one
/// of [`DIMS`] axes by hash, so texts sharing words point the same way and
/// texts sharing none are orthogonal. It ranks by shared words, not meaning;
/// it exists so what a model does can be exercised without loading one.
pub struct Hashed;

impl TextEmbedder for Hashed {
    fn model(&self) -> &str {
        "crag/hashed-words"
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|t| {
                let mut v = vec![0.0f32; DIMS];
                for w in t
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() > 2)
                {
                    let h = w
                        .to_lowercase()
                        .bytes()
                        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
                        });
                    v[(h % DIMS as u64) as usize] += 1.0;
                }
                v
            })
            .collect())
    }
}

/// The real model as a shared engine of `workers` workers, fetched into
/// `cache_dir` on first use. One per process.
#[cfg(feature = "embed")]
pub fn open_engine(cache_dir: &std::path::Path, workers: usize) -> Result<Arc<EmbedEngine>> {
    let workers = workers.max(1);
    bge::init_threads(workers * super::engine::THREADS_PER_WORKER)?;
    let mut all: Vec<Box<dyn TextEmbedder>> = Vec::with_capacity(workers);
    for _ in 0..workers {
        all.push(Box::new(bge::Bge::load(cache_dir)?));
    }
    EmbedEngine::new(all)
}

/// Built without the `embed` feature: there is no model to open.
#[cfg(not(feature = "embed"))]
pub fn open_engine(_cache_dir: &std::path::Path, _workers: usize) -> Result<Arc<EmbedEngine>> {
    anyhow::bail!("this crag was built without the `embed` feature")
}

#[cfg(feature = "embed")]
mod bge {
    use super::{TextEmbedder, MODEL};
    use anyhow::Result;
    use std::sync::Mutex;

    /// The instruction BGE v1.5 was trained to read before a short query
    /// that looks for passages.
    const QUERY_INSTRUCTION: &str = "Represent this sentence for searching relevant passages: ";

    /// [`MODEL`] through ONNX Runtime: one session, owned by one engine
    /// worker. The engine decides what runs when; the session only embeds.
    pub struct Bge {
        session: Mutex<fastembed::TextEmbedding>,
    }

    static THREADS: std::sync::OnceLock<std::result::Result<(), String>> =
        std::sync::OnceLock::new();

    /// One ONNX thread pool for the process, sized for the engine's workers,
    /// set before any session exists, never spinning while idle. fastembed's
    /// default (one spinning thread per core per session) let sixteen
    /// benchmark daemons slow the operator's own tenfold. The first call sizes it.
    pub fn init_threads(threads: usize) -> Result<()> {
        THREADS
            .get_or_init(|| {
                let threads = std::thread::available_parallelism()
                    .map_or(1, |n| n.get())
                    .min(threads.max(1));
                (|| -> Result<()> {
                    ort::init()
                        .with_global_thread_pool(
                            ort::environment::GlobalThreadPoolOptions::default()
                                .with_intra_threads(threads)?
                                .with_inter_threads(1)?
                                .with_spin_control(false)?,
                        )
                        .commit()?;
                    Ok(())
                })()
                .map_err(|e| format!("{e:#}"))
            })
            .clone()
            .map_err(|e| anyhow::anyhow!(e))
    }

    impl Bge {
        pub fn load(cache_dir: &std::path::Path) -> Result<Self> {
            init_threads(crate::recall::engine::THREADS_PER_WORKER)?;
            Ok(Bge {
                session: Mutex::new(fastembed::TextEmbedding::try_new(
                    fastembed::TextInitOptions::new(fastembed::EmbeddingModel::BGESmallENV15)
                        .with_cache_dir(cache_dir.to_path_buf())
                        .with_show_download_progress(false),
                )?),
            })
        }
    }

    impl TextEmbedder for Bge {
        fn model(&self) -> &str {
            MODEL
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            let n = texts.len().max(1);
            self.session.lock().unwrap().embed(texts, Some(n))
        }

        fn embed_queries(&self, queries: &[String]) -> Result<Vec<Vec<f32>>> {
            let texts: Vec<String> = queries
                .iter()
                .map(|q| format!("{QUERY_INSTRUCTION}{q}"))
                .collect();
            self.embed(&texts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn note(conn: &Connection, story: &str, tags: Option<&str>) -> i64 {
        recall::save_note(conn, story, Some("crag"), "decision", tags, None).unwrap()
    }

    #[test]
    fn a_vector_round_trips_through_its_blob() {
        let v = normalise(vec![3.0, 4.0]);
        assert_eq!(decode(&encode(&v)), v);
        assert_eq!(v, vec![0.6, 0.8]);
    }

    #[test]
    fn every_note_that_stands_waits_for_a_vector_once() {
        let conn = ledger();
        let a = note(&conn, "the daemon binds loopback", Some("network"));
        let old = note(&conn, "an old story", None);
        recall::save_note(
            &conn,
            "a new one",
            Some("crag"),
            "decision",
            None,
            Some(old),
        )
        .unwrap();
        let sem = Semantic::new(Box::new(Hashed));
        let waits = || pending(&conn, sem.model(), 10).unwrap();

        let batch = waits();
        assert_eq!(batch.len(), 2, "the replaced note is not among them");
        let texts: Vec<String> = batch.iter().map(|p| p.text.clone()).collect();
        assert!(texts.contains(&"network\nthe daemon binds loopback".to_string()));
        let vectors = sem.embed(&texts).unwrap();
        let rows = batch.iter().map(|p| p.id).zip(vectors).collect();
        store_batch(&conn, &sem, rows).unwrap();
        assert!(waits().is_empty());

        let fresh = Semantic::new(Box::new(Hashed));
        assert_eq!(
            fresh.load(&conn).unwrap(),
            2,
            "a new process reads them back"
        );
        assert_eq!(fresh.note_vector(a), sem.note_vector(a));
        assert!(fresh.note_vector(a).is_some() && fresh.note_vector(old).is_none());
    }

    #[test]
    fn a_vector_from_another_model_is_pending_again() {
        let conn = ledger();
        let id = note(&conn, "the daemon binds loopback", None);
        store(&conn, id, "some/other-model", &[1.0; DIMS]).unwrap();
        let pending = pending(&conn, Hashed.model(), 10).unwrap();
        assert_eq!(pending.iter().map(|p| p.id).collect::<Vec<_>>(), vec![id]);
        assert!(Semantic::new(Box::new(Hashed)).load(&conn).unwrap() == 0);
    }
}

/// Throughput of the shared engine on mixed-length texts, for tuning:
/// `CRAG_BENCH_WORKERS=8 cargo test --release -p crag-core
/// engine_throughput -- --ignored --nocapture`. One configuration per process.
#[cfg(all(test, feature = "embed"))]
mod throughput {
    #[test]
    #[ignore]
    fn engine_throughput() {
        let workers: usize = std::env::var("CRAG_BENCH_WORKERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4);
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap();
        let models = std::path::Path::new(&home).join(".crag").join("models");
        let engine = super::open_engine(&models, workers).unwrap();
        // Notes are short, passages long: roughly the LongMemEval write mix.
        let word = "the launch moved to march because the vendor slipped and ";
        let texts: Vec<String> = (0..1536)
            .map(|i| word.repeat(if i % 4 == 0 { 30 } else { 2 + i % 5 }))
            .collect();
        let jobs: Vec<Vec<String>> = texts.chunks(48).map(|c| c.to_vec()).collect();
        let t = std::time::Instant::now();
        std::thread::scope(|s| {
            for j in &jobs {
                let e = engine.clone();
                s.spawn(move || e.embed(j, crate::recall::engine::Priority::Write).unwrap());
            }
        });
        let secs = t.elapsed().as_secs_f64();
        eprintln!(
            "workers {workers}: {} texts in {secs:.1}s = {:.0} texts/s",
            texts.len(),
            texts.len() as f64 / secs
        );
    }
}
