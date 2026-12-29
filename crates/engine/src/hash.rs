//! `quickXorHash`, o hash de conteúdo que o OneDrive informa em todo arquivo. Serve para saber se
//! um arquivo do computador é igual ao da nuvem sem depender de data e tamanho.
//!
//! O algoritmo (da documentação da Microsoft) faz XOR de cada byte num registro circular de 160
//! bits, deslocando 11 bits a cada byte, e no fim faz XOR do tamanho nos últimos 8 bytes. Como a
//! posição do byte `n` é `(n * 11) % 160`, ela só depende de `n % 160`: basta acumular o XOR dos
//! bytes por resto da divisão e espalhar os 160 acumulados no fim.

use std::io::{self, Read};

use base64::Engine as _;

const WIDTH: usize = 160;
const SHIFT: usize = 11;
const BYTES: usize = WIDTH / 8;

#[derive(Clone)]
pub struct QuickXor {
    cells: [u8; WIDTH],
    pos: usize,
    len: u64,
}

impl Default for QuickXor {
    fn default() -> Self {
        Self::new()
    }
}

impl QuickXor {
    pub fn new() -> Self {
        Self {
            cells: [0; WIDTH],
            pos: 0,
            len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        while self.pos != 0 && !data.is_empty() {
            self.cells[self.pos] ^= data[0];
            self.pos = (self.pos + 1) % WIDTH;
            data = &data[1..];
        }
        let (chunks, rest) = data.as_chunks::<WIDTH>();
        for chunk in chunks {
            for (cell, byte) in self.cells.iter_mut().zip(chunk) {
                *cell ^= byte;
            }
        }
        for &byte in rest {
            self.cells[self.pos] ^= byte;
            self.pos += 1;
        }
    }

    pub fn finish(&self) -> [u8; BYTES] {
        let mut out = [0u8; BYTES];
        for (k, &cell) in self.cells.iter().enumerate() {
            if cell == 0 {
                continue;
            }
            let start = (k * SHIFT) % WIDTH;
            for bit in 0..8 {
                if (cell >> bit) & 1 == 1 {
                    let p = (start + bit) % WIDTH;
                    out[p / 8] ^= 1 << (p % 8);
                }
            }
        }
        for (i, byte) in self.len.to_le_bytes().iter().enumerate() {
            out[BYTES - 8 + i] ^= byte;
        }
        out
    }

    /// Como o OneDrive mostra (`file.hashes.quickXorHash`).
    pub fn finish_base64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.finish())
    }
}

/// Hash do conteúdo inteiro de um leitor.
pub fn quick_xor(mut reader: impl Read) -> io::Result<String> {
    let mut hasher = QuickXor::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(hasher.finish_base64())
}

/// Dois hashes do OneDrive são iguais (o base64 não muda de caixa, mas espaços podem sobrar).
pub fn same_hash(a: &str, b: &str) -> bool {
    a.trim() == b.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tradução direta do código C# da documentação, para comparar com a versão rápida.
    fn reference(data: &[u8], parts: &[usize]) -> String {
        let mut cells = [0u64; 3];
        let mut shift_so_far = 0usize;
        let mut length = 0u64;
        let mut start = 0usize;
        let mut feed = |chunk: &[u8]| {
            let mut index = shift_so_far / 64;
            let mut offset = shift_so_far % 64;
            for i in 0..chunk.len().min(WIDTH) {
                let last = index == cells.len() - 1;
                let bits = if last { WIDTH % 64 } else { 64 };
                let mut xored = 0u8;
                let mut j = i;
                while j < chunk.len() {
                    xored ^= chunk[j];
                    j += WIDTH;
                }
                if offset <= bits - 8 {
                    cells[index] ^= u64::from(xored) << offset;
                } else {
                    let second = if last { 0 } else { index + 1 };
                    let low = bits - offset;
                    cells[index] ^= u64::from(xored) << offset;
                    cells[second] ^= u64::from(xored) >> low;
                }
                offset += SHIFT;
                while offset >= bits {
                    index = if last { 0 } else { index + 1 };
                    offset -= bits;
                }
            }
            shift_so_far = (shift_so_far + SHIFT * (chunk.len() % WIDTH)) % WIDTH;
            length += chunk.len() as u64;
        };
        for &size in parts {
            feed(&data[start..start + size]);
            start += size;
        }
        feed(&data[start..]);
        let mut out = [0u8; BYTES];
        out[..8].copy_from_slice(&cells[0].to_le_bytes());
        out[8..16].copy_from_slice(&cells[1].to_le_bytes());
        out[16..].copy_from_slice(&cells[2].to_le_bytes()[..4]);
        for (i, byte) in length.to_le_bytes().iter().enumerate() {
            out[BYTES - 8 + i] ^= byte;
        }
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    fn fast(data: &[u8], parts: &[usize]) -> String {
        let mut hasher = QuickXor::new();
        let mut start = 0;
        for &size in parts {
            hasher.update(&data[start..start + size]);
            start += size;
        }
        hasher.update(&data[start..]);
        hasher.finish_base64()
    }

    #[test]
    fn known_values() {
        assert_eq!(fast(b"", &[]), "AAAAAAAAAAAAAAAAAAAAAAAAAAA=");
        assert_eq!(fast(b"J", &[]), "SgAAAAAAAAAAAAAAAQAAAAAAAAA=");
    }

    #[test]
    fn matches_the_reference_in_any_split() {
        // Bytes pseudoaleatórios, sem depender de crate de números aleatórios.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let data: Vec<u8> = (0..5000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect();
        for len in [0, 1, 7, 159, 160, 161, 319, 320, 1000, 5000] {
            let data = &data[..len];
            let whole = reference(data, &[]);
            assert_eq!(fast(data, &[]), whole, "tamanho {len}");
            if len > 10 {
                let parts = [3, len / 3, 1];
                assert_eq!(
                    reference(data, &parts),
                    whole,
                    "referência em partes, {len}"
                );
                assert_eq!(fast(data, &parts), whole, "em partes, {len}");
            }
        }
        assert_eq!(quick_xor(&data[..]).unwrap(), reference(&data, &[]));
    }
}
