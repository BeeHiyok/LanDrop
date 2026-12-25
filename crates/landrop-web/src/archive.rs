//! Stream an uncompressed ZIP (including ZIP64 for large files) through a
//! bounded bridge. No archive is built in RAM or on the receiving volume.
use super::files::Group;
use axum::body::{Body, Bytes};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    sync::Arc,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const BLOCK: usize = 256 * 1024;

struct Pipe {
    tx: mpsc::Sender<io::Result<Bytes>>,
    cancel: CancellationToken,
    broken: bool,
}
impl Write for Pipe {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        // The first BrokenPipe aborts io::copy and fails this response.
        // ZipWriter::drop then tries to finalize its directory. Never retry
        // the closed channel or block on that discarded footer.
        if self.broken {
            return Ok(data.len());
        }
        let len = data.len().min(BLOCK);
        let chunk = Bytes::copy_from_slice(&data[..len]);
        if self.cancel.is_cancelled() || self.tx.blocking_send(Ok(chunk)).is_err() {
            self.broken = true;
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_archive(group: &Group, out: impl Write) -> io::Result<()> {
    let mut zip = ZipWriter::new_stream(out);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for entry in &group.files {
        let path =
            landrop_core::validate_relative(&entry.relative_path).map_err(io::Error::other)?;
        if entry.is_dir {
            zip.add_directory(&entry.relative_path, options)?;
        } else {
            let mut source = File::open(group.dir.path().join(path))?;
            zip.start_file(
                &entry.relative_path,
                options.large_file(entry.size >= zip::ZIP64_BYTES_THR),
            )?;
            if io::copy(&mut source, &mut zip)? != entry.size {
                return Err(io::Error::other("临时文件大小变化"));
            }
        }
    }
    zip.finish()?;
    Ok(())
}
pub(super) fn download(group: Arc<Group>, cancel: CancellationToken) -> Body {
    let (tx, rx) = mpsc::channel(4);
    let pipe = Pipe {
        tx: tx.clone(),
        cancel,
        broken: false,
    };
    tokio::task::spawn_blocking(move || {
        let mut writer = BufWriter::with_capacity(BLOCK, pipe);
        if let Err(e) = write_archive(&group, &mut writer).and_then(|_| writer.flush()) {
            let _ = tx.blocking_send(Err(e));
        }
    });
    Body::from_stream(ReceiverStream::new(rx))
}
