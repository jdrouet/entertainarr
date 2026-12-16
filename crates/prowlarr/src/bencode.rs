//! Minimal strict bencode walker that finds and hashes the raw `info` dictionary of a `.torrent`.
//! Leading zeros and unsorted keys are accepted: the client hashes the raw bytes too.

use std::collections::HashSet;
use std::fmt::Write;
use std::ops::Range;

use entertainarr_core::InfoHash;
use sha1::{Digest, Sha1};

const MAX_DEPTH: usize = 32;

/// The SHA-1 of the exact bytes of the top-level `info` value, or `None` if the file is malformed.
pub(crate) fn info_hash(data: &[u8]) -> Option<InfoHash> {
    let mut walker = Walker {
        data,
        pos: 0,
        info: None,
    };
    let info = walker.root()?;
    let hex = Sha1::digest(&data[info])
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    InfoHash::parse(&hex)
}

struct Walker<'a> {
    data: &'a [u8],
    pos: usize,
    info: Option<Range<usize>>,
}

impl<'a> Walker<'a> {
    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.pos += 1)
    }

    fn digits(&mut self) -> Option<&'a [u8]> {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        (self.pos > start).then(|| &self.data[start..self.pos])
    }

    fn root(&mut self) -> Option<Range<usize>> {
        self.dict(1)?;
        (self.pos == self.data.len()).then_some(())?;
        self.info.take()
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let len = self.digits()?.iter().try_fold(0usize, |n, d| {
            n.checked_mul(10)?.checked_add(usize::from(d - b'0'))
        })?;
        self.eat(b':')?;
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.data.len())?;
        let text = &self.data[self.pos..end];
        self.pos = end;
        Some(text)
    }

    fn int(&mut self) -> Option<()> {
        self.eat(b'i')?;
        let negative = self.eat(b'-').is_some();
        let digits = self.digits()?;
        if negative && digits == b"0" {
            return None;
        }
        self.eat(b'e')
    }

    fn value(&mut self, depth: usize) -> Option<()> {
        match self.peek()? {
            b'd' => self.dict(depth + 1),
            b'l' => self.list(depth + 1),
            b'i' => self.int(),
            _ => self.string().map(drop),
        }
    }

    fn list(&mut self, depth: usize) -> Option<()> {
        (depth <= MAX_DEPTH).then_some(())?;
        self.eat(b'l')?;
        while self.eat(b'e').is_none() {
            self.value(depth)?;
        }
        Some(())
    }

    /// In the root dictionary, records the span of the `info` value, which must be a dictionary.
    fn dict(&mut self, depth: usize) -> Option<()> {
        (depth <= MAX_DEPTH).then_some(())?;
        self.eat(b'd')?;
        let mut keys = HashSet::new();
        while self.eat(b'e').is_none() {
            let key = self.string()?;
            if !keys.insert(key) {
                return None;
            }
            let start = self.pos;
            self.value(depth)?;
            if depth == 1 && key == b"info" {
                (self.data[start] == b'd').then_some(())?;
                self.info = Some(start..self.pos);
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TORRENT: &[u8] = b"d8:announce10:http://t/a4:infod6:lengthi1e4:name1:aee";

    fn file(before: &[u8], info: &[u8], after: &[u8]) -> Vec<u8> {
        [b"d", before, b"4:info", info, after, b"e"].concat()
    }

    fn nested(depth: usize) -> Vec<u8> {
        let lists = depth - 2;
        [
            b"d4:infod1:x".as_slice(),
            &b"l".repeat(lists),
            &b"e".repeat(lists),
            b"ee",
        ]
        .concat()
    }

    #[test]
    fn info_hash_covers_the_exact_info_bytes() {
        let canonical: &[u8] = b"d6:lengthi1e4:name1:ae";
        let loose: &[u8] = b"d4:name1:a6:lengthi01ee";
        let rows = [
            (file(b"", canonical, b""), canonical),
            (file(b"8:announce1:x", canonical, b""), canonical),
            (file(b"", loose, b""), loose),
            (file(b"", loose, b"8:announce1:x"), loose),
        ];
        for (data, info) in rows {
            let expected = Sha1::digest(info)
                .iter()
                .fold(String::new(), |s, b| s + &format!("{b:02x}"));
            let hash = info_hash(&data).expect("hash");
            assert_eq!(
                hash.as_str(),
                expected,
                "{}",
                String::from_utf8_lossy(&data)
            );
        }
        assert_eq!(
            info_hash(TORRENT).expect("hash").as_str(),
            "8aa9d3c65b0164d222d9b2527a70f125668575ef"
        );
    }

    #[test]
    fn malformed_torrents_are_rejected() {
        assert!(info_hash(&nested(32)).is_some(), "depth 32");
        let rows: [(&str, Vec<u8>); 14] = [
            ("trailing bytes", [TORRENT, b"x"].concat()),
            ("root is a list", b"li1ee".to_vec()),
            ("no info", b"d3:fooi1ee".to_vec()),
            ("info is not a dict", b"d4:infoi1ee".to_vec()),
            ("two info keys", b"d4:infod1:ai1ee4:infod1:ai1eee".to_vec()),
            ("duplicate nested key", b"d4:infod1:ai1e1:ai2eee".to_vec()),
            ("depth 33", nested(33)),
            ("string past the input", b"d4:infod4:name99:abee".to_vec()),
            (
                "string length overflow",
                b"d4:infod4:name99999999999999999999999:aee".to_vec(),
            ),
            ("negative zero", b"d4:infod1:ai-0eee".to_vec()),
            ("empty integer", b"d4:infod1:aieee".to_vec()),
            ("non-string key", b"d4:infodi1ei2eee".to_vec()),
            ("truncated", b"d4:infod6:lengthi1e".to_vec()),
            ("empty", Vec::new()),
        ];
        for (name, data) in rows {
            assert!(info_hash(&data).is_none(), "{name}");
        }
    }
}
