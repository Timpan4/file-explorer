use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

#[derive(Deserialize, Serialize)]
pub(super) struct StoredPath {
    #[serde(default)]
    bytes: serde_json::Value,
    #[serde(skip_deserializing)]
    display: String,
}

impl StoredPath {
    pub(super) fn encode(path: &Path) -> io::Result<Self> {
        use std::fmt::Write as _;
        let raw = path.as_os_str().as_bytes();
        if !path.is_absolute() || raw.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "saved paths must be absolute filesystem paths",
            ));
        }
        let mut bytes = String::new();
        for byte in raw {
            write!(bytes, "{byte:02x}").map_err(io::Error::other)?;
        }
        Ok(Self {
            bytes: bytes.into(),
            display: path.to_string_lossy().into_owned(),
        })
    }

    pub(super) fn decode(self) -> Option<PathBuf> {
        fn digit(byte: u8) -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                _ => None,
            }
        }

        let (pairs, remainder) = self.bytes.as_str()?.as_bytes().as_chunks::<2>();
        if !remainder.is_empty() {
            return None;
        }
        let bytes = pairs
            .iter()
            .map(|&[hi, lo]| {
                let byte = digit(hi)? << 4 | digit(lo)?;
                (byte != 0).then_some(byte)
            })
            .collect::<Option<Vec<_>>>()?;
        let path = PathBuf::from(OsString::from_vec(bytes));
        path.is_absolute().then_some(path)
    }
}

/// Reads a path container that may be missing, null or the wrong shape as `None`,
/// so only the entry holding it is dropped.
pub(super) fn lenient_path<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<StoredPath>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}
