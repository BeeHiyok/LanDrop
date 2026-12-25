use bincode::Options;
use serde::{Deserialize, Serialize};
use std::io;
use uuid::Uuid;

pub const MAX_FRAME_SIZE: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub relative_path: String,
    pub size: u64,
    pub modified_unix: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Message {
    Hello {
        device_id: Uuid,
        name: String,
        port: u16,
    },
    PairRequest {
        code: String,
    },
    PairAccepted,
    PairRejected,
    Offer {
        transfer_id: Uuid,
        files: Vec<FileEntry>,
    },
    Accept {
        transfer_id: Uuid,
    },
    Reject {
        transfer_id: Uuid,
        reason: String,
    },
    FileChunk {
        transfer_id: Uuid,
        file_index: u32,
        offset: u64,
        // Same u64 length + bytes as Vec<u8> in bincode v1, without per-byte serde calls.
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
        last: bool,
    },
    Cancel {
        transfer_id: Uuid,
        reason: String,
    },
    TransferDone {
        transfer_id: Uuid,
    },
    // 0.3 additions are appended; no existing discriminant is renumbered.
    // Neither branch can offer a file. Each ends the control connection.
    Goodbye,
    Connect {
        proof: LinkProof,
    },
    /// 0.3.1 resume negotiation messages. Older peers fall back to a clean transfer.
    ResumeRequest {
        transfer_id: Uuid,
        manifest_hash: [u8; 32],
    },
    ResumePlan {
        transfer_id: Uuid,
        offsets: Vec<u64>,
    },
    ResumeReject {
        transfer_id: Uuid,
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LinkProof {
    Pin(String),
    Ticket(String),
}

pub fn encode(message: &Message) -> io::Result<Vec<u8>> {
    let payload = bincode::serialize(message)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if payload.len() > MAX_FRAME_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub fn decode(payload: &[u8]) -> io::Result<Message> {
    if payload.len() > MAX_FRAME_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(payload.len() as u64)
        .reject_trailing_bytes()
        .deserialize(payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_is_wire_compatible_with_original_vec_encoding() {
        let id = Uuid::new_v4();
        let bytes = vec![0u8, 1, 2, 255, 240];
        // Message::FileChunk is variant 7. Tuples use the same field order as a struct variant.
        let legacy = bincode::serialize(&(7u32, id, 8u32, 5u64, bytes.clone(), true)).unwrap();
        let frame = encode(&Message::FileChunk {
            transfer_id: id,
            file_index: 8,
            offset: 5,
            data: bytes.clone(),
            last: true,
        })
        .unwrap();
        assert_eq!(&frame[..4], &(legacy.len() as u32).to_be_bytes());
        assert_eq!(&frame[4..], legacy);
        assert!(matches!(decode(&legacy),Ok(Message::FileChunk{data,..}) if data==bytes));
        assert!(decode(&legacy[..legacy.len() - 1]).is_err());
    }

    #[test]
    fn frame_round_trip() {
        let message = Message::PairRequest {
            code: "123456".to_owned(),
        };
        let frame = encode(&message).unwrap();
        assert!(matches!(
            decode(&frame[4..]).unwrap(),
            Message::PairRequest { .. }
        ));
    }

    #[test]
    fn cancel_frame_round_trip() {
        let message = Message::Cancel {
            transfer_id: Uuid::nil(),
            reason: "用户取消".to_owned(),
        };
        let frame = encode(&message).unwrap();
        assert!(matches!(
            decode(&frame[4..]).unwrap(),
            Message::Cancel { .. }
        ));
    }
}
