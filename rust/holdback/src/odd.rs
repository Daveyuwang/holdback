//! Test-only: texts with characters that take more than one byte. A number draws each case, so a failing one can be had
//! again.

/// Characters that a program steps over wrongly when it takes each for one byte, one letter or one blank.
const ODD: &[&str] = &[
    "\u{3000}", "\u{a0}", "\u{2028}", "\u{200b}", "\u{feff}", "文", "，", "：", "“", "é", "e\u{301}", "ß", "İ", "🙂", "👩‍💻", "\u{202e}", "𝒜", "\r\n", "\0", "\t", "\u{1b}[31m",
];

/// A bug for the tests: holdback stops at `place` when the text there asks for it.
pub fn trap(place: &str, text: &str) {
    assert!(!text.contains(&format!("a bug in {place}")), "{text}");
}

pub struct Odd(u64);

impl Odd {
    pub fn new(case: u64) -> Self {
        Self(case.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// A number below `of`.
    pub fn draw(&mut self, of: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % of.max(1) as u64) as usize
    }

    /// One of `texts`, with up to five odd characters somewhere in it or in place of a blank.
    pub fn text(&mut self, texts: &[String]) -> String {
        let mut text = texts[self.draw(texts.len())].clone();
        for _ in 0..self.draw(6) {
            let odd = ODD[self.draw(ODD.len())];
            let blanks: Vec<(usize, char)> = text.char_indices().filter(|(_, c)| c.is_whitespace()).collect();
            if self.draw(2) == 0 && !blanks.is_empty() {
                let (at, c) = blanks[self.draw(blanks.len())];
                text.replace_range(at..at + c.len_utf8(), odd);
            } else {
                let at = self.place(&text);
                text.insert_str(at, odd);
            }
        }
        text
    }

    /// Somewhere between two characters of `text`.
    pub fn place(&mut self, text: &str) -> usize {
        let n = self.draw(text.chars().count() + 1);
        text.char_indices().nth(n).map_or(text.len(), |(i, _)| i)
    }
}

/// What the lines of a source file say in quotes, or whole lines with a quote in them.
pub fn quoted(source: &str, whole: bool) -> Vec<String> {
    let plain = |s: &str| s.replace("\\n", "\n").replace("\\t", "\t").replace("\\\"", "\"").replace("\\\\", "\\");
    let lines = source.lines().filter(|l| l.contains('"'));
    if whole {
        return lines.map(|l| plain(l.trim())).collect();
    }
    let of_line = |l: &str| {
        let hidden = l.replace("\\\"", "\\\u{1}");
        hidden.split('"').skip(1).step_by(2).filter(|s| s.len() > 2).map(|s| plain(&s.replace('\u{1}', "\""))).collect::<Vec<_>>()
    };
    lines.flat_map(of_line).collect()
}
