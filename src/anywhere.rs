//! Reading a file at any place from several threads at once, which a plain `File` cannot, because
//! its position is shared.
use bytes::Bytes;
use parquet::errors::Result as ParquetResult;
use parquet::file::reader::{ChunkReader, Length};
use std::fs::File;
use std::io::{BufReader, Error, ErrorKind, Read, Result};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Anywhere {
    file: Arc<File>,
    size: u64,
}

impl Anywhere {
    pub fn new(file: File) -> Result<Anywhere> {
        let size = file.metadata()?.len();
        Ok(Anywhere { file: Arc::new(file), size })
    }

    fn read_some(&self, at: u64, buffer: &mut [u8]) -> Result<usize> {
        #[cfg(unix)]
        return std::os::unix::fs::FileExt::read_at(&*self.file, buffer, at);
        #[cfg(windows)]
        return std::os::windows::fs::FileExt::seek_read(&*self.file, buffer, at);
    }

    pub fn read_all(&self, mut at: u64, mut buffer: &mut [u8]) -> Result<()> {
        while !buffer.is_empty() {
            match self.read_some(at, buffer) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    at += n as u64;
                    buffer = &mut buffer[n..];
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Goes on from a place in the file.
pub struct From {
    of: Anywhere,
    at: u64,
}

impl Read for From {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let n = self.of.read_some(self.at, buffer)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Length for Anywhere {
    fn len(&self) -> u64 {
        self.size
    }
}

impl ChunkReader for Anywhere {
    type T = BufReader<From>;

    fn get_read(&self, start: u64) -> ParquetResult<Self::T> {
        Ok(BufReader::new(From { of: self.clone(), at: start }))
    }

    fn get_bytes(&self, start: u64, length: usize) -> ParquetResult<Bytes> {
        // A damaged file can ask for any length.
        if start.checked_add(length as u64).is_none_or(|end| end > self.size) {
            return Err(Error::from(ErrorKind::UnexpectedEof).into());
        }
        let mut buffer = vec![0; length];
        self.read_all(start, &mut buffer)?;
        Ok(buffer.into())
    }
}
