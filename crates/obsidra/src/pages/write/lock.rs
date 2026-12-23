//! The password of a PDF that is written: AES with 256 bits, as PDF 2.0 has it.

use super::value::{Map, Value, name};
use crate::dict;
use aes::cipher::{BlockCipherEncrypt, BlockSizeUser, KeyInit, consts::U16};
use aes::{Aes128, Aes256};
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::io::Read;

pub struct Lock {
    key: [u8; 32],
    about: Map,
}

pub fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut out = [0; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut out)?;
    Ok(out)
}

/// `data` has to be whole blocks.
fn chain<C: KeyInit + BlockCipherEncrypt + BlockSizeUser<BlockSize = U16>>(key: &[u8], iv: [u8; 16], data: &mut [u8]) {
    let cipher = C::new_from_slice(key).expect("a key of the right length");
    let mut before = iv;
    for block in data.as_chunks_mut::<16>().0 {
        block.iter_mut().zip(before).for_each(|(b, x)| *b ^= x);
        cipher.encrypt_block(block.into());
        before = *block;
    }
}

/// The slow sum of a password (ISO 32000-2, 7.6.4.3.4).
fn sum(password: &[u8], salt: &[u8], user: &[u8]) -> [u8; 32] {
    let mut k = Sha256::new().chain_update(password).chain_update(salt).chain_update(user).finalize().to_vec();
    let mut round = 0;
    loop {
        let mut e = [password, &k, user].concat().repeat(64);
        chain::<Aes128>(&k[..16], k[16..32].try_into().expect("16 bytes"), &mut e);
        k = match e[..16].iter().map(|b| u32::from(*b)).sum::<u32>() % 3 {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        round += 1;
        if round >= 64 && u32::from(*e.last().expect("not empty")) <= round - 32 {
            return k[..32].try_into().expect("32 bytes");
        }
    }
}

impl Lock {
    /// Opens with this password. Nobody knows the owner's any more, so what it allows stays as it was.
    pub fn new(password: &str, allows: i32) -> std::io::Result<Self> {
        let password = &password.as_bytes()[..password.len().min(127)];
        let key: [u8; 32] = random()?;
        let owner: [u8; 32] = random()?;
        let [a, b, c, d]: [[u8; 8]; 4] = [random()?, random()?, random()?, random()?];
        let wrap = |by: [u8; 32]| { let mut key = key; chain::<Aes256>(&by, [0; 16], &mut key); key.to_vec() };
        let user = [&sum(password, &a, &[])[..], &a, &b].concat();
        let user_key = wrap(sum(password, &b, &[]));
        let own = [&sum(&owner, &c, &user)[..], &c, &d].concat();
        let own_key = wrap(sum(&owner, &d, &user));
        let mut perms = [0xFF; 16];
        perms[..4].copy_from_slice(&allows.to_le_bytes());
        perms[8..12].copy_from_slice(b"Tadb");
        perms[12..].copy_from_slice(&random::<4>()?);
        Aes256::new_from_slice(&key).expect("32 bytes").encrypt_block((&mut perms).into());
        let filter = dict! { "Type": name("CryptFilter"), "CFM": name("AESV3"), "AuthEvent": name("DocOpen"), "Length": Value::Number(32.0) };
        let about = dict! {
            "Filter": name("Standard"), "V": Value::Number(5.0), "R": Value::Number(6.0), "Length": Value::Number(256.0),
            "CF": Value::Dict(dict! { "StdCF": Value::Dict(filter) }), "StmF": name("StdCF"), "StrF": name("StdCF"),
            "P": Value::Number(allows.into()), "U": Value::Text(user), "UE": Value::Text(user_key), "O": Value::Text(own), "OE": Value::Text(own_key),
            "Perms": Value::Text(perms.into()),
        };
        Ok(Lock { key, about })
    }

    pub fn about(&self) -> &Map {
        &self.about
    }

    pub fn close(&self, data: &[u8]) -> std::io::Result<Vec<u8>> {
        let iv: [u8; 16] = random()?;
        let fill = 16 - data.len() % 16;
        let mut out = [&iv[..], data, &vec![fill as u8; fill]].concat();
        chain::<Aes256>(&self.key, iv, &mut out[16..]);
        Ok(out)
    }
}

