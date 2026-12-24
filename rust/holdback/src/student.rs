//! The distilled detector, holdback's default: a 6-layer multilingual BERT encoder with a token-classification head,
//! trained by distill/ to label the same eight categories as the Privacy Filter. Its directory holds config.json,
//! model.safetensors (f32) and tokenizer.json. Weights are read in place from the memory-mapped file, so they count
//! as file cache, not process memory.
use crate::detect::{SEPARATORS, Span};
use crate::native::sgemm;
use crate::pieces::Tokenizer;
use anyhow::{Context, Result, anyhow, bail};
use memmap2::{Mmap, MmapMut};
use parking_lot::Mutex;
use rayon::prelude::*;
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

/// Tokens per window, without the start and end token; the windows the model was trained on.
const BODY: usize = 254;
/// Windows whose labels are remembered.
const REMEMBERED: usize = 8192;
/// Rows of a window that are worth a thread of their own. Each thread reads all the weights for its rows.
const ROWS: usize = 32;

type Labelled = HashMap<[u64; 2], Box<[u8]>>;

pub struct Student {
    model: Arc<Bert>,
    tok: Arc<Tokenizer>,
    cls: u32,
    sep: u32,
    /// Label names by id: "O", "B-private_person", "I-private_person", ...
    names: Vec<String>,
    /// Labels of windows already classified, by two hashes of their tokens. Each window is labelled on its own, so this
    /// changes no output. The workers share it, because sessions read the same files again and again.
    labelled: Arc<Mutex<Labelled>>,
    hashes: [RandomState; 2],
    /// Windows that `labelled` holds before it is emptied: REMEMBERED, smaller in tests.
    remembered: usize,
}

