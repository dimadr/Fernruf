use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::{
    Key, XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, OsRng, Payload as AeadPayload, rand_core::RngCore},
};
use zeroize::Zeroizing;

use super::model::{MAX_PAYLOAD_BYTES, Payload};

const MAGIC: &[u8; 10] = b"SSHMGRSYNC";
const FORMAT_VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
pub(crate) const SALT: usize = 16;
pub(crate) const NONCE: usize = 24;
const HEADER: usize = MAGIC.len() + 1 + 1 + 4 + 4 + 4 + SALT + NONCE;
const MAX_CONTAINER: usize = 8 * 1024 * 1024;
pub(crate) const KEY: usize = 32;

// OWASP-recommended Argon2id baseline: 64 MiB, three iterations, one lane.
pub(crate) const M_COST: u32 = 64 * 1024;
pub(crate) const T_COST: u32 = 3;
pub(crate) const P_COST: u32 = 1;
const M_MIN: u32 = 8 * 1024;
const M_MAX: u32 = 256 * 1024;
const T_MAX: u32 = 10;
const P_MAX: u32 = 4;

fn fail() -> String {
    "Неверная парольная фраза или повреждённый контейнер".into()
}

pub(crate) fn derive(
    passphrase: &[u8],
    salt: &[u8],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<Zeroizing<[u8; KEY]>, String> {
    if !(M_MIN..=M_MAX).contains(&m_cost)
        || !(1..=T_MAX).contains(&t_cost)
        || !(1..=P_MAX).contains(&p_cost)
    {
        return Err("Неподдерживаемые параметры шифрования".into());
    }
    let params = Params::new(m_cost, t_cost, p_cost, Some(KEY))
        .map_err(|_| "Неподдерживаемые параметры шифрования".to_string())?;
    let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY]);
    argon
        .hash_password_into_with_memory(passphrase, salt, &mut key[..], &mut memory[..])
        .map_err(|_| fail())?;
    Ok(key)
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| "Системный генератор случайных чисел недоступен")?;
    Ok(bytes)
}

pub(crate) fn encrypt(
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    XChaCha20Poly1305::new(Key::from_slice(key))
        .encrypt(
            XNonce::from_slice(nonce),
            AeadPayload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| "Не удалось зашифровать контейнер".to_string())
}

