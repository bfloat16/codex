use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;

use serde::de::DeserializeOwned;

use crate::RolloutLine;

const READ_CHUNK_SIZE: usize = 256 * 1024;

#[derive(Debug)]
pub enum ScanOutcome<T> {
    /// The record was valid JSON and deserialized as the requested type.
    Parsed(T),
    /// The record was not valid JSON for the requested type.
    #[allow(dead_code)]
    Rejected(serde_json::Error),
}

/// Read-only scanner for newline-delimited JSON records, starting from the end.
pub struct ReverseJsonlScanner<R> {
    reader: R,
    next_chunk_end: u64,
    chunk_position: usize,
    chunk: Vec<u8>,
    record_tail_chunks: Vec<Vec<u8>>,
    record_tail_bytes: usize,
    assembled_record: Vec<u8>,
    max_record_bytes: Option<usize>,
    discarding_oversized_record: bool,
}

impl<R> ReverseJsonlScanner<R>
where
    R: Read + Seek,
{
    pub fn new(mut reader: R) -> io::Result<Self> {
        let next_chunk_end = reader.seek(SeekFrom::End(0))?;
        Self::new_at(reader, next_chunk_end)
    }

    /// Creates a reverse scanner whose logical end is the given byte offset.
    ///
    /// This lets callers scan a frozen JSONL prefix without reading records appended after that
    /// prefix was captured.
    pub fn new_at(mut reader: R, end_byte_offset: u64) -> io::Result<Self> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        if end_byte_offset > file_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reverse JSONL scan end is past the file",
            ));
        }
        Ok(Self {
            reader,
            next_chunk_end: end_byte_offset,
            chunk_position: 0,
            chunk: vec![0; READ_CHUNK_SIZE],
            record_tail_chunks: Vec::new(),
            record_tail_bytes: 0,
            assembled_record: Vec::new(),
            max_record_bytes: None,
            discarding_oversized_record: false,
        })
    }

    /// Skips records larger than the configured limit without buffering or parsing them.
    pub fn with_max_record_bytes(mut self, max_record_bytes: usize) -> Self {
        self.max_record_bytes = Some(max_record_bytes);
        self
    }

    /// Scans the next nonblank record.
    ///
    /// I/O failures are returned as [`Err`]. Invalid JSON records are returned as
    /// [`ScanOutcome::Rejected`], and the scanner remains usable.
    pub fn scan_next<T>(&mut self) -> io::Result<Option<ScanOutcome<T>>>
    where
        T: DeserializeOwned,
    {
        self.scan_next_with(|bytes| serde_json::from_slice::<T>(bytes))
    }

    /// Scans the next rollout record through the canonical persisted JSON decoder.
    pub fn scan_next_rollout_line(&mut self) -> io::Result<Option<ScanOutcome<RolloutLine>>> {
        self.scan_next_with(crate::parse_rollout_line_bytes)
    }

    fn scan_next_with<T>(
        &mut self,
        mut parse: impl FnMut(&[u8]) -> serde_json::Result<T>,
    ) -> io::Result<Option<ScanOutcome<T>>> {
        loop {
            if self.chunk_position == 0 {
                if self.next_chunk_end == 0 {
                    if self.discarding_oversized_record {
                        self.discarding_oversized_record = false;
                        return Ok(None);
                    }
                    return Ok(self.finish_assembled_record(&[], &mut parse));
                }

                let read_size = usize::try_from(self.next_chunk_end.min(READ_CHUNK_SIZE as u64))
                    .map_err(io::Error::other)?;
                self.next_chunk_end -= read_size as u64;
                self.reader.seek(SeekFrom::Start(self.next_chunk_end))?;
                self.reader.read_exact(&mut self.chunk[..read_size])?;
                self.chunk_position = read_size;
            }

            let chunk = &self.chunk[..self.chunk_position];
            if let Some(newline_position) = chunk.iter().rposition(|byte| *byte == b'\n') {
                let fragment_start = newline_position + 1;
                let fragment_end = self.chunk_position;
                self.chunk_position = newline_position;

                if self.discarding_oversized_record {
                    self.discarding_oversized_record = false;
                    continue;
                }

                let fragment_len = fragment_end - fragment_start;
                if self.max_record_bytes.is_some_and(|max_record_bytes| {
                    self.record_tail_bytes.saturating_add(fragment_len) > max_record_bytes
                }) {
                    self.record_tail_chunks.clear();
                    self.record_tail_bytes = 0;
                    continue;
                }

                if self.record_tail_chunks.is_empty() {
                    let record = &self.chunk[fragment_start..fragment_end];
                    if record.iter().all(u8::is_ascii_whitespace) {
                        continue;
                    }
                    return Ok(Some(match parse(record) {
                        Ok(value) => ScanOutcome::Parsed(value),
                        Err(error) => ScanOutcome::Rejected(error),
                    }));
                }

                let fragment = self.chunk[fragment_start..fragment_end].to_vec();
                if let Some(outcome) = self.finish_assembled_record(&fragment, &mut parse) {
                    return Ok(Some(outcome));
                }
            } else {
                if !self.discarding_oversized_record {
                    if self.max_record_bytes.is_some_and(|max_record_bytes| {
                        self.record_tail_bytes.saturating_add(chunk.len()) > max_record_bytes
                    }) {
                        self.record_tail_chunks.clear();
                        self.record_tail_bytes = 0;
                        self.discarding_oversized_record = true;
                    } else if !chunk.is_empty() {
                        self.record_tail_bytes = self.record_tail_bytes.saturating_add(chunk.len());
                        self.record_tail_chunks.push(chunk.to_vec());
                    }
                }
                self.chunk_position = 0;
            }
        }
    }

    fn finish_assembled_record<T>(
        &mut self,
        head_fragment: &[u8],
        parse: &mut impl FnMut(&[u8]) -> serde_json::Result<T>,
    ) -> Option<ScanOutcome<T>> {
        if head_fragment.is_empty() && self.record_tail_chunks.is_empty() {
            return None;
        }
        self.assembled_record.clear();
        self.assembled_record
            .reserve(head_fragment.len().saturating_add(self.record_tail_bytes));
        self.assembled_record.extend_from_slice(head_fragment);
        for tail in self.record_tail_chunks.drain(..).rev() {
            self.assembled_record.extend_from_slice(&tail);
        }
        self.record_tail_bytes = 0;
        let outcome = if self.assembled_record.iter().all(u8::is_ascii_whitespace) {
            None
        } else {
            Some(match parse(&self.assembled_record) {
                Ok(value) => ScanOutcome::Parsed(value),
                Err(error) => ScanOutcome::Rejected(error),
            })
        };
        self.assembled_record.clear();
        outcome
    }
}

#[cfg(test)]
#[path = "../test/reverse_jsonl_scanner_tests.rs"]
mod tests;
