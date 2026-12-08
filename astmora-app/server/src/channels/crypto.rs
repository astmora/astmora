use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes256;
use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use uuid::Uuid;

/// Constant-time byte slice comparison to prevent timing leaks on signatures/tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(raw: &str) -> Result<Vec<u8>, String> {
    let clean = raw.trim();
    if clean.len() % 2 != 0 {
        return Err("invalid hex length".into());
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = decode_nibble(pair[0])?;
        let lo = decode_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn decode_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex character '{}'", b as char)),
    }
}

/// WeCom callback signature: sort parts lexicographically, join without separator, SHA-1 hex.
pub fn sha1_sorted_signature(parts: &[&str]) -> String {
    let mut sorted: Vec<&str> = parts.to_vec();
    sorted.sort_unstable();
    let mut hasher = Sha1::new();
    for part in sorted {
        hasher.update(part.as_bytes());
    }
    hex_encode(&hasher.finalize())
}

/// Standard RFC 2104 HMAC-SHA256 returning lowercase hex.
pub fn hmac_sha256_hex(secret: &[u8], data: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let digest = Sha256::digest(secret);
        key_block[..digest.len()].copy_from_slice(&digest);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    hex_encode(&outer.finalize())
}

pub fn aes_256_cbc_encrypt(
    key: &[u8; 32],
    iv: &[u8; 16],
    plaintext: &[u8],
    pkcs7_block_size: usize,
) -> Result<Vec<u8>, String> {
    if pkcs7_block_size == 0 || pkcs7_block_size > 255 || pkcs7_block_size % 16 != 0 {
        return Err(format!("invalid PKCS#7 block size {pkcs7_block_size}"));
    }
    let pad_len = pkcs7_block_size - (plaintext.len() % pkcs7_block_size);
    let mut padded = Vec::with_capacity(plaintext.len() + pad_len);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad_len, pad_len as u8);

    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut out = Vec::with_capacity(padded.len());
    let mut prev = *iv;
    for chunk in padded.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let mut ga = GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        let encrypted: [u8; 16] = ga.into();
        out.extend_from_slice(&encrypted);
        prev = encrypted;
    }
    Ok(out)
}

pub fn aes_256_cbc_decrypt(
    key: &[u8; 32],
    iv: &[u8; 16],
    ciphertext: &[u8],
    pkcs7_block_size: usize,
) -> Result<Vec<u8>, String> {
    if pkcs7_block_size == 0 || pkcs7_block_size > 255 || pkcs7_block_size % 16 != 0 {
        return Err(format!("invalid PKCS#7 block size {pkcs7_block_size}"));
    }
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err("invalid AES-CBC ciphertext length".into());
    }

    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;
    for chunk in ciphertext.chunks_exact(16) {
        let mut ga = GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut ga);
        for i in 0..16 {
            out.push(ga[i] ^ prev[i]);
        }
        prev.copy_from_slice(chunk);
    }

    let pad = *out
        .last()
        .ok_or_else(|| "empty decrypted payload".to_owned())? as usize;
    if pad == 0 || pad > pkcs7_block_size || pad > out.len() {
        return Err("invalid PKCS#7 padding".into());
    }
    let pad_start = out.len() - pad;
    if out[pad_start..].iter().any(|&b| b as usize != pad) {
        return Err("corrupted PKCS#7 padding".into());
    }
    out.truncate(pad_start);
    Ok(out)
}

