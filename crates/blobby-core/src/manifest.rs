use std::{fmt, io, str::FromStr};

use crate::{BlobPath, StoreName};

const HEADER: &str = "blobby-manifest 1 ";

// [spec:blobby:def:manifest]
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("a BLAKE3 hash is 64 lowercase hexadecimal digits")]
    Hash,
    #[error("line {line}: {reason}")]
    Syntax { line: usize, reason: &'static str },
    #[error("{0} is listed twice")]
    Duplicate(BlobPath),
}

// [spec:blobby:def:manifest]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Blake3Hash([u8; 32]);

impl From<[u8; 32]> for Blake3Hash {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl Blake3Hash {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    // [spec:blobby:syn:manifest.hash]
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let digits = text.as_bytes();
        if digits.len() != 64 {
            return Err(ManifestError::Hash);
        }
        let mut bytes = [0_u8; 32];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            let high = hex_digit(pair[0]).ok_or(ManifestError::Hash)?;
            let low = hex_digit(pair[1]).ok_or(ManifestError::Hash)?;
            *byte = high << 4 | low;
        }
        Ok(Self(bytes))
    }

    // [spec:blobby:syn:manifest.hash]
    pub fn of_reader(mut reader: impl io::Read) -> io::Result<Self> {
        let mut hasher = blake3::Hasher::new();
        io::copy(&mut reader, &mut hasher)?;
        Ok(Self(*hasher.finalize().as_bytes()))
    }
}

// [spec:blobby:syn:manifest.hash]
fn hex_digit(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

// [spec:blobby:syn:manifest.hash]
impl fmt::Display for Blake3Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Blake3Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Blake3Hash({self})")
    }
}