impl Student {
    pub fn load(dir: &Path) -> Result<Self> {
        let tok = Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow!("{e}"))?;
        let model = Bert::load(dir)?;
        let (pieces, rows) = (tok.get_vocab_size(true), model.f32s("bert.embeddings.word_embeddings.weight")?.len() / model.hidden);
        if pieces != rows {
            bail!("tokenizer.json has {pieces} pieces but model.safetensors has {rows} embeddings: the files come from different versions");
        }
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)?;
        let names = (0..model.classes).map(|i| cfg["id2label"][i.to_string()].as_str().map(String::from)).collect::<Option<Vec<_>>>();
        let names = names.context("config.json has no label names (id2label)")?;
        let pair = |pair: &[String]| matches!(pair, [b, i] if b.strip_prefix("B-").is_some_and(|name| i.strip_prefix("I-") == Some(name)));
        if names[0] != "O" || !names[1..].chunks(2).all(pair) {
            bail!("the labels in config.json are not O and then B- and I- for each category");
        }
        let id = |t: &str| tok.token_to_id(t).with_context(|| format!("tokenizer has no {t}"));
        Ok(Student { cls: id("<s>")?, sep: id("</s>")?, model: Arc::new(model), tok: Arc::new(tok), names, labelled: Default::default(), hashes: Default::default(), remembered: REMEMBERED })
    }

    /// Another detector with the same model, tokenizer and window cache, which can work at the same time.
    pub fn worker(&self) -> Self {
        Self {
            model: self.model.clone(),
            tok: self.tok.clone(),
            cls: self.cls,
            sep: self.sep,
            names: self.names.clone(),
            labelled: self.labelled.clone(),
            hashes: self.hashes.clone(),
            remembered: self.remembered,
        }
    }

    /// Test-only: forget every labelled window, so the next call classifies all of its windows.
    #[cfg(test)]
    pub fn forget_windows(&mut self) -> usize {
        std::mem::take(&mut *self.labelled.lock()).len()
    }

    /// Test-only: how many windows the cache holds.
    #[cfg(test)]
    pub fn remembered_windows(&self) -> usize {
        self.labelled.lock().len()
    }

    /// Private-value spans of each text, with byte offsets into it, non-overlapping and sorted.
    pub fn detect_all(&mut self, texts: &[&str]) -> Result<Vec<Vec<Span>>> {
        // the tokens of each text and their places in it
        let read = |text: &&str| {
            let enc = self.tok.encode(*text, false).map_err(|e| anyhow!("{e}"))?;
            anyhow::Ok((enc.get_ids().to_vec(), enc.get_offsets().to_vec()))
        };
        let read = texts.iter().map(read).collect::<Result<Vec<_>>>()?;
        // a window that repeats is classified once
        let (mut keys, mut labels, mut new, mut unlabelled, mut seen) = (vec![], Labelled::new(), vec![], vec![], HashSet::new());
        let labelled = self.labelled.lock();
        for (text, (ids, offsets)) in texts.iter().zip(&read) {
            let windows = cuts(text, offsets).into_iter().map(|(a, b)| {
                let window = &ids[a..b];
                let key = self.hashes.each_ref().map(|h| h.hash_one(window));
                if seen.insert(key) {
                    match labelled.get(&key) {
                        Some(found) => _ = labels.insert(key, found.clone()),
                        None => {
                            new.push(key);
                            unlabelled.push(window);
                        }
                    }
                }
                key
            });
            keys.push(windows.collect::<Vec<_>>());
        }
        drop(labelled);
        let fresh: Labelled = new.into_iter().zip(self.model.each(&unlabelled, (self.cls, self.sep), |window, logits| self.judge(window, logits))?).collect();
        let mut labelled = self.labelled.lock();
        if labelled.len() + fresh.len() > self.remembered {
            *labelled = HashMap::new();
        }
        labelled.extend(fresh.clone());
        drop(labelled);
        labels.extend(fresh);
        let path = |keys: &[[u64; 2]]| keys.iter().flat_map(|key| labels[key].iter().copied()).collect::<Vec<u8>>();
        Ok(texts.iter().zip(&read).zip(&keys).map(|((text, (_, offsets)), keys)| self.spans(text, offsets, &path(keys))).collect())
    }

    /// The label of each token of a window, from its class logits. The pieces of a word are judged together, by the mean of
    /// their chances: a word is private as a whole or not at all, and it is private when that is as likely as not.
    fn judge(&self, window: &[u32], logits: &[f32]) -> Box<[u8]> {
        let classes = self.model.classes;
        let mut chances = logits.to_vec();
        chances.chunks_mut(classes).for_each(|row| softmax(row, 1.0));
        let mut rest = &chances[..];
        let mut labels = vec![];
        for word in window.chunk_by(|a, b| self.tok.get_model().joined(*a, *b)) {
            let (rows, after) = rest.split_at(word.len() * classes);
            rest = after;
            let sum = |label: usize| rows.iter().skip(label).step_by(classes).sum::<f32>();
            // the ids of a category's two labels are neighbours, B- first
            let of = |begin: usize| sum(begin) + sum(begin + 1);
            let begin = (1..classes).step_by(2).max_by(|&a, &b| of(a).total_cmp(&of(b))).unwrap();
            let private = 2.0 * sum(0) <= word.len() as f32;
            let first = if rows[begin] >= rows[begin + 1] { begin } else { begin + 1 };
            labels.extend((0..word.len()).map(|i| if !private { 0 } else if i == 0 { first as u8 } else { begin as u8 + 1 }));
        }
        labels.into()
    }

    /// The spans that the labels of a text's tokens make up: a B- label opens a span; an I- label continues an open span
    /// of its category, or opens one.
    fn spans(&self, text: &str, offsets: &[(usize, usize)], labels: &[u8]) -> Vec<Span> {
        let mut spans: Vec<Span> = vec![];
        let mut open = false;
        for (&(s, e), &l) in offsets.iter().zip(labels) {
            let name = &self.names[l as usize];
            let Some((tag, cat)) = name.split_once('-') else {
                open = false;
                continue;
            };
            match spans.last_mut() {
                Some(last) if open && tag == "I" && last.label == cat => last.end = e,
                _ => {
                    spans.push(Span { start: s, end: e, label: cat.to_string() });
                    open = true;
                }
            }
        }
        for sp in &mut spans {
            let piece = &text[sp.start..sp.end];
            sp.start += piece.len() - piece.trim_start().len();
            sp.end -= piece.len() - piece.trim_end().len();
        }
        spans.retain(|sp| sp.end > sp.start);
        spans
    }
}

