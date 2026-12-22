//! Recall by meaning as well as by words.
//!
//! Every ledger source's story (with its tags) is turned into one vector by a
//! local embedding model and kept in `source_embeddings`. A recall embeds the
//! query, takes the stored vectors nearest to it by cosine, and fuses that
//! list with the full-text ranking by reciprocal rank (RRF). A note found by
//! either list can be returned; a note found by both ranks highest.
//!
//! The model is optional twice over. A build without the `embed` feature has
//! no model at all, and a build with it may still find none — offline on
//! first run, the files cannot be fetched. In both cases recall is the
//! full-text ranking alone and says so: [`Ranking::Fts`].
//!
//! Vectors are stored little-endian `f32`, normalised to unit length, so the
//! cosine of two of them is their dot product.

use super::engine::{EmbedEngine, Priority};
use crate::recall::{self, Hit, Scope, HAS_WORDS};
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// The model whose vectors this build writes and reads. A stored row naming
/// any other model is treated as missing and embedded again.
pub const MODEL: &str = "BAAI/bge-small-en-v1.5";

/// Length of one [`MODEL`] vector.
pub const DIMS: usize = 384;

/// How many candidates each list contributes before fusion.
pub const LIST: usize = 50;

/// The RRF constant: a note at rank `r` in one list contributes
/// `1 / (RRF_K + r)`, ranks counted from 1.
pub const RRF_K: f64 = 60.0;

/// The most query terms for which a word in a note's label keeps the note
/// past the floor: below this, the query's vector says little.
const SHORT_QUERY: usize = 3;

/// The relevance floor: the least cosine similarity at which a [`MODEL`]
/// vector counts as on topic for a query.
///
/// A query always has nearest neighbours, however unrelated, and full-text
/// coverage cannot say "nothing matches" either (a long note contains most
/// ordinary words), so recall needs a floor the model itself supplies. It is
/// on cosine similarity rather than on the fused score because a fused score
/// is made of ranks: the first hit of a junk list scores exactly what the
/// first hit of a good list does.
///
/// Measured with [`MODEL`] on a copy of a real ledger (3.7K notes), see
/// `bench_on_a_copy_of_a_real_ledger`: the best note for an unrelated or
/// nonsense query scored at most 0.626 (gibberish, which the model embeds as
/// a generic vector), while the intended note of each of 20 real questions
/// scored 0.634 to 0.851. 0.63 sits in that gap, which is narrow: a real
/// question whose best note is a loose fit can fall under it.
pub const MIN_SIMILARITY: f32 = 0.63;

/// How many sources the backfill embeds per batch.
pub const BACKFILL_BATCH: usize = 64;

/// Which rankings a recall used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ranking {
    /// Full-text only: no model, or no stored vectors yet.
    Fts,
    /// Full-text and cosine, fused.
    FtsEmbed,
}

impl Ranking {
    pub fn as_str(self) -> &'static str {
        match self {
            Ranking::Fts => "fts",
            Ranking::FtsEmbed => "fts+embed",
        }
    }
}

/// Something that turns text into vectors.
pub trait TextEmbedder: Send + Sync {
    /// The model's name, as stored in `source_embeddings.model`.
    fn model(&self) -> &str;
    /// The relevance floor (see [`MIN_SIMILARITY`]). A property of the
    /// model: each spreads unrelated texts over a different range.
    fn min_similarity(&self) -> f32 {
        MIN_SIMILARITY
    }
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

    pub fn min_similarity(&self) -> f32 {
        self.engine.min_similarity()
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

    /// Let go of the vectors of passages that are no longer kept.
    pub fn drop_passages(&self, ids: &[i64]) {
        let mut map = self.passages.write().unwrap();
        for id in ids {
            map.remove(id);
        }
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

    /// Every source with a vector, by cosine to `query`, best first, at most `n`.
    fn nearest(&self, query: &[f32], n: usize) -> Vec<(i64, f32)> {
        let map = self.vectors.read().unwrap();
        let mut all: Vec<(i64, f32)> = map.iter().map(|(id, v)| (*id, dot(query, v))).collect();
        all.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.0.cmp(&a.0)));
        all.truncate(n);
        all
    }

    fn similarity(&self, query: &[f32], source_id: i64) -> Option<f32> {
        self.vectors
            .read()
            .unwrap()
            .get(&source_id)
            .map(|v| dot(query, v))
    }
}

