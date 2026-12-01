use aes::Aes128;
use anyhow::{Context, Result, anyhow, ensure};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use serde::{Serialize, Serializer, ser::Error as _};
use serde_json::Value;

const KEY: [u8; 16] = [
    0xdf, 0x38, 0x42, 0x14, 0xb2, 0x9a, 0x3a, 0xdf, 0xbf, 0x1b, 0xd9, 0xee, 0x5b, 0x16, 0xf8, 0x84,
];
const IV: [u8; 16] = [
    0x7e, 0x85, 0x6c, 0x90, 0x79, 0x87, 0xf8, 0xae, 0xc6, 0xaf, 0xc0, 0xc5, 0x47, 0x38, 0xfc, 0x7e,
];

fn decrypted(ciphertext: &mut [u8]) -> Result<&[u8]> {
    cbc::Decryptor::<Aes128>::new(&KEY.into(), &IV.into())
        .decrypt_padded_mut::<Pkcs7>(ciphertext)
        .map(|bytes| &*bytes)
        .map_err(|_| anyhow!("invalid EN AES-CBC payload or padding"))
}

pub fn decode(mut ciphertext: Vec<u8>) -> Result<Value> {
    decode_message(decrypted(&mut ciphertext)?)
}

pub fn decode_optional(mut ciphertext: Vec<u8>) -> Result<Value> {
    if ciphertext.is_empty() {
        return Ok(Value::Null);
    }
    let bytes = decrypted(&mut ciphertext)?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    decode_message(bytes)
}

fn decode_message(bytes: &[u8]) -> Result<Value> {
    let mut input = std::io::Cursor::new(bytes);
    let value = rmp_serde::from_read(&mut input).context("decode MessagePack")?;
    ensure!(
        input.position() == bytes.len() as u64,
        "trailing MessagePack data"
    );
    Ok(value)
}

pub fn encode(value: &Value) -> Result<Vec<u8>> {
    encode_value(&WireValue {
        value,
        single_precision: false,
    })
}

pub fn encode_master(value: &Value) -> Result<Vec<u8>> {
    encode_value(&WireValue {
        value,
        single_precision: true,
    })
}

fn encode_value(value: &impl Serialize) -> Result<Vec<u8>> {
    let bytes = rmp_serde::to_vec_named(value).context("encode MessagePack")?;
    Ok(cbc::Encryptor::<Aes128>::new(&KEY.into(), &IV.into())
        .encrypt_padded_vec_mut::<Pkcs7>(&bytes))
}

// WHY does it need 32 bit floats??? we live in a 64 bit world sega
struct WireValue<'a> {
    value: &'a Value,
    single_precision: bool,
}

impl Serialize for WireValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.value {
            Value::Number(number) if number.is_f64() && self.single_precision => {
                let single = number.as_f64().unwrap() as f32;
                if !single.is_finite() {
                    return Err(S::Error::custom("value exceeds float32 range"));
                }
                serializer.serialize_f32(single)
            }
            Value::Array(values) => serializer.collect_seq(values.iter().map(|value| WireValue {
                value,
                single_precision: self.single_precision,
            })),
            Value::Object(fields) => serializer.collect_map(fields.iter().map(|(key, value)| {
                (
                    key,
                    WireValue {
                        value,
                        single_precision: self.single_precision
                            || matches!(key.as_str(), "gachaBonusPoint" | "totalGachaBonusPoint"),
                    },
                )
            })),
            value => value.serialize(serializer),
        }
    }
}

pub fn index_input(bytes: Vec<u8>) -> Result<Value> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{')
        && let Ok(value) = serde_json::from_slice(&bytes)
    {
        return Ok(value);
    }
    decode(bytes)
}