/// Token ranges of at most BODY tokens. A window ends in its last quarter after a line break if there is one, else
/// after a separator (as in one-line JSON), else after whitespace, so that a value is not cut in two; a value cut at
/// a window edge can lose half its replacement.
fn cuts(text: &str, offsets: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let gap = |i: usize| {
        let (a, b) = (offsets[i - 1].1, offsets[i].0);
        if a < b { &text[a..b] } else { "" }
    };
    let (mut out, mut at) = (vec![], 0);
    while at < offsets.len() {
        let hard = at + BODY;
        if hard >= offsets.len() {
            out.push((at, offsets.len()));
            break;
        }
        let near = || (hard - BODY / 4..=hard).rev();
        let after_separator = |i: usize| text[..offsets[i - 1].1].chars().next_back().is_some_and(|c| SEPARATORS.contains(c));
        let end = near()
            .find(|&i| gap(i).contains('\n'))
            .or_else(|| near().find(|&i| after_separator(i)))
            .or_else(|| near().find(|&i| gap(i).chars().any(char::is_whitespace)))
            .unwrap_or(hard);
        out.push((at, end));
        at = end;
    }
    out
}

struct Bert {
    data: Mmap,
    start: usize,
    tensors: HashMap<String, (usize, usize)>,
    hidden: usize,
    heads: usize,
    layers: usize,
    inter: usize,
    classes: usize,
    eps: f32,
}

/// The threads that run the model, and how many of them at most share the rows of one window. Apple's cores have one
/// matrix unit for a whole cluster. A thread for each performance core and one more keep these units busy, and further
/// ones only wait for them. Elsewhere each core multiplies on its own, and the pool is that of the whole program.
static CREW: LazyLock<(Option<rayon::ThreadPool>, usize)> = LazyLock::new(|| {
    match performance_cores().and_then(|n| rayon::ThreadPoolBuilder::new().num_threads(n + 1).build().ok()) {
        Some(pool) => (Some(pool), 2),
        None => (None, usize::MAX),
    }
});

#[cfg(target_os = "macos")]
fn performance_cores() -> Option<usize> {
    let (mut n, mut len) = (0i32, std::mem::size_of::<i32>());
    let ok = unsafe { libc::sysctlbyname(c"hw.perflevel0.logicalcpu".as_ptr(), (&raw mut n).cast(), &mut len, std::ptr::null_mut(), 0) } == 0;
    let all = std::thread::available_parallelism().map_or(0, |n| n.get());
    (ok && n > 0 && (n as usize) < all).then_some(n as usize)
}

#[cfg(not(target_os = "macos"))]
fn performance_cores() -> Option<usize> {
    None
}

