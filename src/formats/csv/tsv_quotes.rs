//! Quotes in a delimited file. A `"` opens a quoted field only when the quote
//! that closes it ends the field: the delimiter, a line end or the end of the
//! file follows. Any other leading quote is text — read as an opening one, it took
//! every following line into one field.
//!
//! The CSV reader has no such rule, so a field whose quote is text is handed to
//! it quoted, its quotes doubled.

use std::io::{self, Read};

/// `R` with the quotes that are text written so the CSV reader keeps them.
pub(super) struct StrayQuotes<R> {
    inner: R,
    delimiter: u8,
    /// The input from offset `base` on.
    buf: Vec<u8>,
    base: usize,
    eof: bool,
    /// Where the next field starts.
    at: usize,
    /// The last quote of the latest odd run of quotes searched for, which is
    /// one that closes; `usize::MAX` when there is none left. Each search
    /// starts past the one before, so the input is scanned once.
    closer: Option<usize>,
    out: Vec<u8>,
    out_at: usize,
}

impl<R: Read> StrayQuotes<R> {
    pub(super) fn new(inner: R, delimiter: u8) -> Self {
        Self {
            inner,
            delimiter,
            buf: Vec::new(),
            base: 0,
            eof: false,
            at: 0,
            closer: None,
            out: Vec::new(),
            out_at: 0,
        }
    }

    /// The byte at offset `i` of the input, read as far as that.
    fn get(&mut self, i: usize) -> io::Result<Option<u8>> {
        while i >= self.base + self.buf.len() && !self.eof {
            let mut chunk = [0u8; 8192];
            match self.inner.read(&mut chunk) {
                Ok(0) => self.eof = true,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(self.buf.get(i - self.base).copied())
    }

    /// The number of quotes in a row from `i`.
    fn quotes(&mut self, i: usize) -> io::Result<usize> {
        let mut n = 0;
        while self.get(i + n)? == Some(b'"') {
            n += 1;
        }
        Ok(n)
    }

    /// The quote closing a field opened at `at`, if it also ends it.
    fn closing(&mut self) -> io::Result<Option<usize>> {
        let run = self.quotes(self.at)?;
        // `""` pairs stand for one quote; an odd one left over closes.
        let close = if run % 2 == 0 {
            self.at + run - 1
        } else {
            let from = self.at + run;
            match self.closer {
                Some(found) if found >= from => found,
                _ => {
                    let mut i = from;
                    let found = loop {
                        match self.get(i)? {
                            None => break usize::MAX,
                            Some(b'"') => {
                                let n = self.quotes(i)?;
                                i += n;
                                if n % 2 == 1 {
                                    break i - 1;
                                }
                            }
                            Some(_) => i += 1,
                        }
                    };
                    self.closer = Some(found);
                    found
                }
            }
        };
        if close == usize::MAX {
            return Ok(None);
        }
        let after = self.get(close + 1)?;
        Ok(after.is_none_or(|b| self.ends(b)).then_some(close))
    }

    /// Whether `byte` ends a field.
    fn ends(&self, byte: u8) -> bool {
        byte == self.delimiter || matches!(byte, b'\r' | b'\n')
    }

    /// Write out the field at `at`, and the delimiter or line end after it. False at
    /// the end of the input.
    fn field(&mut self) -> io::Result<bool> {
        let Some(first) = self.get(self.at)? else {
            return Ok(false);
        };
        let mut literal = false;
        if first == b'"' && self.delimiter != b'"' {
            if let Some(close) = self.closing()? {
                let (from, to) = (self.at - self.base, close + 1 - self.base);
                self.out.extend_from_slice(&self.buf[from..to]);
                self.at = close + 1;
            } else {
                literal = true;
                self.out.push(b'"');
            }
        }
        while let Some(byte) = self.get(self.at)? {
            self.at += 1;
            if self.ends(byte) {
                if std::mem::take(&mut literal) {
                    self.out.push(b'"');
                }
                self.out.push(byte);
                break;
            }
            if literal && byte == b'"' {
                self.out.push(b'"');
            }
            self.out.push(byte);
        }
        if literal {
            self.out.push(b'"');
        }
        Ok(true)
    }
}

impl<R: Read> Read for StrayQuotes<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.out_at == self.out.len() {
            self.out.clear();
            self.out_at = 0;
            // A byte-order mark is not part of the first field.
            if self.at == 0 && self.get(2)?.is_some() && self.buf.starts_with(b"\xEF\xBB\xBF") {
                self.out.extend_from_slice(b"\xEF\xBB\xBF");
                self.at = 3;
            }
            while self.out.len() < into.len() && self.field()? {}
            // Drop what is done with, not often enough to cost more than it saves.
            let done = self.at - self.base;
            if done > self.buf.len() / 2 {
                self.buf.drain(..done);
                self.base = self.at;
            }
        }
        let n = into.len().min(self.out.len() - self.out_at);
        into[..n].copy_from_slice(&self.out[self.out_at..self.out_at + n]);
        self.out_at += n;
        Ok(n)
    }
}
