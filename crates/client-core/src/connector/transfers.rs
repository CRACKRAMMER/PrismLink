//! File data is paced in separate tasks. The control loop and workers share one
//! entry per upload so cancellation, errors and peer receipts settle it once.
use super::*;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{Semaphore, oneshot};

type Writer =
    Arc<tokio::sync::Mutex<tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>>>;
type Event = ClientFileTransferEvent;
type Payload = control_envelope::Payload;

// A recursive send can produce up to 512 start/end pairs. Do not let per-chunk
// updates consume that space when an app pauses polling its event receiver.
pub(super) const EVENT_CAPACITY: usize = 2 * MAX_FOLDER_FILES + 128;
pub(super) fn progress(events: &Sender<Event>, event: Event) {
    if events.len() < 64 {
        let _ = events.try_send(event);
    }
}

pub(super) fn download_failed(
    events: &Sender<Event>,
    transfer_id: u64,
    filename: String,
    reason: String,
) {
    let _ = events.try_send(Event::Failed {
        transfer_id,
        direction: "download".into(),
        filename,
        reason,
    });
}

async fn send(writer: &Writer, payload: Payload) -> Result<(), String> {
    let mut w = writer.lock().await;
    write(&mut *w, payload).await
}

async fn write(
    w: &mut (impl tokio::io::AsyncWrite + Unpin),
    payload: Payload,
) -> Result<(), String> {
    let env = ControlEnvelope {
        payload: Some(payload),
    };
    write_tcp_mux_frame(
        w,
        &TcpMuxFrame::new(ChannelId::FileTransfer, Bytes::from(env.encode_to_vec())),
    )
    .await
    .map_err(|e| e.to_string())
}

pub(super) async fn cancel(writer: &Writer, transfer_id: u64, reason: &str) {
    let _ = send(
        writer,
        Payload::FileCancel(proto::FileTransferCancel {
            transfer_id,
            reason: reason.into(),
        }),
    )
    .await;
}

pub(super) struct Download {
    pub filename: String,
    pub receiver: Arc<Mutex<IncomingFileReceiver>>,
    pub last_activity: Instant,
}

impl Download {
    pub(super) fn new(filename: String, receiver: IncomingFileReceiver) -> Self {
        Self {
            filename,
            receiver: Arc::new(Mutex::new(receiver)),
            last_activity: Instant::now(),
        }
    }
}

pub(super) fn expire_downloads(
    downloads: &mut HashMap<u64, Download>,
    events: &Sender<Event>,
) -> Vec<u64> {
    let mut expired = Vec::new();
    downloads.retain(|&id, download| {
        if download.last_activity.elapsed() < Duration::from_secs(30) {
            return true;
        }
        // Preserve resumable data, but discard empty placeholders.
        let mut receiver = download.receiver.lock().unwrap();
        if receiver.received_bytes() == 0 {
            receiver.discard_part();
        }
        expired.push(id);
        download_failed(
            events,
            id,
            download.filename.clone(),
            "download timed out".into(),
        );
        false
    });
    expired
}

struct Upload {
    filename: String,
    accept: Option<oneshot::Sender<proto::FileTransferAccept>>,
    // The sender is dropped on any terminal transition, waking the worker.
    _done: oneshot::Sender<()>,
    offered: bool,
    last_submitted: bool,
}

pub(super) struct Uploads {
    entries: Mutex<HashMap<u64, Upload>>,
    slots: Semaphore,
    events: Sender<Event>,
    writer: Writer,
}