thread_local! {
    /// One head's attention scores, kept per thread.
    static SCORES: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Bert {
    fn load(dir: &Path) -> Result<Self> {
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)?;
        let file = std::fs::File::open(dir.join("model.safetensors"))?;
        let data = unsafe { Mmap::map(&file)? };
        let len = u64::from_le_bytes(data[..8].try_into()?) as usize;
        let header: Value = serde_json::from_slice(&data[8..8 + len])?;
        let mut tensors = HashMap::new();
        for (name, t) in header.as_object().context("safetensors header")? {
            if name == "__metadata__" {
                continue;
            }
            if t["dtype"] != "F32" {
                bail!("tensor {name} is {}, only F32 is read", t["dtype"]);
            }
            let off = t["data_offsets"].as_array().context("tensor offsets")?;
            tensors.insert(name.clone(), (off[0].as_u64().unwrap_or(0) as usize, off[1].as_u64().unwrap_or(0) as usize));
        }
        let get = |k: &str| cfg[k].as_u64().with_context(|| format!("config.json has no {k}")).map(|v| v as usize);
        let mut bert = Bert {
            data,
            start: 8 + len,
            tensors,
            hidden: get("hidden_size")?,
            heads: get("num_attention_heads")?,
            layers: get("num_hidden_layers")?,
            inter: get("intermediate_size")?,
            classes: 0,
            eps: cfg["layer_norm_eps"].as_f64().unwrap_or(1e-12) as f32,
        };
        bert.classes = bert.f32s("classifier.bias")?.len();
        Ok(bert)
    }

    fn f32s(&self, name: &str) -> Result<&[f32]> {
        let (a, b) = *self.tensors.get(name).with_context(|| format!("model has no tensor {name}"))?;
        let (head, body, tail) = unsafe { self.data[self.start + a..self.start + b].align_to::<f32>() };
        if !head.is_empty() || !tail.is_empty() {
            bail!("tensor {name} is not 4-byte aligned");
        }
        Ok(body)
    }

    /// What `read` makes of each window's class logits, `[tokens, classes]`, in the order of the windows. A window is
    /// wrapped in the start and end tokens and attends only to itself.
    fn each<T: Send>(&self, windows: &[&[u32]], ends: (u32, u32), read: impl Fn(&[u32], &[f32]) -> T + Sync) -> Result<Vec<T>> {
        // Short windows go through the model together, up to the size of a full one, because each pass reads all weights.
        let mut order: Vec<usize> = (0..windows.len()).collect();
        order.sort_by_key(|&i| Reverse(windows[i].len()));
        let (mut loads, mut free) = (Vec::<Vec<usize>>::new(), 0);
        for i in order {
            let rows = windows[i].len() + 2;
            if rows > free {
                loads.push(vec![]);
                free = BODY + 2;
            }
            free -= rows;
            loads.last_mut().unwrap().push(i);
        }
        if loads.is_empty() {
            return Ok(vec![]);
        }
        let (pool, few) = &*CREW;
        let threads = pool.as_ref().map_or_else(rayon::current_num_threads, |p| p.current_num_threads());
        let lanes = threads.min(loads.len());
        let share = (threads / lanes).min(*few);
        // Room for the numbers of a load in each lane. It comes from the system and goes back at the end of the call,
        // while macOS's `malloc` would keep it.
        let size = (BODY + 2) * (2 * self.hidden + self.wide());
        let mut room = MmapMut::map_anon(lanes * size * size_of::<f32>())?;
        let (_, room, _) = unsafe { room.align_to_mut::<f32>() };
        let next = AtomicUsize::new(0);
        let mut run = || {
            let take = |room: &mut [f32]| {
                let mut mine = vec![];
                // each lane takes the next load that waits
                while let Some(load) = loads.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let windows: Vec<&[u32]> = load.iter().map(|&i| windows[i]).collect();
                    mine.extend(load.iter().copied().zip(self.encode(&windows, ends, room, share, &read)?));
                }
                Ok(mine)
            };
            room.par_chunks_exact_mut(size).map(take).collect::<Result<Vec<_>>>()
        };
        let done = match pool {
            Some(pool) => pool.install(run),
            None => run(),
        }?;
        let mut done: Vec<_> = done.into_iter().flatten().collect();
        done.sort_unstable_by_key(|(i, _)| *i);
        Ok(done.into_iter().map(|(_, t)| t).collect())
    }

    /// What `read` makes of the class logits of each window in a load, without those of the start and end tokens.
    fn encode<T>(&self, windows: &[&[u32]], (cls, sep): (u32, u32), room: &mut [f32], share: usize, read: impl Fn(&[u32], &[f32]) -> T) -> Result<Vec<T>> {
        // the rows of each window, one window after the other
        let mut n = 0;
        let rows: Vec<Range<usize>> = windows.iter().map(|window| (n, n += window.len() + 2).0..n).collect();
        let (h, d, w) = (self.hidden, self.hidden / self.heads, self.wide());
        let (x, room) = room.split_at_mut(n * h);
        let (wide, room) = room.split_at_mut(n * w);
        // what each head found, one head after the other
        let found = &mut room[..n * h];
        let word = self.f32s("bert.embeddings.word_embeddings.weight")?;
        let (pos, kind) = (self.f32s("bert.embeddings.position_embeddings.weight")?, self.f32s("bert.embeddings.token_type_embeddings.weight")?);
        for (window, rows) in windows.iter().zip(&rows) {
            let ids = std::iter::once(cls).chain(window.iter().copied()).chain([sep]);
            for (p, (row, id)) in x[rows.start * h..rows.end * h].chunks_mut(h).zip(ids).enumerate() {
                let (word, pos) = (&word[id as usize * h..][..h], &pos[p * h..][..h]);
                for (j, a) in row.iter_mut().enumerate() {
                    *a = word[j] + pos[j] + kind[j];
                }
            }
        }
        self.norm(x, "bert.embeddings.LayerNorm")?;

        let share = (n / ROWS).clamp(1, share);
        let part = n.div_ceil(share);
        let scale = 1.0 / (d as f32).sqrt();
        for l in 0..=self.layers {
            // What concerns each token alone: the rest of the layer before, then the queries, keys and values of this one.
            let heads = &found[..];
            x.par_chunks_mut(part * h).zip(wide.par_chunks_mut(part * w)).enumerate().try_for_each(|(at, (x, wide))| {
                if let Some(l) = l.checked_sub(1) {
                    let p = format!("bert.encoder.layer.{l}");
                    for (i, row) in wide.chunks_mut(w).enumerate() {
                        for (head, out) in row[..h].chunks_mut(d).enumerate() {
                            out.copy_from_slice(&heads[(head * n + at * part + i) * d..][..d]);
                        }
                    }
                    self.linear(wide, w, &format!("{p}.attention.output.dense"), 1.0, x, h)?;
                    self.norm(x, &format!("{p}.attention.output.LayerNorm"))?;
                    self.linear(x, h, &format!("{p}.intermediate.dense"), 0.0, wide, w)?;
                    wide.iter_mut().for_each(|a| *a = gelu(*a));
                    self.linear(wide, w, &format!("{p}.output.dense"), 1.0, x, h)?;
                    self.norm(x, &format!("{p}.output.LayerNorm"))?;
                }
                if l < self.layers {
                    for (i, name) in ["query", "key", "value"].iter().enumerate() {
                        self.linear(x, h, &format!("bert.encoder.layer.{l}.attention.self.{name}"), 0.0, &mut wide[i * h..], w)?;
                    }
                }
                anyhow::Ok(())
            })?;
            if l == self.layers {
                break;
            }
            // What concerns each head alone: its columns of all rows, window by window.
            found.par_chunks_mut(n * d).with_min_len(self.heads.div_ceil(share)).enumerate().for_each(|(head, out)| {
                SCORES.with_borrow_mut(|scores| {
                    for rows in &rows {
                        let n = rows.len();
                        scores.resize(n * n, 0.0);
                        let [q, k, v] = [0, 1, 2].map(|i| &wide[rows.start * w + i * h + head * d..]);
                        sgemm(false, true, n, n, d, q, w, k, w, 0.0, scores, n);
                        scores.chunks_mut(n).for_each(|r| softmax(r, scale));
                        sgemm(false, false, n, d, n, scores, n, v, w, 0.0, &mut out[rows.start * d..], d);
                    }
                })
            });
        }
        let mut out = vec![0.0; n * self.classes];
        self.linear(x, h, "classifier", 0.0, &mut out, self.classes)?;
        Ok(windows.iter().zip(&rows).map(|(window, rows)| read(window, &out[(rows.start + 1) * self.classes..(rows.end - 1) * self.classes])).collect())
    }

    /// Numbers of a token in the widest place: its query, key and value, and after the attention the middle of the layer.
    fn wide(&self) -> usize {
        self.inter.max(3 * self.hidden)
    }

    /// y = x * W^T + b + keep * y, where the rows of x and y begin `xs` and `ys` numbers apart.
    fn linear(&self, x: &[f32], xs: usize, name: &str, keep: f32, y: &mut [f32], ys: usize) -> Result<()> {
        let (w, b) = (self.f32s(&format!("{name}.weight"))?, self.f32s(&format!("{name}.bias"))?);
        let (out, inp) = (b.len(), w.len() / b.len());
        sgemm(false, true, x.len().div_ceil(xs), out, inp, x, xs, w, inp, keep, y, ys);
        for row in y.chunks_mut(ys) {
            row.iter_mut().zip(b).for_each(|(a, c)| *a += c);
        }
        Ok(())
    }

    fn norm(&self, x: &mut [f32], name: &str) -> Result<()> {
        let (w, b) = (self.f32s(&format!("{name}.weight"))?, self.f32s(&format!("{name}.bias"))?);
        x.chunks_mut(self.hidden).for_each(|row| layer_norm(row, w, b, self.eps));
        Ok(())
    }
}

