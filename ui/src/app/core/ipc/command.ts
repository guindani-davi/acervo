import { invoke, type InvokeArgs } from '@tauri-apps/api/core';
import { defer, type Observable } from 'rxjs';
import { IpcError } from './ipc-error';

/** Chama um command do Rust. A chamada só acontece na inscrição; erros chegam como `IpcError`. */
export function command<T>(name: string, args?: InvokeArgs): Observable<T> {
  return defer(async () => {
    try {
      return await invoke<T>(name, args);
    } catch (error) {
      throw IpcError.from(error);
    }
  });
}
