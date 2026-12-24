//! The distilled detector's vocabulary. The `tokenizers` crate splits a text into words and gives each token its place in
//! the text. The search for the best pieces of a word is here, because the crate's tree of the 46,568 pieces has a hash
//! map in each node and takes 23 MB. The same tree in flat arrays takes 1 MB.
use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokenizers::models::unigram::UnigramTrainer;
use tokenizers::{DecoderWrapper, Model, NormalizerWrapper, PostProcessorWrapper, PreTokenizerWrapper, Token, TokenizerImpl};

pub type Tokenizer = TokenizerImpl<Pieces, NormalizerWrapper, PreTokenizerWrapper, PostProcessorWrapper, DecoderWrapper>;

/// Stands at the nodes where no piece ends.
const NONE: u32 = u32::MAX;

/// A Unigram model: each piece has a score, and a word is cut into the pieces with the largest sum.
pub struct Pieces {
    /// The tree of the pieces' bytes, level by level. The children of node `i` are the nodes from `first[i]` to
    /// `first[i + 1]`, in the order of their bytes.
    first: Vec<u32>,
    byte: Vec<u8>,
    piece: Vec<u32>,
    scores: Vec<f64>,
    /// Whether each piece begins, and whether it ends, with a letter or digit of a script that puts spaces between words.
    edges: Vec<[bool; 2]>,
    /// The piece for a character that is in no other, and its score.
    unknown: (u32, f64),
}

impl Pieces {
    /// True where piece `b` right after piece `a` goes on with the same word.
    pub fn joined(&self, a: u32, b: u32) -> bool {
        self.edges[a as usize][1] && self.edges[b as usize][0]
    }

    fn child(&self, node: usize, byte: u8) -> Option<usize> {
        let from = self.first[node] as usize;
        self.byte[from..self.first[node + 1] as usize].binary_search(&byte).ok().map(|i| from + i)
    }
}

impl<'de> Deserialize<'de> for Pieces {
    fn deserialize<D: Deserializer<'de>>(file: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Unigram<'a> {
            unk_id: u32,
            #[serde(borrow)]
            vocab: Vec<(Text<'a>, f64)>,
        }
        #[derive(Deserialize)]
        struct Text<'a>(#[serde(borrow)] Cow<'a, str>);
        let Unigram { unk_id, vocab } = Unigram::deserialize(file)?;

        let text = |id: &u32| vocab[*id as usize].0.0.as_bytes();
        let mut order: Vec<u32> = (0..vocab.len() as u32).collect();
        order.sort_by_key(text);
        // A node stands for the pieces that begin with its bytes, which are neighbours in the order.
        let mut nodes = vec![(0, order.len(), 0)];
        let (mut first, mut byte, mut piece) = (vec![], vec![0], vec![]);
        while let Some(&(mut at, end, depth)) = nodes.get(piece.len()) {
            first.push(nodes.len() as u32);
            piece.push(NONE);
            while at < end && text(&order[at]).len() == depth {
                *piece.last_mut().unwrap() = order[at];
                at += 1;
            }
            while at < end {
                let next = text(&order[at])[depth];
                let same = order[at..end].partition_point(|id| text(id)[depth] == next);
                byte.push(next);
                nodes.push((at, at + same, depth + 1));
                at += same;
            }
        }
        first.push(nodes.len() as u32);
        let scores: Vec<f64> = vocab.iter().map(|(_, score)| *score).collect();
        let of_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() && c < '\u{590}');
        let edges = vocab.iter().map(|(text, _)| [of_word(text.0.chars().next()), of_word(text.0.chars().next_back())]).collect();
        let least = scores.iter().copied().fold(f64::INFINITY, f64::min);
        Ok(Self { first, byte, piece, scores, edges, unknown: (unk_id, least - 10.0) })
    }
}

impl Model for Pieces {
    type Trainer = UnigramTrainer;