impl Uploads {
    pub(super) fn new(events: Sender<Event>, writer: Writer) -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
            slots: Semaphore::new(MAX_CONCURRENT_INCOMING_FILES),
            events,
            writer,
        })
    }

    pub(super) fn accept(&self, ack: proto::FileTransferAccept) {
        if let Some(entry) = self.entries.lock().unwrap().get_mut(&ack.transfer_id)
            && let Some(tx) = entry.accept.take()
        {
            let _ = tx.send(ack);
        }
    }

    pub(super) fn complete(&self, receipt: proto::FileTransferComplete) {
        let id = receipt.transfer_id;
        let mut entries = self.entries.lock().unwrap();
        if receipt.verified && !entries.get(&id).is_some_and(|u| u.last_submitted) {
            return;
        }
        if let Some(entry) = entries.remove(&id) {
            let event = if receipt.verified {
                Event::Completed {
                    transfer_id: id,
                    filename: entry.filename,
                    direction: "upload".into(),
                    saved_path: receipt.saved_path,
                    sha256_hex: String::new(),
                }
            } else {
                Event::Failed {
                    transfer_id: id,
                    filename: entry.filename,
                    direction: "upload".into(),
                    reason: receipt.error,
                }
            };
            let _ = self.events.try_send(event);
        }
    }

    pub(super) fn fail(&self, id: u64, reason: &str, user_cancel: bool) -> bool {
        let mut entries = self.entries.lock().unwrap();
        // Once the last chunk is committed to TCP the receiver may already be
        // finalizing the file. Only its receipt can determine the result.
        if user_cancel && entries.get(&id).is_some_and(|u| u.last_submitted) {
            return false;
        }
        let Some(entry) = entries.remove(&id) else {
            return false;
        };
        let _ = self.events.try_send(Event::Failed {
            transfer_id: id,
            filename: entry.filename,
            direction: "upload".into(),
            reason: reason.into(),
        });
        true
    }

    /// Suspend this session's file operations without closing the upload slots.
    /// Drop queued work before waiting on the wire. Only already-offered jobs
    /// have a peer to notify, and fully submitted uploads still need a receipt.
    pub(super) async fn suspend(
        &self,
        offers: &mut HashMap<u64, PendingIncomingFileOffer>,
        downloads: &mut HashMap<u64, Download>,
        reason: &str,
    ) {
        let mut cancel_ids = Vec::new();
        self.entries.lock().unwrap().retain(|&id, upload| {
            if upload.last_submitted {
                return true;
            }
            if upload.offered {
                cancel_ids.push(id);
            }
            let _ = self.events.try_send(Event::Failed {
                transfer_id: id,
                filename: upload.filename.clone(),
                direction: "upload".into(),
                reason: reason.into(),
            });
            false
        });
        for (id, offer) in offers.drain() {
            download_failed(&self.events, id, offer.filename, reason.into());
            cancel_ids.push(id);
        }
        for (id, download) in downloads.drain() {
            download.receiver.lock().unwrap().discard_part();
            download_failed(&self.events, id, download.filename, reason.into());
            cancel_ids.push(id);
        }
        for id in cancel_ids {
            cancel(&self.writer, id, reason).await;
        }
    }

    pub(super) fn shutdown(&self) {
        self.slots.close();
        let ids: Vec<_> = self.entries.lock().unwrap().keys().copied().collect();
        for id in ids {
            self.fail(id, "session disconnected", false);
        }
    }

    pub(super) fn start(self: &Arc<Self>, id: u64, path: PathBuf, dir: String, rate: u32) {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file.bin")
            .to_owned();
        let (tx, accept) = oneshot::channel();
        let (done_tx, mut done) = oneshot::channel();
        self.entries.lock().unwrap().insert(
            id,
            Upload {
                filename,
                accept: Some(tx),
                _done: done_tx,
                offered: false,
                last_submitted: false,
            },
        );
        let uploads = self.clone();
        tokio::spawn(async move {
            let Ok(_slot) = uploads.slots.acquire().await else {
                return;
            };
            if !uploads.entries.lock().unwrap().contains_key(&id) {
                return;
            }
            match uploads.stream(id, path, dir, rate, accept).await {
                Ok(()) => {
                    if tokio::time::timeout(Duration::from_secs(30), &mut done)
                        .await
                        .is_err()
                    {
                        uploads.fail(id, "timed out waiting for host confirmation", false);
                    }
                }
                Err(reason) => {
                    if uploads.fail(id, &reason, false) {
                        cancel(&uploads.writer, id, "upload interrupted").await;
                    }
                }
            }
        });
    }

    async fn stream(
        &self,
        id: u64,
        path: PathBuf,
        relative_dir: String,
        rate: u32,
        accept: oneshot::Receiver<proto::FileTransferAccept>,
    ) -> Result<(), String> {
        let for_hash = path.clone();
        let (total_bytes, digest) = tokio::task::spawn_blocking(move || {
            let meta = std::fs::metadata(&for_hash)?;
            if !meta.is_file() {
                return Err(std::io::Error::other("not a regular file"));
            }
            Ok((meta.len(), sha256_file(&for_hash)?))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        let filename = {
            let mut w = self.writer.lock().await;
            let filename = {
                let mut entries = self.entries.lock().unwrap();
                let Some(entry) = entries.get_mut(&id) else {
                    return Ok(());
                };
                entry.offered = true;
                let _ = self.events.try_send(Event::Started {
                    transfer_id: id,
                    direction: "upload".into(),
                    filename: entry.filename.clone(),
                    total_bytes,
                });
                entry.filename.clone()
            };
            write(
                &mut *w,
                Payload::FileOffer(proto::FileTransferOffer {
                    transfer_id: id,
                    filename: filename.clone(),
                    total_bytes,
                    sha256: Bytes::copy_from_slice(&digest),
                    from_host: false,
                    resume_offset: 0,
                    relative_dir,
                }),
            )
            .await?;
            filename
        };
        let Ok(ack) = tokio::time::timeout(Duration::from_secs(10), accept)
            .await
            .map_err(|_| "timed out waiting for host accept")?
        else {
            return Ok(());
        };
        if !ack.accepted {
            return Err(ack.reason);
        }
        let mut offset = ack.accepted_resume_offset;
        if offset > total_bytes {
            return Err("invalid resume offset".into());
        }
        let mut file = tokio::fs::File::open(path)
            .await
            .map_err(|e| e.to_string())?;
        if offset != 0 {
            file.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(|e| e.to_string())?;
        }
        let mut pacer =
            FileRatePacer::new_mb_per_sec(rate.min(ack.rate_limit_mbps.max(5)).clamp(5, 100));
        let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
        loop {
            let n = file.read(&mut buf).await.map_err(|e| e.to_string())?;
            let next = offset + n as u64;
            if (n == 0 && offset < total_bytes) || next > total_bytes {
                return Err("source file size changed".into());
            }
            let is_last = next == total_bytes;
            let wait = pacer.reserve(n, Instant::now());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            {
                // Recheck *after* waiting for the writer, including during pacing.
                let mut w = self.writer.lock().await;
                {
                    let mut entries = self.entries.lock().unwrap();
                    let Some(entry) = entries.get_mut(&id) else {
                        return Ok(());
                    };
                    entry.last_submitted = is_last;
                }
                write(
                    &mut *w,
                    Payload::FileChunk(proto::FileTransferChunk {
                        transfer_id: id,
                        offset,
                        data: Bytes::copy_from_slice(&buf[..n]),
                        is_last,
                    }),
                )
                .await?;
            }
            offset = next;
            let entries = self.entries.lock().unwrap();
            if !entries.contains_key(&id) {
                return Ok(());
            }
            progress(
                &self.events,
                Event::Progress {
                    transfer_id: id,
                    direction: "upload".into(),
                    filename: filename.clone(),
                    transferred_bytes: offset,
                    total_bytes,
                },
            );
            if is_last {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_receive_releases_destination_for_retry() {
        let dir = std::env::temp_dir().join(format!("prismlink-idle-{}", std::process::id()));
        let create = |id| {
            IncomingFileReceiver::create_resumable(id, &dir, None, "test.bin", 2, [1; 32], 100, 0)
                .unwrap()
                .0
        };
        let (tx, rx) = crossbeam_channel::bounded(4);
        let mut downloads = HashMap::from([(1, Download::new("test.bin".into(), create(1)))]);
        assert!(expire_downloads(&mut downloads, &tx).is_empty());
        downloads.get_mut(&1).unwrap().last_activity -= Duration::from_secs(31);
        assert_eq!(expire_downloads(&mut downloads, &tx), vec![1]);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Failed { transfer_id: 1, .. })
        ));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let mut retry = create(2);
        retry.write_chunk(0, &[42]).unwrap();
        downloads.insert(2, Download::new("test.bin".into(), retry));
        downloads.get_mut(&2).unwrap().last_activity -= Duration::from_secs(31);
        assert_eq!(expire_downloads(&mut downloads, &tx), vec![2]);
        let mut resumed = create(3);
        assert_eq!(resumed.received_bytes(), 1);
        resumed.discard_part();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