/// Decode WeCom 43-char `EncodingAESKey` into 32-byte AES key.
pub fn wecom_aes_key(encoding_aes_key: &str) -> Result<[u8; 32], String> {
    let trimmed = encoding_aes_key.trim();
    if trimmed.is_empty() {
        return Err("missing encoding_aes_key".into());
    }
    let normalized = if trimmed.ends_with('=') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}=")
    };
    let bytes = B64_STD
        .decode(normalized.as_bytes())
        .map_err(|e| format!("invalid encoding_aes_key base64: {e}"))?;
    if bytes.len() != 32 {
        return Err(format!(
            "encoding_aes_key decoded length {} != 32",
            bytes.len()
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Decrypt a WeCom callback `<Encrypt>` or `echostr` envelope.
pub fn wecom_decrypt_envelope(
    encoding_aes_key: &str,
    expected_corp_id: &str,
    encrypted_b64: &str,
) -> Result<String, String> {
    let key = wecom_aes_key(encoding_aes_key)?;
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[..16]);
    let ciphertext = B64_STD
        .decode(encrypted_b64.trim().as_bytes())
        .map_err(|e| format!("invalid wecom base64 payload: {e}"))?;
    let plain = aes_256_cbc_decrypt(&key, &iv, &ciphertext, 32)?;
    if plain.len() < 20 {
        return Err("wecom decrypted payload shorter than 20 bytes".into());
    }
    let msg_len = u32::from_be_bytes([plain[16], plain[17], plain[18], plain[19]]) as usize;
    let msg_end = 20usize
        .checked_add(msg_len)
        .ok_or_else(|| "wecom msg_len overflow".to_owned())?;
    if msg_end > plain.len() {
        return Err("wecom msg_len exceeds decrypted payload".into());
    }
    let receive_id = std::str::from_utf8(&plain[msg_end..])
        .map_err(|e| format!("invalid utf8 receive_id: {e}"))?;
    let expected = expected_corp_id.trim();
    if !expected.is_empty() && receive_id != expected {
        return Err(format!(
            "wecom corp_id mismatch: got '{receive_id}', expected '{expected}'"
        ));
    }
    let msg = std::str::from_utf8(&plain[20..msg_end])
        .map_err(|e| format!("invalid utf8 wecom message: {e}"))?;
    Ok(msg.to_owned())
}

/// Encrypt a WeCom message/echostr into the official `<Encrypt>` envelope (also used by tests).
pub fn wecom_encrypt_envelope(
    encoding_aes_key: &str,
    corp_id: &str,
    plaintext: &str,
) -> Result<String, String> {
    let key = wecom_aes_key(encoding_aes_key)?;
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[..16]);

    let random16 = *Uuid::new_v4().as_bytes();
    let msg_bytes = plaintext.as_bytes();
    let corp_bytes = corp_id.trim().as_bytes();
    let msg_len = u32::try_from(msg_bytes.len()).map_err(|_| "message too large".to_owned())?;

    let mut raw = Vec::with_capacity(16 + 4 + msg_bytes.len() + corp_bytes.len());
    raw.extend_from_slice(&random16);
    raw.extend_from_slice(&msg_len.to_be_bytes());
    raw.extend_from_slice(msg_bytes);
    raw.extend_from_slice(corp_bytes);

    let encrypted = aes_256_cbc_encrypt(&key, &iv, &raw, 32)?;
    Ok(B64_STD.encode(encrypted))
}

/// Decrypt Feishu/Lark encrypted event JSON (`key = SHA256(encrypt_key)`, prefix 16B IV).
pub fn feishu_decrypt_payload(encrypt_key: &str, encrypted_b64: &str) -> Result<String, String> {
    let key_str = encrypt_key.trim();
    if key_str.is_empty() {
        return Err("missing feishu encrypt_key".into());
    }
    let digest = Sha256::digest(key_str.as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);

    let decoded = B64_STD
        .decode(encrypted_b64.trim().as_bytes())
        .map_err(|e| format!("invalid feishu base64 payload: {e}"))?;
    if decoded.len() < 32 {
        return Err("feishu encrypted payload too short".into());
    }
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&decoded[..16]);
    let plain = aes_256_cbc_decrypt(&key, &iv, &decoded[16..], 16)?;
    String::from_utf8(plain).map_err(|e| format!("invalid utf8 in feishu payload: {e}"))
}

/// Encrypt Feishu/Lark event JSON for local testing and verification.
pub fn feishu_encrypt_payload(encrypt_key: &str, plaintext: &str) -> Result<String, String> {
    let key_str = encrypt_key.trim();
    if key_str.is_empty() {
        return Err("missing feishu encrypt_key".into());
    }
    let digest = Sha256::digest(key_str.as_bytes());
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);

    let iv = *Uuid::new_v4().as_bytes();
    let encrypted = aes_256_cbc_encrypt(&key, &iv, plaintext.as_bytes(), 16)?;
    let mut combined = Vec::with_capacity(16 + encrypted.len());
    combined.extend_from_slice(&iv);
    combined.extend_from_slice(&encrypted);
    Ok(B64_STD.encode(combined))
}