impl FromStr for Blake3Hash {
    type Err = ManifestError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl serde::Serialize for Blake3Hash {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Blake3Hash {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

// [spec:blobby:def:manifest]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestEntry {
    pub path: BlobPath,
    pub size: u64,
    pub blake3: Blake3Hash,
}

/// The files of a store, or of a prefix in one, in path order.
// [spec:blobby:def:manifest]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    store: StoreName,
    entries: Vec<ManifestEntry>,
}

// [spec:blobby:syn:manifest.text]
fn parse_size(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

impl Manifest {
    // [spec:blobby:req:manifest.order]
    pub fn new(store: StoreName, mut entries: Vec<ManifestEntry>) -> Result<Self, ManifestError> {
        entries.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
        if let Some(pair) = entries.windows(2).find(|pair| pair[0].path == pair[1].path) {
            return Err(ManifestError::Duplicate(pair[0].path.clone()));
        }
        Ok(Self { store, entries })
    }

    pub fn store(&self) -> &StoreName {
        &self.store
    }

    pub fn entries(&self) -> &[ManifestEntry] {
        &self.entries
    }

    // [spec:blobby:syn:manifest.text]
    pub fn to_text(&self) -> String {
        let mut text = format!("{HEADER}{}\n", self.store);
        for entry in &self.entries {
            text.push_str(&format!("{} {} {}\n", entry.blake3, entry.size, entry.path));
        }
        text
    }

    // [spec:blobby:syn:manifest.text]
    // [spec:blobby:req:manifest.order]
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let syntax = |line, reason| ManifestError::Syntax { line, reason };
        let Some(body) = text.strip_suffix('\n') else {
            return Err(syntax(text.split('\n').count(), "missing final newline"));
        };
        let mut lines = body.split('\n');
        let store = lines
            .next()
            .and_then(|header| header.strip_prefix(HEADER))
            .and_then(|store| StoreName::parse(store).ok())
            .ok_or(syntax(1, "expected `blobby-manifest 1 <store>`"))?;

        let mut entries: Vec<ManifestEntry> = Vec::new();
        for (index, line) in lines.enumerate() {
            let number = index + 2;
            let (hash, rest) = line
                .split_once(' ')
                .ok_or(syntax(number, "expected a hash"))?;
            let (size, path) = rest
                .split_once(' ')
                .ok_or(syntax(number, "expected a size and a path"))?;
            let entry = ManifestEntry {
                blake3: Blake3Hash::parse(hash).map_err(|_| syntax(number, "invalid hash"))?,
                size: parse_size(size).ok_or(syntax(number, "invalid size"))?,
                path: BlobPath::parse(path).map_err(|_| syntax(number, "invalid path"))?,
            };
            if entries
                .last()
                .is_some_and(|previous| previous.path.as_str() >= entry.path.as_str())
            {
                return Err(syntax(number, "out of path order or repeated"));
            }
            entries.push(entry);
        }
        Ok(Self { store, entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
    const EMPTY: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";

    fn entry(path: &str, size: u64, hash: &str) -> ManifestEntry {
        ManifestEntry {
            path: BlobPath::parse(path).unwrap(),
            size,
            blake3: Blake3Hash::parse(hash).unwrap(),
        }
    }

    // [spec:blobby:def:manifest/test]
    // [spec:blobby:syn:manifest.hash/test]
    #[test]
    fn hashes_match_blake3_and_parse_only_lowercase_hex() {
        assert_eq!(Blake3Hash::of_reader(&b"abc"[..]).unwrap().to_string(), ABC);
        assert_eq!(Blake3Hash::of_reader(&b""[..]).unwrap().to_string(), EMPTY);
        assert_eq!(Blake3Hash::parse(ABC).unwrap().to_string(), ABC);
        for bad in [
            &ABC.to_uppercase(),
            &ABC[1..],
            &format!("{ABC}0"),
            &ABC.replace('6', "g"),
        ] {
            assert_eq!(Blake3Hash::parse(bad), Err(ManifestError::Hash), "{bad}");
        }
        let json = serde_json::to_string(&Blake3Hash::parse(ABC).unwrap()).unwrap();
        assert_eq!(json, format!("\"{ABC}\""));
    }

    /// Malformed manifests, and the line `Manifest::parse` must blame.
    // [spec:blobby:syn:manifest.text/test]
    const MALFORMED: &[(&str, usize)] = &[
        ("", 1),
        ("blobby-manifest 1 sme", 1),
        ("blobby-manifest 2 sme\n", 1),
        ("blobby-manifest 1 SME\n", 1),
        ("blobby-manifest 1 sme\nnot-a-line\n", 2),
        (
            "blobby-manifest 1 sme\nAF1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 a\n",
            2,
        ),
        (
            "blobby-manifest 1 sme\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 007 a\n",
            2,
        ),
        (
            "blobby-manifest 1 sme\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 -1 a\n",
            2,
        ),
        (
            "blobby-manifest 1 sme\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 a/../b\n",
            2,
        ),
        (
            "blobby-manifest 1 sme\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 a\r\n",
            2,
        ),
        (
            "blobby-manifest 1 sme\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 b\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 a\n",
            3,
        ),
        (
            "blobby-manifest 1 sme\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 a\naf1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262 0 a\n",
            3,
        ),
        ("blobby-manifest 1 sme\n\n", 2),
    ];

    // [spec:blobby:syn:manifest.text/test]
    // [spec:blobby:req:manifest.order/test]
    #[test]
    fn malformed_manifests_name_their_line() {
        for (text, line) in MALFORMED {
            match Manifest::parse(text) {
                Err(ManifestError::Syntax { line: found, .. }) => {
                    assert_eq!(found, *line, "{text:?}")
                }
                other => panic!("{text:?} parsed as {other:?}"),
            }
        }
    }

    // [spec:blobby:syn:manifest.text/test]
    // [spec:blobby:req:manifest.order/test]
    #[test]
    fn manifests_sort_and_round_trip() {
        let manifest = Manifest::new(
            StoreName::parse("sme").unwrap(),
            vec![
                entry("takes/b.wav", 1_048_576, ABC),
                entry("Á/first.wav", 3, ABC),
                entry("takes/a b.wav", 0, EMPTY),
            ],
        )
        .unwrap();
        let text = manifest.to_text();
        assert_eq!(
            text,
            format!(
                "blobby-manifest 1 sme\n{EMPTY} 0 takes/a b.wav\n{ABC} 1048576 takes/b.wav\n{ABC} 3 Á/first.wav\n"
            )
        );
        assert_eq!(Manifest::parse(&text).unwrap(), manifest);
        assert_eq!(
            Manifest::parse("blobby-manifest 1 smj\n")
                .unwrap()
                .entries()
                .len(),
            0
        );
    }

    // [spec:blobby:req:manifest.order/test]
    #[test]
    fn duplicate_paths_are_refused() {
        assert_eq!(
            Manifest::new(
                StoreName::parse("sme").unwrap(),
                vec![entry("a.wav", 1, ABC), entry("a.wav", 2, EMPTY)],
            ),
            Err(ManifestError::Duplicate(BlobPath::parse("a.wav").unwrap()))
        );
    }

    // [spec:blobby:req:manifest.order/test]
    #[test]
    fn generated_manifests_round_trip() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let names = ["a", "b", "č", "ŋ", "z", "0", "dir"];
        for _ in 0..200 {
            let mut entries = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for _ in 0..(next() % 20) {
                let depth = 1 + next() % 3;
                let path = (0..depth)
                    .map(|_| names[(next() % names.len() as u64) as usize])
                    .collect::<Vec<_>>()
                    .join("/");
                if seen.insert(path.clone()) {
                    let mut hash = [0_u8; 32];
                    hash.iter_mut().for_each(|byte| *byte = next() as u8);
                    entries.push(ManifestEntry {
                        path: BlobPath::parse(&path).unwrap(),
                        size: next() % 10_000_000_000,
                        blake3: Blake3Hash::from(hash),
                    });
                }
            }
            let manifest = Manifest::new(StoreName::parse("sme").unwrap(), entries).unwrap();
            assert_eq!(Manifest::parse(&manifest.to_text()).unwrap(), manifest);
        }
    }
}