fn layer_norm(row: &mut [f32], w: &[f32], b: &[f32], eps: f32) {
    let h = row.len() as f32;
    let mean = sum(row, |a| a) / h;
    let var = sum(row, |a| (a - mean) * (a - mean)) / h;
    let inv = 1.0 / (var + eps).sqrt();
    for ((a, w), b) in row.iter_mut().zip(w).zip(b) {
        *a = fma((*a - mean) * inv, *w, *b);
    }
}

/// In place: softmax(row * scale).
fn softmax(row: &mut [f32], scale: f32) {
    let top = row.iter().fold(f32::MIN, |a, &b| a.max(b)) * scale;
    row.iter_mut().for_each(|s| *s = exp(fma(*s, scale, -top)));
    let inv = 1.0 / sum(row, |s| s);
    row.iter_mut().for_each(|s| *s *= inv);
}

/// The exact GELU, which BERT uses.
#[inline(always)]
fn gelu(x: f32) -> f32 {
    let half = 0.5 * x;
    fma(half, erf(x * std::f32::consts::FRAC_1_SQRT_2), half)
}

/// The sum of `f` over `row`, in sixteen sums side by side: in a single one each addition waits for the one before.
#[inline(always)]
fn sum(row: &[f32], f: impl Fn(f32) -> f32) -> f32 {
    let (blocks, rest) = row.as_chunks::<16>();
    let mut sums = [0.0; 16];
    for block in blocks {
        sums.iter_mut().zip(block).for_each(|(s, a)| *s += f(*a));
    }
    sums.iter().sum::<f32>() + rest.iter().map(|a| f(*a)).sum::<f32>()
}

