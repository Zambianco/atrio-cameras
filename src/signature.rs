//! Assinatura das versões: o programa só instala uma atualização feita por quem tem a chave privada, que
//! não fica no GitHub. Usado pelo programa (confere) e por examples/assinar.rs (assina).

use ring::{digest, signature};

/// Par da chave privada de quem publica (ver examples/assinar.rs). Esta parte pode ser vista por todos.
pub const PUBLIC_KEY: &str = "1e78ce2a2d25c5ca8373e69ae853e8cd143bca40a52da7681ec1bcd8c069b1d3";

/// A versão faz parte do que é assinado: um zip antigo não passa por novo.
pub fn message(version: &str, zip: &[u8]) -> Vec<u8> {
    let sum = digest::digest(&digest::SHA256, zip);
    [b"atrio-camera ", version.trim_start_matches(['v', 'V']).as_bytes(), b"\n", sum.as_ref()].concat()
}

/// Confere se quem tem a chave privada assinou exatamente este zip, para esta versão.
pub fn verify(public_key: &str, version: &str, zip: &[u8], sig: &str) -> bool {
    let (Some(key), Some(sig)) = (from_hex(public_key), from_hex(sig.trim())) else { return false };
    signature::UnparsedPublicKey::new(&signature::ED25519, key).verify(&message(version, zip), &sig).is_ok()
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn so_aceita_o_que_foi_assinado() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public = to_hex(pair.public_key().as_ref());
        let sig = to_hex(pair.sign(&message("0.3.0", b"zip")).as_ref());
        assert!(verify(&public, "v0.3.0", b"zip", &format!("{sig}\r\n")));
        assert!(!verify(&public, "0.3.1", b"zip", &sig), "versão trocada");
        assert!(!verify(&public, "0.3.0", b"zap", &sig), "arquivo trocado");
        assert!(!verify(PUBLIC_KEY, "0.3.0", b"zip", &sig), "outra chave");
        assert!(!verify(&public, "0.3.0", b"zip", "") && !verify(&public, "0.3.0", b"zip", "xyz"));
        assert_eq!(from_hex(PUBLIC_KEY).map(|k| k.len()), Some(32));
    }
}
