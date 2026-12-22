import type { Provider } from '@angular/core';
import { isTauri } from '@tauri-apps/api/core';
import { LibraryFakeApi } from '../../testing/library.fake-api';
import { ILibraryApi } from './data/i.library.api';
import { LibraryTauriApi } from './data/implementations/library.tauri-api';
import { SyncStore } from './state/sync.store';

/** API do acervo e o estado da sincronização, compartilhados pelas telas e pela barra lateral. */
export function provideLibrary(): Provider[] {
  return [
    {
      provide: ILibraryApi,
      // No navegador (`ng serve`), sem o Rust, a interface roda com dados de exemplo.
      useFactory: () =>
        isTauri() ? new LibraryTauriApi() : new LibraryFakeApi(undefined, undefined, 300),
    },
    SyncStore,
  ];
}