/// a * b + c, in one step where every processor of the target has it. Elsewhere `mul_add` would call a function.
#[inline(always)]
fn fma(a: f32, b: f32, c: f32) -> f32 {
    if cfg!(any(target_arch = "aarch64", target_feature = "fma")) { a.mul_add(b, c) } else { a * b + c }
}

/// e^x for x up to 0 without a libm call, so loops over it vectorize: x = n ln2 + r with |r| <= ln2/2, e^r by its Taylor
/// series to the 7th power, times 2^n from the exponent bits. The terms are added up in pairs, so that few steps wait
/// for each other. The relative error stays below 2e-7.
#[inline(always)]
fn exp(x: f32) -> f32 {
    // Adding 1.5 * 2^23 rounds to a whole number and leaves it in the low bits. For `round`, SSE2 has no instruction.
    const WHOLE: f32 = 12_582_912.0;
    let x = x.max(-87.0);
    let z = fma(x, std::f32::consts::LOG2_E, WHOLE);
    let n = z - WHOLE;
    let r = fma(n, -1.428_606_8e-6, fma(n, -0.693_145_75, x));
    let r2 = r * r;
    let low = fma(fma(r, 1.0 / 6.0, 0.5), r2, 1.0 + r);
    let high = fma(fma(r, 1.0 / 5040.0, 1.0 / 720.0), r2, fma(r, 1.0 / 120.0, 1.0 / 24.0));
    fma(high, r2 * r2, low) * f32::from_bits(z.to_bits().wrapping_add(127) << 23)
}

/// The error function: Abramowitz and Stegun 7.1.26, largest error 1.5e-7.
#[inline(always)]
fn erf(x: f32) -> f32 {
    let a = x.abs();
    let t = 1.0 / fma(a, 0.327_591_1, 1.0);
    let t2 = t * t;
    let p = fma(fma(fma(t, 1.061_405_4, -1.453_152), t2, fma(t, 1.421_413_7, -0.284_496_74)), t2, 0.254_829_6 * t);
    (1.0 - p * exp(-a * a)).copysign(x)
}