pub(crate) fn decrypt(
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, String> {
    XChaCha20Poly1305::new(Key::from_slice(key))
        .decrypt(
            XNonce::from_slice(nonce),
            AeadPayload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| fail())
}

pub fn seal(passphrase: &[u8], payload: &Payload) -> Result<Vec<u8>, String> {
    payload.validate()?;
    let plaintext = Zeroizing::new(
        serde_json::to_vec(payload).map_err(|_| "Не удалось сериализовать данные".to_string())?,
    );
    if plaintext.len() > MAX_PAYLOAD_BYTES {
        return Err("Контейнер синхронизации слишком велик".into());
    }
    let salt = random::<SALT>()?;
    let nonce = random::<NONCE>()?;

    let mut header = Vec::with_capacity(HEADER);
    header.extend_from_slice(MAGIC);
    header.push(FORMAT_VERSION);
    header.push(KDF_ARGON2ID);
    header.extend_from_slice(&M_COST.to_le_bytes());
    header.extend_from_slice(&T_COST.to_le_bytes());
    header.extend_from_slice(&P_COST.to_le_bytes());
    header.extend_from_slice(&salt);
    header.extend_from_slice(&nonce);

    let key = derive(passphrase, &salt, M_COST, T_COST, P_COST)?;
    let ciphertext = encrypt(&key[..], &nonce, &header, &plaintext)?;
    if ciphertext.len() + HEADER > MAX_CONTAINER {
        return Err("Контейнер синхронизации слишком велик".into());
    }
    header.extend_from_slice(&ciphertext);
    Ok(header)
}

pub fn open(passphrase: &[u8], container: &[u8]) -> Result<Payload, String> {
    if container.len() > MAX_CONTAINER.min(HEADER + MAX_PAYLOAD_BYTES + 16) {
        return Err("Контейнер синхронизации слишком велик".into());
    }
    if container.len() < HEADER + 16 || &container[..MAGIC.len()] != MAGIC {
        return Err("Повреждённый или неподдерживаемый контейнер".into());
    }
    let mut offset = MAGIC.len();
    let version = container[offset];
    offset += 1;
    let kdf = container[offset];
    offset += 1;
    if version != FORMAT_VERSION {
        return Err(format!(
            "Неподдерживаемая версия контейнера: {version}. Обновите приложение."
        ));
    }
    if kdf != KDF_ARGON2ID {
        return Err("Неподдерживаемый алгоритм получения ключа".into());
    }
    let u32_at = |offset: usize| {
        u32::from_le_bytes(
            container[offset..offset + 4]
                .try_into()
                .expect("checked container length"),
        )
    };
    let m_cost = u32_at(offset);
    offset += 4;
    let t_cost = u32_at(offset);
    offset += 4;
    let p_cost = u32_at(offset);
    offset += 4;
    let salt = &container[offset..offset + SALT];
    offset += SALT;
    let nonce = &container[offset..offset + NONCE];
    offset += NONCE;
    debug_assert_eq!(offset, HEADER);
    let aad = &container[..HEADER];
    let key = derive(passphrase, salt, m_cost, t_cost, p_cost)?;
    let plaintext = decrypt(&key[..], nonce, aad, &container[HEADER..])?;
    if plaintext.len() > MAX_PAYLOAD_BYTES {
        return Err("Контейнер синхронизации слишком велик".into());
    }
    let payload: Payload = serde_json::from_slice(&plaintext).map_err(|_| fail())?;
    payload.validate()?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::model::{Record, SCHEMA_VERSION};
    use serde_json::json;

    fn payload(secret: &str) -> Payload {
        Payload {
            schema_version: SCHEMA_VERSION,
            revision: 4,
            generated_at: 100,
            writer: uuid::Uuid::new_v4().to_string(),
            records: vec![Record {
                id: super::super::model::stable_id("profile", secret),
                kind: "profile".into(),
                version: 1,
                updated_at: 100,
                deleted: false,
                data: Some(json!({"alias": secret})),
            }],
        }
    }

    #[test]
    fn round_trip_and_header_is_authenticated() {
        let source = payload("sample-host");
        let bytes = seal(b"correct horse battery staple", &source).unwrap();
        let opened = open(b"correct horse battery staple", &bytes).unwrap();
        assert_eq!(opened.records[0].data, source.records[0].data);
        // No plaintext profile name leaks into the container.
        assert!(!bytes.windows(11).any(|w| w == b"sample-host"));

        let mut tampered = bytes.clone();
        tampered[HEADER - SALT - NONCE - 1] ^= 1;
        assert!(open(b"correct horse battery staple", &tampered).is_err());

        let mut truncated = bytes;
        truncated.truncate(HEADER + 3);
        assert!(open(b"correct horse battery staple", &truncated).is_err());
    }

    #[test]
    fn wrong_passphrase_corruption_and_foreign_format_fail_closed() {
        let bytes = seal(b"right passphrase", &payload("host")).unwrap();
        let error = open(b"wrong passphrase", &bytes).unwrap_err();
        assert!(error.contains("парольная фраза"));
        for index in [0, MAGIC.len(), MAGIC.len() + 1, HEADER, bytes.len() - 1] {
            let mut broken = bytes.clone();
            broken[index] ^= 0x80;
            assert!(open(b"right passphrase", &broken).is_err());
        }
        assert!(open(b"right passphrase", b"not a container").is_err());
        assert!(open(b"x", &vec![0; MAX_CONTAINER + 1]).is_err());
    }

    #[test]
    fn rejects_out_of_range_kdf_parameters_before_allocating() {
        let bytes = seal(b"passphrase", &payload("host")).unwrap();
        let mut expensive = bytes.clone();
        expensive[MAGIC.len() + 2..MAGIC.len() + 6].copy_from_slice(&(M_MAX + 1).to_le_bytes());
        assert!(open(b"passphrase", &expensive).is_err());
        let mut weak = bytes;
        weak[MAGIC.len() + 6..MAGIC.len() + 10].copy_from_slice(&0u32.to_le_bytes());
        assert!(open(b"passphrase", &weak).is_err());
    }
}
