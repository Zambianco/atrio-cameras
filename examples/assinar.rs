//! Assina o zip de uma versão. Usado por empacotar.ps1:
//!   cargo run --release --example assinar -- 0.3.0 pacote\Cameras.zip
//! Cria Cameras.zip.sig ao lado, que vai junto na Release.
//!
//! A chave privada fica no Gerenciador de Credenciais do Windows, criptografada com a conta de quem
//! publica; nunca em arquivo nem no GitHub. Sem ela, os programas já instalados não aceitam mais
//! atualizações, então guarde uma cópia num gerenciador de senhas:
//!   assinar --criar       cria a chave, se não existir, e mostra a parte pública (src/signature.rs)
//!   assinar --mostrar     mostra a chave privada, para copiar
//!   assinar --restaurar   pede a chave privada e a guarda neste PC

#[path = "../src/signature.rs"]
mod signature;

use ring::signature::{Ed25519KeyPair, KeyPair};

fn pair(hex: &str) -> Result<Ed25519KeyPair, String> {
    let key = signature::from_hex(hex.trim()).ok_or("a chave não é um texto hexadecimal")?;
    Ed25519KeyPair::from_pkcs8(&key).map_err(|_| "a chave está estragada".into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let entry = keyring::Entry::new("AtrioCameraAssinatura", "chave-privada")?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--criar"] => {
            if matches!(entry.get_password(), Err(keyring::Error::NoEntry)) {
                let key = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).map_err(|_| "não consegui criar a chave")?;
                entry.set_password(&signature::to_hex(key.as_ref()))?;
            }
            println!("{}", signature::to_hex(pair(&entry.get_password()?)?.public_key().as_ref()));
        }
        ["--mostrar"] => println!("{}", entry.get_password()?),
        ["--restaurar"] => {
            println!("Cole a chave privada e tecle Enter:");
            let mut hex = String::new();
            std::io::stdin().read_line(&mut hex)?;
            if signature::to_hex(pair(&hex)?.public_key().as_ref()) != signature::PUBLIC_KEY {
                return Err("esta chave não é a que o programa espera (PUBLIC_KEY em src/signature.rs)".into());
            }
            entry.set_password(hex.trim())?;
            println!("Chave guardada.");
        }
        [version, zip] => {
            let pair = pair(&entry.get_password()?)?;
            let data = std::fs::read(zip)?;
            let sig = signature::to_hex(pair.sign(&signature::message(version, &data)).as_ref());
            if !signature::verify(signature::PUBLIC_KEY, version, &data, &sig) {
                return Err("esta chave não é a que o programa espera (PUBLIC_KEY em src/signature.rs)".into());
            }
            std::fs::write(format!("{zip}.sig"), sig)?;
            println!("Assinado: {zip} (versão {version})");
        }
        _ => return Err("uso: assinar <versão> <arquivo.zip>".into()),
    }
    Ok(())
}
