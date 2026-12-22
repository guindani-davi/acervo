import { computed, DestroyRef, Injectable, inject, signal } from '@angular/core';
import { rxResource, takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { IpcError } from '../../../core/ipc/ipc-error';
import { ILibraryApi } from '../data/i.library.api';

/** Os downloads da pasta do Acervo, atualizados pelos eventos do Rust. */
@Injectable()
export class ActivityStore {
  private readonly api = inject(ILibraryApi);
  private readonly version = signal(0);

  private readonly snapshotResource = rxResource({
    params: () => this.version(),
    stream: () => this.api.activity(),
  });

  public readonly snapshot = computed(() => this.snapshotResource.value() ?? null);
  public readonly error = computed(() => {
    const error = this.snapshotResource.error();
    return error ? IpcError.from(error) : null;
  });

  public constructor() {
    this.api
      .activityChanges()
      .pipe(takeUntilDestroyed(inject(DestroyRef)))
      .subscribe(() => this.version.update((value) => value + 1));
  }

  public email(accountId: string): string {
    return (
      this.snapshot()?.accounts.find((account) => account.id === accountId)?.email ?? accountId
    );
  }
}
