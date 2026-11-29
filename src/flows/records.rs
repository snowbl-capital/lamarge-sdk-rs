//! Versioned journal records of the flows: JSON objects carrying `"v": 1`; a record of another
//! version is refused, never ignored.

use std::io;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Error, Result, error::StoreError, store::Journal};

/// The record format this release writes and reads.
const VERSION: u64 = 1;

/// The record under `key`, if any. A failed read or an unreadable record is an
/// [`Error::Store`] with `submitted == false`.
pub(crate) async fn load<T: DeserializeOwned>(journal: &Journal, key: &str) -> Result<Option<T>> {
    let Some(bytes) = journal.load(key).await.map_err(|error| store_error(key, false, error))?
    else {
        return Ok(None);
    };
    decode(&bytes).map(Some).map_err(|error| store_error(key, false, error))
}

/// Saves `record` under `key`; `submitted` tells, on failure, whether the operation the record
/// serves already reached the server.
pub(crate) async fn save<T: Serialize>(
    journal: &Journal,
    key: &str,
    record: &T,
    submitted: bool,
) -> Result<()> {
    let bytes = encode(record).map_err(|error| store_error(key, submitted, error))?;
    journal.save(key, &bytes).await.map_err(|error| store_error(key, submitted, error))
}

/// Deletes `key`; `submitted` tells, on failure, whether the operation the record served already
/// reached the server.
pub(crate) async fn delete(journal: &Journal, key: &str, submitted: bool) -> Result<()> {
    journal.delete(key).await.map_err(|error| store_error(key, submitted, error))
}

fn store_error(key: &str, submitted: bool, source: io::Error) -> Error {
    Error::Store(Box::new(StoreError::new(key, submitted, source)))
}

fn encode<T: Serialize>(record: &T) -> io::Result<Vec<u8>> {
    let Value::Object(mut fields) = serde_json::to_value(record).map_err(io::Error::other)? else {
        return Err(io::Error::other("a record is a JSON object"));
    };
    fields.insert("v".to_owned(), VERSION.into());
    serde_json::to_vec(&fields).map_err(io::Error::other)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidData, message);
    let value: Value = serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
    match value.get("v").and_then(Value::as_u64) {
        Some(VERSION) => serde_json::from_value(value).map_err(|error| invalid(error.to_string())),
        version => Err(invalid(format!("record version {version:?} is not {VERSION}"))),
    }
}

#[cfg(test)]
mod tests;