/// Split text cleanly on UTF-8 character boundaries (preferring newlines/whitespace),
/// measuring either byte length (`by_bytes = true`) or Unicode scalar count (`by_bytes = false`).
pub fn split_text_chunks(text: &str, max_len: usize, by_bytes: bool) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if max_len == 0 {
        return vec![trimmed.to_owned()];
    }

    let total_measure = if by_bytes {
        trimmed.len()
    } else {
        trimmed.chars().count()
    };
    if total_measure <= max_len {
        return vec![trimmed.to_owned()];
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < trimmed.len() {
        let rest = &trimmed[start..];
        let mut count = 0usize;
        let mut limit_end = rest.len();
        let mut last_newline = None;
        let mut last_space = None;

        for (idx, ch) in rest.char_indices() {
            let next_count = count + if by_bytes { ch.len_utf8() } else { 1 };
            if next_count > max_len {
                limit_end = idx;
                break;
            }
            count = next_count;
            let after = idx + ch.len_utf8();
            if ch == '\n' {
                last_newline = Some(after);
            } else if ch.is_whitespace() {
                last_space = Some(after);
            }
        }

        if limit_end == rest.len() {
            let piece = rest.trim();
            if !piece.is_empty() {
                chunks.push(piece.to_owned());
            }
            break;
        }

        // Guard against a single multi-byte char exceeding a tiny max_len when by_bytes=true.
        if limit_end == 0 {
            if let Some((_, ch)) = rest.char_indices().next() {
                limit_end = ch.len_utf8();
            } else {
                break;
            }
        }

        let split_at = last_newline
            .filter(|&pos| pos * 2 >= limit_end)
            .or_else(|| last_space.filter(|&pos| pos * 2 >= limit_end))
            .unwrap_or(limit_end);

        let piece = rest[..split_at].trim();
        if !piece.is_empty() {
            chunks.push(piece.to_owned());
        }
        start += split_at;
        while start < trimmed.len() && trimmed[start..].starts_with(char::is_whitespace) {
            if let Some(ch) = trimmed[start..].chars().next() {
                start += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc_4231_case_1() {
        // RFC 4231 Test Case 1: Key = 20 bytes of 0x0b, Data = "Hi There"
        let key = [0x0bu8; 20];
        let mac = hmac_sha256_hex(&key, b"Hi There");
        assert_eq!(
            mac,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn aes_256_cbc_roundtrip_16_and_32_padding() {
        let key = [0x42u8; 32];
        let iv = [0x24u8; 16];
        for bs in [16usize, 32usize] {
            for msg in [
                b"".as_slice(),
                b"hello",
                b"16bytesexact!!!!",
                b"hello astmora multi-channel gateway!",
            ] {
                let enc = aes_256_cbc_encrypt(&key, &iv, msg, bs).unwrap();
                let dec = aes_256_cbc_decrypt(&key, &iv, &enc, bs).unwrap();
                assert_eq!(dec, msg);
            }
        }
    }

    #[test]
    fn wecom_envelope_roundtrip_and_corp_id_validation() {
        // 43-char canonical base64 key (32 bytes decoded)
        let aes_key = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFw";
        let xml = "<xml><ToUserName><![CDATA[ww123]]></ToUserName><Content><![CDATA[你好 Astmora]]></Content></xml>";
        let enc = wecom_encrypt_envelope(aes_key, "ww123", xml).unwrap();
        let dec = wecom_decrypt_envelope(aes_key, "ww123", &enc).unwrap();
        assert_eq!(dec, xml);

        let err = wecom_decrypt_envelope(aes_key, "ww-wrong", &enc).unwrap_err();
        assert!(err.contains("mismatch"));
    }

    #[test]
    fn sha1_sorted_signature_is_order_independent() {
        let sig_a = sha1_sorted_signature(&["token", "1700000000", "nonce", "encrypt"]);
        let sig_b = sha1_sorted_signature(&["encrypt", "nonce", "token", "1700000000"]);
        assert_eq!(sig_a, sig_b);
        assert_eq!(sig_a.len(), 40);
    }

    #[test]
    fn feishu_encrypt_decrypt_roundtrip() {
        let payload = r#"{"type":"url_verification","challenge":"abc123"}"#;
        let enc = feishu_encrypt_payload("test-encrypt-key", payload).unwrap();
        let dec = feishu_decrypt_payload("test-encrypt-key", &enc).unwrap();
        assert_eq!(dec, payload);
    }

    #[test]
    fn split_text_chunks_preserves_utf8_boundaries() {
        let text = "第一行测试消息内容很长\n第二行包含中文和 English words 一起测试分段是否正确。";
        let by_chars = split_text_chunks(text, 15, false);
        assert!(by_chars.len() >= 3);
        for chunk in &by_chars {
            assert!(chunk.chars().count() <= 15);
        }

        let by_bytes = split_text_chunks(text, 30, true);
        assert!(by_bytes.len() >= 3);
        for chunk in &by_bytes {
            assert!(chunk.len() <= 30);
        }
    }
}
