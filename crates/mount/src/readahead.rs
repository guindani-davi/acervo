//! Leitura antecipada que cresce quando um arquivo é lido em sequência.
//!
//! Cada pedido ao OneDrive custa cerca de meio segundo até o primeiro byte. Com leitura
//! antecipada fixa de 4 MB, ler um arquivo grande de uma vez fica preso nessa espera (cerca de
//! 3 MB/s medidos). Quando os pedidos de um arquivo vêm um atrás do outro, a leitura antecipada
//! dobra a cada pedido, até [`MAX`]; quando o programa salta para outro lugar (o índice de um zip,
//! o cabeçalho de um jogo), volta ao mínimo, para não baixar o que ninguém vai ler.

use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use crate::align::expand_range;

/// Leitura antecipada de um pedido avulso.
pub const MIN: u64 = 4 << 20;

/// Teto da leitura antecipada em leitura sequencial.
pub const MAX: u64 = 64 << 20;

/// Folga para frente: um pedido que começa até aqui depois do fim do anterior ainda é sequencial.
const GAP: u64 = 1 << 20;

/// Um arquivo sem pedidos há este tempo começa de novo do mínimo.
const IDLE: Duration = Duration::from_secs(30);

/// Arquivos acompanhados ao mesmo tempo (os mais antigos saem).
const TRACKED: usize = 256;

#[derive(Debug, Clone, Copy)]
struct Stream {
    /// Fim do trecho mais adiantado já pedido ao OneDrive.
    end: u64,
    ahead: u64,
    at: Instant,
}

#[derive(Debug, Default)]
pub struct ReadAhead {
    streams: HashMap<i64, Stream>,
}

impl ReadAhead {
    /// O trecho a baixar para atender `required` do arquivo `file` (identificador do Windows).
    pub fn plan(
        &mut self,
        file: i64,
        required: Range<u64>,
        file_size: u64,
        now: Instant,
    ) -> Range<u64> {
        let previous = self
            .streams
            .get(&file)
            .filter(|stream| now.duration_since(stream.at) < IDLE)
            .copied();
        // Sequencial: começa dentro do que já foi pedido (o Windows costuma mandar dois pedidos
        // ao mesmo tempo para uma leitura) ou logo depois do fim.
        let ahead = match previous {
            Some(stream)
                if required.start <= stream.end.saturating_add(GAP)
                    && required.start.saturating_add(MAX) >= stream.end =>
            {
                (stream.ahead * 2).min(MAX)
            }
            _ => MIN,
        };
        let range = expand_range(required, file_size, ahead);
        if self.streams.len() >= TRACKED && !self.streams.contains_key(&file) {
            self.forget_oldest();
        }
        let end = previous
            .filter(|stream| stream.end > range.end && ahead > MIN)
            .map_or(range.end, |stream| stream.end);
        self.streams.insert(
            file,
            Stream {
                end,
                ahead,
                at: now,
            },
        );
        range
    }

    fn forget_oldest(&mut self) {
        if let Some(oldest) = self
            .streams
            .iter()
            .min_by_key(|(_, stream)| stream.at)
            .map(|(file, _)| *file)
        {
            self.streams.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const SIZE: u64 = 2048 * MB;

    #[test]
    fn grows_while_sequential_and_caps() {
        let mut ahead = ReadAhead::default();
        let now = Instant::now();
        let mut start = 0;
        let mut sizes = Vec::new();
        for _ in 0..6 {
            let range = ahead.plan(1, start..start + 4096, SIZE, now);
            sizes.push((range.end - range.start) / MB);
            start = range.end;
        }
        assert_eq!(sizes, [4, 8, 16, 32, 64, 64]);
    }

    #[test]
    fn jump_resets_to_minimum() {
        let mut ahead = ReadAhead::default();
        let now = Instant::now();
        let first = ahead.plan(1, 0..4096, SIZE, now);
        let second = ahead.plan(1, first.end..first.end + 4096, SIZE, now);
        assert_eq!(second.end - second.start, 8 * MB);
        // O índice do zip, no fim do arquivo.
        let jump = ahead.plan(1, SIZE - 4096..SIZE, SIZE, now);
        assert_eq!(jump.end - jump.start, 4096);
        let back = ahead.plan(1, 100 * MB..100 * MB + 4096, SIZE, now);
        assert_eq!(back.end - back.start, MIN);
    }

    #[test]
    fn concurrent_pair_counts_as_sequential() {
        let mut ahead = ReadAhead::default();
        let now = Instant::now();
        // Uma leitura de 8 MB vira dois pedidos ao mesmo tempo: 4 KB e o resto.
        let first = ahead.plan(1, 0..4096, SIZE, now);
        assert_eq!(first, 0..MIN);
        let rest = ahead.plan(1, 4096..8 * MB, SIZE, now);
        assert_eq!(rest.start, 4096);
        assert!(rest.end >= 8 * MB);
        // A próxima leitura continua crescendo a partir do fim mais adiantado.
        let next = ahead.plan(1, rest.end..rest.end + 4096, SIZE, now);
        assert!(next.end - next.start >= 16 * MB);
    }

    #[test]
    fn files_are_independent_and_idle_resets() {
        let mut ahead = ReadAhead::default();
        let now = Instant::now();
        let a = ahead.plan(1, 0..4096, SIZE, now);
        ahead.plan(1, a.end..a.end + 4096, SIZE, now);
        let other = ahead.plan(2, 0..4096, SIZE, now);
        assert_eq!(other.end - other.start, MIN);

        let later = now + IDLE + Duration::from_secs(1);
        let resumed = ahead.plan(1, 8 * MB..8 * MB + 4096, SIZE, later);
        assert_eq!(resumed.end - resumed.start, MIN);
    }

    #[test]
    fn stops_at_end_of_file() {
        let mut ahead = ReadAhead::default();
        let now = Instant::now();
        let range = ahead.plan(1, 0..4096, 10 * MB, now);
        let tail = ahead.plan(1, range.end..range.end + 4096, 10 * MB, now);
        assert_eq!(tail.end, 10 * MB);
    }
}
