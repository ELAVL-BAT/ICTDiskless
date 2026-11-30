//! RFC 1350 / RFC 2347 / RFC 7440 TFTP packet codec.

use thiserror::Error;

pub const OP_RRQ: u16 = 1;
pub const OP_WRQ: u16 = 2;
pub const OP_DATA: u16 = 3;
pub const OP_ACK: u16 = 4;
pub const OP_ERROR: u16 = 5;
pub const OP_OACK: u16 = 6;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TftpCodecError {
    #[error("TFTP packet too short")]
    TooShort,
    #[error("unknown TFTP opcode {0}")]
    UnknownOpcode(u16),
    #[error("malformed null-terminated string in TFTP packet")]
    BadString,
    #[error("odd number of option tokens in TFTP packet")]
    MalformedOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TftpPacket {
    Rrq {
        filename: String,
        mode: String,
        options: Vec<(String, String)>,
    },
    Wrq {
        filename: String,
        mode: String,
        options: Vec<(String, String)>,
    },
    Data {
        block: u16,
        data: Vec<u8>,
    },
    Ack {
        block: u16,
    },
    Error {
        code: u16,
        message: String,
    },
    Oack {
        options: Vec<(String, String)>,
    },
}

impl TftpPacket {
    pub fn decode(raw: &[u8]) -> Result<Self, TftpCodecError> {
        if raw.len() < 2 {
            return Err(TftpCodecError::TooShort);
        }
        let opcode = u16::from_be_bytes([raw[0], raw[1]]);
        let body = &raw[2..];

        match opcode {
            OP_RRQ | OP_WRQ => {
                let mut parts = split_cstrings(body)?;
                if parts.len() < 2 {
                    return Err(TftpCodecError::BadString);
                }
                let filename = parts.remove(0);
                let mode = parts.remove(0);
                let options = pair_options(&parts)?;
                if opcode == OP_RRQ {
                    Ok(Self::Rrq {
                        filename,
                        mode,
                        options,
                    })
                } else {
                    Ok(Self::Wrq {
                        filename,
                        mode,
                        options,
                    })
                }
            }
            OP_DATA => {
                if body.len() < 2 {
                    return Err(TftpCodecError::TooShort);
                }
                let block = u16::from_be_bytes([body[0], body[1]]);
                Ok(Self::Data {
                    block,
                    data: body[2..].to_vec(),
                })
            }
            OP_ACK => {
                if body.len() < 2 {
                    return Err(TftpCodecError::TooShort);
                }
                Ok(Self::Ack {
                    block: u16::from_be_bytes([body[0], body[1]]),
                })
            }
            OP_ERROR => {
                if body.len() < 3 {
                    return Err(TftpCodecError::TooShort);
                }
                let code = u16::from_be_bytes([body[0], body[1]]);
                let parts = split_cstrings(&body[2..])?;
                let message = parts.into_iter().next().unwrap_or_default();
                Ok(Self::Error { code, message })
            }
            OP_OACK => {
                let parts = split_cstrings(body)?;
                let options = pair_options(&parts)?;
                Ok(Self::Oack { options })
            }
            other => Err(TftpCodecError::UnknownOpcode(other)),
        }
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Rrq {
                filename,
                mode,
                options,
            } => {
                out.extend_from_slice(&OP_RRQ.to_be_bytes());
                push_cstr(&mut out, filename);
                push_cstr(&mut out, mode);
                for (k, v) in options {
                    push_cstr(&mut out, k);
                    push_cstr(&mut out, v);
                }
            }
            Self::Wrq {
                filename,
                mode,
                options,
            } => {
                out.extend_from_slice(&OP_WRQ.to_be_bytes());
                push_cstr(&mut out, filename);
                push_cstr(&mut out, mode);
                for (k, v) in options {
                    push_cstr(&mut out, k);
                    push_cstr(&mut out, v);
                }
            }
            Self::Data { block, data } => {
                out.extend_from_slice(&OP_DATA.to_be_bytes());
                out.extend_from_slice(&block.to_be_bytes());
                out.extend_from_slice(data);
            }
            Self::Ack { block } => {
                out.extend_from_slice(&OP_ACK.to_be_bytes());
                out.extend_from_slice(&block.to_be_bytes());
            }
            Self::Error { code, message } => {
                out.extend_from_slice(&OP_ERROR.to_be_bytes());
                out.extend_from_slice(&code.to_be_bytes());
                push_cstr(&mut out, message);
            }
            Self::Oack { options } => {
                out.extend_from_slice(&OP_OACK.to_be_bytes());
                for (k, v) in options {
                    push_cstr(&mut out, k);
                    push_cstr(&mut out, v);
                }
            }
        }
        out
    }
}

fn push_cstr(dst: &mut Vec<u8>, s: &str) {
    dst.extend_from_slice(s.as_bytes());
    dst.push(0);
}

fn split_cstrings(mut slice: &[u8]) -> Result<Vec<String>, TftpCodecError> {
    let mut out = Vec::new();
    while !slice.is_empty() {
        let Some(pos) = slice.iter().position(|&b| b == 0) else {
            return Err(TftpCodecError::BadString);
        };
        let s = String::from_utf8(slice[..pos].to_vec()).map_err(|_| TftpCodecError::BadString)?;
        out.push(s);
        slice = &slice[pos + 1..];
    }
    Ok(out)
}

fn pair_options(parts: &[String]) -> Result<Vec<(String, String)>, TftpCodecError> {
    if !parts.len().is_multiple_of(2) {
        return Err(TftpCodecError::MalformedOptions);
    }
    let mut out = Vec::with_capacity(parts.len() / 2);
    for [k, v] in parts.as_chunks::<2>().0 {
        out.push((k.clone(), v.clone()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn round_trips_data_and_ack(block in any::<u16>(), data in proptest::collection::vec(any::<u8>(), 0..600)) {
            let d = TftpPacket::Data { block, data };
            prop_assert_eq!(TftpPacket::decode(&d.encode()).unwrap(), d);

            let a = TftpPacket::Ack { block };
            prop_assert_eq!(TftpPacket::decode(&a.encode()).unwrap(), a);
        }

        #[test]
        fn round_trips_rrq_and_oack(
            filename in "[a-zA-Z0-9._-]{1,20}",
            blksize in 512u16..1468u16,
        ) {
            let rrq = TftpPacket::Rrq {
                filename,
                mode: "octet".into(),
                options: vec![("blksize".into(), blksize.to_string()), ("tsize".into(), "0".into())],
            };
            prop_assert_eq!(TftpPacket::decode(&rrq.encode()).unwrap(), rrq);

            let oack = TftpPacket::Oack {
                options: vec![("blksize".into(), blksize.to_string())],
            };
            prop_assert_eq!(TftpPacket::decode(&oack.encode()).unwrap(), oack);
        }
    }
}
