//! Downloads em andamento, para um pedido não baixar de novo o que outro já está baixando.
//!
//! Os dados antecipados só contam para o Windows depois de gravados. Numa leitura sequencial, o
//! programa pede o trecho seguinte enquanto o download anterior ainda está chegando, e o Windows
//! abre um pedido novo para ele. Sem este registro, cada pedido baixava tudo de novo (medido: 8
//! a 10 downloads de 64 MB ao mesmo tempo, repetidos). Com ele, o pedido novo espera os bytes do
//! download em andamento e os entrega da memória.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};

use crate::align::BLOCK;

/// Recebe cada pedaço e onde ele começa; `Err` = quem pediu desistiu.
pub type Write<'a> = dyn FnMut(&[u8], u64) -> Result<(), ()> + 'a;

/// Um download de `start..end` de um arquivo, com os bytes que já chegaram.
#[derive(Debug)]
pub struct Transfer {
    pub start: u64,
    pub end: u64,
    file_size: u64,
    state: Mutex<State>,
    arrived: Condvar,
}

#[derive(Debug, Default)]
struct State {
    data: Vec<u8>,
    /// `Some(true)`: terminou inteiro; `Some(false)`: falhou ou foi cancelado.
    finished: Option<bool>,
}

/// Por que não deu para servir do download em andamento.
#[derive(Debug, PartialEq, Eq)]
pub enum Served {
    /// O download em andamento parou antes; baixar por conta própria a partir de `from`.
    Stopped { from: u64 },
    /// Quem pediu desistiu (o Windows recusou a gravação).
    Cancelled,
}

impl Transfer {
    fn new(start: u64, end: u64, file_size: u64) -> Self {
        Self {
            start,
            end,
            file_size,
            state: Mutex::new(State {
                data: Vec::with_capacity((end - start) as usize),
                finished: None,
            }),
            arrived: Condvar::new(),
        }
    }

    /// Chegaram mais bytes (em ordem, logo depois dos anteriores).
    pub fn push(&self, bytes: &[u8]) {
        self.state
            .lock()
            .expect("lock")
            .data
            .extend_from_slice(bytes);
        self.arrived.notify_all();
    }

    pub fn finish(&self, complete: bool) {
        self.state.lock().expect("lock").finished = Some(complete);
        self.arrived.notify_all();
    }

    fn failed(&self) -> bool {
        self.state.lock().expect("lock").finished == Some(false)
    }

    /// Entrega `from..to` (dentro deste download) chamando `write(bytes, offset)` à medida que os
    /// bytes chegam, em blocos alinhados (exigência do Windows). `from` precisa estar alinhado.
    pub fn serve(&self, from: u64, to: u64, write: &mut Write<'_>) -> Result<(), Served> {
        let to = to.min(self.end);
        let mut position = from;
        while position < to {
            let chunk = {
                let mut state = self.state.lock().expect("lock");
                loop {
                    let available = self.start + state.data.len() as u64;
                    // Só blocos inteiros, a não ser no fim do arquivo.
                    let ready = if available == self.file_size {
                        available
                    } else {
                        available / BLOCK * BLOCK
                    };
                    if ready > position {
                        let until = ready.min(to);
                        let begin = (position - self.start) as usize;
                        let finish = (until - self.start) as usize;
                        break state.data[begin..finish].to_vec();
                    }
                    if state.finished.is_some() {
                        return Err(Served::Stopped { from: position });
                    }
                    state = self.arrived.wait(state).expect("lock");
                }
            };
            write(&chunk, position).map_err(|()| Served::Cancelled)?;
            position += chunk.len() as u64;
        }
        Ok(())
    }
}

/// Os downloads em andamento de cada arquivo.
#[derive(Debug, Default)]
pub struct Inflight {
    files: Mutex<HashMap<i64, Vec<Arc<Transfer>>>>,
}

impl Inflight {
    /// Registra um download que vai começar.
    pub fn begin(&self, file: i64, start: u64, end: u64, file_size: u64) -> Arc<Transfer> {
        let transfer = Arc::new(Transfer::new(start, end, file_size));
        self.files
            .lock()
            .expect("lock")
            .entry(file)
            .or_default()
            .push(transfer.clone());
        transfer
    }

