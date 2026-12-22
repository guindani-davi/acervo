import { computed, Injectable, inject, signal } from '@angular/core';
import { rxResource } from '@angular/core/rxjs-interop';
import { map, type Observable } from 'rxjs';
import type { AccountRef } from '../../../core/ipc/bindings/AccountRef';
import type { LibraryEntry } from '../../../core/ipc/bindings/LibraryEntry';
import { IpcError } from '../../../core/ipc/ipc-error';
import { ILibraryApi } from '../data/i.library.api';
import { SyncStore } from './sync.store';

interface View {
  readonly entries: LibraryEntry[];
  readonly accounts: AccountRef[];
  readonly truncated: boolean;
}

/** A pasta aberta em Explorar, ou o resultado da busca quando há texto nela. */
@Injectable()
export class ExploreStore {
  private readonly api = inject(ILibraryApi);
  private readonly sync = inject(SyncStore);

  public readonly path = signal('');
  public readonly query = signal('');
  public readonly isSearching = computed(() => this.query().trim().length > 0);

  private readonly viewResource = rxResource({
    params: () => ({ path: this.path(), query: this.query().trim(), version: this.sync.version() }),
    stream: ({ params }): Observable<View> =>
      params.query
        ? this.api.search(params.query)
        : this.api.list(params.path).pipe(map((listing) => ({ ...listing, truncated: false }))),
  });

  private readonly view = computed<View | null>(() => this.viewResource.value() ?? null);
  public readonly entries = computed(() => this.view()?.entries ?? []);
  public readonly accounts = computed(() => this.view()?.accounts ?? []);
  public readonly truncated = computed(() => this.view()?.truncated ?? false);
  public readonly isLoading = this.viewResource.isLoading;
  public readonly hasValue = computed(() => this.view() !== null);
  public readonly error = computed(() => {
    const error = this.viewResource.error();
    return error ? IpcError.from(error) : null;
  });
}