/// Write one source's vector, replacing any it had. Says whether it was written:
/// a note can be deleted, here or by another process, while its words are being
/// embedded, and nothing that was made of them may come back ([`HAS_WORDS`]).
pub fn store(conn: &Connection, source_id: i64, model: &str, vector: &[f32]) -> Result<bool> {
    let written = conn.execute(
        &format!(
            "INSERT INTO source_embeddings (source_id, model, dims, vector, at)
             SELECT ?1, ?2, ?3, ?4, ?5 FROM insights WHERE {HAS_WORDS}
             ON CONFLICT(source_id) DO UPDATE
                SET model = excluded.model, dims = excluded.dims,
                    vector = excluded.vector, at = excluded.at"
        ),
        params![
            source_id,
            model,
            vector.len() as i64,
            encode(vector),
            crate::store::stamp::utcnow_iso()
        ],
    )?;
    Ok(written > 0)
}

/// One source waiting for a vector.
pub struct Pending {
    pub id: i64,
    pub text: String,
}

/// Up to `limit` recallable ledger sources with no vector from `model`,
/// newest first.
pub fn pending(conn: &Connection, model: &str, limit: usize) -> Result<Vec<Pending>> {
    // By the two tables' keys first: usually none is left, and that is known
    // without reading a note or a vector.
    let mut stmt = conn.prepare(
        "SELECT i.id, i.content, i.tags
           FROM insights i
          WHERE i.id IN (SELECT id FROM insights WHERE superseded_by IS NULL
                         EXCEPT SELECT source_id FROM source_embeddings WHERE model = ?1)
            AND i.origin = 'ledger'
            AND i.content <> ''
            AND i.status = 'active'
            AND i.superseded_by IS NULL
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

/// Embed one batch of pending sources. No connection is involved: this is the
/// slow part, and it runs without any lock held.
///
/// Texts go to the model shortest first: it pads each chunk to its longest
/// text, so chunks of alike length waste the least.
pub fn embed_batch(sem: &Semantic, batch: &[Pending]) -> Result<Vec<(i64, Vec<f32>)>> {
    let mut order: Vec<&Pending> = batch.iter().collect();
    order.sort_by_key(|p| p.text.len());
    let texts: Vec<String> = order.iter().map(|p| p.text.clone()).collect();
    let vectors = sem.embed(&texts)?;
    Ok(order.iter().map(|p| p.id).zip(vectors).collect())
}

/// Write a batch of vectors in one transaction, then hold in memory those that
/// were written.
pub fn store_batch(
    conn: &Connection,
    sem: &Semantic,
    mut rows: Vec<(i64, Vec<f32>)>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let mut written = std::collections::HashSet::new();
    for (id, v) in &rows {
        if store(&tx, *id, sem.model(), v)? {
            written.insert(*id);
        }
    }
    tx.commit()?;
    rows.retain(|(id, _)| written.contains(id));
    for (id, v) in rows {
        sem.put(id, v);
    }
    Ok(())
}

/// Embed every pending source through one connection, a batch at a time.
/// Returns how many were embedded. For a caller that owns its connection
/// outright; the daemon interleaves the same three steps with its lock.
pub fn backfill(conn: &Connection, sem: &Semantic) -> Result<usize> {
    let mut done = 0;
    loop {
        let batch = pending(conn, sem.model(), BACKFILL_BATCH)?;
        if batch.is_empty() {
            return Ok(done);
        }
        done += batch.len();
        let rows = embed_batch(sem, &batch)?;
        store_batch(conn, sem, rows)?;
    }
}

/// A recall's hits and the ranking that produced them.
pub struct Recalled {
    pub hits: Vec<Hit>,
    pub ranking: Ranking,
    /// The similarity floor the model applied; `None` for [`Ranking::Fts`].
    pub floor: Option<f32>,
    /// Full-text candidates the floor removed: notes that shared the query's
    /// words and that the model judged off topic.
    pub dropped: usize,
}

/// Ask what is known about something.
///
/// With a model and a query vector (`meaning`): the full-text top [`LIST`]
/// and the cosine top [`LIST`] are each cut to the notes the model finds on
/// topic (similarity at or above [`TextEmbedder::min_similarity`]; a note
/// with no vector yet is judged by words alone and stays), then fused by
/// reciprocal rank, ordered by the fused score times [`Hit::demotion`], at
/// most `limit`. A query nothing in the ledger is about therefore returns
/// nothing. Without a model — or with no
/// stored vectors yet — this is [`recall::recall`] exactly, and says
/// [`Ranking::Fts`].
///
/// Each hit's `score`, `matched` and `terms` are its full-text coverage
/// either way, so a caller filtering on coverage filters the same thing.
pub fn recall(
    conn: &Connection,
    meaning: Option<(&Semantic, &[f32])>,
    query: &str,
    scope: &Scope,
    limit: usize,
) -> Result<Recalled> {
    let Some((sem, qv)) = meaning.filter(|(s, _)| !s.is_empty()) else {
        return Ok(Recalled {
            hits: recall::recall(conn, query, scope, limit)?,
            ranking: Ranking::Fts,
            floor: None,
            dropped: 0,
        });
    };
    if limit == 0 {
        return Ok(Recalled {
            hits: Vec::new(),
            ranking: Ranking::FtsEmbed,
            floor: Some(sem.min_similarity()),
            dropped: 0,
        });
    }
    let floor = sem.min_similarity();

    // Words: the full-text candidates the model does not rule out.
    let mut words = recall::ranked(conn, query, scope, LIST * 4, LIST * 4)?;
    // A long note's one vector averages everything it says; the sentence
    // nearest the query is what it says about the query. A note is judged
    // by whichever of the two is closer.
    for h in &mut words {
        let whole = sem.similarity(qv, h.id);
        let best = super::sentences::best_cosine(conn, h.id, qv);
        h.similarity = match (whole, best) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    let candidates = words.len();
    // On a short query, a note whose own label carries a query term stays
    // whatever the model makes of it: a query of a word or three embeds as a
    // generic vector, and the agent that wrote `shopstream.architecture`
    // already said what the note is about. A long query nearly always shares
    // some word with some label, so there the model judges every match.
    words.retain(|h| {
        (h.labelled && h.terms <= SHORT_QUERY) || h.similarity.is_none_or(|s| s >= floor)
    });
    let dropped = candidates - words.len();
    words.truncate(LIST);

    // Meaning: the nearest vectors on topic, then only those recall may
    // return (active, current, in scope), then the first LIST of them.
    let near: Vec<(i64, f32)> = sem
        .nearest(qv, LIST * 20)
        .into_iter()
        .filter(|(_, s)| *s >= floor)
        .collect();
    let mut eligible = recallable(conn, query, &near, scope)?;
    let near: Vec<(i64, f32)> = near
        .into_iter()
        .filter(|(id, _)| eligible.contains_key(id))
        .take(LIST)
        .collect();

    let mut fused: HashMap<i64, f64> = HashMap::new();
    for (rank, h) in words.iter().enumerate() {
        *fused.entry(h.id).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
    }
    for (rank, (id, _)) in near.iter().enumerate() {
        *fused.entry(*id).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
    }

    let mut hits: Vec<Hit> = words;
    for (id, similarity) in &near {
        if hits.iter().any(|h| h.id == *id) {
            continue;
        }
        if let Some(mut h) = eligible.remove(id) {
            h.similarity = Some(*similarity);
            hits.push(h);
        }
    }
    for h in &mut hits {
        h.fused = fused.get(&h.id).copied();
    }
    let by_fused = |a: &Hit, b: &Hit| {
        (b.fused.unwrap_or(0.0) * b.demotion())
            .total_cmp(&(a.fused.unwrap_or(0.0) * a.demotion()))
            .then(b.score.total_cmp(&a.score))
            .then(b.id.cmp(&a.id))
    };
    // Best first undemoted, so the first STANDING_CAP are the ones weighed,
    // then again with each note's demotion applied.
    hits.sort_by(by_fused);
    hits.truncate(recall::STANDING_CAP.max(limit));
    recall::standing(conn, &mut hits)?;
    hits.sort_by(by_fused);
    hits.truncate(limit);
    Ok(Recalled {
        hits,
        ranking: Ranking::FtsEmbed,
        floor: Some(floor),
        dropped,
    })
}

/// How many candidates each list gives the ranker: the full-text matches and
/// the nearest by meaning, over every project.
const POOL: usize = 200;

/// How many of the newest notes of the caller's projects are candidates
/// whatever the query says: what an agent needs next was most often saved
/// last.
const RECENT: usize = 30;

/// The ranker's weights, one per thing recall knows about a candidate. A
/// logistic model fitted on 235 replayed real prompts (`bench/diag`, five
/// folds by time, so no prompt scored itself): the note the agent then
/// opened was in the top 20 for 57.4% of prompts, against 41.3% for the
/// reciprocal-rank fusion this replaces. A fixed sum, no model is run.
const W_IN_WORDS: f64 = 0.903;
const W_IN_NEAR: f64 = 0.904;
const W_COSINE: f64 = 2.686;
const W_COSINE_WHOLE: f64 = 2.475;
const W_LOG_AGE_DAYS: f64 = -0.975;
const W_HERE: f64 = 1.728;
const W_NO_PROJECT: f64 = 1.736;

/// One recall for a caller standing in `here`: candidates from every project
/// (the full-text matches, the nearest by meaning, the newest notes of
/// `here`), nothing dropped for a low similarity, each scored by the ranker
/// above and the best `limit` returned. A hit's `fused` is its score as a
/// probability, `similarity` the closer of its whole-note and best-sentence
/// cosine. Without vectors this is [`recall`] over every project.
pub fn ranked_for(
    conn: &Connection,
    meaning: Option<(&Semantic, &[f32])>,
    query: &str,
    here: &[String],
    limit: usize,
) -> Result<Recalled> {
    let Some((sem, qv)) = meaning.filter(|(s, _)| !s.is_empty()) else {
        return recall(conn, meaning, query, &Scope::All, limit);
    };
    let mut hits = recall::ranked(conn, query, &Scope::All, POOL, POOL)?;
    let in_words: std::collections::HashSet<i64> = hits.iter().map(|h| h.id).collect();
    let near = sem.nearest(qv, POOL * 5);
    // Read nearest first, a batch at a time, until POOL of them may be
    // recalled: reading and scoring all POOL * 5 cost most of a recall.
    let mut eligible = HashMap::new();
    for batch in near.chunks(POOL) {
        eligible.extend(recallable(conn, query, batch, &Scope::All)?);
        if eligible.len() >= POOL {
            break;
        }
    }
    let mut in_near = std::collections::HashSet::new();
    let kept: Vec<i64> = near
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| eligible.contains_key(id))
        .take(POOL)
        .collect();
    for id in kept {
        in_near.insert(id);
        if !in_words.contains(&id) {
            if let Some(h) = eligible.remove(&id) {
                hits.push(h);
            }
        }
    }
    for id in newest(conn, here, RECENT)? {
        if !hits.iter().any(|h| h.id == id) {
            if let Some(h) = recall::by_id(conn, query, id)? {
                hits.push(h);
            }
        }
    }
    let now = crate::store::stamp::now().as_secs() as i64;
    for h in &mut hits {
        let whole = sem.similarity(qv, h.id);
        let best = super::sentences::best_cosine(conn, h.id, qv);
        let cosine = match (whole, best) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let days = h
            .created_at
            .as_deref()
            .and_then(crate::clock::unix_seconds)
            .map_or(365.0, |t| ((now - t).max(0) as f64) / 86_400.0);
        let project = h.project.as_deref().unwrap_or("");
        let s = W_IN_WORDS * f64::from(u8::from(in_words.contains(&h.id)))
            + W_IN_NEAR * f64::from(u8::from(in_near.contains(&h.id)))
            + W_COSINE * f64::from(cosine.unwrap_or(0.0))
            + W_COSINE_WHOLE * f64::from(whole.unwrap_or(0.0))
            + W_LOG_AGE_DAYS * days.ln_1p()
            + W_HERE
                * f64::from(u8::from(
                    !project.is_empty() && here.iter().any(|p| p == project),
                ))
            + W_NO_PROJECT * f64::from(u8::from(project.is_empty()));
        h.similarity = cosine;
        h.fused = Some(1.0 / (1.0 + (-s).exp()));
    }
    // A query nothing is about returns nothing: no candidate shares a word
    // with it and none is on topic by the model's floor. Otherwise every
    // candidate is ranked, none dropped, the newest of the caller's projects
    // among them.
    let floor = sem.min_similarity();
    if in_words.is_empty() && hits.iter().all(|h| h.similarity.is_none_or(|s| s < floor)) {
        hits.clear();
    }
    let by_score = |a: &Hit, b: &Hit| {
        (b.fused.unwrap_or(0.0) * b.demotion())
            .total_cmp(&(a.fused.unwrap_or(0.0) * a.demotion()))
            .then(b.id.cmp(&a.id))
    };
    hits.sort_by(by_score);
    hits.truncate(recall::STANDING_CAP.max(limit));
    recall::standing(conn, &mut hits)?;
    hits.sort_by(by_score);
    hits.truncate(limit);
    Ok(Recalled {
        hits,
        ranking: Ranking::FtsEmbed,
        floor: None,
        dropped: 0,
    })
}

/// The `n` newest live notes of `projects`, newest first.
fn newest(conn: &Connection, projects: &[String], n: usize) -> Result<Vec<i64>> {
    if projects.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; projects.len()].join(",");
    let sql = format!(
        "SELECT id FROM insights
          WHERE project IN ({marks}) AND origin = 'ledger' AND status = 'active'
            AND superseded_by IS NULL
          ORDER BY created_at DESC, id DESC
          LIMIT {n}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let ids = stmt
        .query_map(rusqlite::params_from_iter(projects), |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(ids)
}

/// The notes among `candidates` that recall may return (active, not
/// superseded, in `scope`) as hits scored by coverage of `query`.
fn recallable(
    conn: &Connection,
    query: &str,
    candidates: &[(i64, f32)],
    scope: &Scope,
) -> Result<HashMap<i64, Hit>> {
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }
    let marks = vec!["?"; candidates.len()].join(",");
    let (in_scope, scope_args) = scope.clause("project", candidates.len() + 1);
    let sql = format!(
        "SELECT id, project, type, content, tags, created_at, subject, headline FROM insights
          WHERE id IN ({marks})
            AND status = 'active'
            AND superseded_by IS NULL
            AND {in_scope}"
    );
    let mut args: Vec<rusqlite::types::Value> = candidates
        .iter()
        .map(|(id, _)| rusqlite::types::Value::Integer(*id))
        .collect();
    args.extend(scope_args);

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                recall::label_of(r.get(6)?, r.get(7)?),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .map(
            |(id, project, note_type, content, tags, created_at, label)| {
                (
                    id,
                    recall::hit_of(
                        query, id, project, note_type, content, tags, created_at, &label,
                    ),
                )
            },
        )
        .collect())
}

/// A model-free embedder: each word of three or more characters lands on one
/// of [`DIMS`] axes by hash, so texts sharing words point the same way and
/// texts sharing none are orthogonal. It ranks by shared words, not meaning;
/// it exists so recall's fusion can be exercised without loading a model.
pub struct Hashed;

impl TextEmbedder for Hashed {
    fn model(&self) -> &str {
        "crag/hashed-words"
    }
    fn min_similarity(&self) -> f32 {
        0.3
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
    // The library that fetches the model panics where there is no home folder,
    // also when it is told where the files go.
    #[cfg(unix)]
    anyhow::ensure!(
        std::env::home_dir().is_some_and(|home| !home.as_os_str().is_empty()),
        "this process has no home folder, which loading the model needs: set HOME"
    );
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
    use crate::record::NewNote;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn note(conn: &Connection, story: &str, tags: Option<&str>) -> i64 {
        recall::save_note(
            conn,
            &NewNote {
                story,
                project: Some("crag"),
                note_type: "decision",
                tags,
                ..NewNote::default()
            },
        )
        .unwrap()
    }

    fn replace(conn: &Connection, id: i64, old: i64) {
        let relation = crate::refs::Relation::Supersedes;
        let refs = [crate::refs::Ref { relation, id: old }];
        crate::record::declare(conn, &Default::default(), id, &refs).unwrap();
    }

    #[test]
    fn a_vector_round_trips_through_its_blob() {
        let v = normalise(vec![3.0, 4.0]);
        assert_eq!(decode(&encode(&v)), v);
        assert_eq!(v, vec![0.6, 0.8]);
    }

    #[test]
    fn backfill_embeds_every_recallable_note_once() {
        let conn = ledger();
        let a = note(&conn, "the daemon binds loopback", Some("network"));
        let b = note(&conn, "the ledger is one sqlite file", None);
        let old = note(&conn, "an old story", None);
        replace(&conn, note(&conn, "a new story", None), old);
        let sem = Semantic::new(Box::new(Hashed));

        let n = backfill(&conn, &sem).unwrap();
        assert_eq!(n, 3, "the superseded note is not embedded");
        assert_eq!(sem.len(), 3);
        let stored: i64 = conn
            .query_row("SELECT COUNT(*) FROM source_embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, 3);
        assert_eq!(
            backfill(&conn, &sem).unwrap(),
            0,
            "nothing is pending twice"
        );

        let fresh = Semantic::new(Box::new(Hashed));
        assert_eq!(
            fresh.load(&conn).unwrap(),
            3,
            "a new process reads them back"
        );
        assert!(
            fresh
                .similarity(&fresh.embed_query("loopback").unwrap(), a)
                .unwrap()
                > 0.0
        );
        assert_eq!(
            fresh.similarity(&fresh.embed_query("loopback").unwrap(), b),
            Some(0.0)
        );
    }

    /// A note is embedded with no lock held, and anybody can delete it then.
    #[test]
    fn a_note_deleted_while_it_is_embedded_leaves_nothing_of_it() {
        use crate::recall::sentences;
        let conn = ledger();
        let long = "The password of the build box is Xylophon and nobody may know. ".repeat(3);
        let gone = note(&conn, &long, None);
        let stays = note(&conn, &long, None);
        let sem = Semantic::new(Box::new(Hashed));
        let batch = pending(&conn, sem.model(), 10).unwrap();
        let old = sentences::pending(&conn, 10).unwrap();
        assert_eq!((batch.len(), old.len()), (2, 2));
        let rows = embed_batch(&sem, &batch).unwrap();
        let spans = sentences::split(&sentences::flat_body(&long));
        let vectors = vec![vec![1.0; DIMS]; spans.len()];

        crate::record::delete(&conn, &Default::default(), gone).unwrap();
        store_batch(&conn, &sem, rows).unwrap();
        for spans in [&spans[..], &[]] {
            sentences::store(&conn, gone, spans, &vectors[..spans.len()]).unwrap();
            sentences::store(&conn, stays, spans, &vectors[..spans.len()]).unwrap();
        }
        let of = |id: i64| -> (i64, i64) {
            let sql = "SELECT (SELECT COUNT(*) FROM source_embeddings WHERE source_id = ?1),
                              (SELECT COUNT(*) FROM note_sentences WHERE note_id = ?1)";
            let count = conn.query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?)));
            count.unwrap()
        };
        assert_eq!((of(gone), of(stays)), ((0, 0), (1, 1)));
        assert_eq!(sem.len(), 1, "nor in memory");
        assert!(!store(&conn, gone, sem.model(), &[1.0; DIMS]).unwrap());

        // What a crag left that did not look goes when the next one starts.
        let writes = || conn.total_changes();
        let before = writes();
        assert_eq!(crate::record::forget_vectors(&conn).unwrap(), 0);
        assert_eq!(writes(), before);
        conn.execute_batch(&format!(
            "INSERT INTO source_embeddings (source_id, model, dims, vector, at)
                 SELECT {gone}, model, dims, vector, at FROM source_embeddings;
             INSERT INTO note_sentences (note_id, idx, start, end, vector)
                 VALUES ({gone}, 0, 0, 9, x'00000000');"
        ))
        .unwrap();
        assert_eq!(crate::record::forget_vectors(&conn).unwrap(), 1);
        assert_eq!((of(gone), of(stays)), ((0, 0), (1, 1)));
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

    fn embedded(conn: &Connection) -> Semantic {
        let sem = Semantic::new(Box::new(Hashed));
        backfill(conn, &sem).unwrap();
        sem
    }

    fn ask(conn: &Connection, sem: &Semantic, q: &str) -> Recalled {
        let qv = sem.embed_query(q).unwrap();
        recall(conn, Some((sem, &qv)), q, &Scope::All, 8).unwrap()
    }

    #[test]
    fn a_nonsense_query_returns_nothing() {
        let conn = ledger();
        note(
            &conn,
            "the daemon binds loopback port 8786",
            Some("network"),
        );
        note(&conn, "recall fuses full-text and cosine rankings", None);
        let sem = embedded(&conn);
        let r = ask(&conn, &sem, "xqzv plorth wimble");
        assert_eq!(r.ranking, Ranking::FtsEmbed);
        assert!(
            r.hits.is_empty(),
            "{:?}",
            r.hits.iter().map(|h| h.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_real_query_finds_its_note_by_both_rankings() {
        let conn = ledger();
        let port = note(
            &conn,
            "the daemon binds loopback port 8786",
            Some("network"),
        );
        note(&conn, "recall fuses full-text and cosine rankings", None);
        let sem = embedded(&conn);
        let r = ask(&conn, &sem, "which port does the daemon bind");
        assert_eq!(r.hits[0].id, port);
        let h = &r.hits[0];
        assert!(h.similarity.unwrap() > Hashed.min_similarity());
        assert!(
            h.fused.unwrap() > 1.0 / (RRF_K + 1.0),
            "found by both lists"
        );
    }

    #[test]
    fn a_note_found_by_meaning_alone_is_returned_with_zero_coverage() {
        // The query vector and the query text are passed separately, so a
        // vector near the note with text the index cannot match stands for a
        // query that means the note without using its words.
        let conn = ledger();
        let id = note(&conn, "daemons bind loopback", Some("networking"));
        let sem = embedded(&conn);
        let qv = sem.embed_query("networking daemons loopback").unwrap();
        let r = recall(&conn, Some((&sem, &qv)), "zzzz", &Scope::All, 8).unwrap();
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].id, id);
        assert_eq!(r.hits[0].matched, 0);
    }

    #[test]
    fn a_word_match_the_model_finds_off_topic_is_dropped() {
        // One shared word in a long note: full-text finds it, the model puts
        // it below the floor, so recall returns nothing rather than a hit
        // that merely contains the word.
        let conn = ledger();
        note(
            &conn,
            "daemon alpha bravo charlie delta echo foxtrot golf hotel india juliet              kilo lima mike november oscar papa quebec romeo sierra tango",
            None,
        );
        let sem = embedded(&conn);
        assert_eq!(
            recall::recall(&conn, "daemon", &Scope::All, 8)
                .unwrap()
                .len(),
            1
        );
        let r = ask(&conn, &sem, "daemon");
        assert!(
            r.hits.is_empty(),
            "{:?}",
            r.hits.iter().map(|h| h.similarity).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_word_in_the_subject_or_headline_is_never_dropped() {
        // The same off-topic story, but the agent labelled the note with the
        // query word: the label says what the note is about, so the floor
        // keeps it, and a word found only in the label is searched at all.
        let conn = ledger();
        let story = "alpha bravo charlie delta echo foxtrot golf hotel india juliet              kilo lima mike november oscar papa quebec romeo sierra tango";
        let by_subject = note(&conn, story, None);
        let by_headline = note(&conn, story, None);
        conn.execute(
            "UPDATE insights SET subject = 'shopstream.architecture' WHERE id = ?1",
            [by_subject],
        )
        .unwrap();
        conn.execute(
            "UPDATE insights SET headline = 'Architecture is a modular monolith' WHERE id = ?1",
            [by_headline],
        )
        .unwrap();
        let sem = embedded(&conn);
        let r = ask(&conn, &sem, "architecture");
        let ids: Vec<i64> = r.hits.iter().map(|h| h.id).collect();
        assert!(ids.contains(&by_subject), "{ids:?}");
        assert!(ids.contains(&by_headline), "{ids:?}");
        assert!(r.hits.iter().all(|h| h.labelled && h.matched == 1));
    }

    #[test]
    fn without_vectors_recall_is_full_text_and_says_so() {
        let conn = ledger();
        let id = note(&conn, "the daemon binds loopback", None);
        let r = recall(&conn, None, "daemon loopback", &Scope::All, 8).unwrap();
        assert_eq!(r.ranking, Ranking::Fts);
        assert_eq!(r.hits[0].id, id);

        let empty = Semantic::new(Box::new(Hashed));
        let qv = empty.embed_query("daemon").unwrap();
        let r = recall(
            &conn,
            Some((&empty, &qv)),
            "daemon loopback",
            &Scope::All,
            8,
        )
        .unwrap();
        assert_eq!(
            r.ranking,
            Ranking::Fts,
            "a model with no stored vectors yet"
        );
    }

    #[test]
    fn meaning_respects_project_scope_and_supersession() {
        let conn = ledger();
        let other = recall::save_note(
            &conn,
            &NewNote {
                story: "loopback daemon",
                project: Some("elsewhere"),
                note_type: "decision",
                ..NewNote::default()
            },
        )
        .unwrap();
        let old = note(&conn, "loopback daemon old", None);
        let sem = embedded(&conn);
        // Embedded while current; superseded after.
        replace(&conn, note(&conn, "bind address", None), old);
        let qv = sem.embed_query("loopback daemon").unwrap();
        let r = recall(
            &conn,
            Some((&sem, &qv)),
            "loopback daemon",
            &Scope::project(Some("crag")),
            8,
        )
        .unwrap();
        let ids: Vec<i64> = r.hits.iter().map(|h| h.id).collect();
        assert!(!ids.contains(&other), "{ids:?}");
        assert!(!ids.contains(&old), "{ids:?}");
    }

    /// The measurement behind [`MIN_SIMILARITY`], run by hand against the
    /// real model.
    #[cfg(feature = "embed")]
    mod bench {
        use super::*;

        /// Twenty questions a person might ask, each written from the topic of
        /// one note in a real ledger — in ordinary words, not the note's tags.
        const BENCH: [(i64, &str); 20] = [
            (
                2370,
                "forgejo lint job ignoring rules that differ from the settings file",
            ),
            (
                1143,
                "how do I publish a new university page on the studio domain",
            ),
            (
                2680,
                "iphone says the calendar profile is duplicated when importing",
            ),
            (
                3959,
                "how was finding duplicate contacts implemented in the crm",
            ),
            (600, "where is the password vault in the crm"),
            (
                737,
                "what happens when an investor clicks the call to action",
            ),
            (5150, "is anyone actually using the calendar in production"),
            (
                2555,
                "tests pass on synthetic fixtures but the real thing is wrong",
            ),
            (
                3474,
                "edit tools write to the wrong directory inside an isolated worktree",
            ),
            (654, "mockito error when mixing matchers and plain values"),
            (
                1463,
                "task status values differ between frontend and backend",
            ),
            (
                535,
                "which audience do access tokens carry for the crm client",
            ),
            (2847, "why did the control plane alert fire after a deploy"),
            (
                2777,
                "how was ssh admin access made permanent on the production servers",
            ),
            (
                715,
                "user cannot bet again after a refund unique constraint",
            ),
            (
                2001,
                "calendar feed not compliant with the ical standard fixes",
            ),
            (
                3339,
                "cost limits and choosing model providers for grounding",
            ),
            (2806, "moving k3s from flannel to cilium networking"),
            (
                3156,
                "which metrics are real for the metrichost case study on the site",
            ),
            (
                3276,
                "what are the operators linkedin and contact details for applications",
            ),
        ];

        const UNRELATED: [&str; 16] = [
            "xqzv plorth wimble",
            "qqq zzz kkk jjj",
            "asdf ghjk lmno",
            "blorf snazzle quibbet frondle",
            "zzxy wvut srqp",
            "chocolate cake recipe with vanilla frosting",
            "who won the football match last night",
            "weather forecast for tomorrow in lisbon",
            "how many moons does jupiter have",
            "best way to train a puppy to sit",
            "capital city of australia",
            "symptoms of the common cold",
            "translate good morning into japanese",
            "how tall is mount everest",
            "knitting pattern for a wool scarf",
            "history of the roman empire",
        ];

        /// The top similarity, how far it stands above the rest (in standard
        /// deviations), and the gap to the tenth.
        fn spread(all: &[(i64, f32)]) -> String {
            let n = all.len() as f32;
            let mean = all.iter().map(|x| x.1).sum::<f32>() / n;
            let sd = (all.iter().map(|x| (x.1 - mean).powi(2)).sum::<f32>() / n).sqrt();
            format!(
                "top {:.3} mean {mean:.3} sd {sd:.3} z1 {:.2} z10 {:.2} gap1-10 {:.3}",
                all[0].1,
                (all[0].1 - mean) / sd,
                (all[9].1 - mean) / sd,
                all[0].1 - all[9].1
            )
        }

        /// Measures recall on a COPY of a real ledger with the real model.
        /// `CRAG_BENCH_DB` names the copy (never the live file); `CRAG_MODELS`
        /// where the model is cached. Prints backfill time, hits@5 for full-text
        /// alone and fused, each question's rank in both, and the similarities
        /// that fix [`MIN_SIMILARITY`].
        #[test]
        #[ignore]
        fn bench_on_a_copy_of_a_real_ledger() {
            let Ok(path) = std::env::var("CRAG_BENCH_DB") else {
                eprintln!("CRAG_BENCH_DB not set; nothing to measure");
                return;
            };
            let models = std::env::var_os("CRAG_MODELS")
                .map_or_else(|| std::path::PathBuf::from("target/models"), Into::into);
            let conn = Connection::open(&path).unwrap();
            crate::store::schema::ensure(&conn).unwrap();

            let t = std::time::Instant::now();
            let sem = Semantic::open(&models).unwrap();
            eprintln!("model opened in {} ms", t.elapsed().as_millis());
            sem.load(&conn).unwrap();
            let before = sem.len();
            let t = std::time::Instant::now();
            let n = backfill(&conn, &sem).unwrap();
            eprintln!(
                "backfill: {n} sources ({before} already) in {:.1} s",
                t.elapsed().as_secs_f64()
            );

            let (mut fts_hits, mut fused_hits) = (0, 0);
            let (mut fts_rr, mut fused_rr) = (0.0, 0.0);
            for (id, q) in BENCH {
                let words = recall::recall(&conn, q, &Scope::All, 5).unwrap();
                let fts_rank = words.iter().position(|h| h.id == id);
                let qv = sem.embed_query(q).unwrap();
                let fused = recall(&conn, Some((&sem, &qv)), q, &Scope::All, 5).unwrap();
                let fused_rank = fused.hits.iter().position(|h| h.id == id);
                let sim = sem.similarity(&qv, id);
                fts_hits += usize::from(fts_rank.is_some());
                fused_hits += usize::from(fused_rank.is_some());
                fts_rr += fts_rank.map_or(0.0, |r| 1.0 / (r as f64 + 1.0));
                fused_rr += fused_rank.map_or(0.0, |r| 1.0 / (r as f64 + 1.0));
                let score = fused_rank.and_then(|r| fused.hits[r].fused);
                let all = sem.nearest(&qv, usize::MAX);
                let cos_rank = all.iter().position(|(i, _)| *i == id);
                eprintln!("       cosine rank {cos_rank:?}  {}", spread(&all));
                eprintln!(
                    "{id:>5}  fts {:>4}  fused {:>4}  sim {:>6}  fused-score {:>7}  {q}",
                    fts_rank.map_or("-".into(), |r| (r + 1).to_string()),
                    fused_rank.map_or("-".into(), |r| (r + 1).to_string()),
                    sim.map_or("-".into(), |s| format!("{s:.3}")),
                    score.map_or("-".into(), |s| format!("{s:.4}")),
                );
            }
            eprintln!("hits@5: fts {fts_hits}/20, fused {fused_hits}/20");
            eprintln!(
                "MRR@5: fts {:.3}, fused {:.3}",
                fts_rr / 20.0,
                fused_rr / 20.0
            );

            for q in UNRELATED {
                let qv = sem.embed_query(q).unwrap();
                let all = sem.nearest(&qv, usize::MAX);
                let top = all[0].1;
                eprintln!("       {}", spread(&all));
                let r = recall(&conn, Some((&sem, &qv)), q, &Scope::All, 8).unwrap();
                let words = recall::recall(&conn, q, &Scope::All, 8).unwrap();
                eprintln!(
                    "unrelated {q:?}: top sim {top:.3}, fused returns {}, fts alone returns {} (best coverage {:.2})",
                    r.hits.len(),
                    words.len(),
                    words.first().map_or(0.0, |h| h.score)
                );
            }
        }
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
