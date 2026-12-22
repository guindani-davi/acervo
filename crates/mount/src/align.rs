//! O Windows só aceita dados de placeholder em blocos de 4 KB: o início de cada escrita alinhado,
//! e o tamanho múltiplo de 4 KB, a não ser que termine no fim do arquivo.

use std::ops::Range;

/// Tamanho do bloco do Windows.
pub const BLOCK: u64 = 4096;

/// O trecho a baixar para atender `required`: alinhado em blocos, com no mínimo `min_len`
/// (leitura antecipada, para não fazer um pedido por bloco) e cortado no fim do arquivo.
pub fn expand_range(required: Range<u64>, file_size: u64, min_len: u64) -> Range<u64> {
    let start = (required.start / BLOCK) * BLOCK;
    let wanted_end = required.end.max(start.saturating_add(min_len));
    let end = wanted_end
        .div_ceil(BLOCK)
        .saturating_mul(BLOCK)
        .min(file_size);
    start.min(end)..end
}

/// Junta os pedaços que chegam da rede e repassa em blocos alinhados de até `flush_at` bytes.
pub struct AlignedWriter<F> {
    position: u64,
    buffer: Vec<u8>,
    flush_at: usize,
    sink: F,
}

impl<F, E> AlignedWriter<F>
where
    F: FnMut(&[u8], u64) -> Result<(), E>,
{
    /// `start` precisa estar alinhado; `flush_at` é arredondado para um múltiplo de 4 KB.
    pub fn new(start: u64, flush_at: usize, sink: F) -> Self {
        debug_assert_eq!(start % BLOCK, 0);
        let flush_at = (flush_at.max(BLOCK as usize) / BLOCK as usize) * BLOCK as usize;
        Self {
            position: start,
            buffer: Vec::with_capacity(flush_at),
            flush_at,
            sink,
        }
    }

    pub fn write(&mut self, mut data: &[u8]) -> Result<(), E> {
        while !data.is_empty() {
            let take = (self.flush_at - self.buffer.len()).min(data.len());
            self.buffer.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buffer.len() == self.flush_at {
                self.emit(self.flush_at)?;
            }
        }
        Ok(())
    }

    /// Entrega o que sobrou. Só pode sobrar um pedaço fora do alinhamento no fim do trecho.
    pub fn finish(mut self) -> Result<u64, E> {
        let len = self.buffer.len();
        if len > 0 {
            self.emit(len)?;
        }
        Ok(self.position)
    }

    fn emit(&mut self, len: usize) -> Result<(), E> {
        (self.sink)(&self.buffer[..len], self.position)?;
        self.position += len as u64;
        self.buffer.drain(..len);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_to_blocks_and_read_ahead() {
        assert_eq!(expand_range(100..200, 10_000_000, 0), 0..4096);
        assert_eq!(
            expand_range(5000..5001, 10_000_000, 1 << 20),
            4096..(4096 + (1 << 20))
        );
        // Cortado no fim do arquivo, mesmo fora do alinhamento.
        assert_eq!(expand_range(9000..9500, 10_000, 1 << 20), 8192..10_000);
        assert_eq!(expand_range(0..0, 0, 1 << 20), 0..0);
    }

    #[test]
    fn writes_aligned_blocks_and_tail() {
        let mut writes = Vec::new();
        let mut writer = AlignedWriter::new(8192, 8192, |data: &[u8], offset| {
            writes.push((offset, data.len()));
            Ok::<_, ()>(())
        });
        for chunk in [3000usize, 7000, 9000, 1234] {
            writer.write(&vec![0u8; chunk]).unwrap();
        }
        let end = writer.finish().unwrap();

        assert_eq!(end, 8192 + 20_234);
        assert_eq!(writes, [(8192, 8192), (16_384, 8192), (24_576, 3850)]);
        assert!(
            writes[..2]
                .iter()
                .all(|(offset, len)| offset % 4096 == 0 && len % 4096 == 0)
        );
    }

    #[test]
    fn errors_from_the_sink_stop_writing() {
        let mut writer = AlignedWriter::new(0, 4096, |_: &[u8], _| Err("cancelado"));
        assert_eq!(writer.write(&[0; 5000]), Err("cancelado"));
    }
}
