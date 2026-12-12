use std::{
    fmt,
    path::{Component, Path},
    str::FromStr,
};

use unicode_normalization::{UnicodeNormalization, is_nfc};

const MIN_STORE_BYTES: usize = 3;
const MAX_STORE_BYTES: usize = 32;
const MAX_SEGMENTS: usize = 64;
const MAX_SEGMENT_BYTES: usize = 255;
const MAX_PATH_BYTES: usize = 1024;

// [spec:blobby:def:names]
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error(
        "a store name is 3 to 32 lowercase ASCII letters, digits, and single hyphens, starting with a letter"
    )]
    Store,
    #[error(
        "a blob path is 1 to 64 segments of at most 255 bytes, 1024 bytes in all, in Unicode NFC, without `.`, `..`, `\\`, or control characters"
    )]
    BlobPath,
}

/// The name of one language's store.
// [spec:blobby:def:names]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StoreName(String);

impl StoreName {
    // [spec:blobby:syn:names.store+1]
    pub fn parse(value: &str) -> Result<Self, NameError> {
        let bytes = value.as_bytes();
        let well_formed = (MIN_STORE_BYTES..=MAX_STORE_BYTES).contains(&bytes.len())
            && bytes[0].is_ascii_lowercase()
            && bytes[bytes.len() - 1] != b'-'
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
            && !value.contains("--");
        if well_formed {
            Ok(Self(value.to_owned()))
        } else {
            Err(NameError::Store)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StoreName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for StoreName {
    type Err = NameError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// The path of a file within a store. It is safe to use as a blob name, as a relative local path,
/// and as a manifest key, and two paths that look alike are spelled alike because both are NFC.
// [spec:blobby:def:names]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlobPath(String);

// [spec:blobby:syn:names.blob-path]
fn is_valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= MAX_SEGMENT_BYTES
        && segment != "."
        && segment != ".."
        && !segment
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
}

impl BlobPath {
    // [spec:blobby:syn:names.blob-path]
    pub fn parse(value: &str) -> Result<Self, NameError> {
        let well_formed = !value.is_empty()
            && value.len() <= MAX_PATH_BYTES
            && value.split('/').count() <= MAX_SEGMENTS
            && value.split('/').all(is_valid_segment)
            && is_nfc(value);
        if well_formed {
            Ok(Self(value.to_owned()))
        } else {
            Err(NameError::BlobPath)
        }
    }

    // [spec:blobby:req:names.local-path]
    pub fn from_local(root: &Path, file: &Path) -> Result<Self, NameError> {
        let relative = file.strip_prefix(root).map_err(|_| NameError::BlobPath)?;
        let mut segments = Vec::new();
        for component in relative.components() {
            let Component::Normal(part) = component else {
                return Err(NameError::BlobPath);
            };
            let part = part.to_str().ok_or(NameError::BlobPath)?;
            segments.push(part.nfc().collect::<String>());
        }
        Self::parse(&segments.join("/"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

impl fmt::Display for BlobPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BlobPath {
    type Err = NameError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

macro_rules! string_serde {
    ($name:ident) => {
        // [spec:blobby:req:api.names]
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        // [spec:blobby:req:api.names]
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = String::deserialize(deserializer)?;
                Self::parse(&value).map_err(serde::de::Error::custom)
            }
        }
    };
}

string_serde!(StoreName);
string_serde!(BlobPath);

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use unicode_normalization::UnicodeNormalization;

    use super::*;

    /// Store names `StoreName::parse` must accept.
    // [spec:blobby:syn:names.store+1/test]
    const STORES_ACCEPTED: &[&str] = &[
        "sme",
        "smj",
        "sma-x-test",
        "z99",
        "abcdefghijklmnopqrstuvwxyz012345",
    ];

    /// Near misses `StoreName::parse` must reject.
    // [spec:blobby:syn:names.store+1/test]
    const STORES_REJECTED: &[&str] = &[
        "",
        "s",
        "se",
        "z9",
        "$logs",
        "Sme",
        "9sme",
        "-sme",
        "sme-",
        "sme--x",
        "sme_x",
        "sme x",
        "smé",
        "abcdefghijklmnopqrstuvwxyz0123456",
    ];

    /// Blob paths `BlobPath::parse` must accept.
    // [spec:blobby:syn:names.blob-path/test]
    const PATHS_ACCEPTED: &[&str] = &[
        "a",
        "recordings/2026/speaker-01.wav",
        "čállin/áššit/ŋ.flac",
        "with space/and.dots...",
        ".hidden",
        "..twodots",
    ];

    /// Near misses `BlobPath::parse` must reject.
    // [spec:blobby:syn:names.blob-path/test]
    const PATHS_REJECTED: &[&str] = &[
        "",
        "/leading",
        "trailing/",
        "double//slash",
        ".",
        "a/./b",
        "..",
        "a/../b",
        "back\\slash",
        "tab\there",
        "nul\0",
        "line\nbreak",
        "c\u{30c}allin",
    ];

    // [spec:blobby:def:names/test]
    // [spec:blobby:syn:names.store+1/test]
    #[test]
    fn store_corpus() {
        for name in STORES_ACCEPTED {
            assert_eq!(StoreName::parse(name).unwrap().as_str(), *name);
            assert_eq!(name.parse::<StoreName>().unwrap().to_string(), *name);
        }
        for name in STORES_REJECTED {
            assert_eq!(StoreName::parse(name), Err(NameError::Store), "{name:?}");
        }
    }

    // [spec:blobby:def:names/test]
    // [spec:blobby:syn:names.blob-path/test]
    #[test]
    fn blob_path_corpus() {
        for path in PATHS_ACCEPTED {
            let parsed = BlobPath::parse(path).unwrap();
            assert_eq!(parsed.as_str(), *path);
            assert_eq!(parsed.segments().collect::<Vec<_>>().join("/"), *path);
        }
        for path in PATHS_REJECTED {
            assert_eq!(BlobPath::parse(path), Err(NameError::BlobPath), "{path:?}");
        }
    }

    // [spec:blobby:syn:names.blob-path/test]
    #[test]
    fn blob_path_bounds() {
        let segment = "s".repeat(255);
        assert!(BlobPath::parse(&segment).is_ok());
        assert!(BlobPath::parse(&"s".repeat(256)).is_err());

        let sixty_four = vec!["a"; 64].join("/");
        assert!(BlobPath::parse(&sixty_four).is_ok());
        assert!(BlobPath::parse(&vec!["a"; 65].join("/")).is_err());

        let path_of = |lengths: &[usize]| {
            lengths
                .iter()
                .map(|length| "p".repeat(*length))
                .collect::<Vec<_>>()
                .join("/")
        };
        let exactly_1024 = path_of(&[255, 255, 255, 254, 1]);
        assert_eq!(exactly_1024.len(), 1024);
        assert!(BlobPath::parse(&exactly_1024).is_ok());
        let over_1024 = path_of(&[255, 255, 255, 255, 1]);
        assert_eq!(over_1024.len(), 1025);
        assert!(BlobPath::parse(&over_1024).is_err());
    }

    /// A small deterministic generator, so the generated cases are the same on every run.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn pick<'a>(&mut self, choices: &[&'a str]) -> &'a str {
            choices[(self.next() % choices.len() as u64) as usize]
        }
    }

    /// Segment pieces including Sámi letters, which have both NFC and NFD spellings.
    const PIECES: &[&str] = &[
        "a", "Z", "0", "-", "_", " ", ".", "á", "č", "đ", "ŋ", "š", "ŧ", "ž", "æ", "ø", "å",
    ];

    fn generated_path(rng: &mut XorShift) -> String {
        let segments = 1 + rng.next() % 6;
        (0..segments)
            .map(|_| {
                let length = 1 + rng.next() % 12;
                let mut segment: String = (0..length).map(|_| rng.pick(PIECES)).collect();
                if segment.chars().all(|c| c == '.') {
                    segment.push('a');
                }
                segment
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    // [spec:blobby:syn:names.blob-path/test]
    #[test]
    fn generated_paths_parse_only_in_nfc() {
        let mut rng = XorShift(0x5eed_b10b);
        for _ in 0..2000 {
            let path = generated_path(&mut rng);
            assert_eq!(BlobPath::parse(&path).unwrap().as_str(), path);
            let decomposed: String = path.nfd().collect();
            if decomposed != path {
                assert_eq!(BlobPath::parse(&decomposed), Err(NameError::BlobPath));
            }
        }
    }

    // [spec:blobby:req:names.local-path/test]
    #[test]
    fn local_paths_become_nfc_blob_paths() {
        let root = Path::new("/data/recordings");
        let decomposed: String = "c\u{30c}a\u{301}llin".to_string();
        let file: PathBuf = root.join("sme").join(&decomposed).join("take-1.wav");
        let blob = BlobPath::from_local(root, &file).unwrap();
        assert_eq!(blob.as_str(), "sme/čállin/take-1.wav");

        let mut rng = XorShift(0x0123_4567);
        for _ in 0..500 {
            let path = generated_path(&mut rng);
            let file = path.split('/').fold(root.to_path_buf(), |dir, segment| {
                dir.join(segment.nfd().collect::<String>())
            });
            assert_eq!(BlobPath::from_local(root, &file).unwrap().as_str(), path);
        }
    }

    // [spec:blobby:req:names.local-path/test]
    #[test]
    fn outside_or_empty_local_paths_are_refused() {
        let root = Path::new("/data/recordings");
        for file in [
            "/data/other/x.wav",
            "/data/recordings",
            "/data/recordings/../x.wav",
        ] {
            assert_eq!(
                BlobPath::from_local(root, Path::new(file)),
                Err(NameError::BlobPath),
                "{file}"
            );
        }
        let too_deep = (0..65).fold(root.to_path_buf(), |dir, _| dir.join("d"));
        assert_eq!(
            BlobPath::from_local(root, &too_deep),
            Err(NameError::BlobPath)
        );
    }

    // [spec:blobby:req:names.local-path/test]
    #[cfg(unix)]
    #[test]
    fn local_paths_must_be_utf8() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let root = Path::new("/data");
        let file = root.join(OsStr::from_bytes(b"bad\xff.wav"));
        assert_eq!(BlobPath::from_local(root, &file), Err(NameError::BlobPath));
    }
}