    /// O download terminou (bem ou mal): sai do registro. Quem já está esperando nele continua
    /// com a referência.
    pub fn end(&self, file: i64, transfer: &Arc<Transfer>) {
        let mut files = self.files.lock().expect("lock");
        if let Some(list) = files.get_mut(&file) {
            list.retain(|other| !Arc::ptr_eq(other, transfer));
            if list.is_empty() {
                files.remove(&file);
            }
        }
    }

    /// Um download em andamento que cobre `position`.
    pub fn covering(&self, file: i64, position: u64) -> Option<Arc<Transfer>> {
        self.files
            .lock()
            .expect("lock")
            .get(&file)?
            .iter()
            .find(|transfer| {
                transfer.start <= position && position < transfer.end && !transfer.failed()
            })
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KB4: usize = BLOCK as usize;

    fn bytes(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|index| (index as u8).wrapping_add(seed))
            .collect()
    }

    #[test]
    fn serves_bytes_as_they_arrive() {
        let inflight = Inflight::default();
        let transfer = inflight.begin(7, 0, 4 * BLOCK, 100 * BLOCK);
        let payload = bytes(4 * KB4, 3);

        let producer = {
            let transfer = transfer.clone();
            let payload = payload.clone();
            std::thread::spawn(move || {
                for piece in payload.chunks(KB4 + 100) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    transfer.push(piece);
                }
                transfer.finish(true);
            })
        };

        let found = inflight.covering(7, BLOCK).expect("cobre");
        let mut received = Vec::new();
        let mut offsets = Vec::new();
        found
            .serve(BLOCK, 3 * BLOCK, &mut |data, offset| {
                assert_eq!(offset % BLOCK, 0);
                assert_eq!(data.len() % KB4, 0);
                offsets.push(offset);
                received.extend_from_slice(data);
                Ok(())
            })
            .unwrap();
        producer.join().unwrap();

        assert_eq!(received, payload[KB4..3 * KB4]);
        assert_eq!(offsets[0], BLOCK);
    }

    #[test]
    fn stopped_download_says_where_to_resume() {
        let inflight = Inflight::default();
        let transfer = inflight.begin(1, 0, 4 * BLOCK, 100 * BLOCK);
        transfer.push(&bytes(KB4 + 10, 0));
        transfer.finish(false);

        let mut got = 0;
        let result = transfer.serve(0, 4 * BLOCK, &mut |data, _| {
            got += data.len();
            Ok(())
        });
        assert_eq!(result, Err(Served::Stopped { from: BLOCK }));
        assert_eq!(got, KB4);
        // Download que falhou não serve mais ninguém.
        assert!(inflight.covering(1, 0).is_none());
    }

    #[test]
    fn end_of_file_may_be_unaligned() {
        let inflight = Inflight::default();
        let transfer = inflight.begin(1, 0, 5000, 5000);
        transfer.push(&bytes(5000, 1));
        transfer.finish(true);

        let mut last = (0, 0);
        transfer
            .serve(0, 5000, &mut |data, offset| {
                last = (offset, data.len());
                Ok(())
            })
            .unwrap();
        assert_eq!(last, (0, 5000));
    }

    #[test]
    fn cancelled_writer_stops() {
        let inflight = Inflight::default();
        let transfer = inflight.begin(1, 0, 2 * BLOCK, 100 * BLOCK);
        transfer.push(&bytes(2 * KB4, 0));
        assert_eq!(
            transfer.serve(0, 2 * BLOCK, &mut |_, _| Err(())),
            Err(Served::Cancelled)
        );
    }

    #[test]
    fn registry_tracks_ranges_per_file() {
        let inflight = Inflight::default();
        let a = inflight.begin(1, 0, 10 * BLOCK, 100 * BLOCK);
        assert!(inflight.covering(1, 9 * BLOCK).is_some());
        assert!(inflight.covering(1, 10 * BLOCK).is_none());
        assert!(inflight.covering(2, 0).is_none());
        inflight.end(1, &a);
        assert!(inflight.covering(1, 0).is_none());
    }
}