    /// The ids and places of the pieces of a word. Their text stays empty, because the detector does not read it.
    fn tokenize(&self, word: &str) -> tokenizers::Result<Vec<Token>> {
        // for each place the best sum of the pieces before it, the last of these pieces and its start
        let mut best = vec![(f64::NEG_INFINITY, NONE, 0); word.len() + 1];
        best[0].0 = 0.0;
        for (at, c) in word.char_indices() {
            let before = best[at].0;
            let mut take = |end: usize, id: u32, score: f64| {
                if before + score > best[end].0 {
                    best[end] = (before + score, id, at);
                }
            };
            let (mut node, mut known) = (0, false);
            for (i, byte) in word.as_bytes()[at..].iter().enumerate() {
                let Some(child) = self.child(node, *byte) else { break };
                node = child;
                let id = self.piece[node];
                if id != NONE {
                    take(at + i + 1, id, self.scores[id as usize]);
                    known |= i + 1 == c.len_utf8();
                }
            }
            if !known {
                take(at + c.len_utf8(), self.unknown.0, self.unknown.1);
            }
        }
        // Unknown characters that follow each other are one token.
        let (mut tokens, mut end) = (Vec::<Token>::new(), word.len());
        while end > 0 {
            let (_, id, start) = best[end];
            match tokens.last_mut() {
                Some(last) if id == self.unknown.0 && last.id == id => last.offsets.0 = start,
                _ => tokens.push(Token::new(id, String::new(), (start, end))),
            }
            end = start;
        }
        tokens.reverse();
        Ok(tokens)
    }

    fn token_to_id(&self, text: &str) -> Option<u32> {
        let node = text.bytes().try_fold(0, |node, byte| self.child(node, byte))?;
        Some(self.piece[node]).filter(|id| *id != NONE)
    }

    fn get_vocab_size(&self) -> usize {
        self.scores.len()
    }

    // The rest is for training and for turning ids into text, which holdback does not do.
    fn id_to_token(&self, _: u32) -> Option<String> {
        None
    }

    fn get_vocab(&self) -> HashMap<String, u32> {
        HashMap::new()
    }

    fn save(&self, _: &Path, _: Option<&str>) -> tokenizers::Result<Vec<PathBuf>> {
        Err("holdback only reads a vocabulary".into())
    }

    fn get_trainer(&self) -> UnigramTrainer {
        UnigramTrainer::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same tokens in the same places as the crate's own model, for the project's code and documents and for
    /// characters from all of Unicode.
    #[test]
    fn matches_the_crate() {
        let file = crate::models::DISTILLED.cache_dir().join("tokenizer.json");
        let (ours, theirs) = (Tokenizer::from_file(&file).unwrap(), tokenizers::Tokenizer::from_file(&file).unwrap());
        assert_eq!(ours.get_vocab_size(true), theirs.get_vocab_size(true));
        for piece in ["<s>", "</s>", "<unk>", "<mask>", "\u{2581}the", ",", "no such piece"] {
            assert_eq!(ours.token_to_id(piece), theirs.token_to_id(piece), "{piece}");
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut texts: Vec<String> = ["README.md", "README.zh-CN.md", "CHANGELOG.md", "docs/benchmarks.zh-CN.md", "web/oversight/src/styles.css", "bench/speed.mjs"]
            .iter()
            .map(|name| std::fs::read_to_string(root.join(name)).unwrap())
            .chain([include_str!("precision.rs"), include_str!("testdata/unchanged.json")].map(String::from))
            .collect();
        // every character that Unicode can have, in blocks, then blocks side by side with letters, spaces and marks
        let all: Vec<char> = (0..=0x10_FFFF).filter_map(char::from_u32).filter(|c| !('\u{20000}'..'\u{E0000}').contains(c)).collect();
        texts.extend(all.chunks(4096).step_by(4).map(|block| block.iter().collect()));
        let mut seed = 7u64;
        let mut roll = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        for _ in 0..400 {
            let common = "etaoin shrdlu0123456789._-/=\"'\n\u{301}\u{200d}\u{3000}的是不了人我在有他这\u{ff1c}\u{ff1e}<unk></s>";
            let common: Vec<char> = common.chars().collect();
            texts.push((0..300).map(|_| if roll(5) == 0 { all[roll(all.len())] } else { common[roll(common.len())] }).collect());
        }
        let mut tokens = 0;
        for text in &texts {
            let (a, b) = (ours.encode(text.as_str(), false).unwrap(), theirs.encode(text.as_str(), false).unwrap());
            assert!(a.get_ids() == b.get_ids() && a.get_offsets() == b.get_offsets(), "{:?}", text.chars().take(80).collect::<String>());
            tokens += a.get_ids().len();
        }
        assert!(tokens > 100_000, "{tokens}");
    }
}