#[cfg(test)]
mod tests {
    /// Logits that PyTorch gives for a few windows (testdata/student_logits.json), for the published model, which
    /// `holdback serve` downloads.
    #[test]
    fn matches_pytorch() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("testdata/student_logits.json")).unwrap();
        let windows: Vec<Vec<u32>> = serde_json::from_value(fixture["windows"].clone()).unwrap();
        let want: Vec<f32> = serde_json::from_value(fixture["logits"].clone()).unwrap();
        assert!(crate::models::DISTILLED.cached(), "the cache does not hold the pinned model; run `holdback serve` once to download it");
        let student = super::Student::load(&crate::models::DISTILLED.cache_dir()).unwrap();
        let refs: Vec<&[u32]> = windows.iter().map(Vec::as_slice).collect();
        let logits = |windows: &[&[u32]]| student.model.each(windows, (student.cls, student.sep), |_, logits| logits.to_vec()).unwrap().concat();
        // short windows go through the model together, and that changes nothing
        for got in [logits(&refs), refs.iter().flat_map(|window| logits(&[window])).collect()] {
            assert_eq!(got.len(), want.len());
            let worst = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < 5e-3, "largest logit difference from PyTorch: {worst}");
        }
    }

    /// Labels do not depend on the window cache: a cache that holds fewer windows than one text and is emptied on
    /// most calls gives the same spans as the full one, also for a text whose windows repeat.
    #[test]
    fn spans_do_not_depend_on_the_window_cache() {
        let dir = crate::models::DISTILLED.cache_dir();
        let mut full = super::Student::load(&dir).unwrap();
        let mut small = super::Student { labelled: Default::default(), remembered: 3, ..full.worker() };
        assert!(std::sync::Arc::ptr_eq(&small.model, &full.model));
        let line = "Kalo Mitesvel (kalo.mitesvel@example.test) restarted billing-7 on port 5432 after the 03:10 alert.\n";
        let texts = [line.repeat(60), format!("{}Ask Lomi Varnes before the deploy.\n{}", line.repeat(25), line.repeat(30)), line.repeat(60), line.to_string()];
        let mut found = 0;
        for text in &texts {
            let spans = small.detect_all(&[text]).unwrap().remove(0);
            assert_eq!(spans, full.detect_all(&[text]).unwrap().remove(0));
            found += spans.len();
        }
        assert!(found > 100, "the texts hold private values: {found}");
        small.forget_windows();
        assert!(full.remembered_windows() > 0);
    }

    /// A word is private as a whole or not at all, by the mean of what the model says of its pieces.
    #[test]
    fn a_word_is_judged_as_a_whole() {
        let student = super::Student::load(&crate::models::DISTILLED.cache_dir()).unwrap();
        let read = student.tok.encode("Ask Grenwaldterson about Brockhurstville-Ost, 42nd floor", false).unwrap();
        let (ids, pieces) = (read.get_ids(), student.tok.get_model());
        // what the model would have to say for a piece to be of a category with this chance
        let judge = |chances: &[(f32, usize)]| {
            let row = |&(chance, begin): &(f32, usize)| (0..student.names.len()).map(move |label| if label == 0 { 1.0 - chance } else if label == begin { chance } else { 0.0 }.ln());
            student.judge(ids, &chances.iter().flat_map(row).collect::<Vec<_>>())
        };
        let word: Vec<usize> = (1..ids.len()).take_while(|&i| i == 1 || pieces.joined(ids[i - 1], ids[i])).collect();
        assert!(word.len() > 2, "a long name has several pieces");
        for (likely, private) in [(word.len(), true), (word.len() - 1, true), (1, false), (0, false)] {
            let chances: Vec<_> = (0..ids.len()).map(|i| (if word.iter().take(likely).any(|&at| at == i) { 0.98 } else { 0.0 }, 1)).collect();
            let labels = judge(&chances);
            let want: Vec<u8> = (0..ids.len()).map(|i| if !private || !word.contains(&i) { 0 } else if i == word[0] { 1 } else { 2 }).collect();
            assert_eq!(&labels[..], want, "{likely} of {} pieces look private", word.len());
        }
        // whatever the model says, no label changes within a word
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        for _ in 0..2_000 {
            let chances: Vec<_> = ids.iter().map(|_| (next(), 1 + (next() * (student.names.len() - 1) as f32) as usize)).collect();
            for (pair, labels) in ids.windows(2).zip(judge(&chances).windows(2)) {
                let (before, after) = (labels[0], labels[1]);
                let goes_on = after > 0 && after % 2 == 0 && (before == after || before + 1 == after);
                assert!(!pieces.joined(pair[0], pair[1]) || (before == 0 && after == 0) || goes_on, "label {after} after {before}");
            }
        }
    }
}
